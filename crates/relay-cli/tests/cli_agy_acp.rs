//! One Antigravity turn over `agy acp`, run against a stand-in `agy` that speaks the protocol
//! lines the real one was seen to send, and records what it was sent.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use relay_cli::agy_acp::turn;
use relay_cli::delegate::{Agent, Live, Outcome, Request};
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
        send({"id": mid, "result": {"protocolVersion": 1 if mode != "oldproto" else 0,
              "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"resume": {}, "load": {}}},
              "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.25"}}})
    elif method == "session/new":
        send({"id": mid, "result": {"sessionId": "conv-new", "models": {"currentModelId": "m"}}})
        update("conv-new", {"sessionUpdate": "available_commands_update", "availableCommands": []})
    elif method == "session/resume":
        if session == "conv-old":
            send({"id": mid, "result": {"sessionId": session}})
        else:
            send({"id": mid, "error": {"code": -32603, "message": "Failed to read session " + session}})
    elif method == "session/load":
        if session == "conv-load-only":
            update(session, {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "old question"}})
            chunk(session, "OLD ANSWER")
            send({"id": mid, "result": {"sessionId": session}})
        else:
            send({"id": mid, "error": {"code": -32002, "message": "Session not found: " + session}})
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
                    std::fs::write(dir.join(format!("{id}.decision")), decision).unwrap();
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
                    std::fs::write(dir.join(format!("{id}.decision")), &decision).unwrap();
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
        read_only: false,
        timeout: Duration::from_secs(180),
        images: Vec::new(),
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
