//! One Antigravity turn over `agy acp`, run against a stand-in `agy` that speaks the protocol
//! lines the real one was seen to send, and records what it was sent.
#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::answer_question;
use relay_cli::agy_acp::{sessions, transcript, turn};
use relay_cli::delegate::{Agent, Listed, Live, Outcome, Request};
use relay_cli::io::Env;
use serde_json::{Value, json};

/// The stand-in agent. `AGY_MODE` picks what a prompt does; every line it reads goes to
/// `$HOME/agy.in`, its arguments to `$HOME/agy.args`.
const AGY: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys, time

home = os.environ["HOME"]
mode = os.environ.get("AGY_MODE", "plain")
with open(home + "/agy.args", "a") as f:
    f.write("\n".join(sys.argv[1:]) + "\n")
    f.write("cwd=" + os.getcwd() + "\n")
with open(home + "/agy.pid", "a") as f:
    f.write(str(os.getpid()) + "\n")
if mode == "noacp" or sys.argv[1:2] != ["acp"]:
    sys.stderr.write("unknown command: acp\n")
    sys.exit(2)

def send(message):
    message["jsonrpc"] = "2.0"
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()

def read():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    with open(home + "/agy.in", "a") as f:
        f.write(line)
    return json.loads(line)

def update(session, body):
    send({"method": "session/update", "params": {"sessionId": session, "update": body}})

def chunk(session, text):
    update(session, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})

def tool(session, name, raw, title):
    update(session, {"sessionUpdate": "tool_call", "toolCallId": "call_1", "name": name,
                     "status": "in_progress", "kind": "execute", "title": title, "rawInput": raw})

print("a banner that is not JSON", flush=True)
while True:
    m = read()
    method, params, mid = m.get("method"), m.get("params", {}), m.get("id")
    session = params.get("sessionId", "")
    if method == "initialize":
        can = {"loadSession": True, "sessionCapabilities": {"resume": {}, "load": {}, "list": {}}}
        if mode == "nolist":
            can = {"loadSession": False, "sessionCapabilities": {"resume": {}}}
        send({"id": mid, "result": {"protocolVersion": 1 if mode != "oldproto" else 0,
              "agentCapabilities": can,
              "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.25"}}})
    elif method == "session/new":
        send({"id": mid, "result": {"sessionId": "conv-new", "models": {"currentModelId": "m"}}})
        update("conv-new", {"sessionUpdate": "available_commands_update", "availableCommands": []})
    elif method == "session/resume":
        if session == "conv-old":
            send({"id": mid, "result": {"sessionId": session}})
        else:
            send({"id": mid, "error": {"code": -32603, "message": "Failed to read session " + session}})
    elif method == "session/list":
        def row(sid, cwd, title, at):
            return {"sessionId": sid, "cwd": cwd, "title": title, "updatedAt": at}
        if mode == "listhang":
            child = subprocess.Popen(["sleep", "300"])
            with open(home + "/agy.child", "w") as f:
                f.write(str(child.pid))
            while True:
                read()
        elif mode == "many":
            rows = [row("conv-%03d" % n, "/work/many", "Number %d" % n, "2026-12-01T00:%02d:%02dZ" % (n // 60, n % 60))
                    for n in range(130)]
            send({"id": mid, "result": {"sessions": rows}})
        elif "cursor" not in params:
            # The agent's order is not by time, and a conversation without a folder comes
            # with the folder the agent was started in.
            send({"id": mid, "result": {"nextCursor": "p2", "sessions": [
                row("conv-a", "/work/a", "First question", "2026-12-01T10:00:00Z"),
                row("conv-nofolder", os.getcwd(), "No folder", "2026-12-07T23:00:00Z"),
                row("conv-relative", "relative/dir", "A folder that is no path", "2026-12-07T23:00:00Z"),
                {"sessionId": "conv-nocwd", "title": "No folder at all", "updatedAt": "2026-12-07T23:00:00Z"},
                row("", "/work/a", "No id", "2026-12-07T23:00:00Z"),
            ]}})
        elif mode == "listdie":
            sys.exit(3)
        elif params["cursor"] == "p2":
            send({"id": "9", "method": "fs/read_text_file", "params": {"path": "/etc/hosts"}})
            send({"id": mid, "result": {"nextCursor": "", "sessions": [
                row("conv-b", "/work/b", "  A title\nover two\tlines " + "x" * 200, "2026-12-07T12:00:00.123+03:00"),
                row("conv-c", "/work/c", "Milliseconds", 1796515200000),
                row("conv-d", "/work/d", "No time", "yesterday"),
                row("conv-a", "/work/elsewhere", "Listed twice", "2026-12-07T23:00:00Z"),
            ]}})
        else:
            send({"id": mid, "error": {"code": -32602, "message": "Unknown cursor"}})
    elif method == "session/load" and session == "conv-history":
        def said(kind, text, **more):
            update(session, dict({"sessionUpdate": kind, "content": {"type": "text", "text": text}}, **more))
        said("user_message_chunk", "An old question that is cut away")
        said("agent_message_chunk", "An old answer that is cut away")
        for n in range(28):
            said("user_message_chunk", "Question %d" % n)
            said("agent_thought_chunk", "thinking about %d" % n)
            said("agent_message_chunk", "Answer %d" % n)
        said("user_message_chunk", "  What is ")
        said("user_message_chunk", "6 x 7?\n")
        update(session, {"sessionUpdate": "user_message_chunk", "content": {"type": "image", "data": "AAAA"}})
        said("agent_message_chunk", "Let me look. ")
        chunk("another-session", "NOT OURS")
        if mode == "loaddie":
            sys.exit(3)
        tool(session, "read_file", {"Path": "/x/a.rs"}, "File a.rs")
        said("agent_message_chunk", " ")
        said("agent_message_chunk", "It is ")
        said("agent_message_chunk", "42.")
        said("agent_message_chunk", "One id. ", messageId="m1")
        said("agent_message_chunk", "Another id.", messageId="m2")
        said("user_message_chunk", "é" * 11000)
        said("user_message_chunk", "é" * 2000 + "END")
        send({"id": mid, "result": {"sessionId": session, "models": {"currentModelId": "m"}}})
        update(session, {"sessionUpdate": "available_commands_update", "availableCommands": []})
        update(session, {"sessionUpdate": "usage_update", "used": 1, "size": 2})
    elif method == "session/load":
        if session == "conv-load-only":
            update(session, {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "old question"}})
            chunk(session, "OLD ANSWER")
            send({"id": mid, "result": {"sessionId": session}})
        else:
            send({"id": mid, "error": {"code": -32002, "message": "Session not found: " + session}})
    elif method == "session/set_mode":
        if mode == "no-modes":
            send({"id": mid, "error": {"code": -32601, "message": "Method not found"}})
        else:
            send({"id": mid, "result": {}})
    elif method == "session/set_model":
        if params.get("modelId") == "no-such-model":
            send({"id": mid, "error": {"code": -32602, "message": "Unknown model ID: no-such-model"}})
        else:
            send({"id": mid, "result": {}})
    elif method == "session/prompt":
        if mode == "plain":
            chunk(session, "Let me look. ")
            chunk("another-session", "NOT OURS")
            update(session, {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "thinking"}})
            tool(session, "read_file", {"Path": "/x/a.rs"}, "File a.rs")
            chunk(session, "The answer ")
            chunk(session, "is 42.")
            send({"id": mid, "result": {"stopReason": "end_turn"}})
        elif mode == "permission":
            raw = {"CommandLine": "date +%Y > year.txt", "BypassSandbox": os.environ.get("AGY_BYPASS") == "1"}
            tool(session, "run_command", raw, "date +%Y > year.txt")
            send({"id": "7", "method": "fs/read_text_file", "params": {"sessionId": session, "path": "/etc/hosts"}})
            read()
            options = [{"optionId": "always", "name": "Always allow", "kind": "allow_always"},
                       {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                       {"optionId": "deny", "name": "Deny", "kind": "reject_once"}]
            if os.environ.get("AGY_ONLY_ALWAYS") == "1":
                options = [options[0], options[2]]
            send({"id": "1", "method": "session/request_permission", "params": {"sessionId": session,
                  "toolCall": {"toolCallId": "call_1", "name": "run_command", "kind": "execute",
                               "status": "pending", "title": "date +%Y > year.txt", "rawInput": raw},
                  "options": options}})
            answer = read()
            outcome = answer["result"]["outcome"]
            chunk(session, "The owner chose " + outcome.get("optionId", outcome["outcome"]) + ".")
            send({"id": mid, "result": {"stopReason": "end_turn"}})
        elif mode == "die":
            chunk(session, "Half an ans")
            sys.stderr.write("boom: quota exhausted\n")
            sys.stderr.flush()
            sys.exit(3)
        elif mode == "refuse":
            send({"id": mid, "error": {"code": -32603, "message": "Internal error: no quota"}})
        elif mode == "cancelled":
            send({"id": mid, "result": {"stopReason": "max_tokens"}})
        elif mode == "hang":
            child = subprocess.Popen(["sleep", "300"])
            with open(home + "/agy.child", "w") as f:
                f.write(str(child.pid))
            tool(session, "run_command", {"CommandLine": "sleep 300"}, "sleep 300")
            while True:
                read()
    elif mid is not None:
        send({"id": mid, "error": {"code": -32601, "message": "Method not found: " + str(method)}})
"#;

/// A temp home with the stand-in `agy` in it and a folder to work in.
struct Machine {
    _temp: tempfile::TempDir,
    home: PathBuf,
    work: PathBuf,
    approvals: PathBuf,
    exe: PathBuf,
    said: Arc<Mutex<Vec<(String, String)>>>,
}

impl Machine {
    fn new() -> Machine {
        let temp = tempfile::Builder::new()
            .prefix("relay-agy-acp-")
            .tempdir()
            .unwrap();
        let home = temp.path().canonicalize().unwrap();
        let (work, approvals, exe) = (home.join("work"), home.join("approvals"), home.join("agy"));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&approvals).unwrap();
        std::fs::write(&exe, AGY).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        Machine {
            _temp: temp,
            home,
            work,
            approvals,
            exe,
            said: Arc::default(),
        }
    }

    fn env(&self, mode: &str) -> Env {
        Env::from([
            ("HOME".to_string(), self.home.to_string_lossy().into_owned()),
            (
                "PATH".to_string(),
                std::env::var("PATH").unwrap_or_default(),
            ),
            ("AGY_MODE".to_string(), mode.to_string()),
        ])
    }

    fn request(&self, task: &str) -> Request {
        let said = Arc::clone(&self.said);
        Request {
            to: Agent::Antigravity,
            task: task.to_string(),
            cwd: self.work.clone(),
            out: self.work.clone(),
            resume: None,
            read_only: false,
            timeout: Duration::from_secs(30),
            images: Vec::new(),
            effort: None,
            access: None,
            cancel: None,
            model: None,
            progress: Some(Arc::new(move |kind: &str, text: &str| {
                said.lock()
                    .unwrap()
                    .push((kind.to_string(), text.to_string()));
            })),
            extra_dirs: Vec::new(),
            approval_dir: Some(self.approvals.clone()),
        }
    }

    fn run_with(&self, env: Env, request: &Request) -> Option<Outcome> {
        let never = || false;
        turn(&Live {
            exe: &self.exe,
            env,
            request,
            stopped: &never,
            started: None,
        })
    }

    fn run(&self, mode: &str, request: &Request) -> Option<Outcome> {
        self.run_with(self.env(mode), request)
    }

    /// The requests and answers the stand-in read, in order.
    fn sent(&self) -> Vec<Value> {
        std::fs::read_to_string(self.home.join("agy.in"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn methods(&self) -> Vec<String> {
        self.sent()
            .iter()
            .filter_map(|m| m["method"].as_str().map(str::to_string))
            .collect()
    }

    fn args(&self) -> Vec<String> {
        std::fs::read_to_string(self.home.join("agy.args"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn said(&self) -> Vec<(String, String)> {
        self.said.lock().unwrap().clone()
    }

    /// The folder the stand-in was last started in.
    fn started_in(&self) -> PathBuf {
        let args = self.args();
        let cwd = args.iter().rev().find_map(|line| line.strip_prefix("cwd="));
        PathBuf::from(cwd.unwrap())
    }

    /// Every stand-in that was started has ended.
    fn all_gone(&self) -> bool {
        let pids = std::fs::read_to_string(self.home.join("agy.pid")).unwrap();
        pids.lines().count() > 0 && !pids.lines().any(alive)
    }

    /// Answers the next permission question as the owner's device would, and gives back
    /// what was asked.
    fn answer(&self, decision: &'static str) -> std::thread::JoinHandle<Value> {
        let dir = self.approvals.clone();
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                assert!(Instant::now() < deadline, "no permission question arrived");
                let question = question_in(&dir);
                if let Some((id, question)) = question {
                    answer_question(&dir.join(format!("{id}.request.json")), decision);
                    return question;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        })
    }
}

/// The question waiting in an approval folder, with its id.
fn question_in(dir: &Path) -> Option<(String, Value)> {
    std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        let id = name.strip_suffix(".request.json")?;
        let question = serde_json::from_str(&std::fs::read_to_string(entry.path()).ok()?).ok()?;
        Some((id.to_string(), question))
    })
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[test]
fn a_plain_turn_sends_the_task_unchanged_and_returns_the_last_message() {
    let machine = Machine::new();
    let task = "  What is 6 × 7?\nAnswer \"briefly\".  ";
    let mut request = machine.request(task);
    request.out = machine.home.join("out");
    request.extra_dirs = vec![machine.home.join("images")];
    let outcome = machine.run("plain", &request).unwrap();
    assert_eq!(
        outcome,
        Outcome {
            ok: true,
            session: "conv-new".into(),
            response: "The answer is 42.".into(),
            error: None,
            denied: Vec::new(),
        }
    );

    let sent = machine.sent();
    assert_eq!(
        machine.methods(),
        ["initialize", "session/new", "session/prompt"]
    );
    assert_eq!(sent[0]["params"]["protocolVersion"], 1);
    // Nothing is offered that this client does not do.
    assert_eq!(
        sent[0]["params"]["clientCapabilities"],
        json!({ "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false })
    );
    assert_eq!(
        sent[1]["params"],
        json!({ "cwd": machine.work.to_string_lossy(), "mcpServers": [] })
    );
    assert_eq!(
        sent[2]["params"],
        json!({ "sessionId": "conv-new", "prompt": [{ "type": "text", "text": task }] })
    );

    let out = machine.home.join("out").to_string_lossy().into_owned();
    let images = machine.home.join("images").to_string_lossy().into_owned();
    assert_eq!(
        machine.args(),
        [
            "acp",
            "--sandbox",
            "--add-dir",
            &out,
            "--add-dir",
            &images,
            &format!("cwd={}", machine.work.display()),
        ]
    );
    assert!(machine.home.join("out").is_dir());

    let said = machine.said();
    let pair = |kind: &str, text: &str| (kind.to_string(), text.to_string());
    assert_eq!(
        said,
        [
            pair("delta", "Let me look. "),
            pair("tool", "read_file /x/a.rs"),
            pair("delta", "The answer "),
            pair("delta", "is 42."),
        ]
    );
}

#[test]
fn an_allowed_permission_sends_back_the_allow_once_option() {
    let machine = Machine::new();
    let owner = machine.answer("allow");
    let outcome = machine
        .run("permission", &machine.request("Write the year down."))
        .unwrap();
    let question = owner.join().unwrap();
    assert_eq!(
        question,
        json!({ "tool": "run_command", "detail": "date +%Y > year.txt" })
    );
    assert!(outcome.ok, "{outcome:?}");
    assert_eq!(outcome.response, "The owner chose allow.");

    let sent = machine.sent();
    // The agent's own request for a file is refused: this client reads nothing for it.
    let refused = sent.iter().find(|m| m["id"] == "7").unwrap();
    assert_eq!(refused["error"]["code"], -32601);
    let answer = sent.iter().find(|m| m["id"] == "1").unwrap();
    assert_eq!(
        answer["result"],
        json!({ "outcome": { "outcome": "selected", "optionId": "allow" } })
    );
    assert_eq!(question_in(&machine.approvals), None);
    assert!(
        machine
            .said()
            .contains(&("tool".into(), "run_command date +%Y > year.txt".into()))
    );
}

#[test]
fn a_denied_permission_sends_back_the_reject_option() {
    let machine = Machine::new();
    let owner = machine.answer("deny");
    let mut env = machine.env("permission");
    env.insert("AGY_BYPASS".into(), "1".into());
    let outcome = machine
        .run_with(env, &machine.request("Write the year down."))
        .unwrap();
    // A command that leaves the sandbox is asked about as such.
    assert_eq!(
        owner.join().unwrap()["tool"],
        "run_command (outside the sandbox)"
    );
    assert_eq!(outcome.response, "The owner chose deny.");
    let sent = machine.sent();
    let answer = sent.iter().find(|m| m["id"] == "1").unwrap();
    assert_eq!(
        answer["result"]["outcome"],
        json!({ "outcome": "selected", "optionId": "deny" })
    );
}

#[test]
fn a_permission_is_refused_without_asking_when_only_always_allow_is_offered() {
    let machine = Machine::new();
    let mut env = machine.env("permission");
    env.insert("AGY_ONLY_ALWAYS".into(), "1".into());
    let outcome = machine
        .run_with(env, &machine.request("Write the year down."))
        .unwrap();
    assert_eq!(outcome.response, "The owner chose deny.");
    assert_eq!(question_in(&machine.approvals), None);
}

#[test]
fn a_permission_is_refused_when_there_is_nobody_to_ask() {
    let machine = Machine::new();
    let mut request = machine.request("Write the year down.");
    request.approval_dir = None;
    let outcome = machine.run("permission", &request).unwrap();
    assert_eq!(outcome.response, "The owner chose deny.");
}

#[test]
fn an_agent_that_dies_mid_turn_is_an_error_with_what_it_said() {
    let machine = Machine::new();
    let outcome = machine
        .run("die", &machine.request("Do something."))
        .unwrap();
    assert!(!outcome.ok);
    assert_eq!(outcome.session, "conv-new");
    assert_eq!(outcome.response, "Half an ans");
    let error = outcome.error.unwrap();
    assert!(error.contains("ended before the turn was over"), "{error}");
    assert!(error.contains("boom: quota exhausted"), "{error}");
}

#[test]
fn a_refused_prompt_and_an_early_stop_are_errors() {
    let machine = Machine::new();
    let refused = machine.run("refuse", &machine.request("Hello.")).unwrap();
    assert!(!refused.ok);
    assert_eq!(refused.error.as_deref(), Some("Internal error: no quota"));

    let early = machine
        .run("cancelled", &machine.request("Hello."))
        .unwrap();
    assert!(!early.ok);
    assert_eq!(
        early.error.as_deref(),
        Some("The agent stopped early: max_tokens.")
    );
}

#[test]
fn a_cli_without_the_subcommand_or_the_protocol_is_not_used() {
    let machine = Machine::new();
    assert_eq!(machine.run("noacp", &machine.request("Hello.")), None);
    assert_eq!(machine.run("oldproto", &machine.request("Hello.")), None);
    let mut request = machine.request("Hello.");
    request.cwd = machine.home.join("agy.args");
    let missing = machine.home.join("no-such-agy");
    let never = || false;
    let live = Live {
        exe: &missing,
        env: machine.env("plain"),
        request: &request,
        stopped: &never,
        started: None,
    };
    assert_eq!(turn(&live), None);
}

#[test]
fn a_conversation_is_continued_with_resume_and_a_model_is_set() {
    let machine = Machine::new();
    let mut request = machine.request("And now?");
    request.resume = Some("conv-old".into());
    request.model = Some("gemini-4-hydrogen-low".into());
    let outcome = machine.run("plain", &request).unwrap();
    assert!(outcome.ok, "{outcome:?}");
    assert_eq!(outcome.session, "conv-old");
    assert_eq!(
        machine.methods(),
        [
            "initialize",
            "session/resume",
            "session/set_model",
            "session/prompt"
        ]
    );
    let sent = machine.sent();
    assert_eq!(
        sent[1]["params"],
        json!({ "sessionId": "conv-old", "cwd": machine.work.to_string_lossy(), "mcpServers": [] })
    );
    assert_eq!(
        sent[2]["params"],
        json!({ "sessionId": "conv-old", "modelId": "gemini-4-hydrogen-low" })
    );
    assert_eq!(sent[3]["params"]["sessionId"], "conv-old");
}

#[test]
fn a_conversation_that_cannot_be_resumed_is_loaded_and_its_history_is_not_the_answer() {
    let machine = Machine::new();
    let mut request = machine.request("And now?");
    request.resume = Some("conv-load-only".into());
    let outcome = machine.run("plain", &request).unwrap();
    assert_eq!(outcome.session, "conv-load-only");
    assert_eq!(outcome.response, "The answer is 42.");
    assert_eq!(
        machine.methods(),
        [
            "initialize",
            "session/resume",
            "session/load",
            "session/prompt"
        ]
    );
    assert!(!machine.said().iter().any(|(_, text)| text.contains("OLD")));
}

#[test]
fn an_unknown_conversation_falls_back_and_an_unknown_model_is_an_error() {
    let machine = Machine::new();
    let mut request = machine.request("And now?");
    request.resume = Some("conv-gone".into());
    assert_eq!(machine.run("plain", &request), None);
    assert!(!machine.methods().contains(&"session/prompt".to_string()));

    let mut request = machine.request("Hello.");
    request.model = Some("no-such-model".into());
    let outcome = machine.run("plain", &request).unwrap();
    assert!(!outcome.ok);
    assert_eq!(
        outcome.error.as_deref(),
        Some("Unknown model ID: no-such-model")
    );
    assert!(!machine.methods().contains(&"session/prompt".to_string()));
}

#[test]
fn stopping_a_turn_ends_the_agent_and_what_it_started() {
    let machine = Machine::new();
    let request = machine.request("Sleep for a long time.");
    let stop = Arc::new(AtomicBool::new(false));
    let (flag, child) = (Arc::clone(&stop), machine.home.join("agy.child"));
    let watcher = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !child.is_file() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(200));
        flag.store(true, Ordering::SeqCst);
        Instant::now()
    });
    let stopped = || stop.load(Ordering::SeqCst);
    let outcome = turn(&Live {
        exe: &machine.exe,
        env: machine.env("hang"),
        request: &request,
        stopped: &stopped,
        started: None,
    })
    .unwrap();
    let took = watcher.join().unwrap().elapsed();
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(!outcome.ok);
    assert_eq!(outcome.session, "conv-new");
    assert_eq!(
        outcome.error.as_deref(),
        Some("The turn was stopped before it finished.")
    );
    let pid = std::fs::read_to_string(machine.home.join("agy.child")).unwrap();
    assert!(!alive(pid.trim()), "the agent's child outlived the stop");
}

fn listed(id: &str, folder: &str, title: &str, updated_at: &str) -> Listed {
    Listed {
        id: id.into(),
        folder: folder.into(),
        title: title.into(),
        updated_at: updated_at.into(),
    }
}

#[test]
fn conversations_are_read_page_by_page_and_listed_newest_first() {
    let machine = Machine::new();
    let found = sessions(&machine.exe, machine.env("plain"));
    let long = format!("A title over two lines {}", "x".repeat(97));
    assert_eq!(long.chars().count(), 120);
    assert_eq!(
        found,
        [
            // A time with an offset and one in milliseconds become UTC to the second.
            listed("conv-b", "/work/b", &long, "2026-12-07T09:00:00Z"),
            listed("conv-c", "/work/c", "Milliseconds", "2026-12-06T00:00:00Z"),
            listed(
                "conv-a",
                "/work/a",
                "First question",
                "2026-12-01T10:00:00Z"
            ),
            listed("conv-d", "/work/d", "No time", ""),
        ]
    );

    let sent = machine.sent();
    assert_eq!(
        machine.methods(),
        ["initialize", "session/list", "session/list"]
    );
    assert_eq!(sent[0]["params"]["protocolVersion"], 1);
    assert_eq!(sent[1]["params"], json!({}));
    assert_eq!(sent[2]["params"], json!({ "cursor": "p2" }));
    // The agent's own request is refused, not left waiting.
    assert_eq!(sent[3]["id"], "9");
    assert_eq!(sent[3]["error"]["code"], -32601);

    // It ran as `agy acp` in a folder of its own, which is gone again, and so is it.
    let dir = machine.started_in();
    assert_eq!(machine.args()[0], "acp");
    assert_eq!(machine.args().len(), 2);
    assert!(!dir.starts_with(&machine.home), "{dir:?}");
    assert!(!dir.exists(), "{dir:?}");
    assert!(machine.all_gone());
}

#[test]
fn a_long_list_is_cut_to_the_hundred_newest() {
    let machine = Machine::new();
    let found = sessions(&machine.exe, machine.env("many"));
    assert_eq!(found.len(), 100);
    assert_eq!(
        found[0],
        listed(
            "conv-129",
            "/work/many",
            "Number 129",
            "2026-12-01T00:02:09Z"
        )
    );
    assert_eq!(found[99].id, "conv-030");
    assert_eq!(machine.methods(), ["initialize", "session/list"]);
}

#[test]
fn a_transcript_is_the_last_messages_of_the_replayed_history() {
    let machine = Machine::new();
    let messages = transcript(&machine.exe, machine.env("plain"), "conv-history").unwrap();
    assert_eq!(messages.len(), 60);
    let pair = |role: &str, text: &str| (role.to_string(), text.to_string());
    // 63 messages were replayed: the oldest three are cut away.
    assert_eq!(messages[0], pair("assistant", "Answer 0"));
    assert_eq!(messages[1], pair("user", "Question 1"));
    assert_eq!(messages[53], pair("user", "Question 27"));
    assert_eq!(messages[54], pair("assistant", "Answer 27"));
    // Pieces of one message are joined; a tool call in between makes two messages, and so
    // do two message ids. Thoughts, tool calls and other sessions' text are not in it.
    assert_eq!(messages[55], pair("user", "What is 6 x 7?"));
    assert_eq!(messages[56], pair("assistant", "Let me look."));
    assert_eq!(messages[57], pair("assistant", "It is 42.One id."));
    assert_eq!(messages[58], pair("assistant", "Another id."));
    assert_eq!(messages[59].0, "user");
    assert_eq!(messages[59].1, "é".repeat(12_000));
    assert!(
        !messages
            .iter()
            .any(|(_, text)| text.contains("thinking") || text.contains("NOT OURS"))
    );

    let sent = machine.sent();
    assert_eq!(machine.methods(), ["initialize", "session/load"]);
    let dir = machine.started_in();
    assert_eq!(
        sent[1]["params"],
        json!({ "sessionId": "conv-history", "cwd": dir.to_string_lossy(), "mcpServers": [] })
    );
    assert!(!dir.exists(), "{dir:?}");
    assert!(machine.all_gone());
}

#[test]
fn an_unknown_conversation_has_no_transcript_and_a_flag_is_no_id() {
    let machine = Machine::new();
    assert_eq!(
        transcript(&machine.exe, machine.env("plain"), "conv-gone"),
        None
    );
    assert_eq!(machine.methods(), ["initialize", "session/load"]);
    assert!(machine.all_gone());

    let machine = Machine::new();
    assert_eq!(
        transcript(&machine.exe, machine.env("plain"), "--help"),
        None
    );
    assert_eq!(transcript(&machine.exe, machine.env("plain"), ""), None);
    assert!(machine.args().is_empty());
}

#[test]
fn an_agent_that_cannot_list_or_load_is_not_asked_to() {
    let machine = Machine::new();
    assert_eq!(sessions(&machine.exe, machine.env("nolist")), []);
    assert_eq!(
        transcript(&machine.exe, machine.env("nolist"), "conv-history"),
        None
    );
    assert_eq!(machine.methods(), ["initialize", "initialize"]);
    assert!(machine.all_gone());
}

#[test]
fn an_agent_that_dies_or_is_missing_gives_no_list_and_no_transcript() {
    let machine = Machine::new();
    // It ends on the second page: a part of the list is not shown as the list.
    assert_eq!(sessions(&machine.exe, machine.env("listdie")), []);
    assert_eq!(
        machine.methods(),
        ["initialize", "session/list", "session/list"]
    );
    assert_eq!(
        transcript(&machine.exe, machine.env("loaddie"), "conv-history"),
        None
    );
    assert!(machine.all_gone());

    for mode in ["noacp", "oldproto"] {
        assert_eq!(sessions(&machine.exe, machine.env(mode)), []);
        assert_eq!(
            transcript(&machine.exe, machine.env(mode), "conv-history"),
            None
        );
    }
    assert!(machine.all_gone());
    let missing = machine.home.join("no-such-agy");
    assert_eq!(sessions(&missing, machine.env("plain")), []);
    assert_eq!(
        transcript(&missing, machine.env("plain"), "conv-history"),
        None
    );
}

#[test]
fn an_agent_that_never_answers_is_ended_at_the_deadline() {
    let machine = Machine::new();
    let started = Instant::now();
    assert_eq!(sessions(&machine.exe, machine.env("listhang")), []);
    let took = started.elapsed();
    assert!(
        took > Duration::from_secs(15) && took < Duration::from_secs(30),
        "{took:?}"
    );
    assert!(machine.all_gone());
    let pid = std::fs::read_to_string(machine.home.join("agy.child")).unwrap();
    assert!(
        !alive(pid.trim()),
        "the agent's child outlived the deadline"
    );
    assert!(!machine.started_in().exists());
}

/// Lists the real `agy`'s conversations on this machine and reads one of them: `cargo test
/// --test cli_agy_acp live_reading -- --ignored --nocapture`. No prompt is sent and the
/// model does not run. `AGY_LIVE_TRANSCRIPT` picks the conversation to read; otherwise it
/// is the newest one.
#[test]
#[ignore = "starts the real agy twice"]
fn live_reading() {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let home = PathBuf::from(var("HOME").unwrap());
    let exe = var("AGY_LIVE_EXE").map_or_else(|| home.join(".local/bin/agy"), PathBuf::from);
    let started = Instant::now();
    let found = sessions(&exe, std::env::vars().collect());
    println!("CONVERSATIONS {} in {:?}", found.len(), started.elapsed());
    for one in found.iter().take(3) {
        println!(
            "  {:?} | {} | {}",
            one.title.chars().take(60).collect::<String>(),
            one.folder,
            one.updated_at
        );
    }
    let Some(id) = var("AGY_LIVE_TRANSCRIPT").or_else(|| found.first().map(|one| one.id.clone()))
    else {
        return;
    };
    let started = Instant::now();
    let messages = transcript(&exe, std::env::vars().collect(), &id);
    println!(
        "TRANSCRIPT of {id}: {:?} messages in {:?}",
        messages.as_ref().map(Vec::len),
        started.elapsed()
    );
    for (role, text) in messages.unwrap_or_default() {
        let start: String = text.chars().take(60).collect();
        println!("  {role} ({} characters): {start:?}", text.chars().count());
    }
}

/// Drives the real `agy` on this machine's sign-in: `cargo test --test cli_agy_acp live --
/// --ignored --nocapture` with `AGY_LIVE_CWD`, `AGY_LIVE_TASK` and `AGY_LIVE_APPROVALS` (the
/// folder the questions go to) set. `AGY_LIVE_RESUME` and
/// `AGY_LIVE_MODEL` are passed on; `AGY_LIVE_DECISION` (`allow` or `deny`) answers each
/// permission question, and `stop` ends the turn when the first one arrives.
#[test]
#[ignore = "runs a real Antigravity turn"]
fn live() {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let (Some(cwd), Some(task)) = (var("AGY_LIVE_CWD"), var("AGY_LIVE_TASK")) else {
        return;
    };
    let cwd = PathBuf::from(cwd);
    let approvals = PathBuf::from(var("AGY_LIVE_APPROVALS").unwrap());
    std::fs::create_dir_all(&approvals).unwrap();
    let home = PathBuf::from(var("HOME").unwrap());
    let exe = var("AGY_LIVE_EXE").map_or_else(|| home.join(".local/bin/agy"), PathBuf::from);
    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let decision = var("AGY_LIVE_DECISION").unwrap_or_else(|| "deny".into());
    let owner = {
        let (dir, stop, done) = (approvals.clone(), Arc::clone(&stop), Arc::clone(&done));
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                if let Some((id, question)) = question_in(&dir) {
                    println!("QUESTION {question}");
                    if decision == "stop" {
                        println!("STOP at {:?}", std::time::SystemTime::now());
                        stop.store(true, Ordering::SeqCst);
                        return;
                    }
                    answer_question(&dir.join(format!("{id}.request.json")), &decision);
                    std::thread::sleep(Duration::from_millis(600));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    };
    let request = Request {
        to: Agent::Antigravity,
        task,
        cwd: cwd.clone(),
        out: cwd,
        resume: var("AGY_LIVE_RESUME"),
        read_only: var("AGY_LIVE_READ_ONLY").is_some(),
        timeout: Duration::from_secs(180),
        images: var("AGY_LIVE_IMAGE").into_iter().collect(),
        effort: None,
        access: var("AGY_LIVE_ACCESS").and_then(|a| relay_cli::delegate::Access::parse(&a)),
        cancel: None,
        model: var("AGY_LIVE_MODEL"),
        progress: Some(Arc::new(|kind: &str, text: &str| {
            println!("PROGRESS {kind}: {text}");
        })),
        extra_dirs: Vec::new(),
        approval_dir: Some(approvals),
    };
    let started = Instant::now();
    let stopped = || stop.load(Ordering::SeqCst) || started.elapsed() > request.timeout;
    let outcome = turn(&Live {
        exe: &exe,
        env: std::env::vars().collect(),
        request: &request,
        stopped: &stopped,
        started: None,
    });
    println!(
        "ENDED at {:?} after {:?}",
        std::time::SystemTime::now(),
        started.elapsed()
    );
    println!("OUTCOME {outcome:#?}");
    done.store(true, Ordering::SeqCst);
    owner.join().unwrap();
}

#[test]
fn an_image_goes_beside_the_words_and_a_read_only_turn_is_put_in_plan_mode() {
    let machine = Machine::new();
    let image = machine.work.join("shot.png");
    std::fs::write(&image, b"\x89PNG-bytes").unwrap();
    let mut request = machine.request("What is this?");
    request.images = vec![image.to_string_lossy().into_owned()];
    request.read_only = true;
    request.approval_dir = None;
    let outcome = machine.run("plain", &request).unwrap();
    assert!(outcome.ok, "{outcome:?}");
    assert_eq!(
        machine.methods(),
        [
            "initialize",
            "session/new",
            "session/set_mode",
            "session/prompt"
        ]
    );
    let sent = machine.sent();
    assert_eq!(sent[2]["params"]["modeId"], "plan");
    let prompt = &sent[3]["params"]["prompt"];
    assert_eq!(
        prompt[0],
        json!({ "type": "text", "text": "What is this?" })
    );
    assert_eq!(prompt[1]["type"], "image");
    assert_eq!(prompt[1]["mimeType"], "image/png");
    assert_eq!(prompt[1]["data"], "iVBORy1ieXRlcw==");
    assert_eq!(prompt.as_array().unwrap().len(), 2);
}

#[test]
fn an_image_that_cannot_be_read_or_an_agent_without_modes_leaves_the_turn_to_the_other_way() {
    let machine = Machine::new();
    let mut request = machine.request("x");
    request.images = vec![machine.work.join("gone.png").to_string_lossy().into_owned()];
    assert_eq!(machine.run("plain", &request), None);
    assert!(machine.methods().is_empty());

    let mut request = machine.request("x");
    request.read_only = true;
    assert_eq!(machine.run("no-modes", &request), None);
    assert!(!machine.methods().contains(&"session/prompt".to_string()));
    assert!(machine.all_gone());
}

#[test]
fn each_access_is_a_mode_of_antigravity_s_own_and_full_access_leaves_the_sandbox() {
    use relay_cli::delegate::Access;
    for (access, mode) in [
        (None, None),
        (Some(Access::Ask), None),
        (Some(Access::Edit), Some("accept-edits")),
        (Some(Access::Auto), Some("auto")),
        (Some(Access::Full), None),
    ] {
        let machine = Machine::new();
        let mut request = machine.request("Go.");
        request.access = access;
        let outcome = machine.run("plain", &request).unwrap();
        assert!(outcome.ok, "{outcome:?}");
        let sent = machine.sent();
        let asked = sent.iter().find(|m| m["method"] == "session/set_mode");
        assert_eq!(
            asked.map(|m| m["params"]["modeId"].as_str().unwrap()),
            mode,
            "{access:?}"
        );
        let args = machine.args();
        let full = access == Some(Access::Full);
        assert_eq!(
            args[1],
            if full {
                "--dangerously-skip-permissions"
            } else {
                "--sandbox"
            }
        );
    }
}

#[test]
fn a_turn_with_an_image_and_nobody_to_ask_reports_each_refused_permission_as_not_done() {
    let machine = Machine::new();
    let image = machine.home.join("kite.png");
    std::fs::write(&image, b"png bytes").unwrap();
    let mut request = machine.request("Write the year down.");
    request.images = vec![image.to_string_lossy().into_owned()];
    // A delegate called over MCP has no approval folder: every request is refused.
    request.approval_dir = None;
    let outcome = machine.run("permission", &request).unwrap();
    assert_eq!(outcome.response, "The owner chose deny.");
    assert!(!outcome.ok, "{outcome:?}");
    assert_eq!(
        outcome.denied,
        vec![json!({ "tool": "run_command", "detail": "date +%Y > year.txt" })]
    );

    // As the delegate tool gives it back: `ok` false, and what was refused.
    let env = machine.env("permission");
    let path = format!("{}:{}", machine.home.display(), env["PATH"]);
    let mut env = env;
    env.insert("PATH".into(), path);
    let delegates = relay_cli::delegate::Delegates::with_fallback(env, Vec::new());
    let result = delegates.run(&request);
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(
        result["denied"],
        json!([{ "tool": "run_command", "detail": "date +%Y > year.txt" }])
    );
    assert_eq!(result["session"], "conv-new");
}
