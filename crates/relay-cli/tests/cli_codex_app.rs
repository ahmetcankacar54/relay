//! One Codex turn over `codex app-server`, and the listing and reading of Codex's own threads,
//! run against stand-in `codex` scripts that speak the protocol lines of the real server and
//! record what they were sent.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use relay_cli::codex_app::{sessions, transcript, turn};
use relay_cli::delegate::{Agent, Listed, Live, Outcome, Request};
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

/// A turn's own time limit here: far past what a stand-in turn takes on a loaded machine, so no
/// turn of the suite ends by it.
const TURN_LIMIT: Duration = Duration::from_secs(120);
/// A stopped turn ends within this: half of [`TURN_LIMIT`], so a turn that missed the stop (and
/// ran into its limit) can never pass for one that saw it, while a slow machine still does.
const STOPPED_WITHIN: Duration = Duration::from_secs(60);
/// What a listing or a reading of Codex's threads may take in all (`BROWSE` in
/// relay-agents' codex_app.rs): a call that missed its server's death waits it out.
const BROWSE: Duration = Duration::from_secs(20);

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
            timeout: TURN_LIMIT,
            images: Vec::new(),
            effort: None,
            access: None,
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
            started: None,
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
            denied: Vec::new(),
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
            (
                "Shell",
                "touch /outside\n\nCodex says: writes outside the workspace"
            ),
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
            denied: Vec::new(),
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
            denied: Vec::new(),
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
    assert!(seen.took < STOPPED_WITHIN, "{:?}", seen.took);

    // Waiting for the owner's answer: the stop is seen there too.
    let machine = Machine::new();
    let seen = machine.turn("whole", machine.request("go"), &[], Stop::AtAQuestion);
    assert_eq!(seen.asked.len(), 1);
    let outcome = seen.outcome.unwrap();
    assert_eq!(
        outcome.error.as_deref(),
        Some("Stopped before it finished.")
    );
    assert!(seen.took < STOPPED_WITHIN, "{:?}", seen.took);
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
        started: None,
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
        effort: None,
        access: var("CODEX_LIVE_ACCESS").and_then(|a| relay_cli::delegate::Access::parse(&a)),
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
        started: None,
    });
    done.store(true, Ordering::SeqCst);
    owner.join().unwrap();
    println!("took {:?}", started.elapsed());
    println!("asked {:#?}", asked.lock().unwrap());
    println!("outcome {outcome:#?}");
}

/// The stand-in server for listing and reading Codex's own threads. It answers each request
/// with the id it came with, as the real server does, and leaves its process id behind so
/// that a test can see it is gone. `MODE` picks a server that dies, one that never runs out
/// of threads, one whose second page fails, or one from before a thread's turns came in pages.
const SHELF: &str = r#"#!/bin/sh
log="@LOG@"
echo $$ > "@PID@"
if [ "$1" != "app-server" ]; then
  echo "Error: stdin is not a terminal" >&2
  exit 1
fi
n=0
take() { IFS= read -r line || exit 0; printf '%s\n' "$line" >> "$log"; }
ask() { take; n=$((n+1)); }
say() { printf '%s\n' "$1"; }
answer() { say '{"id":'"$n"',"result":'"$1"'}'; }
refuse() { say '{"error":{"code":-32600,"message":"'"$1"'"},"id":'"$n"'}'; }
many() {
  i=0; out=
  while [ $i -lt "$2" ]; do out="$out$(printf "$1" $i),"; i=$((i+1)); done
  printf '%s' "${out%,}"
}
user() { printf '{"type":"userMessage","id":"u","clientId":null,"content":[{"type":"text","text":"%s","text_elements":[]}]}' "$1"; }
agent() { printf '{"type":"agentMessage","id":"a","text":"%s","phase":"%s","memoryCitation":null}' "$1" "$2"; }
turn() { printf '{"id":"turn","status":"completed","itemsView":"full","error":null,"startedAt":1,"items":[%s]}' "$1"; }
first=$(turn "$(user first),$(agent '   ' commentary),$(agent 'answer one' final_answer)")
second=$(turn '{"type":"userMessage","id":"u","clientId":null,"content":[{"type":"text","text":"second","text_elements":[]},{"type":"image","url":"data:image/png;base64,AAAA"},{"type":"text","text":"  more  ","text_elements":[]}]},'"$(agent '@BIG@' final_answer)")
third=$(turn "$(user third)"',{"type":"reasoning","id":"r","summary":["thinking"],"content":[]},'"$(agent looking commentary)"',{"type":"commandExecution","id":"c","command":"ls","aggregatedOutput":"a.txt","status":"completed"},{"type":"fileChange","id":"f","changes":[],"status":"completed"},'"$(agent 'done three' final_answer)")
ask
answer '{"userAgent":"stand-in","codexHome":"/h","platformFamily":"unix","platformOs":"macos"}'
take
say '{"method":"remoteControl/status/changed","params":{"status":"disabled"}}'
say 'not json at all'
while :; do
  ask
  if [ "$MODE" = "dies" ]; then
    echo "boom: the state database is locked" >&2
    exit 3
  fi
  case "$MODE $line" in
    many*'"method":"thread/list"'*)
      answer '{"data":['"$(many '{"id":"t-'"$n"'-%d","name":"n","preview":"","cwd":"/w","updatedAt":1,"turns":[]}' 60)"'],"nextCursor":"more","backwardsCursor":"back"}';;
    breaks*'"method":"thread/list"'*'"cursor"'*)
      refuse 'invalid cursor';;
    *'"method":"thread/list"'*'"cursor":"page-2"'*)
      answer '{"data":[{"id":"t-5","name":"","preview":"","cwd":"/w/five","updatedAt":null,"turns":[]}],"nextCursor":null,"backwardsCursor":"back"}';;
    *'"method":"thread/list"'*)
      answer '{"data":[{"id":"t-1","name":"Named thread","preview":"not shown","cwd":"/w/one","createdAt":5,"updatedAt":1796634000,"source":"vscode","status":{"type":"notLoaded"},"turns":[]},{"id":"t-2","name":null,"preview":"  First line\n\tsecond   line @LONG@","cwd":"/w/two","updatedAt":1796634000999,"source":"exec","turns":[]},{"id":"t-3","name":"no folder","preview":"","cwd":null,"updatedAt":3,"turns":[]},{"id":"t-4","name":"folder not absolute","preview":"","cwd":"w/four","updatedAt":2,"turns":[]}],"nextCursor":"page-2","backwardsCursor":"back"}';;
    *'"threadId":"missing"'*)
      refuse 'thread not loaded: missing';;
    old*'"method":"thread/turns/list"'*)
      say '{"error":{"code":-32601,"message":"Method not found"},"id":'"$n"'}';;
    old*'"method":"thread/read"'*)
      answer '{"thread":{"id":"thread-1","cwd":"/w","turns":['"$first,$second,$third"']}}';;
    *'"method":"thread/turns/list"'*'"threadId":"long"'*)
      answer '{"data":['"$(turn "$(user ask),$(many "$(agent 'm%d' commentary)" 70)")"'],"nextCursor":"older","backwardsCursor":"back"}';;
    *'"method":"thread/turns/list"'*'"cursor":"older"'*)
      answer '{"data":['"$first"'],"nextCursor":null,"backwardsCursor":"back"}';;
    *'"method":"thread/turns/list"'*)
      answer '{"data":['"$third,$second"'],"nextCursor":"older","backwardsCursor":"back"}';;
    *)
      refuse 'not a request of this stand-in';;
  esac
done
"#;

/// A temp folder with the stand-in that lists and reads threads.
struct Shelf {
    _temp: tempfile::TempDir,
    home: PathBuf,
    exe: PathBuf,
}

impl Shelf {
    fn new() -> Shelf {
        let temp = tempfile::Builder::new()
            .prefix("relay-codex-shelf-")
            .tempdir()
            .unwrap();
        let home = temp.path().canonicalize().unwrap();
        let exe = home.join("codex");
        let script = SHELF
            .replace("@LOG@", &home.join("codex.log").to_string_lossy())
            .replace("@PID@", &home.join("codex.pid").to_string_lossy())
            .replace("@LONG@", &"x".repeat(300))
            .replace("@BIG@", &"y".repeat(13_000));
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        Shelf {
            _temp: temp,
            home,
            exe,
        }
    }

    fn env(&self, mode: &str) -> Env {
        Env::from([
            ("HOME".to_string(), self.home.to_string_lossy().into_owned()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("MODE".to_string(), mode.to_string()),
        ])
    }

    /// The messages the stand-in was sent, in order.
    fn sent(&self) -> Vec<Value> {
        std::fs::read_to_string(self.home.join("codex.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// Whether the stand-in that was last started still runs.
    fn runs(&self) -> bool {
        let pid = std::fs::read_to_string(self.home.join("codex.pid")).unwrap();
        std::process::Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }
}

#[test]
fn the_listing_asks_page_after_page_and_maps_each_thread() {
    let shelf = Shelf::new();
    let listed = sessions(&shelf.exe, shelf.env("whole"));

    let sent = shelf.sent();
    assert_eq!(sent.len(), 4, "{sent:?}");
    assert_eq!(sent[0]["method"], "initialize");
    assert_eq!(sent[0]["params"]["clientInfo"]["name"], "relay");
    assert_eq!(sent[1]["method"], "initialized");
    assert_eq!(sent[2]["method"], "thread/list");
    assert_eq!(
        sent[2]["params"],
        serde_json::json!({
            "limit": 100, "sortKey": "updated_at",
            "sourceKinds": ["cli", "vscode", "exec", "appServer"],
        })
    );
    assert_eq!(sent[3]["method"], "thread/list");
    assert_eq!(sent[3]["params"]["cursor"], "page-2");
    assert_eq!(sent[3]["params"]["sortKey"], "updated_at");

    // A thread without a folder, or with one that is not a whole path, is not listed.
    let ids: Vec<&str> = listed.iter().map(|thread| thread.id.as_str()).collect();
    assert_eq!(ids, ["t-1", "t-2", "t-5"]);
    assert_eq!(
        listed[0],
        Listed {
            id: "t-1".into(),
            folder: "/w/one".into(),
            title: "Named thread".into(),
            updated_at: "2026-12-07T09:00:00Z".into(),
        }
    );
    // No name: the start of the first message, on one line, and a time in milliseconds.
    let start = "First line second line xxx";
    assert_eq!(&listed[1].title[..start.len()], start);
    assert_eq!(listed[1].title.chars().count(), 120);
    assert_eq!(listed[1].folder, "/w/two");
    assert_eq!(listed[1].updated_at, "2026-12-07T09:00:00Z");
    assert_eq!(listed[2].title, "");
    assert_eq!(listed[2].updated_at, "");
    assert!(!shelf.runs());
}

#[test]
fn the_listing_stops_at_a_hundred_threads() {
    let shelf = Shelf::new();
    let listed = sessions(&shelf.exe, shelf.env("many"));
    assert_eq!(listed.len(), 100);
    assert_eq!(listed[0].id, "t-2-0");
    assert_eq!(listed[99].id, "t-3-39");
    assert_eq!(listed[0].updated_at, "1970-01-01T00:00:01Z");
    // Two pages were enough, so a third was not asked for.
    assert_eq!(shelf.sent().len(), 4);
    assert!(!shelf.runs());
}

#[test]
fn a_transcript_is_the_user_and_agent_messages_oldest_first() {
    let shelf = Shelf::new();
    let said = transcript(&shelf.exe, shelf.env("whole"), "thread-1").unwrap();

    let sent = shelf.sent();
    assert_eq!(sent.len(), 4, "{sent:?}");
    assert_eq!(sent[2]["method"], "thread/turns/list");
    assert_eq!(
        sent[2]["params"],
        serde_json::json!({
            "threadId": "thread-1", "limit": 10, "sortDirection": "desc", "itemsView": "full",
        })
    );
    assert_eq!(sent[3]["method"], "thread/turns/list");
    assert_eq!(sent[3]["params"]["cursor"], "older");
    assert_eq!(sent[3]["params"]["threadId"], "thread-1");
    // Nothing that would start a turn or load the thread.
    assert!(sent.iter().all(|message| {
        let method = message["method"].as_str().unwrap();
        !method.starts_with("turn/") && method != "thread/resume" && method != "thread/start"
    }));

    let big = "y".repeat(12_000);
    assert_eq!(
        said,
        pairs(&[
            ("user", "first"),
            ("assistant", "answer one"),
            // The text parts of what the user sent, without the image.
            ("user", "second\n  more"),
            ("assistant", &big),
            ("user", "third"),
            ("assistant", "looking"),
            ("assistant", "done three"),
        ])
    );
    assert!(!shelf.runs());
}

#[test]
fn a_transcript_is_the_last_sixty_messages() {
    let shelf = Shelf::new();
    let said = transcript(&shelf.exe, shelf.env("whole"), "long").unwrap();
    assert_eq!(said.len(), 60);
    assert_eq!(said[0], ("assistant".to_string(), "m10".to_string()));
    assert_eq!(said[59], ("assistant".to_string(), "m69".to_string()));
    // The newest turn had enough of them, so the older ones were not asked for.
    assert_eq!(shelf.sent().len(), 3);
}

#[test]
fn a_server_without_paged_turns_is_asked_for_the_whole_thread() {
    let shelf = Shelf::new();
    let said = transcript(&shelf.exe, shelf.env("old"), "thread-1").unwrap();
    let sent = shelf.sent();
    assert_eq!(sent[2]["method"], "thread/turns/list");
    assert_eq!(sent[3]["method"], "thread/read");
    assert_eq!(
        sent[3]["params"],
        serde_json::json!({ "threadId": "thread-1", "includeTurns": true })
    );
    assert_eq!(said.len(), 7);
    assert_eq!(said[0], ("user".to_string(), "first".to_string()));
    assert_eq!(said[6], ("assistant".to_string(), "done three".to_string()));
    assert!(!shelf.runs());
}

#[test]
fn an_unknown_thread_or_a_dead_server_gives_nothing() {
    let shelf = Shelf::new();
    assert_eq!(transcript(&shelf.exe, shelf.env("whole"), "missing"), None);
    assert!(!shelf.runs());

    // A server that dies is seen as gone at once: neither call waits out the 20 s a listing or
    // a reading may take in all ([`BROWSE`]), which a call that missed the death would, its
    // deadline counted from before the server started. Held to just under that, so only a call
    // that waited it out fails, never one slowed by a loaded machine.
    let not_waited_out = BROWSE - Duration::from_millis(500);
    let shelf = Shelf::new();
    let started = Instant::now();
    assert_eq!(sessions(&shelf.exe, shelf.env("dies")), Vec::new());
    let took = started.elapsed();
    assert!(took < not_waited_out, "the listing took {took:?}");
    assert!(!shelf.runs());
    let started = Instant::now();
    assert_eq!(transcript(&shelf.exe, shelf.env("dies"), "thread-1"), None);
    let took = started.elapsed();
    assert!(took < not_waited_out, "the reading took {took:?}");
    assert!(!shelf.runs());

    // A page that fails leaves no half list behind.
    let shelf = Shelf::new();
    assert_eq!(sessions(&shelf.exe, shelf.env("breaks")), Vec::new());
    assert_eq!(shelf.sent().len(), 4);
    assert!(!shelf.runs());

    // Not Codex at all, and no such program.
    assert_eq!(sessions(Path::new("/bin/echo"), Env::new()), Vec::new());
    let missing = shelf.home.join("no-such-codex");
    assert_eq!(sessions(&missing, Env::new()), Vec::new());
    assert_eq!(transcript(&missing, Env::new(), "thread-1"), None);
}

/// Lists the real Codex's threads and reads one back; no turn is started. Not part of the
/// suite: `cargo test --test cli_codex_app live_threads -- --ignored --nocapture`, with
/// `CODEX_LIVE_THREAD` to read another thread than the newest.
#[test]
#[ignore = "runs the real Codex"]
fn live_threads() {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let exe = PathBuf::from(var("CODEX_LIVE_EXE").unwrap_or("/opt/homebrew/bin/codex".into()));
    let env = || -> Env { std::env::vars().collect() };
    let short = |text: &str| text.chars().take(60).collect::<String>().replace('\n', " ");

    let started = Instant::now();
    let listed = sessions(&exe, env());
    println!("{} threads in {:?}", listed.len(), started.elapsed());
    for thread in listed.iter().take(3) {
        println!(
            "  {:?} | {} | {}",
            short(&thread.title),
            thread.folder,
            thread.updated_at
        );
    }
    let newest_first = listed
        .windows(2)
        .all(|pair| pair[0].updated_at >= pair[1].updated_at);
    println!("newest first: {newest_first}");

    let id = var("CODEX_LIVE_THREAD").unwrap_or_else(|| listed[0].id.clone());
    let started = Instant::now();
    let said = transcript(&exe, env(), &id).expect("a transcript");
    println!("{} messages of {id} in {:?}", said.len(), started.elapsed());
    for (role, text) in &said {
        println!(
            "  {role}: {:?} ({} chars)",
            short(text),
            text.chars().count()
        );
    }
    let unknown = "00000000-0000-7000-8000-000000000000";
    println!("unknown id: {:?}", transcript(&exe, env(), unknown));
    println!(
        "list unchanged by reading: {}",
        sessions(&exe, env()) == listed
    );
}

#[test]
fn an_effort_is_named_on_the_turn() {
    let machine = Machine::new();
    let mut request = machine.request("Think.");
    request.effort = Some("high".into());
    machine.turn("whole", request, &["allow", "allow"], Stop::Never);
    let sent = machine.sent();
    assert_eq!(sent[3]["method"], "turn/start");
    assert_eq!(sent[3]["params"]["effort"], "high");
}

#[test]
fn each_access_is_a_sandbox_and_an_approval_policy_of_codex_s_own() {
    use relay_cli::delegate::Access;
    for (access, sandbox, policy, reviewer) in [
        (None, "workspace-write", "on-request", "user"),
        (Some(Access::Ask), "workspace-write", "untrusted", "user"),
        (Some(Access::Edit), "workspace-write", "on-request", "user"),
        (
            Some(Access::Auto),
            "workspace-write",
            "on-request",
            "auto_review",
        ),
        (Some(Access::Full), "danger-full-access", "never", "user"),
    ] {
        let machine = Machine::new();
        let mut request = machine.request("Go.");
        request.access = access;
        machine.turn("whole", request, &["allow", "allow"], Stop::Never);
        let thread = &machine.sent()[2]["params"];
        assert_eq!(thread["sandbox"], sandbox, "{access:?}");
        assert_eq!(thread["approvalPolicy"], policy, "{access:?}");
        assert_eq!(thread["approvalsReviewer"], reviewer, "{access:?}");
    }
}
