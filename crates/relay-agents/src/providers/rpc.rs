//! Line-delimited JSON-RPC client over a child process's stdin and stdout.
//!
//! Used by protocol-speaking providers (Codex app-server without `"jsonrpc": "2.0"`, and
//! Antigravity ACP with `"jsonrpc": "2.0"`).

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, TryLockError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::delegate::{end, spawn_piped};
use crate::env::Env;
use crate::providers::{READER_WAIT, join_until};

/// Maximum unread notifications and server requests buffered before the reader blocks.
pub const INCOMING_QUEUE_CAPACITY: usize = 4096;
/// Maximum accepted line length from the child process (16 MiB).
pub const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum characters retained for the last skipped non-JSON-RPC line.
pub const SKIPPED_LINE_MAX_CHARS: usize = 200;
/// How much trailing stderr text to keep for diagnostics when the child ends.
const ERROR_TAIL: usize = 800;

/// Diagnostic summary of non-JSON-RPC lines skipped on the child's stdout (banners, log lines).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkippedLines {
    pub count: u64,
    pub last: Option<String>,
}

/// Wire dialect flag for outgoing JSON-RPC messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// Omit `"jsonrpc": "2.0"` (used by `codex app-server`).
    Bare,
    /// Include `"jsonrpc": "2.0"` (used by Agent Client Protocol).
    JsonRpc2,
}

/// Errors returned by [`RpcClient`] calls.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RpcError {
    #[error("RPC server error ({code}): {message}")]
    Server {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    #[error("RPC request timed out: {0}")]
    Timeout(String),
    #[error("RPC client closed: {0}")]
    Closed(String),
    #[error("RPC I/O error: {0}")]
    Io(String),
}

/// One incoming server message or queue state returned by [`RpcClient::next`].
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Timeout,
    Closed(String),
}

enum QueuedIncoming {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
}

struct ResponseSlot {
    result: Mutex<Option<Result<Value, RpcError>>>,
    cv: Condvar,
}

impl ResponseSlot {
    fn new() -> Self {
        Self {
            result: Mutex::new(None),
            cv: Condvar::new(),
        }
    }

    fn deliver(&self, value: Result<Value, RpcError>) {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(value);
            self.cv.notify_all();
        }
    }

    fn take_now(&self) -> Option<Result<Value, RpcError>> {
        self.result.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn wait_timeout(&self, timeout: Duration) -> Option<Result<Value, RpcError>> {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(value) = guard.take() {
            return Some(value);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return guard.take();
            };
            let (next_guard, wait_res) = self
                .cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next_guard;
            if let Some(value) = guard.take() {
                return Some(value);
            }
            if wait_res.timed_out() {
                return None;
            }
        }
    }
}

#[derive(Default)]
struct PendingState {
    closed: Option<String>,
    waiters: HashMap<u64, Arc<ResponseSlot>>,
}

struct QueueState {
    items: VecDeque<QueuedIncoming>,
    closed: Option<String>,
}

struct IncomingQueue {
    capacity: usize,
    state: Mutex<QueueState>,
    not_empty: Condvar,
    not_full: Condvar,
}

impl IncomingQueue {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            state: Mutex::new(QueueState {
                items: VecDeque::new(),
                closed: None,
            }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
        }
    }

    /// Blocks while full, never drops, and returns `false` if the queue was closed.
    fn push(&self, item: QueuedIncoming) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.items.len() >= self.capacity && state.closed.is_none() {
            state = self.not_full.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        if state.closed.is_some() {
            return false;
        }
        state.items.push_back(item);
        self.not_empty.notify_one();
        true
    }

    fn close(&self, reason: String) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed.is_none() {
            state.closed = Some(reason);
        }
        self.not_empty.notify_all();
        self.not_full.notify_all();
    }

    fn next(&self, timeout: Duration) -> Incoming {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(item) = pop_incoming(&mut state, &self.not_full) {
            return item;
        }
        if let Some(reason) = &state.closed {
            return Incoming::Closed(reason.clone());
        }
        if timeout.is_zero() {
            return Incoming::Timeout;
        }
        let deadline = Instant::now() + timeout;
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Incoming::Timeout;
            };
            let (next_state, wait_res) = self
                .not_empty
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = next_state;
            if let Some(item) = pop_incoming(&mut state, &self.not_full) {
                return item;
            }
            if let Some(reason) = &state.closed {
                return Incoming::Closed(reason.clone());
            }
            if wait_res.timed_out() {
                return Incoming::Timeout;
            }
        }
    }
}

fn pop_incoming(state: &mut QueueState, not_full: &Condvar) -> Option<Incoming> {
    let item = state.items.pop_front()?;
    not_full.notify_one();
    Some(match item {
        QueuedIncoming::Notification { method, params } => {
            Incoming::Notification { method, params }
        }
        QueuedIncoming::Request { id, method, params } => Incoming::Request { id, method, params },
    })
}

struct StderrState {
    text: String,
    eof: bool,
}

struct StderrCapture {
    state: Mutex<StderrState>,
    cv: Condvar,
}

impl StderrCapture {
    fn new() -> Self {
        Self {
            state: Mutex::new(StderrState {
                text: String::new(),
                eof: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn append(&self, chunk: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.text.push_str(chunk);
        if state.text.len() > 4 * ERROR_TAIL {
            state.text = tail(&state.text, ERROR_TAIL);
        }
    }

    fn mark_eof(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.eof = true;
        self.cv.notify_all();
    }

    fn tail_wait(&self, wait: Duration) -> String {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + wait;
        while !state.eof {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let (next_state, wait_res) = self
                .cv
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = next_state;
            if wait_res.timed_out() {
                break;
            }
        }
        tail(&state.text, ERROR_TAIL)
    }
}

struct Shared {
    dialect: Dialect,
    next_id: AtomicU64,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    pending: Mutex<PendingState>,
    incoming: IncomingQueue,
    stderr: Arc<StderrCapture>,
    skipped: Mutex<SkippedLines>,
}

impl Shared {
    fn write_message(&self, message: &Value) -> Result<(), RpcError> {
        let serialized =
            serde_json::to_string(message).map_err(|err| RpcError::Io(err.to_string()))?;
        let mut guard = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_closed() {
            // Closed while another write held stdin: close it now.
            guard.take();
        }
        let Some(stdin) = guard.as_mut() else {
            drop(guard);
            return Err(RpcError::Closed(self.closed_reason()));
        };
        if let Err(err) = writeln!(stdin, "{serialized}").and_then(|()| stdin.flush()) {
            // The pipe is broken (or the child is gone): nothing more can be written.
            guard.take();
            drop(guard);
            let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(reason) = &pending.closed {
                return Err(RpcError::Closed(reason.clone()));
            }
            return Err(RpcError::Io(err.to_string()));
        }
        Ok(())
    }

    fn closed_reason(&self) -> String {
        let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending
            .closed
            .clone()
            .unwrap_or_else(|| "RPC client closed".to_owned())
    }

    fn is_closed(&self) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed
            .is_some()
    }

    fn mark_closed(&self, reason: String) {
        // Close stdin first so the child stops waiting for input. A write in progress holds it
        // and may be blocked on a child that stopped reading: it is not waited for here, and it
        // closes stdin itself once it ends (see `write_message`).
        match self.stdin.try_lock() {
            Ok(mut stdin) => drop(stdin.take()),
            Err(TryLockError::Poisoned(poisoned)) => drop(poisoned.into_inner().take()),
            Err(TryLockError::WouldBlock) => {}
        }

        let waiters: Vec<Arc<ResponseSlot>> = {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if pending.closed.is_none() {
                pending.closed = Some(reason.clone());
            }
            pending.waiters.drain().map(|(_, slot)| slot).collect()
        };
        let effective = self.closed_reason();
        for slot in waiters {
            slot.deliver(Err(RpcError::Closed(effective.clone())));
        }
        self.incoming.close(effective);
    }

    fn end_child(&self) {
        let child = self.child.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut child) = child {
            end(&mut child);
        }
    }

    fn fail_from_reader(&self, reason: String) {
        self.mark_closed(reason);
        self.end_child();
    }

    fn record_skipped(&self, raw: &[u8]) {
        let text = String::from_utf8_lossy(raw);
        let preview: String = text.chars().take(SKIPPED_LINE_MAX_CHARS).collect();
        let mut guard = self.skipped.lock().unwrap_or_else(|e| e.into_inner());
        guard.count = guard.count.saturating_add(1);
        guard.last = Some(preview);
    }

    fn eof_reason(&self) -> String {
        let stderr_tail = self.stderr.tail_wait(Duration::from_millis(30));
        if !stderr_tail.is_empty() {
            return format!("Child process ended: {stderr_tail}");
        }
        let skipped = self.skipped.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = skipped.last.as_deref().filter(|s| !s.is_empty()) {
            return format!(
                "Child process ended (skipped {} non-RPC lines; last: {last})",
                skipped.count
            );
        }
        "Child process ended".to_owned()
    }
}

/// Handle to an in-flight JSON-RPC request started by [`RpcClient::start_request`].
///
/// Dropping it removes the pending waiter slot so abandoned requests never leak entries.
pub struct PendingResponse {
    shared: Arc<Shared>,
    id: u64,
    slot: Arc<ResponseSlot>,
    resolved: bool,
}

impl PendingResponse {
    /// Returns the response if it has already arrived, without blocking.
    pub fn try_recv(&mut self) -> Option<Result<Value, RpcError>> {
        let res = self.slot.take_now();
        if res.is_some() {
            self.resolved = true;
        }
        res
    }

    /// Waits up to `timeout` for the response to arrive.
    pub fn wait_timeout(&mut self, timeout: Duration) -> Option<Result<Value, RpcError>> {
        let res = self.slot.wait_timeout(timeout);
        if res.is_some() {
            self.resolved = true;
        }
        res
    }
}

impl Drop for PendingResponse {
    fn drop(&mut self) {
        if !self.resolved {
            self.shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .waiters
                .remove(&self.id);
        }
    }
}

/// Line-delimited JSON-RPC client speaking to a child process over stdin and stdout.
pub struct RpcClient {
    shared: Arc<Shared>,
    reader_thread: Mutex<Option<JoinHandle<()>>>,
    stderr_thread: Mutex<Option<JoinHandle<()>>>,
}

impl RpcClient {
    /// Spawns `exe` with `args` in its own process group and starts the reader thread.
    pub fn spawn(
        exe: &Path,
        args: &[String],
        cwd: &Path,
        env: Env,
        dialect: Dialect,
    ) -> std::io::Result<Self> {
        let mut child = spawn_piped(exe, args, cwd, env)?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            end(&mut child);
            return Err(std::io::Error::other(
                "Child process did not expose stdin, stdout and stderr pipes",
            ));
        };

        let stderr_capture = Arc::new(StderrCapture::new());
        let shared = Arc::new(Shared {
            dialect,
            next_id: AtomicU64::new(1),
            stdin: Mutex::new(Some(stdin)),
            child: Mutex::new(Some(child)),
            pending: Mutex::new(PendingState::default()),
            incoming: IncomingQueue::new(INCOMING_QUEUE_CAPACITY),
            stderr: Arc::clone(&stderr_capture),
            skipped: Mutex::new(SkippedLines::default()),
        });

        let stderr_handle = thread::Builder::new()
            .name("relay-rpc-stderr".to_owned())
            .spawn(move || {
                let mut stderr = stderr;
                let mut buf = [0u8; 4096];
                while let Ok(read) = stderr.read(&mut buf) {
                    if read == 0 {
                        break;
                    }
                    stderr_capture.append(&String::from_utf8_lossy(&buf[..read]));
                }
                stderr_capture.mark_eof();
            })?;

        let reader_shared = Arc::clone(&shared);
        let reader_handle = thread::Builder::new()
            .name("relay-rpc-reader".to_owned())
            .spawn(move || read_loop(reader_shared, stdout))?;

        Ok(Self {
            shared,
            reader_thread: Mutex::new(Some(reader_handle)),
            stderr_thread: Mutex::new(Some(stderr_handle)),
        })
    }

    /// Sends a JSON-RPC request and returns a handle that can be polled while concurrently
    /// reading server notifications and requests from [`RpcClient::next`].
    pub fn start_request(&self, method: &str, params: Value) -> Result<PendingResponse, RpcError> {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let slot = Arc::new(ResponseSlot::new());
        {
            let mut pending = self
                .shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(reason) = &pending.closed {
                return Err(RpcError::Closed(reason.clone()));
            }
            pending.waiters.insert(id, Arc::clone(&slot));
        }

        let mut msg = Map::new();
        if self.shared.dialect == Dialect::JsonRpc2 {
            msg.insert("jsonrpc".to_owned(), Value::String("2.0".to_owned()));
        }
        msg.insert("id".to_owned(), Value::from(id));
        msg.insert("method".to_owned(), Value::String(method.to_owned()));
        if !params.is_null() {
            msg.insert("params".to_owned(), params);
        }

        if let Err(err) = self.shared.write_message(&Value::Object(msg)) {
            self.shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .waiters
                .remove(&id);
            return Err(err);
        }

        Ok(PendingResponse {
            shared: Arc::clone(&self.shared),
            id,
            slot,
            resolved: false,
        })
    }

    /// Sends a JSON-RPC request and waits up to `timeout` for its response.
    pub fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let mut pending = self.start_request(method, params)?;
        match pending.wait_timeout(timeout) {
            Some(result) => result,
            None => {
                self.shared
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .waiters
                    .remove(&pending.id);
                if let Some(result) = pending.try_recv() {
                    return result;
                }
                pending.resolved = true;
                Err(RpcError::Timeout(method.to_owned()))
            }
        }
    }

    /// Sends a JSON-RPC notification (no id, no response expected).
    pub fn notify(&self, method: &str, params: Value) -> Result<(), RpcError> {
        let mut msg = Map::new();
        if self.shared.dialect == Dialect::JsonRpc2 {
            msg.insert("jsonrpc".to_owned(), Value::String("2.0".to_owned()));
        }
        msg.insert("method".to_owned(), Value::String(method.to_owned()));
        if !params.is_null() {
            msg.insert("params".to_owned(), params);
        }
        self.shared.write_message(&Value::Object(msg))
    }

    /// Sends a JSON-RPC result response echoing `id` unchanged.
    pub fn respond(&self, id: Value, result: Value) -> Result<(), RpcError> {
        let mut msg = Map::new();
        if self.shared.dialect == Dialect::JsonRpc2 {
            msg.insert("jsonrpc".to_owned(), Value::String("2.0".to_owned()));
        }
        msg.insert("id".to_owned(), id);
        msg.insert("result".to_owned(), result);
        self.shared.write_message(&Value::Object(msg))
    }

    /// Sends a JSON-RPC error response echoing `id` unchanged.
    pub fn respond_error(&self, id: Value, code: i64, message: &str) -> Result<(), RpcError> {
        let mut err = Map::new();
        err.insert("code".to_owned(), Value::from(code));
        err.insert("message".to_owned(), Value::String(message.to_owned()));

        let mut msg = Map::new();
        if self.shared.dialect == Dialect::JsonRpc2 {
            msg.insert("jsonrpc".to_owned(), Value::String("2.0".to_owned()));
        }
        msg.insert("id".to_owned(), id);
        msg.insert("error".to_owned(), Value::Object(err));
        self.shared.write_message(&Value::Object(msg))
    }

    /// Reads the next incoming server notification or request, waiting up to `timeout`.
    pub fn next(&self, timeout: Duration) -> Incoming {
        self.shared.incoming.next(timeout)
    }

    /// Returns `true` if the client has closed.
    pub fn is_closed(&self) -> bool {
        self.shared
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed
            .is_some()
    }

    /// Returns the count and last preview (up to [`SKIPPED_LINE_MAX_CHARS`] characters) of lines
    /// skipped because they were not JSON-RPC objects with a `method` or `id`.
    pub fn skipped_lines(&self) -> SkippedLines {
        self.shared
            .skipped
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Ends the child's entire process group, closes the client, and joins internal threads (each
    /// at most [`READER_WAIT`]). Ending the child first makes a write blocked on a child that
    /// stopped reading fail, so nothing here waits for it.
    pub fn close(&self) {
        let reason = "Client closed".to_owned();
        {
            // Said first, so waiters learn the client was closed rather than that the child ended.
            let mut pending = self
                .shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if pending.closed.is_none() {
                pending.closed = Some(reason.clone());
            }
        }
        self.shared.end_child();
        self.shared.mark_closed(reason);

        let current = thread::current().id();
        let handles: Vec<JoinHandle<()>> = [&self.reader_thread, &self.stderr_thread]
            .into_iter()
            .filter_map(|slot| slot.lock().unwrap_or_else(|e| e.into_inner()).take())
            .filter(|handle| handle.thread().id() != current)
            .collect();
        join_until(handles, Instant::now() + READER_WAIT);
    }
}

impl Drop for RpcClient {
    fn drop(&mut self) {
        self.close();
    }
}

fn read_loop(shared: Arc<Shared>, stdout: std::process::ChildStdout) {
    let mut reader = BufReader::with_capacity(64 * 1024, stdout);
    let mut buf = Vec::new();
    let max_read = (MAX_LINE_BYTES + 1) as u64;

    loop {
        buf.clear();
        let read = match (&mut reader).take(max_read).read_until(b'\n', &mut buf) {
            Ok(n) => n,
            Err(err) => {
                shared.fail_from_reader(format!("Error reading from server: {err}"));
                return;
            }
        };
        if read == 0 {
            let reason = shared.eof_reason();
            shared.fail_from_reader(reason);
            return;
        }
        if buf.ends_with(b"\n") {
            buf.pop();
            if buf.ends_with(b"\r") {
                buf.pop();
            }
        }
        if buf.len() > MAX_LINE_BYTES {
            shared.fail_from_reader(format!(
                "Server sent a line longer than {} bytes",
                MAX_LINE_BYTES
            ));
            return;
        }

        let value = match serde_json::from_slice::<Value>(&buf) {
            Ok(v) if v.is_object() => v,
            Ok(_) | Err(_) => {
                shared.record_skipped(&buf);
                continue;
            }
        };

        let Value::Object(mut map) = value else {
            unreachable!();
        };

        if map.get("method").and_then(Value::as_str).is_some() {
            let Some(Value::String(method)) = map.remove("method") else {
                unreachable!();
            };
            let params = map.remove("params").unwrap_or(Value::Null);
            let item = match map.remove("id").filter(|id| !id.is_null()) {
                Some(id) => QueuedIncoming::Request { id, method, params },
                None => QueuedIncoming::Notification { method, params },
            };
            if !shared.incoming.push(item) {
                return;
            }
        } else if let Some(id_val) = map.remove("id").filter(|id| !id.is_null()) {
            if let Some(id) = id_val.as_u64() {
                let slot = shared
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .waiters
                    .remove(&id);
                if let Some(slot) = slot {
                    let response = match map.remove("error").filter(|v| !v.is_null()) {
                        Some(err) => {
                            let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32000);
                            let message = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("Unknown RPC error")
                                .to_owned();
                            let data = err.get("data").cloned();
                            Err(RpcError::Server {
                                code,
                                message,
                                data,
                            })
                        }
                        None => Ok(map.remove("result").unwrap_or(Value::Null)),
                    };
                    slot.deliver(response);
                }
            }
        } else {
            shared.record_skipped(&buf);
        }
    }
}

fn tail(text: &str, limit: usize) -> String {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(limit);
    text.chars().skip(skip).collect()
}
