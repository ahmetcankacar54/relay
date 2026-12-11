//! HTTP/1 + Server-Sent Events transport for [`Engine`], gated behind the `http` Cargo feature.
//!
//! Exposes the same typed JSON door (`POST /api/v2/call`) and live operation stream
//! (`GET /api/v2/events`) that the desktop window uses, behind a pluggable [`Gate`] so later
//! stages can layer paired-device identity on top without changing the server core. The phone
//! page's own files are answered from [`Assets`], an exact list made when the page is built.
//!
//! Event streams, calls and the bytes of images being uploaded each have a budget of their own,
//! so a phone that opens many streams or sends many images cannot take the room pairing and calls
//! need.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
use tokio::sync::{Notify, Semaphore, oneshot};

use crate::api::{ApiCode, ApiError, PairAnswer};
use crate::assets::{Assets, page_path};
use crate::engine::{Devices, Engine, Subscription, SubscriptionEnded};
use crate::model::{Caller, Cursor, Envelope};

/// Marker header required on requests so cross-site browsers cannot issue them without a CORS
/// preflight this server refuses.
pub const MARKER_HEADER: &str = "x-relay-sessions";
/// Header `tailscale serve` adds to a request that came in from the internet through Funnel; the
/// device gate refuses any request that carries it, whatever its value.
pub const FUNNEL_HEADER: &str = "tailscale-funnel-request";
/// Headers a proxy sets on what it forwards (`tailscale serve` sets both, over any value the
/// client sent): a request that carries either did not come to the loopback port directly.
pub const FORWARDED_HEADERS: [&str; 2] = ["x-forwarded-for", "x-forwarded-host"];
/// Maximum accepted request body size for `POST /api/v2/call` (1 MiB).
pub const MAX_CALL_BODY: usize = 1024 * 1024;
/// Maximum time allowed for a `POST /api/v2/call` body to arrive.
pub const CALL_BODY_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum accepted request body size for `POST /api/v2/pair` (a code and a name).
pub const MAX_PAIR_BODY: usize = 4 * 1024;
/// The route a device pairs through.
pub const PAIR_PATH: &str = "/api/v2/pair";
/// Header of `POST /api/v2/attachments` naming the thread the image is for.
pub const THREAD_HEADER: &str = "x-relay-thread";
/// Header of `POST /api/v2/attachments` carrying the image's name, percent-encoded UTF-8.
pub const NAME_HEADER: &str = "x-relay-name";
/// The longest thread header accepted, in bytes as sent.
const MAX_THREAD_HEADER: usize = 128;
/// The longest name header accepted, in bytes as sent (a name is cut to 120 characters later;
/// percent-encoded, one character takes up to 12 bytes).
const MAX_NAME_HEADER: usize = 4096;
/// The most uploads one caller runs at the same time.
pub const MAX_UPLOADS_PER_CALLER: usize = 2;
/// The most bytes of images all uploads together may hold at once (four of the largest image the
/// engine takes): an upload reserves its declared length, or its agent's limit when it declares
/// none, before its body is read, and keeps it until the image is stored or refused.
pub const MAX_UPLOAD_BYTES: u64 = 4 * crate::images::MAX_IMAGE_BYTES;
/// Maximum time allowed for an image's body to arrive.
pub const UPLOAD_BODY_TIMEOUT: Duration = Duration::from_secs(60);
/// Maximum time allowed for a client to send its HTTP request head.
pub const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum number of concurrent HTTP connections served at once.
pub const MAX_CONNECTIONS: usize = 64;
/// The most event streams open at once, of [`MAX_CONNECTIONS`]: the rest is kept for pairing,
/// calls and the page's files. A stream beyond it is refused with 503.
pub const MAX_STREAMS: usize = 48;
/// The most event streams one device keeps open; when it opens one more, its oldest is closed.
pub const MAX_STREAMS_PER_DEVICE: usize = 4;
/// The most calls carried out at once; a call beyond it waits for one to end.
pub const MAX_CALLS: usize = 16;
/// How long a call waits for its turn before it is answered 503.
pub const CALL_WAIT: Duration = Duration::from_secs(10);
/// Maximum number of live envelopes batched into a single SSE `data:` frame.
pub const MAX_BATCH: usize = 256;
/// Interval between SSE keep-alive comment pings (`: ping`).
pub const PING_INTERVAL: Duration = Duration::from_secs(15);
/// The content security policy of the phone page's files: everything from the server itself
/// only (images also as `data:`), connections to itself only, never framed, no `<base>`, no
/// form submissions, no plugins.
pub const PAGE_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
font-src 'self'; img-src 'self' data:; connect-src 'self'; manifest-src 'self'; \
frame-ancestors 'none'; base-uri 'none'; form-action 'none'; object-src 'none'";
/// The content security policy of every other answer (JSON and the event stream): nothing loads
/// and nothing frames it.
pub const API_POLICY: &str = "default-src 'none'; frame-ancestors 'none'";
/// `cache-control` of a page file whose name carries a content hash.
pub const IMMUTABLE_CACHE: &str = "public, max-age=31536000, immutable";

/// Maximum time a TCP write may stay stalled before a wedged client connection is closed.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Wait after a failed accept (out of file descriptors, most likely) so the loop does not spin.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);
/// How long a stopped server waits for its connections to end, and then for blocking work still
/// running.
const STOP_GRACE: Duration = Duration::from_secs(2);

const STREAMS_FULL_TEXT: &str =
    "Too many live views of Relay are open. Close one on another device or tab and try again.";
const CALLS_FULL_TEXT: &str = "Relay is busy with other requests. Try again in a moment.";
const UPLOAD_BYTES_FULL_TEXT: &str =
    "Too many images are being added right now. Try again when one is added.";

const RESYNC_EVENT: &[u8] = b"event: resync\ndata: {}\n\n";
const PING_COMMENT: &[u8] = b": ping\n\n";

/// Ends a running [`serve`]: [`Stopper::stop`] sets its flag and wakes the server at once; the
/// server does not look at the flag on a timer.
#[derive(Clone, Default)]
pub struct Stopper {
    inner: Arc<StopperInner>,
}

#[derive(Default)]
struct StopperInner {
    stopped: AtomicBool,
    wake: Notify,
}

impl Stopper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stops the server: it stops accepting at once and ends every connection within two seconds.
    pub fn stop(&self) {
        self.inner.stopped.store(true, Ordering::SeqCst);
        self.inner.wake.notify_waiters();
    }

    pub fn is_stopped(&self) -> bool {
        self.inner.stopped.load(Ordering::SeqCst)
    }

    /// Ready once [`Stopper::stop`] was called, also when that was before this was first polled.
    async fn stopped(&self) {
        loop {
            let woken = self.inner.wake.notified();
            tokio::pin!(woken);
            // Registered before the flag is read, so a stop between the two is not missed.
            woken.as_mut().enable();
            if self.is_stopped() {
                return;
            }
            woken.await;
        }
    }
}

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
    /// Whether the header `Tailscale-Funnel-Request` is present ([`FUNNEL_HEADER`]): the request
    /// came from the internet.
    pub funnel: bool,
    /// Whether `X-Forwarded-For` or `X-Forwarded-Host` is present ([`FORWARDED_HEADERS`]): the
    /// request came through a proxy.
    pub forwarded: bool,
}

/// Refusal returned by a [`Gate`] before any request body is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub message: &'static str,
}

/// What a [`Gate`] lets a request do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Admission {
    /// Any route of the API, as this caller.
    Caller(Caller),
    /// One of the page's public files (`GET /`, `GET /pair`, `GET /assets/<name>`), served without
    /// a caller.
    PageFile,
    /// `POST /api/v2/pair`: its body is read and handed to [`Gate::pair`].
    Pair,
}

/// A device [`Gate::pair`] paired: the answer's body and the whole `Set-Cookie` value, the only
/// answer that ever carries one.
pub struct Paired {
    pub answer: PairAnswer,
    pub set_cookie: String,
}

/// Decides who a request is from. Called for every request, before anything else is read.
pub trait Gate: Send + Sync {
    fn caller(&self, head: &Head<'_>) -> Result<Caller, Refusal>;

    /// What the request may do. Every route needs a caller unless the gate says otherwise.
    fn admit(&self, head: &Head<'_>) -> Result<Admission, Refusal> {
        self.caller(head).map(Admission::Caller)
    }

    /// Pairs a device with a one-time code, for a request [`Gate::admit`] answered with
    /// [`Admission::Pair`]. Runs off the async threads: it may wait for a lock.
    fn pair(&self, _head: &Head<'_>, _code: &str, _name: &str) -> Result<Paired, Refusal> {
        Err(Refusal {
            status: 404,
            message: "Not found.",
        })
    }
}

/// Bearer-token gate for local development and tests **only**.
///
/// Do not use this gate to expose the engine beyond loopback: it grants full [`Caller::Desktop`]
/// access to any request carrying the configured token, the `x-relay-sessions` marker header, and
/// a loopback `Host` header matching the listening port (`127.0.0.1:<port>`, `localhost:<port>`,
/// or `[::1]:<port>`). Never put it behind `tailscale serve` or any other proxy: a paired phone
/// passes [`crate::devices::DeviceGate`] only.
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

pub(crate) fn constant_time_eq(expected: &[u8], actual: &[u8]) -> bool {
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
    Stream(Box<SseBody>),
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
            HttpBody::Stream(stream) => Pin::new(stream.as_mut()).poll_frame(cx),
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
    /// The replay after the client's cursor, in batches, each checked again as it goes out.
    replay: VecDeque<Vec<(Envelope, Devices)>>,
    /// The `seq` of the last replayed envelope sent, the next one's `prev`.
    replay_prev: u64,
    skip_up_to: u64,
    ping_interval: Duration,
    ping: Pin<Box<tokio::time::Sleep>>,
    /// This stream's place in the budget of streams, given back when the stream ends.
    _ticket: StreamTicket,
    /// A device's stream: ready when the device opened one stream too many and this, its oldest,
    /// is closed.
    closed: Option<oneshot::Receiver<()>>,
    done: bool,
}

impl SseBody {
    fn reset_ping(&mut self) {
        self.ping
            .as_mut()
            .reset(tokio::time::Instant::now() + self.ping_interval);
    }

    /// Whether the caller lost its right to act (a removed device): then the stream ends, and
    /// every other stream of that device with it.
    fn revoked(&mut self) -> bool {
        if self.engine.device_allowed(&self.caller) {
            return false;
        }
        if let Caller::Device { id } = &self.caller {
            self.engine.drop_device(id);
        }
        self.done = true;
        true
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
        // Closed to make room for a newer stream of the same device: nothing more goes out.
        if let Some(closed) = this.closed.as_mut()
            && Pin::new(closed).poll(cx).is_ready()
        {
            this.done = true;
            return Poll::Ready(None);
        }
        if this.sub.is_stopped_empty() {
            this.done = true;
            return Poll::Ready(None);
        }
        if !this.pending_frames.is_empty() {
            // The replay goes out only while the caller keeps its right.
            if this.revoked() {
                return Poll::Ready(None);
            }
            if let Some(frame) = this.pending_frames.pop_front() {
                this.reset_ping();
                return Poll::Ready(Some(Ok(Frame::data(frame))));
            }
        }
        // The replay goes out only while the caller keeps its right, and of it only what the
        // caller may get at this moment.
        while let Some(chunk) = this.replay.pop_front() {
            if this.revoked() {
                return Poll::Ready(None);
            }
            let mut batch = match this.caller {
                Caller::Desktop => chunk.into_iter().map(|(env, _)| env).collect(),
                Caller::Device { .. } => this.engine.deliverable(&this.caller, chunk),
            };
            if batch.is_empty() {
                continue;
            }
            for env in &mut batch {
                env.prev = this.replay_prev;
                this.replay_prev = env.seq;
            }
            this.reset_ping();
            return Poll::Ready(Some(Ok(Frame::data(format_data_batch(&batch)))));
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
                    // Each batch goes out only while the caller keeps its right.
                    if this.revoked() {
                        return Poll::Ready(None);
                    }
                    let frame = format_data_batch(&batch);
                    this.reset_ping();
                    return Poll::Ready(Some(Ok(Frame::data(frame))));
                }
                Poll::Ready(Err(SubscriptionEnded::Lagged)) => {
                    if this.revoked() {
                        return Poll::Ready(None);
                    }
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
            if this.revoked() {
                return Poll::Ready(None);
            }
            this.reset_ping();
            return Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(PING_COMMENT)))));
        }

        Poll::Pending
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }
}

/// The event streams open now, within [`MAX_STREAMS`] in all and [`MAX_STREAMS_PER_DEVICE`] per
/// device.
#[derive(Default)]
struct Streams {
    state: Mutex<OpenStreams>,
}

#[derive(Default)]
struct OpenStreams {
    next: u64,
    count: usize,
    /// Each device's streams, oldest first, with the sender whose drop closes that stream.
    devices: HashMap<String, VecDeque<(u64, oneshot::Sender<()>)>>,
}

/// One open stream's place in [`Streams`]; given back when the stream ends.
struct StreamTicket {
    streams: Arc<Streams>,
    device: Option<String>,
    id: u64,
}

impl Streams {
    /// A place for one more stream of `caller`, and for a device the signal that closes it; `None`
    /// when [`MAX_STREAMS`] are open. A device that already has [`MAX_STREAMS_PER_DEVICE`]
    /// streams gets its place by closing its oldest, also when the budget is otherwise full.
    fn open(
        self: &Arc<Self>,
        caller: &Caller,
    ) -> Option<(StreamTicket, Option<oneshot::Receiver<()>>)> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let open = &mut *guard;
        open.next += 1;
        let id = open.next;
        let ticket = |device| StreamTicket {
            streams: Arc::clone(self),
            device,
            id,
        };
        match caller {
            Caller::Desktop => {
                if open.count >= MAX_STREAMS {
                    return None;
                }
                open.count += 1;
                Some((ticket(None), None))
            }
            Caller::Device { id: device } => {
                let full = open
                    .devices
                    .get(device)
                    .is_some_and(|streams| streams.len() >= MAX_STREAMS_PER_DEVICE);
                if !full && open.count >= MAX_STREAMS {
                    return None;
                }
                let streams = open.devices.entry(device.clone()).or_default();
                if full {
                    // Dropping its sender wakes the oldest stream, which then ends.
                    streams.pop_front();
                    open.count -= 1;
                }
                let (close, closed) = oneshot::channel();
                streams.push_back((id, close));
                open.count += 1;
                Some((ticket(Some(device.clone())), Some(closed)))
            }
        }
    }
}

impl Drop for StreamTicket {
    fn drop(&mut self) {
        let mut guard = self.streams.state.lock().unwrap_or_else(|e| e.into_inner());
        let open = &mut *guard;
        let Some(device) = &self.device else {
            open.count = open.count.saturating_sub(1);
            return;
        };
        // A stream closed for a newer one already gave its place back.
        let Some(streams) = open.devices.get_mut(device) else {
            return;
        };
        if let Some(at) = streams.iter().position(|(id, _)| *id == self.id) {
            streams.remove(at);
            open.count = open.count.saturating_sub(1);
        }
        if streams.is_empty() {
            open.devices.remove(device);
        }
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

/// The headers every answer carries: never sniffed, never framed, no referrer.
fn guarded(builder: hyper::http::response::Builder) -> hyper::http::response::Builder {
    builder
        .header("x-content-type-options", "nosniff")
        .header("x-frame-options", "DENY")
        .header("referrer-policy", "no-referrer")
}

/// An API answer (JSON or the event stream): never stored, and [`API_POLICY`].
fn response_builder(status: u16, content_type: &'static str) -> hyper::http::response::Builder {
    guarded(
        Response::builder()
            .status(status)
            .header("content-type", content_type)
            .header("cache-control", "no-store"),
    )
    .header("content-security-policy", API_POLICY)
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
        .header("content-security-policy", API_POLICY)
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

/// A `GET` of one of the phone page's files: the entry at `/` and `/pair`, a listed file at
/// `/assets/<name>`, from `assets` only; any other path, and any file `assets` does not have, is
/// 404. The entry is never stored; a file whose name carries a content hash is kept long.
fn page_response(assets: &dyn Assets, method: &hyper::Method, path: &str) -> Response<HttpBody> {
    if method != hyper::Method::GET {
        return not_found_response();
    }
    let Some(path) = page_path(path) else {
        return not_found_response();
    };
    let Some((bytes, content_type)) = assets.get(path) else {
        return not_found_response();
    };
    let cache = if path != "/" && assets.immutable(path) {
        IMMUTABLE_CACHE
    } else {
        "no-store"
    };
    guarded(
        Response::builder()
            .status(200)
            .header("content-type", content_type)
            .header("cache-control", cache),
    )
    .header("content-security-policy", PAGE_POLICY)
    .body(HttpBody::Full(Full::new(bytes)))
    .unwrap_or_else(|_| fallback_error_response())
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

async fn handle_call(
    engine: Arc<Engine>,
    caller: Caller,
    body: Incoming,
    calls: Arc<Semaphore>,
) -> Response<HttpBody> {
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
    // An image is the body of its own route, so `/call` keeps its small limit for every method.
    if req.method == "attachment.add" {
        return api_error_response(ApiError::invalid("Images are sent to /api/v2/attachments."));
    }

    // The call's turn is taken once its body is here, so a slow sender holds no turn.
    let Ok(Ok(turn)) = tokio::time::timeout(CALL_WAIT, calls.acquire_owned()).await else {
        return api_error_response(ApiError::busy(CALLS_FULL_TEXT));
    };
    let result = tokio::task::spawn_blocking(move || {
        // Held until the work is done, also when the client went away meanwhile.
        let _turn = turn;
        engine.call(&caller, &req.method, req.params)
    })
    .await;
    match result {
        Ok(Ok(value)) => json_response(200, &json!({ "result": value })),
        Ok(Err(err)) => api_error_response(err),
        Err(_) => api_error_response(ApiError::internal("Internal server error.")),
    }
}

/// What the server holds for all its connections: the page's files and the budgets of streams,
/// calls and uploads.
struct Shared {
    engine: Arc<Engine>,
    gate: Arc<dyn Gate>,
    assets: Arc<dyn Assets>,
    ping_interval: Duration,
    streams: Arc<Streams>,
    calls: Arc<Semaphore>,
    uploads: Arc<UploadSlots>,
    upload_bytes: Arc<Semaphore>,
}

/// Uploads running now, per caller.
#[derive(Default)]
struct UploadSlots {
    running: Mutex<HashMap<String, usize>>,
}

/// One running upload; frees its slot when dropped.
struct UploadSlot {
    slots: Arc<UploadSlots>,
    key: String,
}

impl UploadSlots {
    fn take(self: &Arc<Self>, caller: &Caller) -> Option<UploadSlot> {
        let key = match caller {
            Caller::Desktop => "desktop".to_owned(),
            Caller::Device { id } => format!("device:{id}"),
        };
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let count = running.entry(key.clone()).or_insert(0);
        if *count >= MAX_UPLOADS_PER_CALLER {
            return None;
        }
        *count += 1;
        Some(UploadSlot {
            slots: Arc::clone(self),
            key,
        })
    }
}

impl Drop for UploadSlot {
    fn drop(&mut self) {
        let mut running = self.slots.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = running.get_mut(&self.key) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                running.remove(&self.key);
            }
        }
    }
}

/// A required upload header, at most `max` bytes as sent, percent-decoded as UTF-8.
fn upload_header(
    headers: &hyper::HeaderMap,
    name: &str,
    max: usize,
    what: &str,
) -> Result<String, ApiError> {
    let invalid = || ApiError::invalid(format!("The header {name} must carry {what}."));
    let raw = headers.get(name).ok_or_else(invalid)?;
    if raw.len() > max {
        return Err(invalid());
    }
    let text = raw.to_str().map_err(|_| invalid())?;
    percent_decode(text).ok_or_else(invalid)
}

fn too_large_response(message: String) -> Response<HttpBody> {
    json_response(
        413,
        &json!({ "error": { "code": ApiCode::Invalid, "message": message } }),
    )
}

/// `POST /api/v2/attachments`: the image is the body; the thread and the name come in headers,
/// read before the body. The largest body the thread's agent takes is known before the body is
/// read: a `content-length` over it is refused at once, and a body longer than it (whatever the
/// header said) is cut off there.
///
/// Before its body is read an upload reserves its bytes in the budget of all uploads
/// ([`MAX_UPLOAD_BYTES`]): its `content-length`, or its agent's limit when it declares none. Its
/// slot and its bytes are held until the image is stored or refused, also when the client went
/// away while that work ran.
async fn handle_upload(
    shared: &Shared,
    caller: Caller,
    headers: hyper::HeaderMap,
    body: Incoming,
) -> Response<HttpBody> {
    let engine = Arc::clone(&shared.engine);
    let thread_id = match upload_header(&headers, THREAD_HEADER, MAX_THREAD_HEADER, "a thread id") {
        Ok(id) if !id.is_empty() => id,
        Ok(_) => {
            return api_error_response(ApiError::invalid(format!(
                "The header {THREAD_HEADER} must carry a thread id."
            )));
        }
        Err(err) => return api_error_response(err),
    };
    let name = match upload_header(&headers, NAME_HEADER, MAX_NAME_HEADER, "the image's name") {
        Ok(name) => name,
        Err(err) => return api_error_response(err),
    };
    let Some(slot) = shared.uploads.take(&caller) else {
        return api_error_response(ApiError::busy(
            "Two images are being added already. Try again when one is added.",
        ));
    };

    let limit = {
        let engine = Arc::clone(&engine);
        let caller = caller.clone();
        let thread_id = thread_id.clone();
        tokio::task::spawn_blocking(move || {
            (engine.attachment_limit_for(&caller, &thread_id), slot)
        })
        .await
    };
    let (limit, slot) = match limit {
        Ok((Ok(limit), slot)) => (limit, slot),
        Ok((Err(err), _)) => return api_error_response(crate::api::engine_error(err)),
        Err(_) => return api_error_response(ApiError::internal("Internal server error.")),
    };
    let size_text = |len: u64| {
        let engine = Arc::clone(&engine);
        let thread_id = thread_id.clone();
        async move {
            tokio::task::spawn_blocking(move || engine.attachment_size_text(&thread_id, len, limit))
                .await
                .unwrap_or_else(|_| crate::images::ImageRefusal::Size.text())
        }
    };
    let declared = headers
        .get(hyper::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if let Some(declared) = declared
        && declared > limit
    {
        return too_large_response(size_text(declared).await);
    }

    // A body with a `content-length` is exactly that long; one without may be as long as the
    // limit. That much is reserved, and the body is cut off beyond it.
    let reserve = declared.map_or(limit, |declared| declared.min(limit));
    let reserve = reserve.min(MAX_UPLOAD_BYTES);
    let Some(bytes_held) = u32::try_from(reserve).ok().and_then(|n| {
        Arc::clone(&shared.upload_bytes)
            .try_acquire_many_owned(n)
            .ok()
    }) else {
        return api_error_response(ApiError::busy(UPLOAD_BYTES_FULL_TEXT));
    };
    let max = usize::try_from(reserve).unwrap_or(usize::MAX);
    let read = tokio::time::timeout(UPLOAD_BODY_TIMEOUT, Limited::new(body, max).collect()).await;
    let bytes = match read {
        Ok(Ok(collected)) => collected.to_bytes(),
        Ok(Err(err)) if err.is::<http_body_util::LengthLimitError>() => {
            return too_large_response(size_text(limit.saturating_add(1)).await);
        }
        _ => {
            return api_error_response(ApiError::invalid("The image did not arrive whole."));
        }
    };

    let result = tokio::task::spawn_blocking(move || {
        // Held until the image is stored or refused, also when the client went away meanwhile.
        let _held = (slot, bytes_held);
        engine.add_attachment_for(&caller, &thread_id, &name, &bytes)
    })
    .await;
    match result {
        Ok(Ok(attachment)) => json_response(
            200,
            &json!({ "result": crate::api::AttachmentAnswer { attachment } }),
        ),
        Ok(Err(err)) => api_error_response(crate::api::engine_error(err)),
        Err(_) => api_error_response(ApiError::internal("Internal server error.")),
    }
}

/// `GET /api/v2/events`: within [`MAX_STREAMS`] streams in all (a stream beyond is 503) and
/// [`MAX_STREAMS_PER_DEVICE`] per device (the device's oldest is closed for a new one).
fn handle_events(shared: &Shared, caller: Caller, query: Option<&str>) -> Response<HttpBody> {
    let engine = Arc::clone(&shared.engine);
    let cursor = match parse_events_cursor(query) {
        Ok(cursor) => cursor,
        Err(err) => return api_error_response(err),
    };
    if !engine.device_allowed(&caller) {
        return api_error_response(ApiError::forbidden(crate::engine::DEVICE_GONE_TEXT));
    }
    let Some((ticket, closed)) = shared.streams.open(&caller) else {
        return api_error_response(ApiError::busy(STREAMS_FULL_TEXT));
    };
    // Subscribe before returning the response head so any snapshot fetched once the head
    // arrives cannot miss a live operation.
    let sub = engine.subscribe(caller.clone());
    let mut pending_frames = VecDeque::new();
    let mut replay = VecDeque::new();
    let mut replay_prev = 0u64;
    let mut skip_up_to = 0u64;
    if let Some(cursor) = cursor {
        match engine.since_scoped(&caller, &cursor) {
            Some((events, covered)) => {
                // Everything up to `covered` came with the replay (or was not for this caller).
                skip_up_to = covered;
                replay_prev = cursor.seq;
                for chunk in events.chunks(MAX_BATCH) {
                    replay.push_back(chunk.to_vec());
                }
            }
            None => {
                pending_frames.push_back(Bytes::from_static(RESYNC_EVENT));
            }
        }
    }
    let ping_interval = shared.ping_interval;
    let body = SseBody {
        engine,
        caller,
        sub,
        pending_frames,
        replay,
        replay_prev,
        skip_up_to,
        ping_interval,
        ping: Box::pin(tokio::time::sleep(ping_interval)),
        _ticket: ticket,
        closed,
        done: false,
    };
    response_builder(200, "text/event-stream")
        .body(HttpBody::Stream(Box::new(body)))
        .unwrap_or_else(|_| fallback_error_response())
}

/// The body of `POST /api/v2/pair`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairRequest {
    code: String,
    name: String,
}

/// A request head the pairing takes off the async threads.
struct OwnedHead {
    method: String,
    path: String,
    host: Option<String>,
    origin: Option<String>,
    cookie: Option<String>,
    marker: bool,
    funnel: bool,
    forwarded: bool,
}

impl OwnedHead {
    fn of(head: &Head<'_>) -> Self {
        Self {
            method: head.method.to_owned(),
            path: head.path.to_owned(),
            host: head.host.map(str::to_owned),
            origin: head.origin.map(str::to_owned),
            cookie: head.cookie.map(str::to_owned),
            marker: head.marker,
            funnel: head.funnel,
            forwarded: head.forwarded,
        }
    }

    fn head(&self) -> Head<'_> {
        Head {
            method: &self.method,
            path: &self.path,
            host: self.host.as_deref(),
            origin: self.origin.as_deref(),
            authorization: None,
            cookie: self.cookie.as_deref(),
            marker: self.marker,
            funnel: self.funnel,
            forwarded: self.forwarded,
        }
    }
}

/// `POST /api/v2/pair { code, name }`: the code comes in the body only, never in the request line,
/// and neither it nor the body is repeated in an answer.
async fn handle_pair(gate: Arc<dyn Gate>, head: OwnedHead, body: Incoming) -> Response<HttpBody> {
    let read = tokio::time::timeout(
        CALL_BODY_TIMEOUT,
        Limited::new(body, MAX_PAIR_BODY).collect(),
    )
    .await;
    let Ok(Ok(collected)) = read else {
        return too_large_response("The request is too large or too slow.".to_owned());
    };
    let Ok(request) = serde_json::from_slice::<PairRequest>(&collected.to_bytes()) else {
        return api_error_response(ApiError::invalid(
            "The request must carry a pairing code and a name.",
        ));
    };
    let paired =
        tokio::task::spawn_blocking(move || gate.pair(&head.head(), &request.code, &request.name))
            .await;
    match paired {
        Ok(Ok(paired)) => {
            let mut response = json_response(200, &json!({ "result": paired.answer }));
            match hyper::header::HeaderValue::from_str(&paired.set_cookie) {
                Ok(value) => {
                    response
                        .headers_mut()
                        .insert(hyper::header::SET_COOKIE, value);
                    response
                }
                Err(_) => api_error_response(ApiError::internal("Internal server error.")),
            }
        }
        Ok(Err(refusal)) => refusal_response(refusal),
        Err(_) => api_error_response(ApiError::internal("Internal server error.")),
    }
}

async fn handle_request(
    shared: Arc<Shared>,
    request: Request<Incoming>,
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
        funnel: parts.headers.contains_key(FUNNEL_HEADER),
        forwarded: FORWARDED_HEADERS
            .iter()
            .any(|name| parts.headers.contains_key(*name)),
    };
    let caller = match shared.gate.admit(&head) {
        Ok(Admission::Caller(caller)) => caller,
        // Only the files on the list of the phone page; anything else is 404.
        Ok(Admission::PageFile) => {
            return Ok(page_response(
                shared.assets.as_ref(),
                &parts.method,
                parts.uri.path(),
            ));
        }
        Ok(Admission::Pair) => {
            let head = OwnedHead::of(&head);
            return Ok(handle_pair(Arc::clone(&shared.gate), head, body).await);
        }
        Err(refusal) => return Ok(refusal_response(refusal)),
    };

    let response = match (parts.method.as_str(), parts.uri.path()) {
        ("POST", "/api/v2/call") => {
            handle_call(
                Arc::clone(&shared.engine),
                caller,
                body,
                Arc::clone(&shared.calls),
            )
            .await
        }
        ("POST", "/api/v2/attachments") => {
            handle_upload(&shared, caller, parts.headers.clone(), body).await
        }
        ("GET", "/api/v2/events") => handle_events(&shared, caller, parts.uri.query()),
        _ => not_found_response(),
    };
    Ok(response)
}

/// Serves the sessions engine over HTTP/1 on `listener` until `stop` is stopped: the API behind
/// `gate`, and the phone page's files from `assets` (`GET /`, `/pair` and `/assets/<name>`, as
/// far as `gate` lets them through).
pub fn serve(
    engine: Arc<Engine>,
    gate: Arc<dyn Gate>,
    assets: Arc<dyn Assets>,
    listener: std::net::TcpListener,
    stop: Stopper,
) -> io::Result<()> {
    let options = ServeOptions {
        ping_interval: PING_INTERVAL,
        #[cfg(test)]
        turns: Arc::default(),
    };
    serve_with(engine, gate, assets, listener, stop, options)
}

struct ServeOptions {
    ping_interval: Duration,
    /// How often the accept loop woke up (tests: it never wakes on a timer).
    #[cfg(test)]
    turns: Arc<std::sync::atomic::AtomicUsize>,
}

fn serve_with(
    engine: Arc<Engine>,
    gate: Arc<dyn Gate>,
    assets: Arc<dyn Assets>,
    listener: std::net::TcpListener,
    stop: Stopper,
    options: ServeOptions,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("relay-http")
        .build()?;
    let result = runtime.block_on(async move {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let shared = Arc::new(Shared {
            engine,
            gate,
            assets,
            ping_interval: options.ping_interval,
            streams: Arc::default(),
            calls: Arc::new(Semaphore::new(MAX_CALLS)),
            uploads: Arc::default(),
            upload_bytes: Arc::new(Semaphore::new(MAX_UPLOAD_BYTES as usize)),
        });

        // Wakes for a connection or a stop, never on a timer.
        loop {
            let accepted = tokio::select! {
                biased;
                () = stop.stopped() => break,
                accepted = listener.accept() => accepted,
            };
            #[cfg(test)]
            options.turns.fetch_add(1, Ordering::SeqCst);
            let stream = match accepted {
                Ok((stream, _)) => stream,
                Err(_) => {
                    // Out of file descriptors, most likely: do not spin on it.
                    tokio::select! {
                        biased;
                        () = stop.stopped() => break,
                        () = tokio::time::sleep(ACCEPT_BACKOFF) => continue,
                    }
                }
            };
            let Ok(permit) = Arc::clone(&connections).try_acquire_owned() else {
                drop(stream);
                continue;
            };
            let _ = stream.set_nodelay(true);

            let shared = Arc::clone(&shared);
            let stop = stop.clone();
            tokio::spawn(async move {
                let io = TokioIo::new(StallGuard::new(stream, WRITE_TIMEOUT));
                let service =
                    service_fn(move |request| handle_request(Arc::clone(&shared), request));
                let conn = http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(READ_TIMEOUT)
                    .serve_connection(io, service);
                tokio::select! {
                    _ = conn => {}
                    () = stop.stopped() => {}
                }
                drop(permit);
            });
        }

        drop(listener);
        let _ = tokio::time::timeout(STOP_GRACE, connections.acquire_many(MAX_CONNECTIONS as u32))
            .await;
        Ok(())
    });
    // Blocking work still running (a slow call, a pairing waiting for its lock) does not hold off
    // the stop: it is waited for at most `STOP_GRACE`, then finishes or is dropped on its own
    // thread. Dropping the runtime would wait for it however long it takes.
    runtime.shutdown_timeout(STOP_GRACE);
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
            funnel: false,
            forwarded: false,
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
                funnel: false,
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

    /// A token-gated server on a made-up folder, on its own thread.
    struct TestServer {
        _dir: tempfile::TempDir,
        engine: Arc<Engine>,
        port: u16,
        stop: Stopper,
        turns: Arc<std::sync::atomic::AtomicUsize>,
        handle: Option<std::thread::JoinHandle<io::Result<()>>>,
    }

    impl TestServer {
        fn start(ping_interval: Duration) -> Self {
            Self::start_with(ping_interval, |port| Arc::new(TokenGate::new(port, "tok")))
        }

        /// A server behind the gate `gate` makes for its port.
        fn start_with(ping_interval: Duration, gate: impl FnOnce(u16) -> Arc<dyn Gate>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path(), LockBy::Cli).unwrap();
            let engine =
                Engine::new(store, crate::providers::fake(Duration::from_millis(5))).unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let gate = gate(port);
            let stop = Stopper::new();
            let turns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let options = ServeOptions {
                ping_interval,
                turns: Arc::clone(&turns),
            };
            let (srv_engine, srv_stop) = (Arc::clone(&engine), stop.clone());
            let handle = std::thread::spawn(move || {
                serve_with(
                    srv_engine,
                    gate,
                    Arc::new(crate::assets::NoAssets),
                    listener,
                    srv_stop,
                    options,
                )
            });
            Self {
                _dir: dir,
                engine,
                port,
                stop,
                turns,
                handle: Some(handle),
            }
        }

        /// Stops the server and answers how long it took to return.
        fn stop(&mut self) -> Duration {
            let started = std::time::Instant::now();
            self.stop.stop();
            if let Some(handle) = self.handle.take() {
                handle.join().unwrap().unwrap();
            }
            started.elapsed()
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop();
            self.engine.shutdown();
        }
    }

    #[test]
    fn sse_emits_keepalive_ping_comment() {
        let srv = TestServer::start(Duration::from_millis(60));
        let port = srv.port;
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
    }

    #[test]
    fn the_accept_loop_wakes_only_for_a_connection_or_a_stop() {
        let mut srv = TestServer::start(PING_INTERVAL);
        // Idle: the loop does not wake at all (it used to look at the flag every 50 ms).
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(srv.turns.load(Ordering::SeqCst), 0);

        // One connection wakes it once.
        let mut stream = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        write!(
            stream,
            "GET /nothing HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            srv.port
        )
        .unwrap();
        let mut status_line = String::new();
        BufReader::new(&stream).read_line(&mut status_line).unwrap();
        assert!(status_line.starts_with("HTTP/1.1 403"), "{status_line}");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(srv.turns.load(Ordering::SeqCst), 1);

        // A stop is seen at once: no interval to wait out, and no other turn of the loop.
        let took = srv.stop();
        assert!(took < Duration::from_secs(1), "stopping took {took:?}");
        assert_eq!(srv.turns.load(Ordering::SeqCst), 1);
    }

    /// Takes every request as a pairing, and holds each pairing (blocking work) until it is let go
    /// or 30 s pass.
    struct SlowPairing {
        entered: Mutex<std::sync::mpsc::Sender<()>>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl Gate for SlowPairing {
        fn caller(&self, _head: &Head<'_>) -> Result<Caller, Refusal> {
            Err(Refusal {
                status: 401,
                message: "Not paired.",
            })
        }

        fn admit(&self, _head: &Head<'_>) -> Result<Admission, Refusal> {
            Ok(Admission::Pair)
        }

        fn pair(&self, _head: &Head<'_>, _code: &str, _name: &str) -> Result<Paired, Refusal> {
            let _ = self.entered.lock().unwrap().send(());
            let _ = self
                .release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(30));
            Err(Refusal {
                status: 403,
                message: "Not paired.",
            })
        }
    }

    #[test]
    fn a_stop_does_not_wait_for_blocking_work_still_running() {
        let (entered, has_entered) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let gate = Arc::new(SlowPairing {
            entered: Mutex::new(entered),
            release: Mutex::new(released),
        });
        let mut srv = TestServer::start_with(PING_INTERVAL, |_| gate);
        let mut stream = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
        let body = r#"{"code":"made-up","name":"Phone"}"#;
        write!(
            stream,
            "POST {PAIR_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            srv.port,
            body.len()
        )
        .unwrap();
        has_entered
            .recv_timeout(Duration::from_secs(5))
            .expect("the pairing started");

        // The pairing still blocks: the stop waits for it at most the grace, not until it ends.
        let took = srv.stop();
        let _ = release.send(());
        assert!(
            took < STOP_GRACE * 2 + Duration::from_secs(1),
            "stopping took {took:?}"
        );
    }

    #[test]
    fn a_stopper_wakes_a_waiter_and_one_that_comes_after_the_stop() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let stop = Stopper::new();
            let waiter = {
                let stop = stop.clone();
                tokio::spawn(async move { stop.stopped().await })
            };
            tokio::task::yield_now().await;
            assert!(!waiter.is_finished());
            stop.stop();
            tokio::time::timeout(Duration::from_secs(1), waiter)
                .await
                .unwrap()
                .unwrap();
            // A waiter that starts after the stop is ready at once.
            tokio::time::timeout(Duration::from_millis(1), stop.stopped())
                .await
                .unwrap();
            assert!(stop.is_stopped());
        });
    }

    #[test]
    fn streams_stay_within_the_budget_and_a_device_s_fifth_closes_its_first() {
        let streams = Arc::new(Streams::default());
        let count = || streams.state.lock().unwrap().count;
        let device = |id: &str| Caller::Device { id: id.to_owned() };

        // One device: a fifth stream closes its first, and the count stays at four.
        let mut first = streams.open(&device("a")).unwrap();
        let mut held: Vec<_> = (0..3)
            .map(|_| streams.open(&device("a")).unwrap())
            .collect();
        assert_eq!(count(), MAX_STREAMS_PER_DEVICE);
        let closed = first.1.as_mut().unwrap();
        assert_eq!(closed.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        held.push(streams.open(&device("a")).unwrap());
        assert_eq!(count(), MAX_STREAMS_PER_DEVICE);
        assert_eq!(
            first.1.as_mut().unwrap().try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        );
        for (_, closed) in &mut held {
            assert_eq!(
                closed.as_mut().unwrap().try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            );
        }
        // The closed stream ending does not give back a place twice.
        drop(first);
        assert_eq!(count(), MAX_STREAMS_PER_DEVICE);

        // Up to the budget with the desktop and other devices; the next one is refused.
        let mut more = Vec::new();
        while count() < MAX_STREAMS - 1 {
            more.push(streams.open(&Caller::Desktop).unwrap());
        }
        more.push(streams.open(&device("b")).unwrap());
        assert_eq!(count(), MAX_STREAMS);
        assert!(streams.open(&Caller::Desktop).is_none());
        assert!(streams.open(&device("b")).is_none());
        assert!(streams.open(&device("c")).is_none());
        // A device at its own limit still gets a new stream: its oldest makes room.
        let newest = streams.open(&device("a")).unwrap();
        assert_eq!(count(), MAX_STREAMS);
        assert_eq!(
            held[0].1.as_mut().unwrap().try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        );

        // Every place comes back when the streams end.
        drop((held, more, newest));
        assert_eq!(count(), 0);
        assert!(streams.state.lock().unwrap().devices.is_empty());
    }
}
