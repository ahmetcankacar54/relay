//! Puts [`Remote`] on a socket: HTTP/1 on the address `relay remote start` was given.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming as Body};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};

use crate::remote::{Incoming, MARKER_HEADER, Remote, Reply};

/// The largest request body read: a prompt and a few attached images.
const MAX_BODY: usize = 20 * 1024 * 1024;
/// How long a client may take to send its headers, and then its body (images from a phone).
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const BODY_TIMEOUT: Duration = Duration::from_secs(90);
/// Connections served at once; more are closed at once.
const MAX_CONNECTIONS: usize = 64;

async fn answer(
    remote: Arc<Remote>,
    request: Request<Body>,
) -> Result<Response<Full<Bytes>>, std::convert::Infallible> {
    let (head, body) = request.into_parts();
    let header = |name: &str| {
        head.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let (host, origin, cookie) = (header("host"), header("origin"), header("cookie"));
    let marker = head.headers.contains_key(MARKER_HEADER);
    let method = head.method.as_str().to_string();
    let path = head.uri.path().to_string();
    let read = tokio::time::timeout(BODY_TIMEOUT, Limited::new(body, MAX_BODY).collect()).await;
    let Ok(Ok(collected)) = read else {
        return Ok(respond(Reply {
            status: 413,
            content_type: "application/json",
            body: r#"{"error":"The request is too large or too slow."}"#.into(),
            cookie: None,
        }));
    };
    let body = String::from_utf8_lossy(&collected.to_bytes()).into_owned();
    // A request may read files or wait on the usage endpoints: off the async threads.
    let reply = tokio::task::spawn_blocking(move || {
        remote.handle(&Incoming {
            method: &method,
            path: &path,
            host: host.as_deref(),
            origin: origin.as_deref(),
            cookie: cookie.as_deref(),
            marker,
            body: &body,
        })
    })
    .await;
    Ok(respond(reply.unwrap_or(Reply {
        status: 500,
        content_type: "application/json",
        body: "{}".into(),
        cookie: None,
    })))
}

fn respond(reply: Reply) -> Response<Full<Bytes>> {
    let mut response = Response::builder()
        .status(reply.status)
        .header("content-type", reply.content_type)
        .header("cache-control", "no-store")
        .header("x-content-type-options", "nosniff")
        .header("x-frame-options", "DENY")
        .header("referrer-policy", "no-referrer")
        .header(
            "content-security-policy",
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'",
        );
    if let Some(cookie) = reply.cookie {
        response = response.header("set-cookie", cookie);
    }
    response
        .body(Full::new(Bytes::from(reply.body)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

/// Serves until `stop` is set.
pub fn serve(
    remote: Arc<Remote>,
    listener: std::net::TcpListener,
    stop: Arc<AtomicBool>,
) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let connections = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
        while !stop.load(Ordering::SeqCst) {
            let accepted =
                tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
            let stream = match accepted {
                Ok(Ok((stream, _))) => stream,
                Ok(Err(_)) => {
                    // Out of file descriptors, most likely: do not spin on it.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
                Err(_) => continue,
            };
            let Ok(permit) = connections.clone().try_acquire_owned() else {
                continue;
            };
            let remote = remote.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request| answer(remote.clone(), request));
                let _ = http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(READ_TIMEOUT)
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
                drop(permit);
            });
        }
        Ok(())
    })
}
