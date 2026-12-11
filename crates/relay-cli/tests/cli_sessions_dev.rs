//! Integration tests for the hidden `relay __sessions-dev` command.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use relay_agents::devices::DeviceFiles;
use relay_agents::http::MARKER_HEADER;
use relay_agents::store::Store as SessionsStore;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::tempdir;

fn post_call(port: u16, token: &str, method: &str, params: Value) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let body = json!({ "method": method, "params": params }).to_string();
    write!(
        stream,
        "POST /api/v2/call HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n{MARKER_HEADER}: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    stream.flush().unwrap();

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line).unwrap();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("invalid status line: {status_line:?}"));

    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().ok();
        }
    }
    let mut bytes = Vec::new();
    if let Some(len) = content_length {
        bytes.resize(len, 0);
        reader.read_exact(&mut bytes).unwrap();
    } else {
        reader.read_to_end(&mut bytes).unwrap();
    }
    let parsed: Value = serde_json::from_slice(&bytes).unwrap();
    (status, parsed)
}

/// Holds a started server and ends it when dropped, also when an assertion fails first.
struct EndOnDrop(Child);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn sessions_dev_is_hidden_from_help_and_refuses_relay_data_folder() {
    let tmp = tempdir().unwrap();
    let relay_home = tmp.path().join("Relay");
    std::fs::create_dir_all(&relay_home).unwrap();

    let help = Command::new(env!("CARGO_BIN_EXE_relay"))
        .arg("help")
        .env("RELAY_HOME", &relay_home)
        .env("RELAY_LANG", "en")
        .output()
        .unwrap();
    assert!(help.status.success());
    let help_out = String::from_utf8_lossy(&help.stdout);
    assert!(
        !help_out.contains("__sessions-dev"),
        "hidden command must not appear in help:\n{help_out}"
    );

    // Exact Relay data folder is refused.
    let same_dir = Command::new(env!("CARGO_BIN_EXE_relay"))
        .args(["__sessions-dev", "--fake", "--data"])
        .arg(&relay_home)
        .env("RELAY_HOME", &relay_home)
        .output()
        .unwrap();
    assert_eq!(same_dir.status.code(), Some(2));
    assert!(!relay_home.join("sessions.db").exists());

    // A folder inside Relay's data folder is also refused.
    let nested = relay_home.join("sessions");
    let inside = Command::new(env!("CARGO_BIN_EXE_relay"))
        .args(["__sessions-dev", "--fake", "--data"])
        .arg(&nested)
        .env("RELAY_HOME", &relay_home)
        .output()
        .unwrap();
    assert_eq!(inside.status.code(), Some(2));
    assert!(!nested.exists());
}

#[test]
fn sessions_dev_starts_on_free_port_answers_state_get_and_stops_on_sigterm() {
    let tmp = tempdir().unwrap();
    let relay_home = tmp.path().join("Relay");
    let dev_data = tmp.path().join("sessions-dev-data");
    std::fs::create_dir_all(&relay_home).unwrap();

    let mut server = EndOnDrop(
        Command::new(env!("CARGO_BIN_EXE_relay"))
            .args(["__sessions-dev", "--fake", "--data"])
            .arg(&dev_data)
            .env("RELAY_HOME", &relay_home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let child = &mut server.0;

    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut first_line = String::new();
    let n = stdout.read_line(&mut first_line).unwrap();
    if n == 0 {
        let mut stderr = String::new();
        let _ = child.stderr.take().unwrap().read_to_string(&mut stderr);
        let status = child.wait().unwrap();
        panic!("__sessions-dev exited early ({status:?}) with stderr: {stderr}");
    }
    let line = first_line.trim();
    let parts: Vec<&str> = line.split_whitespace().collect();
    assert_eq!(
        parts.len(),
        3,
        "expected `sessions-dev http://127.0.0.1:<port> <token>`, got: {line:?}"
    );
    assert_eq!(parts[0], "sessions-dev");
    let port_str = parts[1]
        .strip_prefix("http://127.0.0.1:")
        .unwrap_or_else(|| panic!("unexpected url: {}", parts[1]));
    let port: u16 = port_str.parse().unwrap();
    assert!(port > 0);
    let token = parts[2];
    assert!(!token.is_empty());

    // `state.get` answers 200 with the printed token.
    let (status, body) = post_call(port, token, "state.get", json!({}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["result"]["projects"], json!([]));
    assert_eq!(body["result"]["threads"], json!([]));
    assert_eq!(body["result"]["cursor"]["seq"], json!(0));
    assert!(
        body["result"]["cursor"]["epoch"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    // `--fake` registers all three agents.
    let (agents_status, agents_body) = post_call(port, token, "agents.get", json!({}));
    assert_eq!(agents_status, 200, "{agents_body}");
    let agents = agents_body["result"]["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 3);
    assert!(agents.iter().all(|a| a["available"] == true));

    // Terminate cleanly on SIGTERM (Unix) or kill (Windows).
    #[cfg(unix)]
    {
        // SAFETY: sending SIGTERM to the child process we just spawned.
        let rc = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        assert_eq!(rc, 0, "failed to send SIGTERM to __sessions-dev");
    }
    #[cfg(not(unix))]
    {
        child.kill().unwrap();
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    #[cfg_attr(not(unix), allow(unused_variables))]
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("relay __sessions-dev did not exit promptly after SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(20));
    };

    #[cfg(unix)]
    assert_eq!(
        status.code(),
        Some(0),
        "expected clean exit code 0 after SIGTERM, got {status:?}"
    );

    // After clean shutdown, the sessions store lock has been released.
    let reopened = SessionsStore::open(&dev_data, LockBy::Cli);
    assert!(
        reopened.is_ok(),
        "sessions store remained locked after shutdown: {:?}",
        reopened.err()
    );
}

/// `GET path` with `extra` headers; the status and the body.
fn get(port: u16, path: &str, extra: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra}Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    let _ = BufReader::new(stream).read_to_string(&mut answer);
    let status = answer
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("invalid answer: {answer:?}"));
    let body = answer
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, body)
}

#[test]
fn sessions_dev_with_a_phone_page_serves_it_behind_the_device_gate_on_a_second_loopback_port() {
    let tmp = tempdir().unwrap();
    let relay_home = tmp.path().join("Relay");
    let dev_data = tmp.path().join("sessions-dev-data");
    let page = tmp.path().join("dist");
    std::fs::create_dir_all(&relay_home).unwrap();
    std::fs::create_dir_all(page.join("assets")).unwrap();
    std::fs::write(page.join("phone.html"), "<title>phone</title>").unwrap();
    std::fs::write(page.join("index.html"), "<title>desktop</title>").unwrap();
    std::fs::write(page.join("assets/phone-AbCd1234.js"), "phone()").unwrap();
    std::fs::write(
        page.join("phone-assets.json"),
        r#"{"version":1,"entry":"phone.html","files":[{"path":"assets/phone-AbCd1234.js","hashed":true}]}"#,
    )
    .unwrap();

    let mut server = EndOnDrop(
        Command::new(env!("CARGO_BIN_EXE_relay"))
            .args(["__sessions-dev", "--fake", "--data"])
            .arg(&dev_data)
            .arg("--phone")
            .arg(&page)
            .env("RELAY_HOME", &relay_home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let child = &mut server.0;
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    let mut second = String::new();
    stdout.read_line(&mut first).unwrap();
    stdout.read_line(&mut second).unwrap();
    let first: Vec<&str> = first.split_whitespace().collect();
    let token = first[2].to_owned();
    let desktop_port: u16 = first[1]
        .strip_prefix("http://127.0.0.1:")
        .unwrap()
        .parse()
        .unwrap();
    let second: Vec<&str> = second.split_whitespace().collect();
    assert_eq!(second.len(), 3, "{second:?}");
    assert_eq!(second[0], "sessions-dev-phone");
    let phone_port: u16 = second[1]
        .strip_prefix("http://127.0.0.1:")
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(phone_port, desktop_port);
    let devices = std::path::PathBuf::from(second[2]);
    assert!(
        devices.ends_with("sessions-dev-data/devices"),
        "{devices:?}"
    );

    // The page and its listed file; nothing else of the build.
    assert_eq!(
        get(phone_port, "/", ""),
        (200, "<title>phone</title>".into())
    );
    assert_eq!(get(phone_port, "/pair", "").0, 200);
    assert_eq!(get(phone_port, "/assets/phone-AbCd1234.js", "").0, 200);
    assert_ne!(get(phone_port, "/index.html", "").0, 200);
    // The desktop's token is nothing to the device gate; a paired device's cookie is.
    let marker = format!("{MARKER_HEADER}: 1\r\n");
    assert_eq!(
        get(
            phone_port,
            "/api/v2/state",
            &format!("{marker}Authorization: Bearer {token}\r\n")
        )
        .0,
        401
    );
    let files = DeviceFiles::new(&devices, LockBy::Cli);
    let code = files.new_pairing(relay_core::clock::now_ms()).unwrap();
    let paired = files
        .pair(
            &code,
            "Test phone",
            relay_core::clock::now_ms(),
            None,
            Some(false),
        )
        .unwrap()
        .unwrap();
    let (status, _) = post_device_call(phone_port, &paired.cookie, "state.get", json!({}));
    assert_eq!(status, 200);
    // The desktop's side answers as before.
    assert_eq!(
        post_call(desktop_port, &token, "state.get", json!({})).0,
        200
    );
}

/// A call as the paired device whose cookie value is `cookie`.
fn post_device_call(port: u16, cookie: &str, method: &str, params: Value) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let body = json!({ "method": method, "params": params }).to_string();
    write!(
        stream,
        "POST /api/v2/call HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nCookie: relay_device={cookie}\r\n{MARKER_HEADER}: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    let _ = BufReader::new(stream).read_to_string(&mut answer);
    let status = answer
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_default();
    let body = answer.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    // A chunked body, if any, is not parsed: the status is what is checked.
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}
