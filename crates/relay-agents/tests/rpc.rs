//! Integration tests for `relay_agents::providers::rpc`.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use relay_agents::env::Env;
use relay_agents::provider::Stop;
use relay_agents::providers::rpc::{
    Dialect, INCOMING_QUEUE_CAPACITY, Incoming, RpcClient, RpcError, SKIPPED_LINE_MAX_CHARS,
    stop_cuts_writes,
};
use serde_json::{Value, json};

/// Generous wait for messages that normally arrive at once so tests never flake under load.
const WAIT: Duration = Duration::from_secs(30);

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn base_env() -> Env {
    Env::from([(
        "PATH".to_owned(),
        "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".to_owned(),
    )])
}

fn process_alive(pid: &str) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[test]
fn response_resolves_while_queue_is_full_and_all_5000_notifications_arrive() {
    let temp = tempfile::tempdir().unwrap();
    let script = write_script(
        temp.path(),
        "burst.py",
        r#"#!/usr/bin/env python3
import json, sys

req = json.loads(sys.stdin.readline())
# Fill the bounded queue completely (4096 unread notifications),
# then send the response, then emit 904 more notifications (5000 total).
for i in range(4096):
    sys.stdout.write(json.dumps({"method": "tick", "params": {"n": i}}) + "\n")
sys.stdout.write(json.dumps({"id": req["id"], "result": {"ok": True}}) + "\n")
sys.stdout.flush()
for i in range(4096, 5000):
    sys.stdout.write(json.dumps({"method": "tick", "params": {"n": i}}) + "\n")
sys.stdout.flush()
# Stay open until stdin closes.
sys.stdin.read()
"#,
    );

    let client = RpcClient::spawn(&script, &[], temp.path(), base_env(), Dialect::Bare).unwrap();

    // Response must resolve before we read a single notification, even with 4096 queued
    // and 5000 total unread notifications emitted by the child.
    let result = client
        .request("ping", json!({}), WAIT)
        .expect("response must not be held up by unread notifications");
    assert_eq!(result, json!({ "ok": true }));

    // Every single one of the 5000 notifications must arrive in order, none dropped.
    for expected in 0..5000u64 {
        match client.next(WAIT) {
            Incoming::Notification { method, params } => {
                assert_eq!(method, "tick");
                assert_eq!(params["n"], expected);
            }
            other => panic!("expected notification {expected}, got {other:?}"),
        }
    }

    client.close();
}

#[test]
fn reader_blocks_at_4096_without_dropping_and_unblocks_on_drain() {
    let temp = tempfile::tempdir().unwrap();
    let script = write_script(
        temp.path(),
        "backpressure.py",
        r#"#!/usr/bin/env python3
import json, sys

req = json.loads(sys.stdin.readline())
# Send 5000 notifications BEFORE the response so the reader hits the 4096 bound.
for i in range(5000):
    sys.stdout.write(json.dumps({"method": "event", "params": {"i": i}}) + "\n")
sys.stdout.write(json.dumps({"id": req["id"], "result": {"after": 5000}}) + "\n")
sys.stdout.flush()
sys.stdin.read()
"#,
    );

    let client =
        Arc::new(RpcClient::spawn(&script, &[], temp.path(), base_env(), Dialect::Bare).unwrap());

    let req_client = Arc::clone(&client);
    let req_handle = thread::spawn(move || req_client.request("slow", json!({}), WAIT));

    // Wait briefly so the reader fills the 4096 queue and blocks on item 4097.
    thread::sleep(Duration::from_millis(100));
    assert_eq!(INCOMING_QUEUE_CAPACITY, 4096);

    // Drain notifications; once space opens, the reader finishes and resolves the response.
    for expected in 0..5000u64 {
        match client.next(WAIT) {
            Incoming::Notification { method, params } => {
                assert_eq!(method, "event");
                assert_eq!(params["i"], expected);
            }
            other => panic!("expected notification {expected}, got {other:?}"),
        }
    }

    let result = req_handle.join().unwrap().unwrap();
    assert_eq!(result, json!({ "after": 5000 }));
    client.close();
}

#[test]
fn oversized_line_closes_client_and_fails_waiting_requests() {
    let temp = tempfile::tempdir().unwrap();
    let script = write_script(
        temp.path(),
        "oversized.py",
        r#"#!/usr/bin/env python3
import sys
sys.stdin.readline()
# Write a >16 MiB line without answering the request.
sys.stdout.write('{"method":"huge","params":{"blob":"' + ('a' * (16 * 1024 * 1024 + 64)) + '"}}\n')
sys.stdout.flush()
sys.stdin.read()
"#,
    );

    let client = RpcClient::spawn(&script, &[], temp.path(), base_env(), Dialect::Bare).unwrap();
    let err = client
        .request("wait", json!({}), WAIT)
        .expect_err("oversized line must fail pending request");
    match err {
        RpcError::Closed(reason) => {
            assert!(
                reason.contains("longer than"),
                "expected line-length reason, got: {reason}"
            );
        }
        other => panic!("expected Closed error, got {other:?}"),
    }

    match client.next(WAIT) {
        Incoming::Closed(reason) => {
            assert!(
                reason.contains("longer than"),
                "expected line-length reason in queue Closed, got: {reason}"
            );
        }
        other => panic!("expected Incoming::Closed, got {other:?}"),
    }
}

#[test]
fn non_rpc_lines_are_skipped_without_closing_and_tracked_for_diagnostics() {
    let temp = tempfile::tempdir().unwrap();
    let long_tail = "x".repeat(250);
    let long_obj = format!(r#"{{"log":"{long_tail}"}}"#);
    let script = write_script(
        temp.path(),
        "noise.py",
        &format!(
            r#"#!/usr/bin/env python3
import json, sys

# Emit a startup banner, non-object JSON values, and JSON objects without method or id.
sys.stdout.write("WARNING: startup banner line\n")
sys.stdout.write("[1, 2, 3]\n")
sys.stdout.write('"just a string"\n')
sys.stdout.write("42\n")
sys.stdout.write('{{"id": null, "note": "null id"}}\n')
sys.stdout.write({long_obj:?} + "\n")
sys.stdout.write(json.dumps({{"method": "ready", "params": {{"ok": True}}}}) + "\n")
sys.stdout.flush()

req = json.loads(sys.stdin.readline())
sys.stdout.write(json.dumps({{"id": req["id"], "result": {{"pong": True}}}}) + "\n")
sys.stdout.flush()
sys.stdin.read()
"#
        ),
    );

    let client = RpcClient::spawn(&script, &[], temp.path(), base_env(), Dialect::Bare).unwrap();

    match client.next(WAIT) {
        Incoming::Notification { method, params } => {
            assert_eq!(method, "ready");
            assert_eq!(params, json!({ "ok": true }));
        }
        other => panic!("expected ready notification after skipped noise, got {other:?}"),
    }

    let res = client
        .request("ping", json!({}), WAIT)
        .expect("client must stay open after skipping non-RPC lines");
    assert_eq!(res, json!({ "pong": true }));
    assert!(!client.is_closed());

    let skipped = client.skipped_lines();
    assert_eq!(skipped.count, 6);
    let last = skipped.last.expect("last skipped line must be recorded");
    assert_eq!(last.chars().count(), SKIPPED_LINE_MAX_CHARS);
    assert_eq!(
        last,
        long_obj
            .chars()
            .take(SKIPPED_LINE_MAX_CHARS)
            .collect::<String>()
    );

    client.close();
}

#[test]
fn child_dying_mid_request_fails_request_and_closes_queue() {
    let temp = tempfile::tempdir().unwrap();
    let script = write_script(
        temp.path(),
        "dies.sh",
        r#"#!/bin/sh
IFS= read -r _line
echo "fatal crash on stderr" >&2
exit 42
"#,
    );

    let client = RpcClient::spawn(&script, &[], temp.path(), base_env(), Dialect::Bare).unwrap();
    let err = client
        .request("do_work", json!({}), WAIT)
        .expect_err("dying child must fail waiting request");
    match err {
        RpcError::Closed(reason) => {
            assert!(
                reason.contains("fatal crash on stderr"),
                "expected stderr detail in reason: {reason}"
            );
        }
        other => panic!("expected Closed, got {other:?}"),
    }

    match client.next(WAIT) {
        Incoming::Closed(reason) => {
            assert!(reason.contains("fatal crash on stderr"), "{reason}");
        }
        other => panic!("expected Incoming::Closed, got {other:?}"),
    }
}

#[test]
fn server_request_ids_are_echoed_unchanged_and_dialects_toggle_jsonrpc_member() {
    for dialect in [Dialect::Bare, Dialect::JsonRpc2] {
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("seen.jsonl");
        let script = write_script(
            temp.path(),
            "echo_ids.py",
            &format!(
                r#"#!/usr/bin/env python3
import json, sys

log = open({:?}, "a")
def take():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    log.write(line)
    log.flush()
    return json.loads(line)

# Wait for client notify first.
take()
# Send a string-id request and an integer-id request.
sys.stdout.write(json.dumps({{"id": "str-42", "method": "ask/one", "params": {{"k": 1}}}}) + "\n")
sys.stdout.write(json.dumps({{"id": 7, "method": "ask/two", "params": {{"k": 2}}}}) + "\n")
sys.stdout.flush()

r1 = take()
r2 = take()

# Wait for final client request and confirm we received both replies.
final_req = take()
sys.stdout.write(json.dumps({{"id": final_req["id"], "result": {{"r1_id": r1["id"], "r2_id": r2["id"]}}}}) + "\n")
sys.stdout.flush()
sys.stdin.read()
"#,
                log.to_string_lossy()
            ),
        );

        let client = RpcClient::spawn(&script, &[], temp.path(), base_env(), dialect).unwrap();
        client.notify("initialized", Value::Null).unwrap();

        let Incoming::Request {
            id: id1,
            method: m1,
            params: p1,
        } = client.next(WAIT)
        else {
            panic!("expected first server request");
        };
        assert_eq!(id1, json!("str-42"));
        assert_eq!(m1, "ask/one");
        assert_eq!(p1, json!({ "k": 1 }));
        client.respond(id1, json!({ "ok": true })).unwrap();

        let Incoming::Request {
            id: id2,
            method: m2,
            params: p2,
        } = client.next(WAIT)
        else {
            panic!("expected second server request");
        };
        assert_eq!(id2, json!(7));
        assert_eq!(m2, "ask/two");
        assert_eq!(p2, json!({ "k": 2 }));
        client.respond_error(id2, -32601, "nope").unwrap();

        let res = client.request("done", json!({ "x": 1 }), WAIT).unwrap();
        assert_eq!(res["r1_id"], json!("str-42"));
        assert_eq!(res["r2_id"], json!(7));
        client.close();

        let lines: Vec<Value> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 4);
        // initialized had null params -> params omitted.
        assert!(lines[0].get("params").is_none());
        // Check ids preserved strictly by type.
        assert!(lines[1]["id"].is_string());
        assert_eq!(lines[1]["id"], "str-42");
        assert!(lines[2]["id"].is_i64());
        assert_eq!(lines[2]["id"], 7);
        assert_eq!(lines[2]["error"]["code"], -32601);
        assert_eq!(lines[2]["error"]["message"], "nope");

        for line in &lines {
            match dialect {
                Dialect::Bare => assert!(
                    line.get("jsonrpc").is_none(),
                    "Bare dialect must omit jsonrpc: {line}"
                ),
                Dialect::JsonRpc2 => assert_eq!(
                    line.get("jsonrpc"),
                    Some(&json!("2.0")),
                    "JsonRpc2 dialect must include jsonrpc 2.0: {line}"
                ),
            }
        }
    }
}

#[test]
fn close_and_drop_end_entire_process_group() {
    let temp = tempfile::tempdir().unwrap();
    let parent_pid = temp.path().join("parent.pid");
    let child_pid = temp.path().join("child.pid");
    let script = write_script(
        temp.path(),
        "spawner.sh",
        &format!(
            r#"#!/bin/sh
echo $$ > "{}"
sleep 60 &
echo $! > "{}"
printf '{{"method":"ready","params":{{}}}}\n'
while IFS= read -r _line; do :; done
sleep 60
"#,
            parent_pid.display(),
            child_pid.display()
        ),
    );

    let client = RpcClient::spawn(&script, &[], temp.path(), base_env(), Dialect::Bare).unwrap();
    match client.next(WAIT) {
        Incoming::Notification { method, .. } => assert_eq!(method, "ready"),
        other => panic!("expected ready notification, got {other:?}"),
    }

    let p_pid = std::fs::read_to_string(&parent_pid).unwrap();
    let c_pid = std::fs::read_to_string(&child_pid).unwrap();
    assert!(process_alive(&p_pid), "parent should be running");
    assert!(process_alive(&c_pid), "grandchild should be running");

    let start = Instant::now();
    client.close();
    assert!(start.elapsed() < WAIT);

    // Give the kernel a brief moment to reap signals if needed.
    let deadline = Instant::now() + WAIT;
    while (process_alive(&p_pid) || process_alive(&c_pid)) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!process_alive(&p_pid), "parent must be gone after close()");
    assert!(
        !process_alive(&c_pid),
        "grandchild in process group must be gone after close()"
    );

    // Also verify Drop alone ends the process group without an explicit close().
    let parent_pid2 = temp.path().join("parent2.pid");
    let child_pid2 = temp.path().join("child2.pid");
    let script2 = write_script(
        temp.path(),
        "spawner2.sh",
        &format!(
            r#"#!/bin/sh
echo $$ > "{}"
sleep 60 &
echo $! > "{}"
printf '{{"method":"ready","params":{{}}}}\n'
sleep 60
"#,
            parent_pid2.display(),
            child_pid2.display()
        ),
    );
    let client2 = RpcClient::spawn(&script2, &[], temp.path(), base_env(), Dialect::Bare).unwrap();
    assert!(matches!(
        client2.next(WAIT),
        Incoming::Notification { method, .. } if method == "ready"
    ));
    let p_pid2 = std::fs::read_to_string(&parent_pid2).unwrap();
    let c_pid2 = std::fs::read_to_string(&child_pid2).unwrap();
    drop(client2);
    let deadline = Instant::now() + WAIT;
    while (process_alive(&p_pid2) || process_alive(&c_pid2)) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!process_alive(&p_pid2), "parent must be gone after Drop");
    assert!(
        !process_alive(&c_pid2),
        "grandchild must be gone after Drop"
    );
}

/// Kills a process when dropped, so a failed assertion leaves nothing running.
struct KillOnDrop(String);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = std::process::Command::new("/bin/kill")
            .args(["-9", self.0.trim()])
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[test]
fn close_ends_a_child_that_stopped_reading_while_a_write_to_it_blocks() {
    let temp = tempfile::tempdir().unwrap();
    let pid_file = temp.path().join("deaf.pid");
    let script = write_script(
        temp.path(),
        "deaf.sh",
        &format!(
            "#!/bin/sh\necho $$ > \"{}\"\nexec sleep 30\n",
            pid_file.display()
        ),
    );
    let client =
        Arc::new(RpcClient::spawn(&script, &[], temp.path(), base_env(), Dialect::Bare).unwrap());
    let deadline = Instant::now() + WAIT;
    let pid = loop {
        if let Ok(pid) = std::fs::read_to_string(&pid_file)
            && !pid.trim().is_empty()
        {
            break pid.trim().to_owned();
        }
        assert!(Instant::now() < deadline, "the child did not start");
        thread::sleep(Duration::from_millis(20));
    };
    let _kill = KillOnDrop(pid.clone());

    // A message larger than the pipe holds: the write blocks, as the child never reads.
    let writer = Arc::clone(&client);
    let writing = thread::spawn(move || writer.notify("big", json!({ "x": "y".repeat(4 << 20) })));
    thread::sleep(Duration::from_millis(300));
    assert!(!writing.is_finished(), "the write did not block");

    let closer = Arc::clone(&client);
    let (closed_tx, closed_rx) = std::sync::mpsc::channel();
    let started = Instant::now();
    thread::spawn(move || {
        closer.close();
        let _ = closed_tx.send(());
    });
    closed_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("close() was held up by the blocked write");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert!(!process_alive(&pid), "the child is still running");

    // The blocked write fails because the pipe is gone.
    assert!(writing.join().unwrap().is_err());
}

/// Starts a child that never reads its input, and waits until it runs. Returns the client and
/// the child's PID (killed when the guard drops).
fn deaf_child(temp: &Path) -> (Arc<RpcClient>, KillOnDrop, String) {
    let pid_file = temp.join("deaf.pid");
    let script = write_script(
        temp,
        "deaf.sh",
        &format!(
            "#!/bin/sh\necho $$ > \"{}\"\nexec sleep 30\n",
            pid_file.display()
        ),
    );
    let deadline = Instant::now() + WAIT;
    // A process another test starts at the moment the script is written may hold it open for
    // writing until it runs its own program ("text file busy"): try again until it can be run.
    let client = loop {
        match RpcClient::spawn(&script, &[], temp, base_env(), Dialect::Bare) {
            Err(error)
                if error.raw_os_error() == Some(libc::ETXTBSY) && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(20));
            }
            spawned => break Arc::new(spawned.unwrap()),
        }
    };
    let pid = loop {
        if let Ok(pid) = std::fs::read_to_string(&pid_file)
            && !pid.trim().is_empty()
        {
            break pid.trim().to_owned();
        }
        assert!(Instant::now() < deadline, "the child did not start");
        thread::sleep(Duration::from_millis(20));
    };
    (client, KillOnDrop(pid.clone()), pid)
}

#[test]
fn a_request_the_child_never_reads_is_handed_over_at_once_and_closes_the_client_at_its_deadline() {
    let temp = tempfile::tempdir().unwrap();
    let (client, _kill, pid) = deaf_child(temp.path());
    client.set_write_timeout(Duration::from_millis(500));

    // Larger than the pipe holds: its write cannot finish, but starting it does not wait.
    let started = Instant::now();
    let mut pending = client
        .start_request("big", json!({ "x": "y".repeat(4 << 20) }))
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "{:?}",
        started.elapsed()
    );

    // Waiting for its answer covers its write: past the deadline the client is closed.
    let answer = pending.wait_timeout(WAIT);
    assert!(
        matches!(&answer, Some(Err(RpcError::Closed(reason))) if reason.contains("did not read its input")),
        "{answer:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(client.is_closed());
    assert!(!process_alive(&pid), "the child is still running");
    assert!(matches!(
        client.notify("after", json!({})),
        Err(RpcError::Closed(_))
    ));
}

#[test]
fn a_notification_the_child_never_reads_fails_at_its_deadline() {
    let temp = tempfile::tempdir().unwrap();
    let (client, _kill, pid) = deaf_child(temp.path());
    client.set_write_timeout(Duration::from_millis(500));

    let started = Instant::now();
    let written = client.notify("big", json!({ "x": "y".repeat(4 << 20) }));
    assert!(matches!(written, Err(RpcError::Closed(_))), "{written:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(client.is_closed());
    assert!(!process_alive(&pid), "the child is still running");
}

#[test]
fn stop_cuts_short_the_wait_for_a_write_the_child_never_reads() {
    let temp = tempfile::tempdir().unwrap();
    let (client, _kill, pid) = deaf_child(temp.path());
    let stop = Stop::new();

    let writer = Arc::clone(&client);
    let writer_stop = stop.clone();
    let writing = thread::spawn(move || {
        let _cut = stop_cuts_writes(&writer_stop);
        writer.notify("big", json!({ "x": "y".repeat(4 << 20) }))
    });
    thread::sleep(Duration::from_millis(300));
    assert!(!writing.is_finished(), "the write did not block");

    let started = Instant::now();
    stop.set();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !writing.is_finished() {
        assert!(Instant::now() < deadline, "Stop did not end the wait");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(writing.join().unwrap(), Err(RpcError::Stopped));

    // A write made after Stop on such a thread is handed over without waiting.
    let after = {
        let _cut = stop_cuts_writes(&stop);
        client.notify("after", json!({}))
    };
    assert_eq!(after, Err(RpcError::Stopped));
    // Without the guard, the same thread waits again (until its deadline).
    client.set_write_timeout(Duration::from_millis(200));
    assert!(matches!(
        client.notify("again", json!({})),
        Err(RpcError::Closed(_))
    ));
    assert!(!process_alive(&pid), "the child is still running");
}
