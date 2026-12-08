use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use relay_agents::engine::{Engine, NewThread, REPLAY, SUBSCRIPTION_QUEUE, ThreadPatch};
use relay_agents::http::{
    Gate, Head, MARKER_HEADER, MAX_CALL_BODY, MAX_CONNECTIONS, Refusal, TokenGate, serve,
};
use relay_agents::model::{
    AccessMode, Agent, Caller, Envelope, ItemKind, ItemStatus, Op, ThreadState,
};
use relay_agents::providers;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::tempdir;

const TOKEN: &str = "test-dev-token-0123456789abcdef";
const TIMEOUT: Duration = Duration::from_secs(5);

struct ServerHarness {
    _dir: tempfile::TempDir,
    engine: Arc<Engine>,
    gate: Arc<dyn Gate>,
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<io::Result<()>>>,
}

impl ServerHarness {
    fn with_token_gate() -> Self {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path(), LockBy::Cli).unwrap();
        let engine = Engine::new(store, providers::fake(Duration::from_millis(5))).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let gate: Arc<dyn Gate> = Arc::new(TokenGate::new(port, TOKEN));
        Self::start(dir, engine, gate, listener, port)
    }

    fn with_gate(gate: Arc<dyn Gate>) -> Self {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path(), LockBy::Cli).unwrap();
        let engine = Engine::new(store, providers::fake(Duration::from_millis(5))).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        Self::start(dir, engine, gate, listener, port)
    }

    fn start(
        dir: tempfile::TempDir,
        engine: Arc<Engine>,
        gate: Arc<dyn Gate>,
        listener: TcpListener,
        port: u16,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let srv_engine = Arc::clone(&engine);
        let srv_gate = Arc::clone(&gate);
        let srv_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || serve(srv_engine, srv_gate, listener, srv_stop));
        Self {
            _dir: dir,
            engine,
            gate,
            port,
            stop,
            handle: Some(handle),
        }
    }

    fn stop_server(&mut self) -> io::Result<()> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            handle.join().expect("server thread panicked")
        } else {
            Ok(())
        }
    }
}

impl Drop for ServerHarness {
    fn drop(&mut self) {
        let _ = self.stop_server();
        self.engine.shutdown();
    }
}

struct HttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|err| {
            panic!(
                "invalid json body ({err}): {:?}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    fn assert_security_headers(&self) {
        assert_eq!(
            self.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert_eq!(
            self.headers
                .get("x-content-type-options")
                .map(String::as_str),
            Some("nosniff")
        );
        assert_eq!(
            self.headers.get("x-frame-options").map(String::as_str),
            Some("DENY")
        );
        assert_eq!(
            self.headers.get("referrer-policy").map(String::as_str),
            Some("no-referrer")
        );
        for key in self.headers.keys() {
            assert!(
                !key.starts_with("access-control-"),
                "unexpected CORS header {key}"
            );
        }
    }
}

fn read_response_head(reader: &mut BufReader<TcpStream>) -> (u16, HashMap<String, String>) {
    let mut status_line = String::new();
    let n = reader.read_line(&mut status_line).unwrap();
    assert!(n > 0, "connection closed before status line");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("invalid status line: {status_line:?}"));

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "connection closed inside headers");
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    (status, headers)
}

fn read_chunked_all(reader: &mut BufReader<TcpStream>) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        if reader.read_line(&mut size_line).unwrap() == 0 {
            break;
        }
        let hex = size_line.trim().split(';').next().unwrap_or("");
        let size = usize::from_str_radix(hex, 16)
            .unwrap_or_else(|_| panic!("bad chunk size line: {size_line:?}"));
        if size == 0 {
            let mut trailer = String::new();
            let _ = reader.read_line(&mut trailer);
            break;
        }
        let mut chunk = vec![0u8; size];
        reader.read_exact(&mut chunk).unwrap();
        out.extend_from_slice(&chunk);
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf).unwrap();
    }
    out
}

fn send_http(
    port: u16,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> HttpResponse {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(TIMEOUT)).unwrap();

    let mut req = format!("{method} {target} HTTP/1.1\r\n");
    let mut has_length = false;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("content-length") {
            has_length = true;
        }
        req.push_str(&format!("{name}: {value}\r\n"));
    }
    if !has_length && !body.is_empty() {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("Connection: close\r\n\r\n");
    let _ = stream.write_all(req.as_bytes());
    if !body.is_empty() {
        // Ignore BrokenPipe/ConnectionReset when the server refuses a huge body early with 413.
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();

    let mut reader = BufReader::new(stream);
    let (status, resp_headers) = read_response_head(&mut reader);
    let resp_body = if resp_headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        read_chunked_all(&mut reader)
    } else if let Some(len) = resp_headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).unwrap();
        buf
    } else {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        buf
    };
    HttpResponse {
        status,
        headers: resp_headers,
        body: resp_body,
    }
}

fn call(port: u16, method: &str, params: Value) -> HttpResponse {
    let host = format!("127.0.0.1:{port}");
    let auth = format!("Bearer {TOKEN}");
    let body = json!({ "method": method, "params": params }).to_string();
    send_http(
        port,
        "POST",
        "/api/v2/call",
        &[
            ("Host", &host),
            ("Authorization", &auth),
            (MARKER_HEADER, "1"),
            ("Content-Type", "application/json"),
        ],
        body.as_bytes(),
    )
}

struct ChunkedBodyReader {
    inner: BufReader<TcpStream>,
    remaining: usize,
    eof: bool,
}

impl ChunkedBodyReader {
    fn new(inner: BufReader<TcpStream>) -> Self {
        Self {
            inner,
            remaining: 0,
            eof: false,
        }
    }
}

impl Read for ChunkedBodyReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.eof {
            return Ok(0);
        }
        if self.remaining == 0 {
            let mut line = String::new();
            let n = self.inner.read_line(&mut line)?;
            if n == 0 {
                self.eof = true;
                return Ok(0);
            }
            let hex = line.trim().split(';').next().unwrap_or("");
            let size = usize::from_str_radix(hex, 16)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            if size == 0 {
                let mut trailer = String::new();
                let _ = self.inner.read_line(&mut trailer);
                self.eof = true;
                return Ok(0);
            }
            self.remaining = size;
        }
        let to_read = buf.len().min(self.remaining);
        let n = self.inner.read(&mut buf[..to_read])?;
        if n == 0 {
            self.eof = true;
            return Ok(0);
        }
        self.remaining -= n;
        if self.remaining == 0 {
            let mut crlf = [0u8; 2];
            self.inner.read_exact(&mut crlf)?;
        }
        Ok(n)
    }
}

#[derive(Debug)]
enum SseEvent {
    Data(Vec<Envelope>),
    Resync,
}

struct SseClient {
    reader: BufReader<ChunkedBodyReader>,
    headers: HashMap<String, String>,
}

impl SseClient {
    fn connect(port: u16, target: &str, headers: &[(&str, &str)]) -> Self {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(TIMEOUT)).unwrap();

        let mut req = format!("GET {target} HTTP/1.1\r\n");
        for (name, value) in headers {
            req.push_str(&format!("{name}: {value}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        stream.flush().unwrap();

        let mut raw_reader = BufReader::new(stream);
        let (status, resp_headers) = read_response_head(&mut raw_reader);
        assert_eq!(status, 200, "expected 200 for {target}, got {status}");
        assert_eq!(
            resp_headers.get("content-type").map(String::as_str),
            Some("text/event-stream")
        );
        assert_eq!(
            resp_headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert_eq!(
            resp_headers
                .get("x-content-type-options")
                .map(String::as_str),
            Some("nosniff")
        );
        assert_eq!(
            resp_headers.get("x-frame-options").map(String::as_str),
            Some("DENY")
        );
        assert_eq!(
            resp_headers.get("referrer-policy").map(String::as_str),
            Some("no-referrer")
        );
        for key in resp_headers.keys() {
            assert!(!key.starts_with("access-control-"), "unexpected CORS {key}");
        }

        Self {
            reader: BufReader::new(ChunkedBodyReader::new(raw_reader)),
            headers: resp_headers,
        }
    }

    fn connect_authed(port: u16, target: &str) -> Self {
        let host = format!("127.0.0.1:{port}");
        let auth = format!("Bearer {TOKEN}");
        Self::connect(
            port,
            target,
            &[
                ("Host", &host),
                ("Authorization", &auth),
                (MARKER_HEADER, "1"),
            ],
        )
    }

    fn next_event(&mut self) -> io::Result<Option<SseEvent>> {
        let mut event_name: Option<String> = None;
        let mut data_lines: Vec<String> = Vec::new();
        loop {
            let mut line = String::new();
            let n = self.reader.read_line(&mut line)?;
            if n == 0 {
                return Ok(None);
            }
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if event_name.is_none() && data_lines.is_empty() {
                    continue;
                }
                let data = data_lines.join("\n");
                if event_name.as_deref() == Some("resync") {
                    assert_eq!(data, "{}");
                    return Ok(Some(SseEvent::Resync));
                }
                let envelopes: Vec<Envelope> = serde_json::from_str(&data)
                    .unwrap_or_else(|err| panic!("invalid SSE envelope batch ({err}): {data:?}"));
                return Ok(Some(SseEvent::Data(envelopes)));
            }
            if line.starts_with(':') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("event:") {
                event_name = Some(rest.trim().to_owned());
            } else if let Some(rest) = line.strip_prefix("data:") {
                data_lines.push(rest.trim_start().to_owned());
            }
        }
    }
}

#[test]
fn gate_rules_options_body_limit_and_error_statuses() {
    let srv = ServerHarness::with_token_gate();
    let host = format!("127.0.0.1:{}", srv.port);
    let auth = format!("Bearer {TOKEN}");
    let body = json!({ "method": "state.get", "params": {} }).to_string();

    // No token -> 401.
    let no_token = send_http(
        srv.port,
        "POST",
        "/api/v2/call",
        &[
            ("Host", &host),
            (MARKER_HEADER, "1"),
            ("Content-Type", "application/json"),
        ],
        body.as_bytes(),
    );
    assert_eq!(no_token.status, 401);
    no_token.assert_security_headers();

    // Wrong Host -> 403.
    let wrong_host = send_http(
        srv.port,
        "POST",
        "/api/v2/call",
        &[
            ("Host", &format!("evil.example:{}", srv.port)),
            ("Authorization", &auth),
            (MARKER_HEADER, "1"),
            ("Content-Type", "application/json"),
        ],
        body.as_bytes(),
    );
    assert_eq!(wrong_host.status, 403);
    wrong_host.assert_security_headers();

    // POST without marker -> 403.
    let no_marker = send_http(
        srv.port,
        "POST",
        "/api/v2/call",
        &[
            ("Host", &host),
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
        ],
        body.as_bytes(),
    );
    assert_eq!(no_marker.status, 403);
    no_marker.assert_security_headers();

    // OPTIONS -> 404 (no CORS headers).
    let options = send_http(
        srv.port,
        "OPTIONS",
        "/api/v2/call",
        &[
            ("Host", &host),
            ("Authorization", &auth),
            (MARKER_HEADER, "1"),
        ],
        &[],
    );
    assert_eq!(options.status, 404);
    options.assert_security_headers();

    // Unknown route -> 404.
    let unknown = send_http(
        srv.port,
        "GET",
        "/api/v2/missing",
        &[
            ("Host", &host),
            ("Authorization", &auth),
            (MARKER_HEADER, "1"),
        ],
        &[],
    );
    assert_eq!(unknown.status, 404);
    unknown.assert_security_headers();

    // Body over 1 MiB -> 413.
    let oversized = vec![b'a'; MAX_CALL_BODY + 1024];
    let too_big = send_http(
        srv.port,
        "POST",
        "/api/v2/call",
        &[
            ("Host", &host),
            ("Authorization", &auth),
            (MARKER_HEADER, "1"),
            ("Content-Type", "application/json"),
        ],
        &oversized,
    );
    assert_eq!(too_big.status, 413);
    too_big.assert_security_headers();

    // Other loopback Host forms accepted.
    for valid_host in [
        format!("localhost:{}", srv.port),
        format!("[::1]:{}", srv.port),
    ] {
        let ok = send_http(
            srv.port,
            "POST",
            "/api/v2/call",
            &[
                ("Host", &valid_host),
                ("Authorization", &auth),
                (MARKER_HEADER, "1"),
                ("Content-Type", "application/json"),
            ],
            body.as_bytes(),
        );
        assert_eq!(ok.status, 200, "host {valid_host} should succeed");
        ok.assert_security_headers();
    }

    // Error status mapping for invalid (400) and not-found (404).
    let invalid = call(srv.port, "no.such.method", json!({}));
    assert_eq!(invalid.status, 400);
    assert_eq!(invalid.json()["error"]["code"], "invalid");

    let missing = call(srv.port, "thread.open", json!({ "id": "missing" }));
    assert_eq!(missing.status, 404);
    assert_eq!(missing.json()["error"]["code"], "not-found");

    // Shut-down engine maps `busy` to 503.
    srv.engine.shutdown();
    let busy = call(srv.port, "state.get", json!({}));
    assert_eq!(busy.status, 503);
    assert_eq!(busy.json()["error"]["code"], "busy");
    busy.assert_security_headers();
}

#[test]
fn call_and_events_deliver_say_turn_in_order() {
    let srv = ServerHarness::with_token_gate();

    let state = call(srv.port, "state.get", json!({}));
    assert_eq!(state.status, 200);
    state.assert_security_headers();
    let state_json = state.json();
    assert_eq!(state_json["result"]["projects"], json!([]));
    assert_eq!(state_json["result"]["threads"], json!([]));
    let epoch = state_json["result"]["cursor"]["epoch"]
        .as_str()
        .unwrap()
        .to_owned();

    // Open SSE stream BEFORE mutating; head arrives immediately while idle.
    let mut sse = SseClient::connect_authed(srv.port, "/api/v2/events");
    assert_eq!(
        sse.headers.get("content-type").map(String::as_str),
        Some("text/event-stream")
    );

    let proj_dir = tempdir().unwrap();
    let proj_resp = call(
        srv.port,
        "project.add",
        json!({ "path": proj_dir.path().to_string_lossy() }),
    );
    assert_eq!(proj_resp.status, 200);
    let project_id = proj_resp.json()["result"]["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let thread_resp = call(
        srv.port,
        "thread.create",
        json!({
            "projectId": project_id,
            "agent": "claude",
            "access": "edit"
        }),
    );
    assert_eq!(thread_resp.status, 200);
    let thread_id = thread_resp.json()["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let send_resp = call(
        srv.port,
        "thread.send",
        json!({
            "id": thread_id,
            "clientMsgId": "msg-http-1",
            "text": "say hello from http"
        }),
    );
    assert_eq!(send_resp.status, 200);

    let mut seen: Vec<Envelope> = Vec::new();
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        match sse.next_event().unwrap() {
            Some(SseEvent::Data(batch)) => {
                let done = batch.iter().any(|env| {
                    matches!(
                        &env.op,
                        Op::ThreadUpsert { thread }
                            if thread.id == thread_id
                                && thread.state == ThreadState::Idle
                                && thread.turn == 1
                    )
                });
                seen.extend(batch);
                if done {
                    break;
                }
            }
            other => panic!("unexpected SSE event: {other:?}"),
        }
    }

    assert!(seen.len() >= 7, "expected turn ops, got {seen:#?}");
    let mut expected_prev = 0u64;
    for env in &seen {
        assert_eq!(env.epoch, epoch);
        assert_eq!(env.prev, expected_prev);
        assert!(env.seq > expected_prev);
        expected_prev = env.seq;
    }

    assert!(matches!(&seen[0].op, Op::ProjectUpsert { project } if project.id == project_id));
    assert!(
        matches!(&seen[1].op, Op::ThreadUpsert { thread } if thread.id == thread_id && thread.turn == 0)
    );
    assert!(matches!(
        &seen[2].op,
        Op::ThreadUpsert { thread }
            if thread.id == thread_id
                && thread.state == ThreadState::Running
                && thread.turn == 1
                && thread.title == "say hello from http"
    ));

    let has_assistant = seen.iter().any(|env| {
        matches!(
            &env.op,
            Op::ItemUpsert { item }
                if item.status == ItemStatus::Completed
                    && matches!(&item.kind, ItemKind::AssistantMessage { text, .. } if text == "hello from http")
        )
    });
    assert!(
        has_assistant,
        "missing completed assistant message in {seen:#?}"
    );

    // Last two ops are TurnSummary and the Idle thread upsert.
    let len = seen.len();
    assert!(matches!(
        &seen[len - 2].op,
        Op::ItemUpsert { item }
            if item.status == ItemStatus::Completed
                && matches!(item.kind, ItemKind::TurnSummary { .. })
    ));
    assert!(matches!(
        &seen[len - 1].op,
        Op::ThreadUpsert { thread }
            if thread.id == thread_id && thread.state == ThreadState::Idle && thread.unread
    ));
}

#[test]
fn reconnect_replays_missed_without_duplicates_and_resyncs_on_wrong_epoch_or_stale_cursor() {
    let srv = ServerHarness::with_token_gate();
    let proj_dir = tempdir().unwrap();
    let proj = srv.engine.add_project(proj_dir.path()).unwrap();
    let thread = srv
        .engine
        .create_thread(NewThread {
            project_id: proj.id,
            agent: Agent::Claude,
            account_id: None,
            account_name: None,
            native_id: None,
            title: "Start".to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Edit,
        })
        .unwrap();
    let cursor = srv.engine.cursor();

    // Perform three updates while no SSE client is connected.
    for title in ["Missed 1", "Missed 2", "Missed 3"] {
        srv.engine
            .update_thread(
                &thread.id,
                ThreadPatch {
                    title: Some(title.to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
    }

    // Reconnect with the last cursor; missed ops replay first, chained from cursor.seq.
    let mut sse = SseClient::connect_authed(
        srv.port,
        &format!("/api/v2/events?epoch={}&seq={}", cursor.epoch, cursor.seq),
    );
    srv.engine
        .update_thread(
            &thread.id,
            ThreadPatch {
                title: Some("Live 4".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();

    let mut replayed_and_live = Vec::new();
    while replayed_and_live.len() < 4 {
        match sse.next_event().unwrap() {
            Some(SseEvent::Data(batch)) => replayed_and_live.extend(batch),
            other => panic!("unexpected event on replay: {other:?}"),
        }
    }
    assert_eq!(replayed_and_live.len(), 4);
    let titles: Vec<&str> = replayed_and_live
        .iter()
        .map(|env| match &env.op {
            Op::ThreadUpsert { thread } => thread.title.as_str(),
            other => panic!("unexpected op {other:?}"),
        })
        .collect();
    assert_eq!(titles, vec!["Missed 1", "Missed 2", "Missed 3", "Live 4"]);

    let seqs: HashSet<u64> = replayed_and_live.iter().map(|e| e.seq).collect();
    assert_eq!(seqs.len(), 4, "duplicate seq in {replayed_and_live:#?}");
    assert!(replayed_and_live.iter().all(|e| e.seq > cursor.seq));
    // Replayed items chain from `cursor.seq`.
    assert_eq!(replayed_and_live[0].prev, cursor.seq);
    assert_eq!(replayed_and_live[1].prev, replayed_and_live[0].seq);
    assert_eq!(replayed_and_live[2].prev, replayed_and_live[1].seq);
    drop(sse);

    // Wrong epoch gets `resync`, then continues delivering live updates.
    let mut wrong_epoch = SseClient::connect_authed(
        srv.port,
        &format!("/api/v2/events?epoch=different-epoch&seq={}", cursor.seq),
    );
    assert!(matches!(
        wrong_epoch.next_event().unwrap(),
        Some(SseEvent::Resync)
    ));
    srv.engine
        .update_thread(
            &thread.id,
            ThreadPatch {
                title: Some("After Wrong Epoch".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    match wrong_epoch.next_event().unwrap() {
        Some(SseEvent::Data(batch)) => {
            assert!(batch.iter().any(|env| matches!(
                &env.op,
                Op::ThreadUpsert { thread } if thread.title == "After Wrong Epoch"
            )));
        }
        other => panic!("expected live batch after resync, got {other:?}"),
    }
    drop(wrong_epoch);

    // Push past the REPLAY buffer so `cursor` is too old -> gets `resync`.
    for i in 0..=REPLAY {
        srv.engine
            .update_thread(
                &thread.id,
                ThreadPatch {
                    title: Some(format!("Evict {i}")),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let mut stale = SseClient::connect_authed(
        srv.port,
        &format!("/api/v2/events?epoch={}&seq={}", cursor.epoch, cursor.seq),
    );
    assert!(matches!(
        stale.next_event().unwrap(),
        Some(SseEvent::Resync)
    ));
}

#[test]
fn lagging_stream_receives_resync_and_continues() {
    let srv = ServerHarness::with_token_gate();
    let proj_dir = tempdir().unwrap();
    let proj = srv.engine.add_project(proj_dir.path()).unwrap();
    let thread = srv
        .engine
        .create_thread(NewThread {
            project_id: proj.id,
            agent: Agent::Claude,
            account_id: None,
            account_name: None,
            native_id: None,
            title: "Lag Test".to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Edit,
        })
        .unwrap();

    // Open SSE and read only the response head without draining any SSE frames.
    let mut sse = SseClient::connect_authed(srv.port, "/api/v2/events");

    // Emit a tight burst of ~2 KiB updates well past both the loopback TCP buffer and
    // SUBSCRIPTION_QUEUE so the unread subscription overflows deterministically.
    let pad = "x".repeat(2048);
    for i in 0..(SUBSCRIPTION_QUEUE + 1024) {
        srv.engine
            .update_thread(
                &thread.id,
                ThreadPatch {
                    title: Some(format!("Burst {i} {pad}")),
                    ..Default::default()
                },
            )
            .unwrap();
    }

    let mut saw_resync = false;
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        match sse.next_event().unwrap() {
            Some(SseEvent::Resync) => {
                saw_resync = true;
                break;
            }
            Some(SseEvent::Data(_)) => continue,
            None => panic!("SSE stream ended before resync"),
        }
    }
    assert!(saw_resync, "expected resync event after lagging");

    // Stream must continue delivering new events on the replacement subscription.
    srv.engine
        .update_thread(
            &thread.id,
            ThreadPatch {
                title: Some("Post Lag Live".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();

    let mut saw_post_lag = false;
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        match sse.next_event().unwrap() {
            Some(SseEvent::Data(batch)) => {
                if batch.iter().any(|env| {
                    matches!(
                        &env.op,
                        Op::ThreadUpsert { thread } if thread.title == "Post Lag Live"
                    )
                }) {
                    saw_post_lag = true;
                    break;
                }
            }
            Some(SseEvent::Resync) => continue,
            None => panic!("SSE stream ended before post-lag update"),
        }
    }
    assert!(saw_post_lag, "expected live event after lag resync");
}

struct DeviceGate {
    device_id: String,
}

impl Gate for DeviceGate {
    fn caller(&self, _head: &Head<'_>) -> Result<Caller, Refusal> {
        Ok(Caller::Device {
            id: self.device_id.clone(),
        })
    }
}

#[test]
fn device_gate_filters_non_phone_projects_and_drop_device_ends_stream_at_once() {
    let gate: Arc<dyn Gate> = Arc::new(DeviceGate {
        device_id: "phone-1".to_owned(),
    });
    let srv = ServerHarness::with_gate(gate);

    let hidden_dir = tempdir().unwrap();
    let phone_dir = tempdir().unwrap();
    let p_hidden = srv.engine.add_project(hidden_dir.path()).unwrap();
    let p_phone = srv.engine.add_project(phone_dir.path()).unwrap();
    srv.engine.set_project_phone(&p_phone.id, true).unwrap();

    let t_hidden = srv
        .engine
        .create_thread(NewThread {
            project_id: p_hidden.id.clone(),
            agent: Agent::Claude,
            account_id: None,
            account_name: None,
            native_id: None,
            title: "Hidden Thread".to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Edit,
        })
        .unwrap();
    let t_phone = srv
        .engine
        .create_thread(NewThread {
            project_id: p_phone.id.clone(),
            agent: Agent::Claude,
            account_id: None,
            account_name: None,
            native_id: None,
            title: "Phone Thread".to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Edit,
        })
        .unwrap();

    // Device caller cannot add projects over /call -> 403 forbidden.
    let forbid = call(
        srv.port,
        "project.add",
        json!({ "path": hidden_dir.path().to_string_lossy() }),
    );
    assert_eq!(forbid.status, 403);
    assert_eq!(forbid.json()["error"]["code"], "forbidden");

    let host = format!("127.0.0.1:{}", srv.port);
    let mut sse = SseClient::connect(srv.port, "/api/v2/events", &[("Host", &host)]);

    srv.engine
        .update_thread(
            &t_hidden.id,
            ThreadPatch {
                title: Some("Secret Update".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    srv.engine
        .update_thread(
            &t_phone.id,
            ThreadPatch {
                title: Some("Visible Update 1".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    srv.engine
        .update_thread(
            &t_hidden.id,
            ThreadPatch {
                title: Some("Secret Update 2".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    srv.engine
        .update_thread(
            &t_phone.id,
            ThreadPatch {
                title: Some("Visible Update 2".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();

    let mut received = Vec::new();
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline && received.len() < 2 {
        match sse.next_event().unwrap() {
            Some(SseEvent::Data(batch)) => received.extend(batch),
            other => panic!("unexpected event on device stream: {other:?}"),
        }
    }
    assert_eq!(received.len(), 2);
    for env in &received {
        match &env.op {
            Op::ThreadUpsert { thread } => {
                assert_eq!(thread.project_id, p_phone.id);
                assert_ne!(thread.id, t_hidden.id);
            }
            other => panic!("unexpected op on device stream: {other:?}"),
        }
    }
    // Filtered stream skipped hidden seq numbers, yet prev chain is unbroken.
    assert_eq!(received[0].prev, 0);
    assert_eq!(received[1].prev, received[0].seq);
    assert!(received[1].seq > received[0].seq + 1);

    // Dropping the device ends its HTTP event stream immediately.
    let drop_start = Instant::now();
    srv.engine.drop_device("phone-1");
    assert!(
        sse.next_event().unwrap().is_none(),
        "expected stream EOF right after drop_device"
    );
    assert!(
        drop_start.elapsed() < Duration::from_secs(1),
        "drop_device took too long to end stream: {:?}",
        drop_start.elapsed()
    );
}

#[test]
fn sixty_fifth_connection_is_closed_immediately() {
    let srv = ServerHarness::with_token_gate();

    // Hold all 64 permits deterministically by completing the SSE handshake on each.
    let mut held: Vec<SseClient> = Vec::with_capacity(MAX_CONNECTIONS);
    for _ in 0..MAX_CONNECTIONS {
        held.push(SseClient::connect_authed(srv.port, "/api/v2/events"));
    }

    // The 65th connection must be closed at once without serving an HTTP response.
    let mut extra = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
    extra
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    extra
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let _ = write!(
        extra,
        "POST /api/v2/call HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {TOKEN}\r\n{MARKER_HEADER}: 1\r\nContent-Length: 2\r\n\r\n{{}}",
        srv.port
    );
    let mut buf = [0u8; 64];
    match extra.read(&mut buf) {
        Ok(0) => {}
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
            ) => {}
        other => panic!("expected 65th connection to be closed, got {other:?}"),
    }

    // Releasing one connection lets a new request succeed again.
    held.pop();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let resp = call(srv.port, "state.get", json!({}));
        if resp.status == 200 {
            break;
        }
        assert!(Instant::now() < deadline, "server did not free slot");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(held);
}

#[test]
fn serve_returns_soon_after_stop_and_leaves_no_threads() {
    let mut srv = ServerHarness::with_token_gate();
    let port = srv.port;

    // Keep an active SSE connection open when `stop` is set.
    let mut sse = SseClient::connect_authed(port, "/api/v2/events");
    let gate_clone = Arc::clone(&srv.gate);

    let start = Instant::now();
    srv.stop_server().unwrap();
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "serve took too long to stop: {elapsed:?}"
    );

    // Every task/thread spawned by `serve` has exited and dropped its `Arc<dyn Gate>` clone.
    assert_eq!(
        Arc::strong_count(&gate_clone),
        2, // only `srv.gate` and `gate_clone` remain
        "a server task or thread still holds the gate"
    );

    // The open SSE connection sees EOF or reset now that the server stopped.
    match sse.next_event() {
        Ok(None) | Err(_) => {}
        Ok(Some(ev)) => panic!("unexpected event after server stop: {ev:?}"),
    }

    // The listener socket has been closed and can be rebound.
    let rebound = TcpListener::bind(("127.0.0.1", port));
    assert!(
        rebound.is_ok(),
        "port {port} still bound after serve returned: {:?}",
        rebound.err()
    );
}
