#[path = "support/images.rs"]
mod images;
#[path = "support/rights.rs"]
mod rights;

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base64::Engine as _;
use relay_agents::assets::NoAssets;
use relay_agents::engine::{Engine, NewThread, REPLAY, SUBSCRIPTION_QUEUE, ThreadPatch};
use relay_agents::http::{
    API_POLICY, Gate, Head, MARKER_HEADER, MAX_CALL_BODY, MAX_CONNECTIONS, MAX_STREAMS,
    NAME_HEADER, Refusal, Stopper, THREAD_HEADER, TokenGate, serve,
};
use relay_agents::model::{
    AccessMode, Agent, Caller, Envelope, ItemKind, ItemStatus, Op, ThreadState,
};
use relay_agents::provider::Provider;
use relay_agents::providers;
use relay_agents::providers::fake::FakeProvider;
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
    stop: Stopper,
    handle: Option<JoinHandle<io::Result<()>>>,
}

impl ServerHarness {
    fn with_token_gate() -> Self {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path(), LockBy::Cli).unwrap();
        let engine = rights::allowing(
            Engine::new(store, providers::fake(Duration::from_millis(5))).unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let gate: Arc<dyn Gate> = Arc::new(TokenGate::new(port, TOKEN));
        Self::start(dir, engine, gate, listener, port)
    }

    /// A server whose Claude takes images of at most 5 MiB and whose Codex takes 10 MiB; with the
    /// token gate unless `gate` is given.
    fn with_images(gate: Option<Arc<dyn Gate>>) -> Self {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path(), LockBy::Cli).unwrap();
        let step = Duration::from_millis(5);
        let mut map: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
        map.insert(
            Agent::Claude,
            Arc::new(FakeProvider::for_agent(Agent::Claude, step).with_images(5 * 1024 * 1024)),
        );
        map.insert(
            Agent::Codex,
            Arc::new(FakeProvider::for_agent(Agent::Codex, step).with_images(10 * 1024 * 1024)),
        );
        let engine = rights::allowing(Engine::new(store, map).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let gate = gate.unwrap_or_else(|| Arc::new(TokenGate::new(port, TOKEN)));
        Self::start(dir, engine, gate, listener, port)
    }

    fn with_gate(gate: Arc<dyn Gate>) -> Self {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path(), LockBy::Cli).unwrap();
        let engine = rights::allowing(
            Engine::new(store, providers::fake(Duration::from_millis(5))).unwrap(),
        );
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
        let stop = Stopper::new();
        let srv_engine = Arc::clone(&engine);
        let srv_gate = Arc::clone(&gate);
        let srv_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            serve(srv_engine, srv_gate, Arc::new(NoAssets), listener, srv_stop)
        });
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
        self.stop.stop();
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
        // Never framed: `frame-ancestors 'none'`, and nothing loads from an answer.
        assert_eq!(
            self.headers
                .get("content-security-policy")
                .map(String::as_str),
            Some(API_POLICY)
        );
        assert!(API_POLICY.contains("frame-ancestors 'none'"));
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
        assert_eq!(
            resp_headers
                .get("content-security-policy")
                .map(String::as_str),
            Some(API_POLICY)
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

    // Emit a tight burst past SUBSCRIPTION_QUEUE so the unread subscription overflows by its
    // count. Each update is ~16 KiB, so the socket buffers of the loopback connection (a few MiB
    // on Linux, less on macOS) hold at most several hundred of the 3,072 (48 MiB, under the
    // subscription's byte budget): well over 2,048 stay in the subscription whatever the
    // kernel's buffer sizes are, up to 16 MiB of them.
    //
    // The server ends a stream it cannot write to for 30 s, and a slow machine needs longer for the
    // burst: there the client takes 64 updates (1 MiB, which makes the kernel ask for more) every
    // 20 s, and as many more are sent. One so slow that they never get ahead fails here.
    let pad = "x".repeat(16 * 1024);
    let mut saw_resync = false;
    let mut sent = 0;
    let mut taken = 0;
    let mut took_at = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(300);
    while !saw_resync && sent < SUBSCRIPTION_QUEUE + 1024 + taken {
        assert!(
            Instant::now() < deadline,
            "the burst did not get ahead of the client: {sent} sent, {taken} taken"
        );
        srv.engine
            .update_thread(
                &thread.id,
                ThreadPatch {
                    title: Some(format!("Burst {sent} {pad}")),
                    ..Default::default()
                },
            )
            .unwrap();
        sent += 1;
        if took_at.elapsed() > Duration::from_secs(20) {
            let enough = sent.min(taken + 64);
            while !saw_resync && taken < enough {
                match sse.next_event().unwrap() {
                    Some(SseEvent::Data(batch)) => taken += batch.len(),
                    Some(SseEvent::Resync) => saw_resync = true,
                    None => panic!("SSE stream ended during the burst"),
                }
            }
            took_at = Instant::now();
        }
    }

    let deadline = Instant::now() + TIMEOUT;
    while !saw_resync && Instant::now() < deadline {
        match sse.next_event().unwrap() {
            Some(SseEvent::Resync) => saw_resync = true,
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

/// The status of a `state.get` call, or nothing when the server closed the connection without an
/// answer (as it does while every connection slot is taken).
fn state_get_status(port: u16) -> Option<u16> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(TIMEOUT)).ok()?;
    let body = json!({ "method": "state.get", "params": {} }).to_string();
    write!(
        stream,
        "POST /api/v2/call HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TOKEN}\r\n{MARKER_HEADER}: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .ok()?;
    let mut status_line = String::new();
    BufReader::new(stream).read_line(&mut status_line).ok()?;
    status_line.split_whitespace().nth(1)?.parse().ok()
}

#[test]
fn sixty_fifth_connection_is_closed_immediately() {
    let srv = ServerHarness::with_token_gate();

    // Hold all 64 permits deterministically: the SSE handshake on as many streams as the budget
    // takes, then connections kept open after their stream was refused.
    let mut held: Vec<SseClient> = Vec::with_capacity(MAX_STREAMS);
    for _ in 0..MAX_STREAMS {
        held.push(SseClient::connect_authed(srv.port, "/api/v2/events"));
    }
    let refused: Vec<TcpStream> = (MAX_STREAMS..MAX_CONNECTIONS)
        .map(|_| refused_stream_kept_open(srv.port))
        .collect();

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

    // Releasing one connection lets a new request succeed again. Until the server has noticed
    // the closed one, a new connection is still closed at once, so that counts as "not yet".
    held.pop();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if state_get_status(srv.port) == Some(200) {
            break;
        }
        assert!(Instant::now() < deadline, "server did not free slot");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop((held, refused));
}

/// Asks for one more event stream while the budget of streams is full, reads the refusal and
/// keeps the connection open (it holds one of the connections, no stream).
fn refused_stream_kept_open(port: u16) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    write!(
        stream,
        "GET /api/v2/events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TOKEN}\r\n{MARKER_HEADER}: 1\r\n\r\n"
    )
    .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let (status, headers) = read_response_head(&mut reader);
    assert_eq!(status, 503);
    let length: usize = headers["content-length"].parse().unwrap();
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"]["code"], "busy");
    stream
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

fn image_thread(engine: &Engine, project_id: &str, agent: Agent) -> String {
    engine
        .create_thread(NewThread {
            project_id: project_id.to_owned(),
            agent,
            account_id: None,
            account_name: None,
            native_id: None,
            title: "Images".to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Ask,
        })
        .unwrap()
        .id
}

/// `POST /api/v2/attachments` with the token gate's headers, the thread and name headers (each
/// left out when `None`), more `extra` headers and the image as the body.
fn upload(
    port: u16,
    thread: Option<&str>,
    name: Option<&str>,
    extra: &[(&str, &str)],
    body: &[u8],
) -> HttpResponse {
    let host = format!("127.0.0.1:{port}");
    let auth = format!("Bearer {TOKEN}");
    let mut headers: Vec<(&str, &str)> = vec![
        ("Host", &host),
        ("Authorization", &auth),
        (MARKER_HEADER, "1"),
        ("Content-Type", "application/octet-stream"),
    ];
    if let Some(thread) = thread {
        headers.push((THREAD_HEADER, thread));
    }
    if let Some(name) = name {
        headers.push((NAME_HEADER, name));
    }
    headers.extend_from_slice(extra);
    send_http(port, "POST", "/api/v2/attachments", &headers, body)
}

fn error_of(response: &HttpResponse) -> (String, String) {
    let body = response.json();
    (
        body["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    )
}

#[test]
fn the_upload_route_checks_an_image_as_the_method_does() {
    let srv = ServerHarness::with_images(None);
    let folder = tempdir().unwrap();
    let project = srv.engine.add_project(folder.path()).unwrap();
    let codex = image_thread(&srv.engine, &project.id, Agent::Codex);
    let claude = image_thread(&srv.engine, &project.id, Agent::Claude);
    let png = images::png(320, 200);

    // The image is the body; the name arrives percent-encoded and is only a label.
    let ok = upload(
        srv.port,
        Some(&codex),
        Some("..%2Fsecret%2F%C3%A9t%C3%A9%0A.png"),
        &[],
        &png,
    );
    assert_eq!(ok.status, 200, "{:?}", String::from_utf8_lossy(&ok.body));
    ok.assert_security_headers();
    let att = ok.json()["result"]["attachment"].clone();
    assert_eq!(att["name"], "été.png");
    assert_eq!(att["mime"], "image/png");
    assert_eq!(att["bytes"], png.len());
    let id = att["id"].as_str().unwrap();
    let got = call(srv.port, "attachment.get", json!({ "id": id }));
    assert_eq!(got.status, 200);
    assert_eq!(
        got.json()["result"]["data"],
        base64::engine::general_purpose::STANDARD.encode(&png)
    );

    let cases: [(&[u8], &str, &str); 6] = [
        (
            images::PDF,
            "doc.pdf",
            "Only PNG, JPEG, GIF and WebP images can be added.",
        ),
        (
            images::SVG,
            "logo.svg",
            "Only PNG, JPEG, GIF and WebP images can be added.",
        ),
        (
            images::TEXT,
            "photo.png",
            "Only PNG, JPEG, GIF and WebP images can be added.",
        ),
        (
            &images::png(9_000, 4),
            "wide.png",
            "An image can be at most 8,192 pixels on a side.",
        ),
        (
            &images::gif(4, 4, 3),
            "anim.gif",
            "Animated images cannot be added.",
        ),
        (
            &images::png(4, 4)[..14],
            "cut.png",
            "The image could not be read.",
        ),
    ];
    for (body, name, text) in cases {
        let refused = upload(srv.port, Some(&codex), Some(name), &[], body);
        assert_eq!(refused.status, 400, "{name}");
        assert_eq!(error_of(&refused), ("invalid".to_owned(), text.to_owned()));
    }

    // Over what the thread's agent takes: refused by `content-length`, with that limit, before a
    // byte of the body is read. Only the head is sent, as in
    // `an_upload_over_the_limit_is_refused_before_its_body_or_cut_off_at_the_limit`: a server that
    // answers early and closes with megabytes unread resets the connection, and on Windows the
    // client's read then fails even though the answer was sent.
    let six = (6 * 1024 * 1024).to_string();
    let over_agent = upload(
        srv.port,
        Some(&claude),
        Some("six.png"),
        &[("Content-Length", &six)],
        &[],
    );
    assert_eq!(over_agent.status, 413);
    assert_eq!(
        error_of(&over_agent),
        (
            "invalid".to_owned(),
            "Claude Code takes images of at most 5 MB.".to_owned()
        )
    );

    // Headers that are missing, too long or not valid after decoding.
    let long_name = "a".repeat(5000);
    let bad_headers: [(Option<&str>, Option<&str>); 5] = [
        (None, Some("a.png")),
        (Some(&codex), None),
        (Some(""), Some("a.png")),
        (Some(&codex), Some("%ZZbad.png")),
        (Some(&codex), Some(&long_name)),
    ];
    for (thread, name) in bad_headers {
        let refused = upload(srv.port, thread, name, &[], &png);
        assert_eq!(refused.status, 400, "{thread:?} {name:?}");
        assert_eq!(error_of(&refused).0, "invalid");
    }
    let not_utf8 = upload(srv.port, Some(&codex), Some("%FF%FE.png"), &[], &png);
    assert_eq!(not_utf8.status, 400);
    let unknown = upload(srv.port, Some("no-such-thread"), Some("a.png"), &[], &png);
    assert_eq!(unknown.status, 404);

    // No marker header: 403 before anything else is read.
    let host = format!("127.0.0.1:{}", srv.port);
    let auth = format!("Bearer {TOKEN}");
    let no_marker = send_http(
        srv.port,
        "POST",
        "/api/v2/attachments",
        &[
            ("Host", &host),
            ("Authorization", &auth),
            (THREAD_HEADER, &codex),
            (NAME_HEADER, "a.png"),
        ],
        &png,
    );
    assert_eq!(no_marker.status, 403);

    // `attachment.add` through `/call` is refused.
    let through_call = call(
        srv.port,
        "attachment.add",
        json!({ "threadId": codex, "name": "a.png", "data": "iVBORw0KGgo=" }),
    );
    assert_eq!(through_call.status, 400);
    assert_eq!(
        error_of(&through_call),
        (
            "invalid".to_owned(),
            "Images are sent to /api/v2/attachments.".to_owned()
        )
    );

    // Only the one accepted image was kept.
    let state = srv.engine.with_store(|s| s.attachment(id)).unwrap();
    assert!(state.is_some());
}

#[test]
fn an_upload_over_the_limit_is_refused_before_its_body_or_cut_off_at_the_limit() {
    let srv = ServerHarness::with_images(None);
    let folder = tempdir().unwrap();
    let project = srv.engine.add_project(folder.path()).unwrap();
    let codex = image_thread(&srv.engine, &project.id, Agent::Codex);
    let host = format!("127.0.0.1:{}", srv.port);
    let auth = format!("Bearer {TOKEN}");

    // A `content-length` over the limit: the answer comes without a byte of the body.
    let started = Instant::now();
    let mut stream = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    write!(
        stream,
        "POST /api/v2/attachments HTTP/1.1\r\nHost: {host}\r\nAuthorization: {auth}\r\n{MARKER_HEADER}: 1\r\n{THREAD_HEADER}: {codex}\r\n{NAME_HEADER}: big.png\r\nContent-Length: {}\r\n\r\n",
        20 * 1024 * 1024
    )
    .unwrap();
    let mut reader = BufReader::new(stream);
    let (status, headers) = read_response_head(&mut reader);
    assert_eq!(status, 413);
    let len: usize = headers["content-length"].parse().unwrap();
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"]["message"], "An image can be at most 10 MB.");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "refused only after {:?}",
        started.elapsed()
    );
    drop(reader);

    // No `content-length` (chunked) and more than the limit: cut off at the limit.
    let mut stream = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(TIMEOUT)).unwrap();
    write!(
        stream,
        "POST /api/v2/attachments HTTP/1.1\r\nHost: {host}\r\nAuthorization: {auth}\r\n{MARKER_HEADER}: 1\r\n{THREAD_HEADER}: {codex}\r\n{NAME_HEADER}: chunked.png\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let first = images::png_len(10, 10, 64 * 1024);
    let chunk = vec![0u8; 64 * 1024];
    let mut sent = 0usize;
    let write_chunk = |stream: &mut TcpStream, data: &[u8]| -> bool {
        let head = format!("{:x}\r\n", data.len());
        stream.write_all(head.as_bytes()).is_ok()
            && stream.write_all(data).is_ok()
            && stream.write_all(b"\r\n").is_ok()
    };
    if write_chunk(&mut stream, &first) {
        sent += first.len();
        while sent <= 10 * 1024 * 1024 + 64 * 1024 && write_chunk(&mut stream, &chunk) {
            sent += chunk.len();
        }
    }
    let _ = stream.write_all(b"0\r\n\r\n");
    let mut reader = BufReader::new(stream);
    let (status, _) = read_response_head(&mut reader);
    assert_eq!(status, 413);

    // A `content-length` smaller than the body: only that many bytes are the image.
    let png = images::png(10, 10);
    let mut longer = png.clone();
    longer.extend_from_slice(&[0xAB; 100]);
    let len = png.len().to_string();
    let lying = upload(
        srv.port,
        Some(&codex),
        Some("short.png"),
        &[("Content-Length", &len)],
        &longer,
    );
    assert_eq!(lying.status, 200);
    let att = lying.json()["result"]["attachment"].clone();
    assert_eq!(att["bytes"], png.len());
    let path = srv
        .engine
        .with_store(|s| s.attachment_path(att["id"].as_str().unwrap()))
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), png);
}

#[test]
fn a_third_upload_at_the_same_time_is_busy() {
    let srv = ServerHarness::with_images(None);
    let folder = tempdir().unwrap();
    let project = srv.engine.add_project(folder.path()).unwrap();
    let codex = image_thread(&srv.engine, &project.id, Agent::Codex);
    let host = format!("127.0.0.1:{}", srv.port);
    let auth = format!("Bearer {TOKEN}");
    let png = images::png(10, 10);

    // Two uploads whose bodies never finish arriving, started one after the other. Each asks
    // `Expect: 100-continue`: the server says "100 Continue" only once the route reads the body,
    // which is after it took the upload's slot. So when both have heard it, both slots are held,
    // before anything else is sent.
    let held: Vec<TcpStream> = (0..2)
        .map(|i| {
            let mut stream = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            write!(
                stream,
                "POST /api/v2/attachments HTTP/1.1\r\nHost: {host}\r\nAuthorization: {auth}\r\n{MARKER_HEADER}: 1\r\n{THREAD_HEADER}: {codex}\r\n{NAME_HEADER}: held-{i}.png\r\nContent-Length: 4096\r\nExpect: 100-continue\r\n\r\n"
            )
            .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut status_line = String::new();
            reader.read_line(&mut status_line).unwrap();
            assert!(
                status_line.starts_with("HTTP/1.1 100"),
                "held upload {i} was not taken: {status_line:?}"
            );
            let mut blank = String::new();
            reader.read_line(&mut blank).unwrap();
            assert_eq!(blank, "\r\n");
            stream.write_all(&png[..10]).unwrap();
            stream
        })
        .collect();

    // A probe that adds nothing: a slot is taken before the body is read, so a free slot answers
    // the probe with the type refusal (400) and a full one with `busy` (503). The thread's budget
    // of unsent images is never touched.
    let probe = || {
        let answer = upload(srv.port, Some(&codex), Some("probe.pdf"), &[], images::PDF);
        match answer.status {
            503 => {
                assert_eq!(error_of(&answer).0, "busy");
                true
            }
            400 => {
                assert_eq!(
                    error_of(&answer).1,
                    "Only PNG, JPEG, GIF and WebP images can be added."
                );
                false
            }
            other => panic!(
                "unexpected probe answer {other}: {:?}",
                String::from_utf8_lossy(&answer.body)
            ),
        }
    };

    // Both hold their slots: a third upload is busy at once, a probe or a real image alike.
    assert!(probe(), "a third upload was not busy");
    let third = upload(srv.port, Some(&codex), Some("third.png"), &[], &png);
    assert_eq!(third.status, 503);
    assert_eq!(error_of(&third).0, "busy");

    // The slots free once those uploads end; then a real image is added.
    drop(held);
    let deadline = Instant::now() + TIMEOUT;
    while probe() {
        assert!(Instant::now() < deadline, "the upload slots never freed");
        std::thread::sleep(Duration::from_millis(20));
    }
    let again = upload(srv.port, Some(&codex), Some("again.png"), &[], &png);
    assert_eq!(
        again.status,
        200,
        "{:?}",
        String::from_utf8_lossy(&again.body)
    );
    // Nothing but that one image was added to the thread.
    let kept: Vec<_> = std::fs::read_dir(srv._dir.path().join("attachments").join(&codex))
        .unwrap()
        .collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
}

#[test]
fn a_device_uploads_only_to_threads_it_may_see() {
    let gate: Arc<dyn Gate> = Arc::new(DeviceGate {
        device_id: "phone-1".to_owned(),
    });
    let srv = ServerHarness::with_images(Some(gate));
    let hidden_dir = tempdir().unwrap();
    let phone_dir = tempdir().unwrap();
    let hidden = srv.engine.add_project(hidden_dir.path()).unwrap();
    let open = srv.engine.add_project(phone_dir.path()).unwrap();
    srv.engine.set_project_phone(&open.id, true).unwrap();
    let t_hidden = image_thread(&srv.engine, &hidden.id, Agent::Codex);
    let t_open = image_thread(&srv.engine, &open.id, Agent::Codex);
    let png = images::png(10, 10);

    let refused = upload(srv.port, Some(&t_hidden), Some("a.png"), &[], &png);
    assert_eq!(refused.status, 404);
    let ok = upload(srv.port, Some(&t_open), Some("a.png"), &[], &png);
    assert_eq!(ok.status, 200);
}

/// A gate whose caller is the device named by the request's cookie.
struct CookieDevices;

impl Gate for CookieDevices {
    fn caller(&self, head: &Head<'_>) -> Result<Caller, Refusal> {
        Ok(Caller::Device {
            id: head.cookie.unwrap_or("none").to_owned(),
        })
    }
}

#[test]
fn uploads_share_one_budget_of_bytes_and_a_full_one_leaves_calls_their_room() {
    let srv = ServerHarness::with_images(Some(Arc::new(CookieDevices)));
    let folder = tempdir().unwrap();
    let project = srv.engine.add_project(folder.path()).unwrap();
    srv.engine.set_project_phone(&project.id, true).unwrap();
    let codex = image_thread(&srv.engine, &project.id, Agent::Codex);
    let host = format!("127.0.0.1:{}", srv.port);
    let largest = relay_agents::images::MAX_IMAGE_BYTES;

    // Two devices, two of the largest images each, whose bodies never finish: when each has heard
    // "100 Continue" (said once the route reads the body, after it reserved the bytes), all the
    // budget is held.
    let held: Vec<TcpStream> = ["a", "a", "b", "b"]
        .iter()
        .enumerate()
        .map(|(i, device)| {
            let mut stream = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            write!(
                stream,
                "POST /api/v2/attachments HTTP/1.1\r\nHost: {host}\r\nCookie: {device}\r\n{MARKER_HEADER}: 1\r\n{THREAD_HEADER}: {codex}\r\n{NAME_HEADER}: held-{i}.png\r\nContent-Length: {largest}\r\nExpect: 100-continue\r\n\r\n"
            )
            .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut status_line = String::new();
            reader.read_line(&mut status_line).unwrap();
            assert!(
                status_line.starts_with("HTTP/1.1 100"),
                "held upload {i} was not taken: {status_line:?}"
            );
            stream
        })
        .collect();

    // A third device's small image finds no room; its call does.
    let png = images::png(10, 10);
    let as_c = |path: &str, extra: &[(&str, &str)], body: &[u8]| {
        let mut headers: Vec<(&str, &str)> =
            vec![("Host", &host), ("Cookie", "c"), (MARKER_HEADER, "1")];
        headers.extend_from_slice(extra);
        send_http(srv.port, "POST", path, &headers, body)
    };
    let image = |name: &str| {
        as_c(
            "/api/v2/attachments",
            &[(THREAD_HEADER, &codex), (NAME_HEADER, name)],
            &png,
        )
    };
    let busy = image("small.png");
    assert_eq!(busy.status, 503);
    assert_eq!(error_of(&busy).0, "busy");
    busy.assert_security_headers();
    let state = json!({ "method": "state.get", "params": {} }).to_string();
    let call = as_c("/api/v2/call", &[], state.as_bytes());
    assert_eq!(call.status, 200);

    // The bytes come back when those uploads end.
    drop(held);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let answer = image("again.png");
        if answer.status == 200 {
            break;
        }
        assert_eq!(answer.status, 503);
        assert!(
            Instant::now() < deadline,
            "the upload bytes never came back"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The thread's state and turn as `state.get` over HTTP reads them.
fn thread_turn(port: u16, thread_id: &str) -> (String, i64) {
    let state = call(port, "state.get", json!({})).json();
    let thread = state["result"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|thread| thread["id"] == thread_id)
        .cloned()
        .unwrap();
    (
        thread["state"].as_str().unwrap().to_owned(),
        thread["turn"].as_i64().unwrap(),
    )
}

#[test]
fn a_search_result_opens_its_thread_at_the_match_over_http() {
    let srv = ServerHarness::with_token_gate();
    let proj_dir = tempdir().unwrap();
    let project_id = call(
        srv.port,
        "project.add",
        json!({ "path": proj_dir.path().to_string_lossy() }),
    )
    .json()["result"]["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let thread_id = call(
        srv.port,
        "thread.create",
        json!({ "projectId": project_id, "agent": "claude", "access": "edit" }),
    )
    .json()["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Five turns of the owner's message and the agent's answer, each with its summary.
    for turn in 1..=5 {
        let words = if turn == 2 {
            "the Needle hides here"
        } else {
            "plain words"
        };
        let sent = call(
            srv.port,
            "thread.send",
            json!({
                "id": thread_id,
                "clientMsgId": format!("msg-search-{turn}"),
                "text": format!("say {words} {turn}")
            }),
        );
        assert_eq!(sent.status, 200);
        let deadline = Instant::now() + TIMEOUT;
        while thread_turn(srv.port, &thread_id) != ("idle".to_owned(), turn) {
            assert!(Instant::now() < deadline, "turn {turn} did not end");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    let found = call(srv.port, "search", json!({ "query": "NEEDLE hides" })).json();
    let messages = found["result"]["messages"].as_array().unwrap();
    // The answer first, then the owner's message that asked for it.
    assert_eq!(messages.len(), 2, "{found}");
    assert_eq!(messages[0]["snippet"], "the Needle hides here 2");
    assert_eq!(messages[1]["snippet"], "say the Needle hides here 2");
    assert_eq!(messages[0]["threadId"], thread_id.as_str());
    let item_id = messages[1]["itemId"].as_str().unwrap();

    // The page that holds the match, with more on both sides.
    let page = call(
        srv.port,
        "thread.open",
        json!({ "id": thread_id, "around": item_id, "limit": 3 }),
    )
    .json();
    let result = &page["result"];
    let ids: Vec<&str> = result["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[1], item_id, "the match sits in the middle: {page}");
    assert_eq!(result["more"], true);
    assert_eq!(result["moreAfter"], true);

    // Over HTTP a caller names no subscription: its focus is accepted and changes nothing.
    let focus = call(srv.port, "thread.focus", json!({ "id": thread_id }));
    assert_eq!(focus.status, 200);
    assert_eq!(focus.json()["result"], json!({}));
    assert!(!srv.engine.in_focus(&thread_id));
}
