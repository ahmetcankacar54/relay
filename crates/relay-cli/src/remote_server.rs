//! Puts [`Remote`] on a socket: HTTP/1 on the address `relay remote start` was given.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming as Body};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;

use crate::remote::{Incoming, MARKER_HEADER, Remote};

/// The largest request body read: a prompt and its few fields.
const MAX_BODY: usize = 128 * 1024;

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
    let body = match Limited::new(body, MAX_BODY).collect().await {
        Ok(collected) => String::from_utf8_lossy(&collected.to_bytes()).into_owned(),
        Err(_) => String::new(),
    };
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
    let mut response = Response::builder();
    let (status, content_type, text, set_cookie) = match reply {
        Ok(reply) => (reply.status, reply.content_type, reply.body, reply.cookie),
        Err(_) => (500, "application/json", "{}".to_string(), None),
    };
    response = response
        .status(status)
        .header("content-type", content_type)
        .header("cache-control", "no-store")
        .header("x-content-type-options", "nosniff")
        .header("x-frame-options", "DENY")
        .header("referrer-policy", "no-referrer")
        .header(
            "content-security-policy",
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'",
        );
    if let Some(cookie) = set_cookie {
        response = response.header("set-cookie", cookie);
    }
    Ok(response
        .body(Full::new(Bytes::from(text)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()))))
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
        while !stop.load(Ordering::SeqCst) {
            let accepted =
                tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
            let Ok(Ok((stream, _))) = accepted else {
                continue;
            };
            let remote = remote.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request| answer(remote.clone(), request));
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
        Ok(())
    })
}
