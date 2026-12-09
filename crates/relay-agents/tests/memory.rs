//! Memory stays bounded while a turn streams far more than the engine keeps and the store is
//! slow. One test in its own binary, so the process's peak memory is this test's.
#![cfg(unix)]

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use relay_agents::engine::{AccountInfo, Accounts, DefaultPolicy, Engine, OpenAccount};
use relay_agents::env::Env;
use relay_agents::model::{Agent, Caller, ItemKind, MAX_OUTPUT, MAX_TEXT, Op, ThreadState};
use relay_agents::provider::Provider;
use relay_agents::providers::claude::ClaudeProvider;
use relay_agents::providers::codex::CodexProvider;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::json;

const MIB: u64 = 1024 * 1024;
/// What each stand-in streams of output, and again of tool input.
const STREAMED: usize = 50 * 1024 * 1024;
/// The highest the process's memory may reach.
const PEAK_LIMIT: u64 = 256 * MIB;
/// Each write to the store waits this long.
const SLOW_WRITE: Duration = Duration::from_millis(200);
const WAIT: Duration = Duration::from_secs(120);

/// `claude -p` stand-in: a Bash call whose input streams in 64 KiB pieces, then a text block
/// streamed the same way.
const CLAUDE: &str = r#"#!/usr/bin/env python3
import json, sys
total = int(sys.argv[-1].split()[1])
piece = "x" * 65536
def emit(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
def delta(index, d):
    emit({"type": "stream_event", "event": {"type": "content_block_delta", "index": index, "delta": d}})
emit({"type": "system", "subtype": "init", "session_id": "sess-big"})
emit({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_big", "role": "assistant", "content": []}}})
emit({"type": "stream_event", "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "tu_big", "name": "Bash", "input": {}}}})
delta(0, {"type": "input_json_delta", "partial_json": '{"command": "'})
for _ in range(total // len(piece)):
    delta(0, {"type": "input_json_delta", "partial_json": piece})
delta(0, {"type": "input_json_delta", "partial_json": '"}'})
emit({"type": "stream_event", "event": {"type": "content_block_stop", "index": 0}})
emit({"type": "stream_event", "event": {"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}})
for _ in range(total // len(piece)):
    delta(1, {"type": "text_delta", "text": piece})
emit({"type": "stream_event", "event": {"type": "content_block_stop", "index": 1}})
emit({"type": "result", "subtype": "success", "is_error": False, "result": "done", "session_id": "sess-big"})
sys.stdout.flush()
"#;

/// `codex app-server` stand-in: a command whose output streams in 64 KiB pieces, a tool call
/// with an 8 MiB input, and an edit of three files with 200 KB diffs each.
const CODEX: &str = r#"#!/usr/bin/env python3
import json, sys
piece = "y" * 65536
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
while True:
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    msg = json.loads(line)
    method, rid, params = msg.get("method"), msg.get("id"), msg.get("params") or {}
    if method == "initialize":
        send({"id": rid, "result": {"userAgent": "stand-in"}})
    elif method == "thread/start":
        send({"id": rid, "result": {"thread": {"id": "codex-big", "turns": []}}})
    elif method == "turn/start":
        total = int(params["input"][0]["text"].split()[1])
        tid, turn = "codex-big", "turn-big"
        send({"id": rid, "result": {"turn": {"id": turn, "status": "inProgress", "items": []}}})
        def note(m, p):
            p.update({"threadId": tid, "turnId": turn})
            sys.stdout.write(json.dumps({"method": m, "params": p}) + "\n")
        note("item/started", {"item": {"type": "commandExecution", "id": "c1", "command": "gen", "status": "inProgress"}})
        for _ in range(total // len(piece)):
            note("item/commandExecution/outputDelta", {"itemId": "c1", "delta": piece})
        note("item/completed", {"item": {"type": "commandExecution", "id": "c1", "command": "gen", "status": "completed", "exitCode": 0}})
        note("item/completed", {"item": {"type": "mcpToolCall", "id": "t1", "server": "s", "tool": "put", "status": "completed", "arguments": {"blob": "z" * (8 * 1024 * 1024)}, "result": None, "error": None}})
        diff = ("+" + "d" * 99 + "\n") * 2000
        note("item/completed", {"item": {"type": "fileChange", "id": "f1", "status": "completed", "changes": [{"path": p, "kind": {"type": "update"}, "diff": diff} for p in ("a.rs", "b.rs", "c.rs")]}})
        note("turn/completed", {"turn": {"id": turn, "status": "completed", "items": [], "error": None}})
        sys.stdout.flush()
    elif rid is not None:
        send({"id": rid, "result": {}})
"#;

/// The most memory this process has used so far, in bytes.
fn peak_memory() -> u64 {
    // SAFETY: getrusage only fills the struct it is given.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        usage
    };
    let max = u64::try_from(usage.ru_maxrss).unwrap_or(0);
    // macOS counts bytes, Linux kibibytes.
    if cfg!(target_os = "macos") {
        max
    } else {
        max * 1024
    }
}

struct OneAccount(PathBuf);

impl Accounts for OneAccount {
    fn list(&self, agent: Agent) -> Vec<AccountInfo> {
        if agent != Agent::Claude {
            return Vec::new();
        }
        vec![AccountInfo {
            id: "acct".to_owned(),
            name: "Work".to_owned(),
            signed_in: None,
        }]
    }

    fn open(&self, _agent: Agent, _account_id: &str) -> Result<OpenAccount, String> {
        Ok(OpenAccount {
            name: "Work".to_owned(),
            profile: self.0.clone(),
            guard: Box::new(()),
        })
    }
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// Runs one turn of `agent` with the store slowed down; the items it saved.
fn run_big_turn(
    engine: &Engine,
    folder: &Path,
    agent: &str,
    account: Option<&str>,
) -> Vec<ItemKind> {
    let project = engine
        .call(
            &Caller::Desktop,
            "project.add",
            json!({ "path": folder.display().to_string() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut create = json!({ "projectId": project, "agent": agent, "access": "read" });
    if let Some(account) = account {
        create["accountId"] = json!(account);
    }
    let thread = engine
        .call(&Caller::Desktop, "thread.create", create)
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    engine.set_flush_every(Duration::from_millis(1));
    engine
        .with_store(|s| {
            s.slow_writes(SLOW_WRITE);
            Ok(())
        })
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);
    engine
        .call(
            &Caller::Desktop,
            "thread.send",
            json!({ "id": thread, "clientMsgId": format!("m-{agent}"), "text": format!("stream {STREAMED}") }),
        )
        .unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.checked_duration_since(Instant::now()).unwrap();
        let env = sub.recv_timeout(left).expect("the turn did not end");
        if let Op::ThreadUpsert { thread: t } = &env.op
            && t.id == thread
            && t.turn == 1
            && matches!(t.state, ThreadState::Idle | ThreadState::Failed)
        {
            assert_eq!(t.state, ThreadState::Idle, "{:?}", t.error);
            break;
        }
    }
    engine
        .with_store(|s| {
            s.slow_writes(Duration::ZERO);
            s.items(&thread, None, 100)
        })
        .unwrap()
        .into_iter()
        .map(|item| item.kind)
        .collect()
}

#[test]
fn memory_stays_bounded_while_a_turn_streams_with_a_slow_store() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let bin = root.join("bin");
    let work = root.join("work");
    let profile = root.join("profile");
    for dir in [&bin, &work, &profile] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let env = Env::from([
        ("HOME".to_owned(), root.display().to_string()),
        (
            "PATH".to_owned(),
            format!("{}:/usr/bin:/bin", bin.display()),
        ),
    ]);
    let claude = script(&bin, "claude", CLAUDE);
    let codex = script(&bin, "codex", CODEX);

    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(ClaudeProvider::new(
            claude,
            env.clone(),
            None,
            Arc::new(OneAccount(profile.clone())),
        )),
    );
    providers.insert(Agent::Codex, Arc::new(CodexProvider::new(codex, env)));
    let engine = Engine::with_policy_and_accounts(
        Store::open(&root.join("store"), LockBy::Cli).unwrap(),
        providers,
        Arc::new(DefaultPolicy),
        Arc::new(OneAccount(profile)),
    )
    .unwrap();

    let before = peak_memory();

    let claude_items = run_big_turn(&engine, &work, "claude", Some("acct"));
    let after_claude = peak_memory();
    assert!(claude_items.iter().any(|kind| matches!(
        kind,
        ItemKind::ToolCall { input: Some(input), truncated: true, .. } if input.len() == MAX_OUTPUT
    )), "{claude_items:?}");
    assert!(claude_items.iter().any(|kind| matches!(
        kind,
        ItemKind::AssistantMessage { text, truncated: true } if text.len() == MAX_TEXT
    )));

    let codex_dir = work.join("codex");
    std::fs::create_dir_all(&codex_dir).unwrap();
    let codex_items = run_big_turn(&engine, &codex_dir, "codex", None);
    let after_codex = peak_memory();
    assert!(codex_items.iter().any(|kind| matches!(
        kind,
        ItemKind::ToolCall { output: Some(output), truncated: true, .. } if output.len() == MAX_OUTPUT
    )));
    assert!(codex_items.iter().any(|kind| matches!(
        kind,
        ItemKind::ToolCall { input: Some(input), truncated: true, .. } if input.len() == MAX_OUTPUT
    )));
    assert!(codex_items.iter().any(|kind| matches!(
        kind,
        ItemKind::ToolCall { diffs, truncated: true, .. }
            if diffs.len() == 3
                && diffs.iter().map(|d| d.patch.len()).sum::<usize>() <= 256 * 1024
    )));
    engine.shutdown();

    eprintln!(
        "peak memory: {} MiB before, {} MiB after the Claude turn, {} MiB after the Codex turn",
        before / MIB,
        after_claude / MIB,
        after_codex / MIB
    );
    assert!(
        after_codex < PEAK_LIMIT,
        "peak memory {} MiB is over {} MiB",
        after_codex / MIB,
        PEAK_LIMIT / MIB
    );
}
