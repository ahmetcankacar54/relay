//! HTTP/1 + Server-Sent Events transport for [`Engine`], gated behind the `http` Cargo feature.
//!
//! Exposes the same typed JSON door (`POST /api/v2/call`) and live operation stream
//! (`GET /api/v2/events`) that the desktop window uses, behind a pluggable [`Gate`] so later
//! stages can layer paired-device identity on top without changing the server core.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Body, Bytes, Frame, Incoming, SizeHint};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::api::{ApiCode, ApiError};
use crate::engine::{Engine, Replay, Subscription, SubscriptionEnded};
use crate::model::{Caller, Cursor, Envelope};

/// Marker header required on requests so cross-site browsers cannot issue them without a CORS
/// preflight this server refuses.
pub const MARKER_HEADER: &str = "x-relay-sessions";
/// Maximum accepted request body size for `POST /api/v2/call` (1 MiB).
pub const MAX_CALL_BODY: usize = 1024 * 1024;
/// Maximum time allowed for a `POST /api/v2/call` body to arrive.
pub const CALL_BODY_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum time allowed for a client to send its HTTP request head.
pub const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum number of concurrent HTTP connections served at once.
pub const MAX_CONNECTIONS: usize = 64;
/// Maximum number of live envelopes batched into a single SSE `data:` frame.
pub const MAX_BATCH: usize = 256;
/// Interval between SSE keep-alive comment pings (`: ping`).
pub const PING_INTERVAL: Duration = Duration::from_secs(15);

/// Maximum time a TCP write may stay stalled before a wedged client connection is closed.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Poll period for noticing `stop` in the accept loop.
const ACCEPT_POLL: Duration = Duration::from_millis(50);

const RESYNC_EVENT: &[u8] = b"event: resync\ndata: {}\n\n";
const PING_COMMENT: &[u8] = b": ping\n\n";

/// Selected fields of an incoming HTTP request head passed to [`Gate::caller`].
pub struct Head<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub host: Option<&'a str>,
    pub origin: Option<&'a str>,
    pub authorization: Option<&'a str>,
    pub cookie: Option<&'a str>,
    /// Whether the header `x-relay-sessions` is present.
    pub marker: bool,
}

/// Refusal returned by a [`Gate`] before any request body is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub message: &'static str,
}

/// Decides who a request is from. Called for every request, before anything else is read.
pub trait Gate: Send + Sync {
    fn caller(&self, head: &Head<'_>) -> Result<Caller, Refusal>;
}

/// Bearer-token gate for local development and tests **only**.
///
/// Do not use this gate to expose the engine beyond loopback: it grants full [`Caller::Desktop`]
/// access to any request carrying the configured token, the `x-relay-sessions` marker header, and
/// a loopback `Host` header matching the listening port (`127.0.0.1:<port>`, `localhost:<port>`,
/// or `[::1]:<port>`).
pub struct TokenGate {
    port: u16,
    token: String,
}

impl TokenGate {
    /// Creates a development/test-only gate for a server listening on loopback `port`.
    pub fn new(port: u16, token: impl Into<String>) -> Self {
        Self {
            port,
            token: token.into(),
        }
    }

    fn host_allowed(&self, host: Option<&str>) -> bool {
        let Some(host) = host else {
            return false;
        };
        let v4 = format!("127.0.0.1:{}", self.port);
        let local = format!("localhost:{}", self.port);
        let v6 = format!("[::1]:{}", self.port);
        host == v4 || host.eq_ignore_ascii_case(&local) || host == v6
    }
}

impl Gate for TokenGate {
    fn caller(&self, head: &Head<'_>) -> Result<Caller, Refusal> {
        if !self.host_allowed(head.host) {
            return Err(Refusal {
                status: 403,
                message: "This host is not served.",
            });
        }
        if !head.marker {
            return Err(Refusal {
                status: 403,
                message: "Missing required header.",
            });
        }
        let provided = head
            .authorization
            .and_then(|value| value.strip_prefix("Bearer "));
        match provided {
            Some(token)
                if !self.token.is_empty()
                    && constant_time_eq(self.token.as_bytes(), token.as_bytes()) =>
            {
                Ok(Caller::Desktop)
            }
            _ => Err(Refusal {
                status: 401,
                message: "Unauthorized.",
            }),
        }
    }
}

fn constant_time_eq(expected: &[u8], actual: &[u8]) -> bool {
    let mut diff = (expected.len() ^ actual.len()) as u64;
    for (i, &expected_byte) in expected.iter().enumerate() {
        let actual_byte = actual.get(i).copied().unwrap_or(0);
        diff |= u64::from(expected_byte ^ actual_byte);
    }
    std::hint::black_box(diff) == 0
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallRequest {
    method: String,
    #[serde(default = "empty_object")]
    params: Value,
}

fn empty_object() -> Value {
    json!({})
}

enum HttpBody {
    Full(Full<Bytes>),
    Stream(SseBody),
}

impl Body for HttpBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.get_mut() {
            HttpBody::Full(full) => Pin::new(full).poll_frame(cx),
            HttpBody::Stream(stream) => Pin::new(stream).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            HttpBody::Full(full) => full.is_end_stream(),
            HttpBody::Stream(stream) => stream.is_end_stream(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            HttpBody::Full(full) => full.size_hint(),
            HttpBody::Stream(stream) => stream.size_hint(),
        }
    }
}

struct SseBody {
    engine: Arc<Engine>,
    caller: Caller,
    sub: Subscription,
    pending_frames: VecDeque<Bytes>,
    skip_up_to: u64,
    ping_interval: Duration,
    ping: Pin<Box<tokio::time::Sleep>>,
    done: bool,
}

impl SseBody {
    fn new(
        engine: Arc<Engine>,
        caller: Caller,
        sub: Subscription,
        pending_frames: VecDeque<Bytes>,
        skip_up_to: u64,
        ping_interval: Duration,
    ) -> Self {
        Self {
            engine,
            caller,
            sub,
            pending_frames,
            skip_up_to,
            ping_interval,
            ping: Box::pin(tokio::time::sleep(ping_interval)),
            done: false,
        }
    }

    fn reset_ping(&mut self) {
        self.ping
            .as_mut()
            .reset(tokio::time::Instant::now() + self.ping_interval);
    }
}

impl Body for SseBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(None);
        }
        if this.sub.is_stopped_empty() {
            this.done = true;
            return Poll::Ready(None);
        }
        if let Some(frame) = this.pending_frames.pop_front() {
            this.reset_ping();
            return Poll::Ready(Some(Ok(Frame::data(frame))));
        }

        loop {
            match this.sub.poll_batch(cx, MAX_BATCH) {
                Poll::Ready(Ok(mut batch)) => {
                    if this.skip_up_to > 0 {
                        batch.retain(|env| env.seq > this.skip_up_to);
                        if batch.last().is_some_and(|env| env.seq > this.skip_up_to) {
                            this.skip_up_to = 0;
                        }
                    }
                    if batch.is_empty() {
                        continue;
                    }
                    let frame = format_data_batch(&batch);
                    this.reset_ping();
                    return Poll::Ready(Some(Ok(Frame::data(frame))));
                }
                Poll::Ready(Err(SubscriptionEnded::Lagged)) => {
                    this.sub = this.engine.subscribe(this.caller.clone());
                    this.skip_up_to = 0;
                    this.reset_ping();
                    return Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(RESYNC_EVENT)))));
                }
                Poll::Ready(Err(SubscriptionEnded::Closed)) => {
                    this.done = true;
                    return Poll::Ready(None);
                }
                Poll::Pending => break,
            }
        }

        if this.ping.as_mut().poll(cx).is_ready() {
            this.reset_ping();
            return Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(PING_COMMENT)))));
        }

        Poll::Pending
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }
}

/// Closes a TCP connection whose write side remains stalled past `write_timeout` (e.g. a client
/// that stopped reading and filled the kernel send buffer).
struct StallGuard {
    inner: tokio::net::TcpStream,
    write_timeout: Duration,
    stalled: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl StallGuard {
    fn new(inner: tokio::net::TcpStream, write_timeout: Duration) -> Self {
        Self {
            inner,
            write_timeout,
            stalled: None,
        }
    }

    fn check_stall(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let timeout = self.write_timeout;
        let sleep = self
            .stalled
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(timeout)));
        if sleep.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "client write stalled",
            )));
        }
        Poll::Pending
    }
}

impl AsyncRead for StallGuard {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for StallGuard {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_write(cx, buf) {
            Poll::Ready(res) => {
                this.stalled = None;
                Poll::Ready(res)
            }
            Poll::Pending => match this.check_stall(cx) {
                Poll::Ready(Err(err)) => Poll::Ready(Err(err)),
                _ => Poll::Pending,
            },
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_flush(cx) {
            Poll::Ready(res) => {
                this.stalled = None;
                Poll::Ready(res)
            }
            Poll::Pending => this.check_stall(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

fn format_data_batch(batch: &[Envelope]) -> Bytes {
    let json = serde_json::to_string(batch).unwrap_or_else(|_| "[]".to_owned());
    Bytes::from(format!("data: {json}\n\n"))
}

fn response_builder(status: u16, content_type: &'static str) -> hyper::http::response::Builder {
    Response::builder()
        .status(status)
        .header("content-type", content_type)
        .header("cache-control", "no-store")
        .header("x-content-type-options", "nosniff")
        .header("x-frame-options", "DENY")
        .header("referrer-policy", "no-referrer")
}

fn json_response(status: u16, body: &Value) -> Response<HttpBody> {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    response_builder(status, "application/json")
        .body(HttpBody::Full(Full::new(Bytes::from(bytes))))
        .unwrap_or_else(|_| fallback_error_response())
}

fn fallback_error_response() -> Response<HttpBody> {
    Response::builder()
        .status(500)
        .header("content-type", "application/json")
        .header("cache-control", "no-store")
        .header("x-content-type-options", "nosniff")
        .header("x-frame-options", "DENY")
        .header("referrer-policy", "no-referrer")
        .body(HttpBody::Full(Full::new(Bytes::from_static(
            br#"{"error":{"code":"internal","message":"Internal server error."}}"#,
        ))))
        .expect("static response must build")
}

fn status_for_code(code: ApiCode) -> u16 {
    match code {
        ApiCode::Invalid => 400,
        ApiCode::Forbidden => 403,
        ApiCode::NotFound => 404,
        ApiCode::Busy => 503,
        ApiCode::Internal => 500,
    }
}

fn code_for_status(status: u16) -> ApiCode {
    match status {
        400 => ApiCode::Invalid,
        401 | 403 => ApiCode::Forbidden,
        404 => ApiCode::NotFound,
        503 => ApiCode::Busy,
        _ => ApiCode::Internal,
    }
}

fn api_error_response(error: ApiError) -> Response<HttpBody> {
    let status = status_for_code(error.code);
    json_response(status, &json!({ "error": error }))
}

fn refusal_response(refusal: Refusal) -> Response<HttpBody> {
    let code = code_for_status(refusal.status);
    json_response(
        refusal.status,
        &json!({ "error": { "code": code, "message": refusal.message } }),
    )
}

fn not_found_response() -> Response<HttpBody> {
    api_error_response(ApiError::not_found("Not found."))
}

fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_events_cursor(query: Option<&str>) -> Result<Option<Cursor>, ApiError> {
    let Some(query) = query.filter(|q| !q.is_empty()) else {
        return Ok(None);
    };
    let mut epoch: Option<String> = None;
    let mut seq: Option<u64> = None;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match key {
            "epoch" => {
                let decoded = percent_decode(value)
                    .ok_or_else(|| ApiError::invalid("Invalid epoch query parameter."))?;
                epoch = Some(decoded);
            }
            "seq" => {
                let decoded = percent_decode(value)
                    .ok_or_else(|| ApiError::invalid("Invalid seq query parameter."))?;
                let parsed = decoded
                    .parse::<u64>()
                    .map_err(|_| ApiError::invalid("Invalid seq query parameter."))?;
                seq = Some(parsed);
            }
            _ => {}
        }
    }
    match (epoch, seq) {
        (None, None) => Ok(None),
        (Some(epoch), Some(seq)) if !epoch.is_empty() => Ok(Some(Cursor { epoch, seq })),
        _ => Err(ApiError::invalid(
            "Both non-empty epoch and numeric seq are required when resuming events.",
        )),
    }
}

async fn handle_call(engine: Arc<Engine>, caller: Caller, body: Incoming) -> Response<HttpBody> {
    let read = tokio::time::timeout(
        CALL_BODY_TIMEOUT,
        Limited::new(body, MAX_CALL_BODY).collect(),
    )
    .await;
    let Ok(Ok(collected)) = read else {
        return json_response(
            413,
            &json!({
                "error": {
                    "code": ApiCode::Invalid,
                    "message": "The request is too large or too slow.",
                }
            }),
        );
    };
    let bytes = collected.to_bytes();
    let req: CallRequest = match serde_json::from_slice(&bytes) {
        Ok(req) => req,
        Err(err) => {
            return api_error_response(ApiError::invalid(format!("Invalid request body: {err}.")));
        }
    };

    let result =
        tokio::task::spawn_blocking(move || engine.call(&caller, &req.method, req.params)).await;
    match result {
        Ok(Ok(value)) => json_response(200, &json!({ "result": value })),
        Ok(Err(err)) => api_error_response(err),
        Err(_) => api_error_response(ApiError::internal("Internal server error.")),
    }
}

fn handle_events(
    engine: Arc<Engine>,
    caller: Caller,
    query: Option<&str>,
    ping_interval: Duration,
) -> Response<HttpBody> {
    let cursor = match parse_events_cursor(query) {
        Ok(cursor) => cursor,
        Err(err) => return api_error_response(err),
    };
    // Subscribe before returning the response head so any snapshot fetched once the head
    // arrives cannot miss a live operation.
    let sub = engine.subscribe(caller.clone());
    let mut pending_frames = VecDeque::new();
    let mut skip_up_to = 0u64;
    if let Some(cursor) = cursor {
        match engine.since(&caller, &cursor) {
            Replay::Events(events) => {
                skip_up_to = events.last().map_or(cursor.seq, |env| env.seq);
                for chunk in events.chunks(MAX_BATCH) {
                    pending_frames.push_back(format_data_batch(chunk));
                }
            }
            Replay::Resync => {
                pending_frames.push_back(Bytes::from_static(RESYNC_EVENT));
            }
        }
    }
    let body = SseBody::new(
        engine,
        caller,
        sub,
        pending_frames,
        skip_up_to,
        ping_interval,
    );
    response_builder(200, "text/event-stream")
        .body(HttpBody::Stream(body))
        .unwrap_or_else(|_| fallback_error_response())
}

async fn handle_request(
    engine: Arc<Engine>,
    gate: Arc<dyn Gate>,
    request: Request<Incoming>,
    ping_interval: Duration,
) -> Result<Response<HttpBody>, Infallible> {
    let (parts, body) = request.into_parts();
    let header = |name: &str| parts.headers.get(name).and_then(|v| v.to_str().ok());
    let head = Head {
        method: parts.method.as_str(),
        path: parts.uri.path(),
        host: header("host"),
        origin: header("origin"),
        authorization: header("authorization"),
        cookie: header("cookie"),
        marker: parts.headers.contains_key(MARKER_HEADER),
    };
    let caller = match gate.caller(&head) {
        Ok(caller) => caller,
        Err(refusal) => return Ok(refusal_response(refusal)),
    };

    let response = match (parts.method.as_str(), parts.uri.path()) {
        ("POST", "/api/v2/call") => handle_call(engine, caller, body).await,
        ("GET", "/api/v2/events") => {
            handle_events(engine, caller, parts.uri.query(), ping_interval)
        }
        _ => not_found_response(),
    };
    Ok(response)
}

/// Serves the sessions engine over HTTP/1 on `listener` until `stop` is set.
pub fn serve(
    engine: Arc<Engine>,
    gate: Arc<dyn Gate>,
    listener: std::net::TcpListener,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    serve_with_ping(engine, gate, listener, stop, PING_INTERVAL)
}

fn serve_with_ping(
    engine: Arc<Engine>,
    gate: Arc<dyn Gate>,
    listener: std::net::TcpListener,
    stop: Arc<AtomicBool>,
    ping_interval: Duration,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("relay-http")
        .build()?;
    let result = runtime.block_on(async move {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let connections = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
        let shutdown = Arc::new(tokio::sync::Notify::new());

        while !stop.load(Ordering::SeqCst) {
            let accepted = tokio::time::timeout(ACCEPT_POLL, listener.accept()).await;
            let stream = match accepted {
                Ok(Ok((stream, _))) => stream,
                Ok(Err(_)) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
                Err(_) => continue,
            };
            let Ok(permit) = connections.clone().try_acquire_owned() else {
                drop(stream);
                continue;
            };
            let _ = stream.set_nodelay(true);

            let engine = Arc::clone(&engine);
            let gate = Arc::clone(&gate);
            let stop = Arc::clone(&stop);
            let shutdown = Arc::clone(&shutdown);
            tokio::spawn(async move {
                let io = TokioIo::new(StallGuard::new(stream, WRITE_TIMEOUT));
                let service = service_fn(move |request| {
                    handle_request(
                        Arc::clone(&engine),
                        Arc::clone(&gate),
                        request,
                        ping_interval,
                    )
                });
                let conn = http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(READ_TIMEOUT)
                    .serve_connection(io, service);
                let notified = shutdown.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !stop.load(Ordering::SeqCst) {
                    tokio::select! {
                        _ = conn => {}
                        _ = notified => {}
                    }
                }
                drop(permit);
            });
        }

        drop(listener);
        shutdown.notify_waiters();
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            connections.acquire_many(MAX_CONNECTIONS as u32),
        )
        .await;
        Ok(())
    });
    drop(runtime);
    result
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};

    use relay_core::process_lock::LockBy;

    use super::*;
    use crate::store::Store;

    #[test]
    fn token_gate_checks_loopback_hosts_marker_and_bearer_token() {
        let gate = TokenGate::new(8321, "secret-token");
        let base = Head {
            method: "POST",
            path: "/api/v2/call",
            host: Some("127.0.0.1:8321"),
            origin: None,
            authorization: Some("Bearer secret-token"),
            cookie: None,
            marker: true,
        };
        assert_eq!(gate.caller(&base), Ok(Caller::Desktop));
        assert_eq!(
            gate.caller(&Head {
                host: Some("localhost:8321"),
                ..base
            }),
            Ok(Caller::Desktop)
        );
        assert_eq!(
            gate.caller(&Head {
                host: Some("[::1]:8321"),
                ..base
            }),
            Ok(Caller::Desktop)
        );
        assert_eq!(
            gate.caller(&Head {
                host: Some("evil.example:8321"),
                ..base
            })
            .unwrap_err()
            .status,
            403
        );
        assert_eq!(
            gate.caller(&Head {
                host: Some("127.0.0.1:9999"),
                ..base
            })
            .unwrap_err()
            .status,
            403
        );
        assert_eq!(
            gate.caller(&Head { host: None, ..base })
                .unwrap_err()
                .status,
            403
        );
        assert_eq!(
            gate.caller(&Head {
                marker: false,
                ..base
            })
            .unwrap_err()
            .status,
            403
        );
        assert_eq!(
            gate.caller(&Head {
                authorization: None,
                ..base
            })
            .unwrap_err()
            .status,
            401
        );
        assert_eq!(
            gate.caller(&Head {
                authorization: Some("Bearer wrong"),
                ..base
            })
            .unwrap_err()
            .status,
            401
        );
    }

    #[test]
    fn sse_emits_keepalive_ping_comment() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
        let engine = Engine::new(store, crate::providers::fake(Duration::from_millis(5))).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let gate: Arc<dyn Gate> = Arc::new(TokenGate::new(port, "tok"));
        let stop = Arc::new(AtomicBool::new(false));

        let srv_engine = Arc::clone(&engine);
        let srv_gate = Arc::clone(&gate);
        let srv_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            serve_with_ping(
                srv_engine,
                srv_gate,
                listener,
                srv_stop,
                Duration::from_millis(60),
            )
            .unwrap();
        });

        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        write!(
            stream,
            "GET /api/v2/events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer tok\r\nx-relay-sessions: 1\r\n\r\n"
        )
        .unwrap();
        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).unwrap();
        assert!(status_line.starts_with("HTTP/1.1 200"), "{status_line}");
        // Read headers through blank line.
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
        }
        // Chunked SSE body should deliver `: ping` quickly.
        let mut saw_ping = false;
        for _ in 0..8 {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            if line.trim() == ": ping" {
                saw_ping = true;
                break;
            }
        }
        assert!(saw_ping, "expected `: ping` keep-alive comment on idle SSE");

        drop(reader);
        stop.store(true, Ordering::SeqCst);
        handle.join().unwrap();
        engine.shutdown();
    }
}
