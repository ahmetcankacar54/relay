//! `relay remote pair|devices|revoke` and the engine's device gate share one set of device
//! files: a code the command makes pairs through the gate, and a device the command revokes in
//! its own process is out of a running server at its next request and its next stream batch.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use relay_agents::devices::{DeviceFiles, DeviceGate};
use relay_agents::engine::{Engine, NewThread, ThreadPatch};
use relay_agents::http::{Gate, MARKER_HEADER, PAIR_PATH, serve};
use relay_agents::model::{AccessMode, Agent};
use relay_agents::providers;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(5);

fn relay(home: &std::path::Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_relay"))
        .args(args)
        .env("RELAY_HOME", home)
        .env("RELAY_LANG", "en")
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code().unwrap_or(-1), text)
}

fn connect(port: u16) -> TcpStream {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream
}

fn read_head(reader: &mut BufReader<TcpStream>) -> (u16, Vec<String>) {
    let mut status = String::new();
    reader.read_line(&mut status).unwrap();
    let code = status.split_whitespace().nth(1).unwrap().parse().unwrap();
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            return (code, headers);
        }
        headers.push(line.trim().to_ascii_lowercase());
    }
}

/// Posts `body` and returns the status, the `Set-Cookie` value and the JSON answer.
fn post(port: u16, path: &str, cookie: Option<&str>, body: &str) -> (u16, Option<String>, Value) {
    let mut stream = connect(port);
    let cookie = cookie.map_or(String::new(), |c| format!("Cookie: {c}\r\n"));
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{MARKER_HEADER}: 1\r\n{cookie}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut reader = BufReader::new(stream);
    let (status, headers) = read_head(&mut reader);
    let set_cookie = headers
        .iter()
        .find_map(|h| h.strip_prefix("set-cookie:").map(|v| v.trim().to_owned()));
    let mut text = String::new();
    reader.read_to_string(&mut text).unwrap();
    (status, set_cookie, serde_json::from_str(&text).unwrap())
}

#[test]
fn a_code_the_command_makes_pairs_through_the_gate_and_its_revoke_reaches_a_running_server() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("Relay");
    std::fs::create_dir_all(&home).unwrap();
    let store = Store::open(&temp.path().join("sessions"), LockBy::App).unwrap();
    let engine = Engine::new(store, providers::fake(Duration::from_millis(5))).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let project = engine.add_project(folder.path()).unwrap();
    engine.set_project_phone(&project.id, true).unwrap();
    let thread = engine
        .create_thread(NewThread {
            project_id: project.id.clone(),
            agent: Agent::Claude,
            account_id: None,
            account_name: None,
            native_id: None,
            title: "Shared".to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Edit,
        })
        .unwrap()
        .id;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let files = DeviceFiles::new(home.join("remote"), LockBy::App);
    let gate: Arc<dyn Gate> = Arc::new(DeviceGate::new(&engine, files, port, None).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let server = {
        let (engine, stop) = (Arc::clone(&engine), Arc::clone(&stop));
        std::thread::spawn(move || serve(engine, gate, listener, stop))
    };

    // `relay remote pair` makes the code; the gate pairs with it.
    let (code, out) = relay(&home, &["remote", "pair"]);
    assert_eq!(code, 0, "{out}");
    let pairing = out
        .split('#')
        .nth(1)
        .map(|rest| rest.chars().take(20).collect::<String>())
        .unwrap_or_else(|| panic!("no code in {out}"));
    let body = json!({ "code": pairing, "name": "Phone" }).to_string();
    let (status, set_cookie, answer) = post(port, PAIR_PATH, None, &body);
    assert_eq!(status, 200, "{answer}");
    let id = answer["result"]["device"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let cookie = set_cookie.unwrap().split(';').next().unwrap().to_owned();
    let state = json!({ "method": "state.get", "params": {} }).to_string();
    assert_eq!(post(port, "/api/v2/call", Some(&cookie), &state).0, 200);
    let (code, out) = relay(&home, &["remote", "devices"]);
    assert_eq!(code, 0);
    assert!(out.contains(&id) && out.contains("Phone"), "{out}");

    // A stream is open when the command revokes the device in its own process.
    let mut stream = connect(port);
    write!(
        stream,
        "GET /api/v2/events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{MARKER_HEADER}: 1\r\nCookie: {cookie}\r\n\r\n"
    )
    .unwrap();
    let mut reader = BufReader::new(stream);
    assert_eq!(read_head(&mut reader).0, 200);
    let (code, out) = relay(&home, &["remote", "revoke", &id]);
    assert_eq!(code, 0, "{out}");
    engine
        .update_thread(
            &thread,
            ThreadPatch {
                title: Some("After the revoke".to_owned()),
                ..ThreadPatch::default()
            },
        )
        .unwrap();
    // The stream ends without the batch that came after the revoke.
    let until = Instant::now() + TIMEOUT;
    let mut rest = Vec::new();
    while Instant::now() < until {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 || line.trim() == "0" {
            break;
        }
        rest.push(line);
    }
    assert!(Instant::now() < until, "the stream did not end");
    assert!(!rest.concat().contains("After the revoke"));
    // And the next request is refused.
    let (status, set_cookie, _) = post(port, "/api/v2/call", Some(&cookie), &state);
    assert_eq!(status, 401);
    assert_eq!(set_cookie, None);

    stop.store(true, Ordering::SeqCst);
    server.join().unwrap().unwrap();
    engine.shutdown();
}
