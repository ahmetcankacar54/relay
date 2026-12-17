//! Line-delimited JSON-RPC client over a child process's stdin and stdout.
//!
//! Used by protocol-speaking providers (Codex app-server without `"jsonrpc": "2.0"`, and
//! Antigravity ACP with `"jsonrpc": "2.0"`).

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::delegate::{end, spawn_piped};
use crate::env::Env;
use crate::provider::Stop;
use crate::providers::{READER_WAIT, join_until};

/// Maximum unread notifications and server requests buffered before the reader blocks.
pub const INCOMING_QUEUE_CAPACITY: usize = 4096;
/// Maximum bytes (as the lines came) of unread notifications and server requests buffered before
/// the reader blocks. One message larger than this is still taken when nothing else waits.
pub const INCOMING_QUEUE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum messages handed to the writer and not yet written; a write waits for room past it.
pub const OUTGOING_QUEUE_CAPACITY: usize = 256;
/// How long a message may take to be written to the child, counted from when it was handed over
/// ([`RpcClient::set_write_timeout`] changes it). A child that has not read it by then has
/// stopped reading: the client is closed, which ends the child's process group and so the write.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// How often a wait for a write looks at whether it was cut short.
const WRITE_POLL: Duration = Duration::from_millis(10);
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
    /// The wait for a write was cut short by the Stop of the turn that made it
    /// ([`stop_cuts_writes`]). The message may still be written later.
    #[error("RPC write not waited for: the turn was stopped")]
    Stopped,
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
    /// Each message with its size as the line came.
    items: VecDeque<(QueuedIncoming, usize)>,
    /// The sizes of `items` together.
    bytes: usize,
    closed: Option<String>,
}

struct IncomingQueue {
    capacity: usize,
    byte_budget: usize,
    state: Mutex<QueueState>,
    not_empty: Condvar,
    not_full: Condvar,
}

impl IncomingQueue {
    fn new(capacity: usize, byte_budget: usize) -> Self {
        Self {
            capacity,
            byte_budget,
            state: Mutex::new(QueueState {
                items: VecDeque::new(),
                bytes: 0,
                closed: None,
            }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
        }
    }

    /// Blocks while full (by count, or by bytes while something else waits), never drops, and
    /// returns `false` if the queue was closed.
    fn push(&self, item: QueuedIncoming, size: usize) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.closed.is_none()
            && (state.items.len() >= self.capacity
                || (!state.items.is_empty() && state.bytes + size > self.byte_budget))
        {
            state = self.not_full.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        if state.closed.is_some() {
            return false;
        }
        state.bytes += size;
        state.items.push_back((item, size));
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

    fn next(&self, timeout: Duration) -> (Incoming, usize) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(item) = pop_incoming(&mut state, &self.not_full) {
            return item;
        }
        if let Some(reason) = &state.closed {
            return (Incoming::Closed(reason.clone()), 0);
        }
        if timeout.is_zero() {
            return (Incoming::Timeout, 0);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return (Incoming::Timeout, 0);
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
                return (Incoming::Closed(reason.clone()), 0);
            }
            if wait_res.timed_out() {
                return (Incoming::Timeout, 0);
            }
        }
    }
}

fn pop_incoming(state: &mut QueueState, not_full: &Condvar) -> Option<(Incoming, usize)> {
    let (item, size) = state.items.pop_front()?;
    state.bytes = state.bytes.saturating_sub(size);
    not_full.notify_one();
    let item = match item {
        QueuedIncoming::Notification { method, params } => {
            Incoming::Notification { method, params }
        }
        QueuedIncoming::Request { id, method, params } => Incoming::Request { id, method, params },
    };
    Some((item, size))
}

thread_local! {
    /// The Stop that cuts short the waits for writes made on this thread ([`stop_cuts_writes`]).
    static CUT_BY: RefCell<Option<Stop>> = const { RefCell::new(None) };
}

/// While the guard lives, every write made on this thread through an [`RpcClient`] stops waiting
/// once `stop` is set: the message is still handed to the writer when there is room, and the call
/// answers [`RpcError::Stopped`] instead of waiting for it to be written. A provider holds one for
/// the whole of a turn, so a child that stopped reading never holds Stop up. Shutting down closes
/// the client, which ends every wait as well.
pub fn stop_cuts_writes(stop: &Stop) -> CutWrites {
    let before = CUT_BY.with(|cut| cut.replace(Some(stop.clone())));
    CutWrites { before }
}

/// Returned by [`stop_cuts_writes`]; puts back what was there before when dropped.
pub struct CutWrites {
    before: Option<Stop>,
}

impl Drop for CutWrites {
    fn drop(&mut self) {
        let before = self.before.take();
        CUT_BY.with(|cut| *cut.borrow_mut() = before);
    }
}

fn writes_cut() -> bool {
    CUT_BY.with(|cut| cut.borrow().as_ref().is_some_and(Stop::is_set))
}

/// How one message handed to the writer was written.
struct WriteDone {
    result: Mutex<Option<Result<(), RpcError>>>,
    cv: Condvar,
}

impl WriteDone {
    fn new() -> Self {
        Self {
            result: Mutex::new(None),
            cv: Condvar::new(),
        }
    }

    fn finish(&self, result: Result<(), RpcError>) {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(result);
            self.cv.notify_all();
        }
    }

    fn get(&self) -> Option<Result<(), RpcError>> {
        self.result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Waits until the message is written or failed, at most until `until`.
    fn wait_until(&self, until: Instant) -> Option<Result<(), RpcError>> {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(result) = guard.as_ref() {
                return Some(result.clone());
            }
            let left = until.checked_duration_since(Instant::now())?;
            guard = self
                .cv
                .wait_timeout(guard, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

/// One message for the writer: its line, how it went, and the request it carries (whose waiter
/// learns that it could not be written).
struct WriteJob {
    line: Vec<u8>,
    done: Arc<WriteDone>,
    request: Option<u64>,
}

struct OutgoingState {
    jobs: VecDeque<WriteJob>,
    /// Set once nothing more can be written: every later message fails with it.
    closed: Option<RpcError>,
}

/// The messages handed to the writer thread, the only one that writes to the child's stdin.
struct Outgoing {
    state: Mutex<OutgoingState>,
    not_empty: Condvar,
    not_full: Condvar,
}

/// Why a message could not be handed to the writer.
enum NotHanded {
    Failed(RpcError),
    /// No room before its deadline: the child stopped reading.
    Stalled,
}

impl Outgoing {
    fn new() -> Self {
        Self {
            state: Mutex::new(OutgoingState {
                jobs: VecDeque::new(),
                closed: None,
            }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
        }
    }

    /// Hands `job` over, waiting for room until `deadline` unless the wait is cut short.
    fn push(&self, job: WriteJob, deadline: Instant) -> Result<(), NotHanded> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(err) = &state.closed {
                return Err(NotHanded::Failed(err.clone()));
            }
            if state.jobs.len() < OUTGOING_QUEUE_CAPACITY {
                state.jobs.push_back(job);
                self.not_empty.notify_one();
                return Ok(());
            }
            if writes_cut() {
                return Err(NotHanded::Failed(RpcError::Stopped));
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Err(NotHanded::Stalled);
            };
            state = self
                .not_full
                .wait_timeout(state, left.min(WRITE_POLL))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// The next message to write, or `None` once closed.
    fn pop(&self) -> Option<WriteJob> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if state.closed.is_some() {
                return None;
            }
            if let Some(job) = state.jobs.pop_front() {
                self.not_full.notify_one();
                return Some(job);
            }
            state = self
                .not_empty
                .wait(state)
                .unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Nothing more is written: every later message fails with `err`. Returns the ones that
    /// were still waiting.
    fn close(&self, err: RpcError) -> Vec<WriteJob> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed.is_none() {
            state.closed = Some(err);
        }
        self.not_empty.notify_all();
        self.not_full.notify_all();
        state.jobs.drain(..).collect()
    }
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
    outgoing: Outgoing,
    /// [`WRITE_TIMEOUT`], or what [`RpcClient::set_write_timeout`] made it, in milliseconds.
    write_timeout_ms: AtomicU64,
    child: Mutex<Option<Child>>,
    pending: Mutex<PendingState>,
    incoming: IncomingQueue,
    stderr: Arc<StderrCapture>,
    skipped: Mutex<SkippedLines>,
}

impl Shared {
    fn write_timeout(&self) -> Duration {
        Duration::from_millis(self.write_timeout_ms.load(Ordering::Relaxed))
    }

    /// Hands `message` to the writer; when it cannot be written, the waiter of `request` learns
    /// it. Returns how the write goes and by when it must be done. A child that has no room for
    /// it before then has stopped reading: the client is closed.
    fn hand_over(
        &self,
        message: &Value,
        request: Option<u64>,
    ) -> Result<(Arc<WriteDone>, Instant), RpcError> {
        let mut line = serde_json::to_vec(message).map_err(|err| RpcError::Io(err.to_string()))?;
        line.push(b'\n');
        let deadline = Instant::now() + self.write_timeout();
        let done = Arc::new(WriteDone::new());
        let job = WriteJob {
            line,
            done: Arc::clone(&done),
            request,
        };
        match self.outgoing.push(job, deadline) {
            Ok(()) => Ok((done, deadline)),
            Err(NotHanded::Failed(err)) => Err(err),
            Err(NotHanded::Stalled) => {
                self.stalled();
                Err(RpcError::Closed(self.closed_reason()))
            }
        }
    }

    /// Writes `message` and waits until it is written, it fails, its deadline passes (the client
    /// is then closed), or the wait is cut short ([`stop_cuts_writes`]).
    fn write_message(&self, message: &Value) -> Result<(), RpcError> {
        let (done, deadline) = self.hand_over(message, None)?;
        loop {
            let until = deadline.min(Instant::now() + WRITE_POLL);
            if let Some(result) = done.wait_until(until) {
                return result;
            }
            if writes_cut() {
                return Err(RpcError::Stopped);
            }
            if Instant::now() >= deadline {
                self.stalled();
                return done
                    .get()
                    .unwrap_or_else(|| Err(RpcError::Closed(self.closed_reason())));
            }
        }
    }

    /// A message was not written by its deadline: the child stopped reading. The client is
    /// closed; ending the child's process group makes the blocked write fail, which frees the
    /// writer.
    fn stalled(&self) {
        {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if pending.closed.is_none() {
                pending.closed = Some(format!(
                    "Child process did not read its input within {} ms",
                    self.write_timeout().as_millis()
                ));
            }
        }
        let reason = self.closed_reason();
        self.end_child();
        self.mark_closed(reason);
    }

    /// A message that was not written: its waiter learns why, and so does the waiter of the
    /// request it carried.
    fn fail_job(&self, job: WriteJob, err: RpcError) {
        job.done.finish(Err(err.clone()));
        if let Some(id) = job.request {
            let slot = self
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .waiters
                .remove(&id);
            if let Some(slot) = slot {
                slot.deliver(Err(err));
            }
        }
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
        let waiters: Vec<Arc<ResponseSlot>> = {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if pending.closed.is_none() {
                pending.closed = Some(reason.clone());
            }
            pending.waiters.drain().map(|(_, slot)| slot).collect()
        };
        let effective = self.closed_reason();
        // Nothing more is written. The writer closes stdin, so the child stops waiting for input,
        // as soon as it is not writing; a write in progress may be blocked on a child that stopped
        // reading: it is not waited for here, and it fails once the child is gone.
        let unwritten = self.outgoing.close(RpcError::Closed(effective.clone()));
        for job in unwritten {
            job.done.finish(Err(RpcError::Closed(effective.clone())));
        }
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
    /// How the request's own write goes, and by when it must be done.
    written: Arc<WriteDone>,
    write_deadline: Instant,
}

impl PendingResponse {
    /// Returns the response if it has already arrived, without blocking. A request still not
    /// written by its deadline closes the client and answers why.
    pub fn try_recv(&mut self) -> Option<Result<Value, RpcError>> {
        self.check_written();
        let res = self.slot.take_now();
        if res.is_some() {
            self.resolved = true;
        }
        res
    }

    /// Waits up to `timeout` for the response to arrive. A request still not written by its
    /// deadline closes the client and answers why.
    pub fn wait_timeout(&mut self, timeout: Duration) -> Option<Result<Value, RpcError>> {
        let until = Instant::now() + timeout;
        loop {
            let step = if self.written.get().is_some() {
                until
            } else {
                until.min(self.write_deadline)
            };
            let res = self
                .slot
                .wait_timeout(step.saturating_duration_since(Instant::now()));
            if res.is_some() {
                self.resolved = true;
                return res;
            }
            if self.check_written() {
                let res = self.slot.take_now();
                self.resolved |= res.is_some();
                return res;
            }
            if Instant::now() >= until {
                return None;
            }
        }
    }

    /// Whether the request missed its write deadline (the client is closed then).
    fn check_written(&self) -> bool {
        if self.written.get().is_some() || Instant::now() < self.write_deadline {
            return false;
        }
        self.shared.stalled();
        true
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
///
/// One thread of its own writes to the child's stdin: a write is handed to it (through a bounded
/// queue) and waited for until [`WRITE_TIMEOUT`] at most, so a child that stops reading closes the
/// client instead of holding a caller. A request's wait for its answer covers its write too.
pub struct RpcClient {
    shared: Arc<Shared>,
    reader_thread: Mutex<Option<JoinHandle<()>>>,
    stderr_thread: Mutex<Option<JoinHandle<()>>>,
    writer_thread: Mutex<Option<JoinHandle<()>>>,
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
            outgoing: Outgoing::new(),
            write_timeout_ms: AtomicU64::new(
                u64::try_from(WRITE_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
            ),
            child: Mutex::new(Some(child)),
            pending: Mutex::new(PendingState::default()),
            incoming: IncomingQueue::new(INCOMING_QUEUE_CAPACITY, INCOMING_QUEUE_BYTES),
            stderr: Arc::clone(&stderr_capture),
            skipped: Mutex::new(SkippedLines::default()),
        });

        let writer_shared = Arc::clone(&shared);
        let writer_handle = match thread::Builder::new()
            .name("relay-rpc-writer".to_owned())
            .spawn(move || write_loop(writer_shared, stdin))
        {
            Ok(handle) => handle,
            Err(err) => {
                shared.end_child();
                return Err(err);
            }
        };

        // A client that cannot start all its threads ends its child, which ends the others.
        let give_up = |err: std::io::Error| {
            shared.end_child();
            shared.mark_closed(format!("Could not start the RPC client: {err}"));
            err
        };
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
            })
            .map_err(&give_up)?;

        let reader_shared = Arc::clone(&shared);
        let reader_handle = thread::Builder::new()
            .name("relay-rpc-reader".to_owned())
            .spawn(move || read_loop(reader_shared, stdout))
            .map_err(&give_up)?;

        Ok(Self {
            shared,
            reader_thread: Mutex::new(Some(reader_handle)),
            stderr_thread: Mutex::new(Some(stderr_handle)),
            writer_thread: Mutex::new(Some(writer_handle)),
        })
    }

    /// Changes how long a message may take to be written ([`WRITE_TIMEOUT`] by default), for the
    /// messages handed over from now on.
    pub fn set_write_timeout(&self, timeout: Duration) {
        let ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        self.shared.write_timeout_ms.store(ms, Ordering::Relaxed);
    }

    /// Sends a JSON-RPC request and returns a handle that can be polled while concurrently
    /// reading server notifications and requests from [`RpcClient::next`]. It returns once the
    /// request is handed to the writer: a write that fails is the request's answer, and one not
    /// done by its deadline closes the client when the answer is waited for.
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

        let (written, write_deadline) = match self.shared.hand_over(&Value::Object(msg), Some(id)) {
            Ok(handed) => handed,
            Err(err) => {
                self.shared
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .waiters
                    .remove(&id);
                return Err(err);
            }
        };

        Ok(PendingResponse {
            shared: Arc::clone(&self.shared),
            id,
            slot,
            resolved: false,
            written,
            write_deadline,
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
        self.shared.incoming.next(timeout).0
    }

    /// As [`RpcClient::next`], with the size of the line the message came as (0 for
    /// [`Incoming::Timeout`] and [`Incoming::Closed`]).
    pub fn next_sized(&self, timeout: Duration) -> (Incoming, usize) {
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
        let handles: Vec<JoinHandle<()>> = [
            &self.reader_thread,
            &self.stderr_thread,
            &self.writer_thread,
        ]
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

/// Writes what is handed over, in order, until the client closes or a write fails; then stdin is
/// closed (dropped), so the child sees the end of its input.
fn write_loop(shared: Arc<Shared>, mut stdin: ChildStdin) {
    while let Some(job) = shared.outgoing.pop() {
        match stdin.write_all(&job.line).and_then(|()| stdin.flush()) {
            Ok(()) => job.done.finish(Ok(())),
            Err(err) => {
                // The pipe is broken (or the child is gone): nothing more can be written.
                let err = if shared.is_closed() {
                    RpcError::Closed(shared.closed_reason())
                } else {
                    RpcError::Io(err.to_string())
                };
                let unwritten = shared.outgoing.close(err.clone());
                shared.fail_job(job, err.clone());
                for job in unwritten {
                    shared.fail_job(job, err.clone());
                }
                return;
            }
        }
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
            if !shared.incoming.push(item, buf.len()) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn note(n: u64) -> QueuedIncoming {
        QueuedIncoming::Notification {
            method: "n".to_owned(),
            params: Value::from(n),
        }
    }

    #[test]
    fn the_incoming_queue_holds_its_bytes_to_a_budget() {
        let queue = Arc::new(IncomingQueue::new(100, 15));
        // Nothing waits: even a message over the budget is taken.
        assert!(queue.push(note(1), 30));
        assert_eq!(queue.next(Duration::ZERO).1, 30);
        assert!(queue.push(note(2), 10));

        // Past the budget the reader waits until a message is taken.
        let reader = {
            let queue = Arc::clone(&queue);
            thread::spawn(move || queue.push(note(3), 10))
        };
        thread::sleep(Duration::from_millis(50));
        assert!(!reader.is_finished(), "the reader did not wait");
        let (first, size) = queue.next(Duration::ZERO);
        assert_eq!(
            first,
            Incoming::Notification {
                method: "n".to_owned(),
                params: Value::from(2)
            }
        );
        assert_eq!(size, 10);
        assert!(reader.join().unwrap());
        assert_eq!(queue.next(WRITE_POLL).1, 10);

        // A reader waiting when the queue closes gives up.
        assert!(queue.push(note(4), 10));
        let reader = {
            let queue = Arc::clone(&queue);
            thread::spawn(move || queue.push(note(5), 10))
        };
        thread::sleep(Duration::from_millis(50));
        queue.close("gone".to_owned());
        assert!(!reader.join().unwrap());
    }
}
