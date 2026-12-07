//! One Codex turn over `codex app-server`, run against a stand-in `codex` script that speaks
//! the protocol lines of the real server and records what it was sent.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use relay_cli::codex_app::turn;
use relay_cli::delegate::{Agent, Live, Outcome, Request};
use relay_cli::io::Env;
use serde_json::Value;

/// The stand-in server. `MODE` picks where it leaves the script of a whole turn: a command
/// that needs approval, a file change that needs approval, then a message in two pieces.
const SERVER: &str = r#"#!/bin/sh
log="@LOG@"
if [ "$1" != "app-server" ] || [ "$MODE" = "old" ]; then
  echo "Error: stdin is not a terminal" >&2
  exit 1
fi
take() { IFS= read -r line || exit 0; printf '%s\n' "$line" >> "$log"; }
say() { printf '%s\n' "$1"; }
take
say '{"id":1,"result":{"userAgent":"stand-in","codexHome":"/h","platformFamily":"unix","platformOs":"macos"}}'
take
say '{"method":"remoteControl/status/changed","params":{"status":"disabled"}}'
say 'not json at all'
take
case "$line" in
  *'"threadId":"missing"'*)
    say '{"error":{"code":-32600,"message":"no rollout found for thread id missing"},"id":2}'
    take
    exit 0;;
esac
say '{"id":2,"result":{"thread":{"id":"thread-1","turns":[]},"model":"m"}}'
say '{"method":"thread/started","params":{"thread":{"id":"thread-1"}}}'
take
say '{"id":3,"result":{"turn":{"id":"turn-1","status":"inProgress","items":[],"error":null}}}'
say '{"method":"turn/started","params":{"threadId":"thread-1","turn":{"id":"turn-1","status":"inProgress","items":[]}}}'
if [ "$MODE" = "hangs" ]; then
  take
  exit 0
fi
say '{"method":"item/started","params":{"threadId":"thread-1","turnId":"turn-1","startedAtMs":1,"item":{"type":"commandExecution","id":"cmd-1","command":"touch /outside","cwd":"/w","status":"inProgress","commandActions":[]}}}'
if [ "$MODE" = "dies" ]; then
  echo "boom: the connection was lost" >&2
  exit 3
fi
if [ "$MODE" = "fails" ]; then
  say '{"method":"error","params":{"threadId":"thread-1","turnId":"turn-1","willRetry":false,"error":{"message":"usage limit reached"}}}'
  say '{"method":"turn/completed","params":{"threadId":"thread-1","turn":{"id":"turn-1","status":"failed","items":[],"error":{"message":"usage limit reached"}}}}'
  take
  exit 0
fi
say '{"id":0,"method":"item/commandExecution/requestApproval","params":{"threadId":"thread-1","turnId":"turn-1","itemId":"cmd-1","startedAtMs":1,"command":"touch /outside","cwd":"/w","reason":"writes outside the workspace"}}'
take
case "$line" in *'"decision":"accept"'*) shell=ran;; *) shell=refused;; esac
say '{"method":"item/started","params":{"threadId":"thread-1","turnId":"turn-1","startedAtMs":2,"item":{"type":"fileChange","id":"patch-1","status":"inProgress","changes":[{"path":"/etc/a.txt","kind":{"type":"add"},"diff":"+a"},{"path":"/etc/b.txt","kind":{"type":"add"},"diff":"+b"}]}}}'
say '{"id":1,"method":"item/fileChange/requestApproval","params":{"threadId":"thread-1","turnId":"turn-1","itemId":"patch-1","startedAtMs":2}}'
take
case "$line" in *'"decision":"accept"'*) edit=applied;; *) edit=refused;; esac
say '{"id":2,"method":"item/tool/call","params":{"threadId":"thread-1","turnId":"turn-1","callId":"c","tool":"t","arguments":{}}}'
take
say '{"method":"item/agentMessage/delta","params":{"threadId":"other-thread","turnId":"turn-9","itemId":"msg-9","delta":"a side agent"}}'
say '{"method":"item/completed","params":{"threadId":"thread-1","turnId":"turn-1","completedAtMs":3,"item":{"type":"agentMessage","id":"msg-0","text":"Working on it."}}}'
say '{"method":"item/agentMessage/delta","params":{"threadId":"thread-1","turnId":"turn-1","itemId":"msg-1","delta":"shell '"$shell"'"}}'
say '{"method":"item/agentMessage/delta","params":{"threadId":"thread-1","turnId":"turn-1","itemId":"msg-1","delta":", edit '"$edit"'"}}'
say '{"method":"item/completed","params":{"threadId":"thread-1","turnId":"turn-1","completedAtMs":4,"item":{"type":"agentMessage","id":"msg-1","text":"shell '"$shell"', edit '"$edit"'"}}}'
say '{"method":"turn/completed","params":{"threadId":"thread-1","turn":{"id":"turn-1","status":"completed","items":[],"error":null}}}'
take
"#;

/// A temp folder with the stand-in `codex`, a work folder and an approval folder.
struct Machine {
    _temp: tempfile::TempDir,
    home: PathBuf,
    work: PathBuf,
    approvals: PathBuf,
    exe: PathBuf,
}

/// What a turn on the machine showed, besides its outcome.
struct Seen {
    outcome: Option<Outcome>,
    progress: Vec<(String, String)>,
    /// The approval questions, as (tool, detail), in the order they were asked.
    asked: Vec<(String, String)>,
    /// How long the turn took to end once it was told to stop, or in all when it was not.
    took: Duration,
}

/// When a turn is told to stop.
#[derive(Clone, Copy)]
enum Stop {
    Never,
    /// Once the turn has started.
    InTheTurn,
    /// Once an approval question waits for its answer.
    AtAQuestion,
}

impl Machine {
    fn new() -> Machine {
        let temp = tempfile::Builder::new()
            .prefix("relay-codex-app-")
            .tempdir()
            .unwrap();
        let home = temp.path().canonicalize().unwrap();
        let (work, approvals) = (home.join("work"), home.join("approvals"));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&approvals).unwrap();
        let exe = home.join("codex");
        let log = home.join("codex.log");
        std::fs::write(&exe, SERVER.replace("@LOG@", &log.to_string_lossy())).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        Machine {
            _temp: temp,
            home,
            work,
            approvals,
            exe,
        }
    }

    /// The messages the stand-in was sent, in order.
    fn sent(&self) -> Vec<Value> {
        std::fs::read_to_string(self.home.join("codex.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn request(&self, task: &str) -> Request {
        Request {
            to: Agent::Codex,
            task: task.to_string(),
            cwd: self.work.clone(),
            out: self.work.clone(),
            resume: None,
            read_only: false,
            timeout: Duration::from_secs(30),
            images: Vec::new(),
            cancel: None,
            model: None,
            progress: None,
            extra_dirs: Vec::new(),
            approval_dir: Some(self.approvals.clone()),
        }
    }

    /// Runs one turn in `mode`, answering the approval questions with `answers` in order.
    /// `stop` says when the stop flag is set.
    fn turn(&self, mode: &str, mut request: Request, answers: &[&str], stop: Stop) -> Seen {
        let progress = Arc::new(Mutex::new(Vec::new()));
        {
            let progress = progress.clone();
            request.progress = Some(Arc::new(move |kind: &str, text: &str| {
                progress
                    .lock()
                    .unwrap()
                    .push((kind.to_string(), text.to_string()));
            }));
        }
        let done = Arc::new(AtomicBool::new(false));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let owner = {
            let (done, asked, dir) = (done.clone(), asked.clone(), self.approvals.clone());
            let answers: Vec<String> = answers.iter().map(|a| a.to_string()).collect();
            std::thread::spawn(move || answer(&dir, &answers, &asked, &done))
        };
        let env = Env::from([
            ("HOME".to_string(), self.home.to_string_lossy().into_owned()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("MODE".to_string(), mode.to_string()),
        ]);
        let started = Instant::now();
        let log = self.home.join("codex.log");
        let since: Mutex<Option<Instant>> = Mutex::new(None);
        let stopped = || {
            let now = match stop {
                Stop::Never => false,
                Stop::InTheTurn => {
                    std::fs::read_to_string(&log).is_ok_and(|sent| sent.contains("turn/start"))
                }
                Stop::AtAQuestion => !asked.lock().unwrap().is_empty(),
            };
            if now {
                since.lock().unwrap().get_or_insert_with(Instant::now);
            }
            now
        };
        let outcome = turn(&Live {
            exe: &self.exe,
            env,
            request: &request,
            stopped: &stopped,
        });
        let took = since.lock().unwrap().unwrap_or(started).elapsed();
        done.store(true, Ordering::SeqCst);
        owner.join().unwrap();
        Seen {
            outcome,
            progress: progress.lock().unwrap().clone(),
            asked: asked.lock().unwrap().clone(),
            took,
        }
    }
}

/// The owner's device: answers each question that appears in `dir` with the next of `answers`.
fn answer(dir: &Path, answers: &[String], asked: &Mutex<Vec<(String, String)>>, done: &AtomicBool) {
    let mut answers = answers.iter();
    let mut seen = std::collections::HashSet::new();
    while !done.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(20));
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".request.json") else {
                continue;
            };
            let decision = dir.join(format!("{id}.decision"));
            if seen.contains(id) {
                continue;
            }
            let Some(question) = std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            else {
                continue;
            };
            seen.insert(id.to_string());
            asked.lock().unwrap().push((
                question["tool"].as_str().unwrap().to_string(),
                question["detail"].as_str().unwrap().to_string(),
            ));
            let Some(answer) = answers.next() else {
                continue;
            };
            std::fs::write(decision, answer).unwrap();
        }
    }
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[test]
fn a_new_turn_sends_the_handshake_a_thread_start_and_the_task_unchanged() {
    let machine = Machine::new();
    let task = "  Write \"a.txt\"\n-- then say so  ";
    let mut request = machine.request(task);
    request.out = machine.home.join("out");
    request.model = Some("gpt-test".into());
    request.images = vec!["/pictures/one.png".into()];
    let seen = machine.turn("whole", request, &["allow", "allow"], Stop::Never);

    let sent = machine.sent();
    assert_eq!(sent[0]["method"], "initialize");
    assert_eq!(sent[0]["params"]["clientInfo"]["name"], "relay");
    assert_eq!(sent[1]["method"], "initialized");
    assert!(sent[1].get("id").is_none());

    assert_eq!(sent[2]["method"], "thread/start");
    let thread = &sent[2]["params"];
    assert_eq!(thread["cwd"], machine.work.to_string_lossy().as_ref());
    assert_eq!(thread["sandbox"], "workspace-write");
    assert_eq!(thread["approvalPolicy"], "on-request");
    assert_eq!(thread["model"], "gpt-test");
    assert_eq!(
        thread["config"]["sandbox_workspace_write"]["writable_roots"][0],
        machine.home.join("out").to_string_lossy().as_ref()
    );
    assert!(thread.get("threadId").is_none());
    assert!(machine.home.join("out").is_dir());

    assert_eq!(sent[3]["method"], "turn/start");
    assert_eq!(sent[3]["params"]["threadId"], "thread-1");
    let input = sent[3]["params"]["input"].as_array().unwrap();
    assert_eq!(input.len(), 2);
    assert_eq!(input[0]["type"], "text");
    assert_eq!(input[0]["text"], task);
    assert_eq!(input[1]["type"], "localImage");
    assert_eq!(input[1]["path"], "/pictures/one.png");

    // Each approval is for the one request, and an unknown request gets an error back.
    assert_eq!(sent[4]["id"], 0);
    assert_eq!(sent[4]["result"]["decision"], "accept");
    assert_eq!(sent[5]["id"], 1);
    assert_eq!(sent[5]["result"]["decision"], "accept");
    assert_eq!(sent[6]["id"], 2);
    assert!(sent[6]["error"]["message"].is_string());

    assert_eq!(
        seen.outcome,
        Some(Outcome {
            ok: true,
            session: "thread-1".into(),
            response: "shell ran, edit applied".into(),
            error: None,
        })
    );
}

#[test]
fn a_turn_reports_commands_file_changes_and_messages_as_progress() {
    let machine = Machine::new();
    let seen = machine.turn(
        "whole",
        machine.request("go"),
        &["allow", "allow"],
        Stop::Never,
    );
    assert_eq!(
        seen.progress,
        pairs(&[
            ("tool", "touch /outside"),
            ("tool", "Edit /etc/a.txt, /etc/b.txt"),
            // A message that came whole, then one that came in pieces: not said twice.
            ("text", "Working on it."),
            ("text", "shell ran"),
            ("delta", ", edit applied"),
        ])
    );
}

#[test]
fn an_approval_is_asked_with_the_command_or_the_files_and_a_no_declines_it() {
    let machine = Machine::new();
    let seen = machine.turn(
        "whole",
        machine.request("go"),
        &["allow", "deny"],
        Stop::Never,
    );
    assert_eq!(
        seen.asked,
        pairs(&[
            ("Shell", "touch /outside\nwrites outside the workspace"),
            ("Edit files", "/etc/a.txt\n/etc/b.txt"),
        ])
    );
    let sent = machine.sent();
    assert_eq!(sent[4]["result"]["decision"], "accept");
    assert_eq!(sent[5]["result"]["decision"], "decline");
    let outcome = seen.outcome.unwrap();
    assert!(outcome.ok);
    assert_eq!(outcome.response, "shell ran, edit refused");

    let machine = Machine::new();
    let seen = machine.turn(
        "whole",
        machine.request("go"),
        &["deny", "allow"],
        Stop::Never,
    );
    assert_eq!(
        seen.outcome.unwrap().response,
        "shell refused, edit applied"
    );
    // The question files do not stay behind.
    assert_eq!(std::fs::read_dir(&machine.approvals).unwrap().count(), 0);
}

#[test]
fn a_resumed_turn_names_the_thread_and_keeps_the_sandbox() {
    let machine = Machine::new();
    let mut request = machine.request("and again");
    request.resume = Some("thread-1".into());
    let seen = machine.turn("whole", request, &["allow", "allow"], Stop::Never);
    let sent = machine.sent();
    assert_eq!(sent[2]["method"], "thread/resume");
    assert_eq!(sent[2]["params"]["threadId"], "thread-1");
    assert_eq!(sent[2]["params"]["sandbox"], "workspace-write");
    assert_eq!(sent[2]["params"]["approvalPolicy"], "on-request");
    assert!(sent[2]["params"].get("config").is_none());
    assert_eq!(sent[3]["params"]["input"][0]["text"], "and again");
    assert_eq!(seen.outcome.unwrap().session, "thread-1");
}

#[test]
fn a_thread_that_cannot_be_resumed_is_an_error_not_a_fallback() {
    let machine = Machine::new();
    let mut request = machine.request("go");
    request.resume = Some("missing".into());
    let seen = machine.turn("whole", request, &[], Stop::Never);
    assert_eq!(
        seen.outcome,
        Some(Outcome {
            ok: false,
            session: "missing".into(),
            response: String::new(),
            error: Some("no rollout found for thread id missing".into()),
        })
    );
}

#[test]
fn a_server_that_dies_mid_turn_is_an_error_with_what_it_said() {
    let machine = Machine::new();
    let seen = machine.turn("dies", machine.request("go"), &[], Stop::Never);
    let outcome = seen.outcome.unwrap();
    assert!(!outcome.ok);
    assert_eq!(outcome.session, "thread-1");
    assert_eq!(
        outcome.error.as_deref(),
        Some("boom: the connection was lost")
    );
    assert_eq!(seen.progress, pairs(&[("tool", "touch /outside")]));
}

#[test]
fn a_failed_turn_carries_the_servers_error() {
    let machine = Machine::new();
    let seen = machine.turn("fails", machine.request("go"), &[], Stop::Never);
    assert_eq!(
        seen.outcome,
        Some(Outcome {
            ok: false,
            session: "thread-1".into(),
            response: String::new(),
            error: Some("usage limit reached".into()),
        })
    );
}

#[test]
fn a_stop_ends_the_turn_and_an_unanswered_question_with_it() {
    let machine = Machine::new();
    let seen = machine.turn("hangs", machine.request("go"), &[], Stop::InTheTurn);
    let outcome = seen.outcome.unwrap();
    assert!(!outcome.ok);
    assert_eq!(
        outcome.error.as_deref(),
        Some("Stopped before it finished.")
    );
    assert!(seen.took < Duration::from_secs(5), "{:?}", seen.took);

    // Waiting for the owner's answer: the stop is seen there too.
    let machine = Machine::new();
    let seen = machine.turn("whole", machine.request("go"), &[], Stop::AtAQuestion);
    assert_eq!(seen.asked.len(), 1);
    let outcome = seen.outcome.unwrap();
    assert_eq!(
        outcome.error.as_deref(),
        Some("Stopped before it finished.")
    );
    assert!(seen.took < Duration::from_secs(5), "{:?}", seen.took);
}

#[test]
fn a_cli_without_the_subcommand_falls_back() {
    let machine = Machine::new();
    let seen = machine.turn("old", machine.request("go"), &[], Stop::Never);
    assert_eq!(seen.outcome, None);
    assert!(machine.sent().is_empty());

    let request = machine.request("go");
    let live = Live {
        exe: &machine.home.join("no-such-codex"),
        env: Env::new(),
        request: &request,
        stopped: &|| false,
    };
    assert_eq!(turn(&live), None);
}

/// One real turn with the Codex installed here, on its own sign-in. Not part of the suite:
/// `CODEX_LIVE_DIR=<folder> CODEX_LIVE_TASK=<task> cargo test --test cli_codex_app live --
/// --ignored --nocapture`, with `CODEX_LIVE_RESUME`, `CODEX_LIVE_ANSWER` (allow or deny) and
/// `CODEX_LIVE_STOP` (seconds) as needed.
#[test]
#[ignore = "runs the real Codex"]
fn live() {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let dir = PathBuf::from(var("CODEX_LIVE_DIR").expect("CODEX_LIVE_DIR"));
    let (work, approvals) = (dir.join("work"), dir.join("approvals"));
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&approvals).unwrap();
    let exe = PathBuf::from(var("CODEX_LIVE_EXE").unwrap_or("/opt/homebrew/bin/codex".into()));
    let request = Request {
        to: Agent::Codex,
        task: var("CODEX_LIVE_TASK").expect("CODEX_LIVE_TASK"),
        cwd: work.clone(),
        out: work,
        resume: var("CODEX_LIVE_RESUME"),
        read_only: false,
        timeout: Duration::from_secs(300),
        images: Vec::new(),
        cancel: None,
        model: var("CODEX_LIVE_MODEL"),
        progress: Some(Arc::new(|kind: &str, text: &str| {
            println!("progress {kind}: {text:?}");
        })),
        extra_dirs: Vec::new(),
        approval_dir: Some(approvals.clone()),
    };
    let done = Arc::new(AtomicBool::new(false));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let owner = {
        let (done, asked) = (done.clone(), asked.clone());
        let answers = vec![var("CODEX_LIVE_ANSWER").unwrap_or("deny".into()); 20];
        std::thread::spawn(move || answer(&approvals, &answers, &asked, &done))
    };
    let stop = var("CODEX_LIVE_STOP").map(|s| Duration::from_secs(s.parse().unwrap()));
    let started = Instant::now();
    let stopped = || {
        started.elapsed() >= Duration::from_secs(300)
            || stop.is_some_and(|after| started.elapsed() >= after)
    };
    let outcome = turn(&Live {
        exe: &exe,
        env: std::env::vars().collect(),
        request: &request,
        stopped: &stopped,
    });
    done.store(true, Ordering::SeqCst);
    owner.join().unwrap();
    println!("took {:?}", started.elapsed());
    println!("asked {:#?}", asked.lock().unwrap());
    println!("outcome {outcome:#?}");
}
