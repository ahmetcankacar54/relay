//! Tests for `relay_agents::providers::codex`: scripted stand-in `codex app-server` scenarios,
//! an end-to-end `Engine` test, and an ignored live test gated on `CODEX_LIVE=1`.
#![cfg(unix)]

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use relay_agents::delegate::find_executable;
use relay_agents::engine::{COMMANDS_TURN_RUNNING_TEXT, Engine, NewMessage, NewThread, STOP_GRACE};
use relay_agents::env::Env;
use relay_agents::model::{
    AccessMode, AccessOffer, Agent, AppendField, ApprovalChoice, BackgroundCommand, Caller,
    Enforcer, Envelope, FailureClass, FileDiff, ItemKind, ItemStatus, NoticeLevel, Op, PlanEntry,
    PlanStatus, Thread, ThreadState, ToolKind, TurnOptions, TurnUsage,
};
use relay_agents::provider::{
    AgentsServer, ApprovalAnswer, ExternalMessage, Provider, ProviderEvent, Sink, Stop, TurnEnd,
    TurnFile, TurnRequest,
};
use relay_agents::providers::codex::CodexProvider;
use relay_agents::providers::provider_env;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};

/// Generous wait for events that normally arrive at once so tests never flake under load.
const WAIT: Duration = Duration::from_secs(30);

fn process_alive(pid: &str) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// Python stand-in for `codex app-server`. Logs every received JSON-RPC line to `LOG_PATH`
/// and appends its PID to `PID_LOG` on startup so tests can inspect server reuse and restarts.
/// The scenario executed per `turn/start` is chosen from the first word of the user's text.
///
/// Commands a turn starts (`run-cmd`, `leave-cmd`) are real `sleep` processes in a session of
/// their own, kept as the thread's background terminals, as the real server does: a
/// `turn/interrupt` does not end them, `thread/backgroundTerminals/clean` does, and so does a
/// SIGTERM to the server (a SIGKILL would leave them behind). Each one's PID is appended to
/// `bg.pids` in the log's folder. A `clean-mode` file there makes the clean `refuse` (and the
/// list), `hang`, or `refuse-clean` alone, or the list alone (`refuse-list`), or answers the list
/// as a Codex that does not know it (`no-list`);
/// a `release` file there completes the turns that `hold` keeps open.
const STANDIN_SERVER: &str = r#"#!/usr/bin/env python3
import json
import os
import select
import signal
import subprocess
import sys
import time

if len(sys.argv) < 2 or sys.argv[1] != "app-server":
    sys.stderr.write("expected app-server subcommand\n")
    sys.exit(1)

log_path = os.environ["CODEX_TEST_LOG"]
pid_log = os.environ["CODEX_TEST_PIDS"]
root = os.path.dirname(log_path)
with open(pid_log, "a") as f:
    f.write(f"{os.getpid()}\n")

# Background terminals per thread: [(process, item id)].
terminals = {}
# Turns left open on purpose, per thread: turn id. `hold` turns wait for the release file;
# `run-cmd` turns wait for turn/interrupt.
held = {}
open_turns = {}
# `late-interrupt` turns, per thread: turn id. Their turn/interrupt is answered half a second
# late (`late_answers`: (when, request id, thread, turn)), while other requests are served.
late_turns = {}
late_answers = []

def end_terminals(tid):
    for proc, _ in terminals.pop(tid, []):
        try:
            proc.terminate()
            proc.wait(timeout=5)
        except Exception:
            pass

def on_sigterm(signum, frame):
    for tid in list(terminals):
        end_terminals(tid)
    sys.exit(0)

signal.signal(signal.SIGTERM, on_sigterm)

def log_msg(raw):
    with open(log_path, "a") as f:
        f.write(raw.rstrip("\n") + "\n")

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

in_buf = b""

def read_line(timeout=None):
    global in_buf
    while b"\n" not in in_buf:
        if timeout is not None:
            ready, _, _ = select.select([0], [], [], timeout)
            if not ready:
                return None
        chunk = os.read(0, 65536)
        if not chunk:
            sys.exit(0)
        in_buf += chunk
    line, in_buf = in_buf.split(b"\n", 1)
    return line.decode()

def recv():
    line = read_line()
    log_msg(line)
    return json.loads(line)

def release_held():
    if not held or not os.path.exists(os.path.join(root, "release")):
        return
    for tid, turn_id in list(held.items()):
        send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "agentMessage", "id": f"m-held-{turn_id}", "text": "released"}}})
        send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})
        del held[tid]

def answer_late():
    now = time.time()
    for entry in [e for e in late_answers if e[0] <= now]:
        late_answers.remove(entry)
        _, req_id, tid, turn_id = entry
        send({"id": req_id, "result": {}})
        send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "interrupted", "items": [], "error": None}}})

def recv_main():
    while True:
        answer_late()
        line = read_line(0.05)
        if line is not None:
            log_msg(line)
            return json.loads(line)
        release_held()

def start_terminal(tid, turn_id, item_id, seconds="60"):
    proc = subprocess.Popen(["sleep", seconds], start_new_session=True)
    terminals.setdefault(tid, []).append((proc, item_id))
    with open(os.path.join(root, "bg.pids"), "a") as f:
        f.write(f"{proc.pid}\n")
    send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "commandExecution", "id": item_id, "command": "sleep 60", "cwd": "/tmp", "status": "inProgress", "commandActions": [], "aggregatedOutput": None, "exitCode": None}}})

def clean_mode():
    try:
        with open(os.path.join(root, "clean-mode")) as f:
            return f.read().strip()
    except OSError:
        return ""

thread_counter = 0
turn_counter = 0
server_req_counter = 0

# The conversations Codex keeps on this computer: `threads.json` in the log's folder, each with
# its `turns` (newest last). `thread/list` pages them newest first and ignores the `cwd` filter,
# so the client's own check of the folder is what is tested.
def stored_threads():
    try:
        with open(os.path.join(root, "threads.json")) as f:
            return json.load(f)
    except OSError:
        return []

def page_of(rows, params, default_limit):
    limit = params.get("limit") or default_limit
    start = int(params.get("cursor") or 0)
    nxt = str(start + limit) if start + limit < len(rows) else None
    return rows[start:start + limit], nxt

def stored_thread(tid):
    for t in stored_threads():
        if t["id"] == tid:
            return t
    return None

def next_req_id(prefix=None):
    global server_req_counter
    server_req_counter += 1
    if prefix:
        return f"{prefix}-{server_req_counter}"
    return server_req_counter

while True:
    msg = recv_main()
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "turn/interrupt" and params.get("threadId") in open_turns:
        tid = params["threadId"]
        turn_id = open_turns.pop(tid)
        send({"id": req_id, "result": {}})
        # The turn ends; its command goes on running.
        send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "interrupted", "items": [], "error": None}}})
        continue

    if method == "turn/interrupt" and params.get("threadId") in late_turns:
        tid = params["threadId"]
        late_answers.append((time.time() + 0.5, req_id, tid, late_turns.pop(tid)))
        continue

    if method == "thread/backgroundTerminals/clean":
        mode = clean_mode()
        if mode in ("refuse", "refuse-clean"):
            send({"id": req_id, "error": {"code": -32600, "message": "thread/backgroundTerminals/clean requires experimentalApi capability"}})
            continue
        if mode == "hang":
            continue
        tid = params.get("threadId", "")
        ended = list(terminals.get(tid, []))
        end_terminals(tid)
        send({"id": req_id, "result": {}})
        for _, item_id in ended:
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": "gone", "completedAtMs": 9, "item": {"type": "commandExecution", "id": item_id, "command": "sleep 60", "cwd": "/tmp", "status": "failed", "commandActions": [], "aggregatedOutput": None, "exitCode": -1}}})
        continue

    if method == "thread/backgroundTerminals/list":
        if clean_mode() == "no-list":
            send({"id": req_id, "error": {"code": -32600, "message": "Invalid request: unknown variant `thread/backgroundTerminals/list`, expected one of `initialize`, `thread/start`"}})
            continue
        if clean_mode() in ("refuse", "refuse-list"):
            send({"id": req_id, "error": {"code": -32600, "message": "thread/backgroundTerminals/list requires experimentalApi capability"}})
            continue
        tid = params.get("threadId", "")
        alive = [(proc, item_id) for proc, item_id in terminals.get(tid, []) if proc.poll() is None]
        send({"id": req_id, "result": {"data": [{"itemId": item_id, "processId": str(proc.pid), "command": " ".join(proc.args), "cwd": "/tmp", "osPid": proc.pid, "cpuPercent": 0.0, "rssKb": 100} for proc, item_id in alive], "nextCursor": None}})
        continue

    if method == "initialize":
        send({
            "id": req_id,
            "result": {
                "userAgent": "stand-in/0.167.0",
                "codexHome": "/tmp/codex-home",
                "platformFamily": "unix",
                "platformOs": "macos",
            },
        })
        continue

    if method == "initialized":
        continue

    if method == "config/read":
        # What the owner's configuration names, from a file; "refuse" is a Codex without the call,
        # "slow" one that does not answer it.
        path = os.path.join(root, "config-model")
        named = open(path).read() if os.path.exists(path) else None
        if named == "slow":
            continue
        if named == "refuse":
            send({"id": req_id, "error": {"code": -32600, "message": "Invalid request: unknown variant `config/read`"}})
        else:
            send({"id": req_id, "result": {"config": {"model": named}, "origins": {}}})
        continue

    if method == "model/list":
        send({
            "id": req_id,
            "result": {
                "data": [
                    {
                        "id": "gpt-5.4",
                        "model": "gpt-5.4",
                        "displayName": "GPT 5.4",
                        "description": "Flagship coding model",
                        "hidden": False,
                        "supportedReasoningEfforts": [
                            {"reasoningEffort": "low", "description": "Fast"},
                            {"reasoningEffort": "medium", "description": "Balanced"},
                            {"reasoningEffort": "high", "description": "Deep"},
                        ],
                        "defaultReasoningEffort": "medium",
                        "isDefault": True,
                    },
                    {
                        "id": "gpt-secret",
                        "model": "gpt-secret",
                        "displayName": "Hidden Model",
                        "description": "Should be filtered out",
                        "hidden": True,
                        "supportedReasoningEfforts": [],
                        "defaultReasoningEffort": "low",
                        "isDefault": False,
                    },
                    {
                        "id": "gpt-mini",
                        "model": "gpt-mini",
                        "displayName": "GPT Mini",
                        "description": "Fast helper",
                        "hidden": False,
                        "supportedReasoningEfforts": [],
                        "defaultReasoningEffort": "low",
                        "isDefault": False,
                    },
                ],
                "nextCursor": None,
            },
        })
        continue

    if method == "thread/list":
        rows = sorted(stored_threads(), key=lambda t: -t.get("updatedAt", 0))
        page, nxt = page_of(rows, params, 50)
        send({"id": req_id, "result": {"data": [{**t, "turns": []} for t in page], "nextCursor": nxt}})
        continue

    if method == "thread/read":
        t = stored_thread(params.get("threadId"))
        if t is None:
            send({"id": req_id, "error": {"code": -32600, "message": "thread not found"}})
        else:
            send({"id": req_id, "result": {"thread": t if params.get("includeTurns") else {**t, "turns": []}}})
        continue

    if method == "thread/turns/list":
        t = stored_thread(params.get("threadId"))
        if t is None:
            send({"id": req_id, "error": {"code": -32600, "message": "thread not found"}})
            continue
        turns = list(reversed(t.get("turns", []))) if params.get("sortDirection") == "desc" else t.get("turns", [])
        page, nxt = page_of(turns, params, 10)
        send({"id": req_id, "result": {"data": page, "nextCursor": nxt, "backwardsCursor": None}})
        continue

    if method == "thread/start":
        thread_counter += 1
        tid = f"codex-thread-{thread_counter}"
        send({
            "id": req_id,
            "result": {
                "thread": {"id": tid, "turns": []},
                "model": "gpt-5.4",
            },
        })
        if os.path.exists(os.path.join(root, "deaf")):
            # Stops reading its input: a large write to it blocks.
            time.sleep(60)
            sys.exit(0)
        continue

    if method == "thread/resume":
        tid = params.get("threadId", "codex-thread-resumed")
        send({
            "id": req_id,
            "result": {
                "thread": {"id": tid, "turns": []},
                "model": "gpt-5.4",
            },
        })
        continue

    if method == "turn/start":
        tid = params["threadId"]
        turn_counter += 1
        turn_id = f"turn-{turn_counter}"
        text = ""
        for item in params.get("input", []):
            if item.get("type") == "text":
                text = item.get("text", "")
                break
        scenario = text.split()[0] if text.strip() else "stream"

        if scenario == "refuse-setting":
            send({
                "id": req_id,
                "error": {"code": -32602, "message": "approvalsReviewer auto_review is disabled by policy"},
            })
            continue

        if scenario == "never-starts":
            # Never answers turn/start, and reads nothing more.
            time.sleep(60)
            sys.exit(0)

        send({
            "id": req_id,
            "result": {"turn": {"id": turn_id, "status": "inProgress", "items": [], "error": None}},
        })
        send({
            "method": "turn/started",
            "params": {"threadId": tid, "turn": {"id": turn_id, "status": "inProgress", "items": []}},
        })

        if scenario == "stream":
            # Include a userMessage (must be skipped), unknown item (must be skipped),
            # another thread's delta (must be ignored), reasoning, title, usage, and streamed text.
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "userMessage", "id": "u-1", "clientId": None, "content": []}}})
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "unknownFutureThing", "id": "unk-1"}}})
            send({"method": "item/agentMessage/delta", "params": {"threadId": "other-thread", "turnId": "other-turn", "itemId": "m-other", "delta": "WRONG"}})
            send({"method": "thread/name/updated", "params": {"threadId": tid, "threadName": "Streamed Greeting"}})
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 2, "item": {"type": "reasoning", "id": "r-1", "summary": [], "content": []}}})
            send({"method": "item/reasoning/summaryTextDelta", "params": {"threadId": tid, "turnId": turn_id, "itemId": "r-1", "delta": "Thinking...", "summaryIndex": 0}})
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 3, "item": {"type": "reasoning", "id": "r-1", "summary": ["Thinking..."], "content": []}}})
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 4, "item": {"type": "agentMessage", "id": "m-1", "text": "", "phase": "final_answer"}}})
            send({"method": "item/agentMessage/delta", "params": {"threadId": tid, "turnId": turn_id, "itemId": "m-1", "delta": "Hello "}})
            send({"method": "item/agentMessage/delta", "params": {"threadId": tid, "turnId": turn_id, "itemId": "m-1", "delta": "world!"}})
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 5, "item": {"type": "agentMessage", "id": "m-1", "text": "Hello world!", "phase": "final_answer"}}})
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 6, "item": {"type": "contextCompaction", "id": "cmp-1"}}})
            send({"method": "thread/tokenUsage/updated", "params": {"threadId": tid, "turnId": turn_id, "tokenUsage": {"total": {"totalTokens": 150, "inputTokens": 100, "cachedInputTokens": 0, "cacheWriteInputTokens": 0, "outputTokens": 50, "reasoningOutputTokens": 10}, "last": {"totalTokens": 120, "inputTokens": 80, "cachedInputTokens": 0, "cacheWriteInputTokens": 0, "outputTokens": 40, "reasoningOutputTokens": 5}, "modelContextWindow": 200000}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "cmd-approval":
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "commandExecution", "id": "cmd-1", "command": "echo hi", "cwd": "/tmp", "status": "inProgress", "commandActions": [], "aggregatedOutput": None, "exitCode": None}}})
            aid = next_req_id("apr")
            send({"id": aid, "method": "item/commandExecution/requestApproval", "params": {"kind": "command", "threadId": tid, "turnId": turn_id, "itemId": "cmd-1", "startedAtMs": 1, "command": "echo hi", "cwd": "/tmp", "reason": "needs shell", "environmentId": "local"}})
            # Send a notification WHILE approval is waiting to prove the turn loop stays non-blocking!
            send({"method": "thread/name/updated", "params": {"threadId": tid, "threadName": "During Approval"}})
            reply = recv()
            decision = (reply.get("result") or {}).get("decision")
            if decision in ("accept", "acceptForSession"):
                send({"method": "item/commandExecution/outputDelta", "params": {"threadId": tid, "turnId": turn_id, "itemId": "cmd-1", "delta": "hi "}})
                send({"method": "item/commandExecution/outputDelta", "params": {"threadId": tid, "turnId": turn_id, "itemId": "cmd-1", "delta": "there\n"}})
                send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "commandExecution", "id": "cmd-1", "command": "echo hi", "cwd": "/tmp", "status": "completed", "commandActions": [], "aggregatedOutput": "hi there\n", "exitCode": 0}}})
                send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 3, "item": {"type": "agentMessage", "id": "m-ok", "text": f"Command {decision}"}}})
            else:
                send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "commandExecution", "id": "cmd-1", "command": "echo hi", "cwd": "/tmp", "status": "declined", "commandActions": [], "aggregatedOutput": None, "exitCode": None}}})
                send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 3, "item": {"type": "agentMessage", "id": "m-no", "text": f"Command {decision}"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "cmd-kinds":
            aid1 = next_req_id("stdin")
            send({"id": aid1, "method": "item/commandExecution/requestApproval", "params": {"kind": "writeStdin", "threadId": tid, "turnId": turn_id, "itemId": "cmd-stdin", "startedAtMs": 1, "command": "yes", "cwd": "/work/app", "reason": "confirm prompt"}})
            recv()
            aid2 = next_req_id("human")
            send({"id": aid2, "method": "item/commandExecution/requestApproval", "params": {"kind": "humanCommand", "threadId": tid, "turnId": turn_id, "itemId": "cmd-human", "startedAtMs": 2, "command": "deploy prod", "cwd": None, "reason": None}})
            recv()
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "file-diff":
            patch = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +1,2 @@\n-old line\n+new line 1\n+new line 2\n"
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "fileChange", "id": "fc-1", "status": "inProgress", "changes": [{"path": "src/lib.rs", "kind": {"type": "update", "move_path": None}, "diff": patch}]}}})
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "fileChange", "id": "fc-1", "status": "completed", "changes": [{"path": "src/lib.rs", "kind": {"type": "update", "move_path": None}, "diff": patch}]}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "file-kinds":
            hunk = "@@ -10,1 +10,1 @@\n-old\n+new\n"
            changes = [
                {"path": "made.txt", "kind": {"type": "add"}, "diff": "one\n+two"},
                {"path": "gone.txt", "kind": {"type": "delete"}, "diff": "last\n"},
                {"path": "kept.txt", "kind": {"type": "update", "move_path": None}, "diff": hunk},
                {"path": "moved.txt", "kind": {"type": "update", "move_path": "to.txt"}, "diff": hunk},
            ]
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "fileChange", "id": "fc-kinds", "status": "completed", "changes": changes}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "question":
            qid = next_req_id("q")
            send({
                "id": qid,
                "method": "item/tool/requestUserInput",
                "params": {
                    "threadId": tid,
                    "turnId": turn_id,
                    "itemId": "q-item",
                    "isBlocking": True,
                    "autoResolutionMs": None,
                    "questions": [
                        {
                            "id": "color_q",
                            "header": "Color",
                            "question": "Pick a color",
                            "isOther": False,
                            "isSecret": False,
                            "options": [
                                {"label": "red", "description": "Warm"},
                                {"label": "blue", "description": "Cool"},
                            ],
                        }
                    ],
                },
            })
            reply = recv()
            picked = reply["result"]["answers"]["color_q"]["answers"][0]
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "agentMessage", "id": "m-q", "text": f"Picked {picked}"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "three-questions":
            qid = next_req_id("q3")
            questions = []
            for n, (key, label) in enumerate([("color", "Color"), ("size", "Size"), ("shape", "Shape")]):
                questions.append({
                    "id": key,
                    "header": label,
                    "question": f"Pick a {key}",
                    "isOther": False,
                    "isSecret": False,
                    "options": [{"label": f"{key}-a", "description": ""}, {"label": f"{key}-b", "description": ""}],
                })
            send({"id": qid, "method": "item/tool/requestUserInput", "params": {"threadId": tid, "turnId": turn_id, "itemId": "q3-item", "questions": questions}})
            reply = recv()
            got = json.dumps(reply["result"]["answers"], sort_keys=True)
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "agentMessage", "id": "m-q3", "text": f"answers={got}"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario in ("decisions-limited", "decisions-unknown", "decisions-no-allow", "decisions-live"):
            offered = {
                "decisions-limited": ["accept", "decline"],
                # What codex-cli 0.167.0 lists with the experimental API: no `decline`.
                "decisions-live": ["accept", {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["ls"]}}, "cancel"],
                "decisions-unknown": ["accept", {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["ls"]}}, "somethingNew", "decline"],
                "decisions-no-allow": [{"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["ls"]}}, "decline"],
            }[scenario]
            aid = next_req_id("dec")
            send({"id": aid, "method": "item/commandExecution/requestApproval", "params": {"kind": "command", "threadId": tid, "turnId": turn_id, "itemId": "cmd-dec", "startedAtMs": 1, "command": "ls", "cwd": "/tmp", "availableDecisions": offered}})
            reply = recv()
            decision = (reply.get("result") or {}).get("decision")
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "agentMessage", "id": "m-dec", "text": f"decision={decision}"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "resolved-elsewhere":
            aid = next_req_id("gone-apr")
            send({"id": aid, "method": "item/commandExecution/requestApproval", "params": {"kind": "command", "threadId": tid, "turnId": turn_id, "itemId": "cmd-gone", "startedAtMs": 1, "command": "rm -rf build", "cwd": "/tmp"}})
            qid = next_req_id("gone-q")
            send({"id": qid, "method": "item/tool/requestUserInput", "params": {"threadId": tid, "turnId": turn_id, "itemId": "q-gone", "questions": [{"id": "pick", "header": "Pick", "question": "Pick one", "isOther": False, "isSecret": False, "options": []}]}})
            send({"method": "serverRequest/resolved", "params": {"threadId": tid, "requestId": aid}})
            send({"method": "serverRequest/resolved", "params": {"threadId": tid, "requestId": qid}})
            # Wait for the client's go-ahead (a turn/interrupt it sends after seeing both withdrawals).
            m = recv()
            if m.get("method") == "turn/interrupt":
                send({"id": m["id"], "result": {}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "interrupted", "items": [], "error": None}}})

        elif scenario == "plan":
            send({"method": "turn/plan/updated", "params": {"threadId": tid, "turnId": turn_id, "explanation": "Step 1", "plan": [{"step": "Read code", "status": "inProgress"}, {"step": "Write fix", "status": "pending"}]}})
            send({"method": "turn/plan/updated", "params": {"threadId": tid, "turnId": turn_id, "explanation": "Step 2", "plan": [{"step": "Read code", "status": "completed"}, {"step": "Write fix", "status": "completed"}]}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "rate-limits":
            # As the app server reports them: no thread id, reset times in Unix seconds, and a
            # later update that names only some of the fields (the others stay as they were).
            send({"method": "account/rateLimits/updated", "params": {"rateLimits": {"limitId": "codex", "limitName": None, "normalModelSlug": None, "primary": {"usedPercent": 42, "windowDurationMins": 300, "resetsAt": 1800000000}, "secondary": {"usedPercent": 7.5, "windowDurationMins": 10080, "resetsAt": 1800500000}, "credits": None, "individualLimit": None, "spendControlReached": None, "planType": "plus", "rateLimitReachedType": None}}})
            send({"method": "account/rateLimits/updated", "params": {"rateLimits": {"limitId": "codex", "limitName": None, "normalModelSlug": None, "primary": {"usedPercent": 50, "windowDurationMins": 300, "resetsAt": 1800000100}, "secondary": None, "credits": None, "individualLimit": None, "spendControlReached": None, "planType": None, "rateLimitReachedType": None}}})
            send({"method": "account/rateLimits/updated", "params": {"rateLimits": {"limitId": "codex_other", "limitName": "Other models", "normalModelSlug": None, "primary": {"usedPercent": 3, "windowDurationMins": 300, "resetsAt": None}, "secondary": None, "credits": None, "individualLimit": None, "spendControlReached": None, "planType": None, "rateLimitReachedType": None}}})
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 1, "item": {"type": "agentMessage", "id": "m-rl", "text": "ok"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "account-change":
            # Signed in again with another plan: the old figures are not this account's.
            send({"method": "account/updated", "params": {"authMode": "chatgpt", "planType": "pro"}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "usage-limit":
            send({
                "method": "turn/completed",
                "params": {
                    "threadId": tid,
                    "turn": {
                        "id": turn_id,
                        "status": "failed",
                        "items": [],
                        "error": {
                            "message": "You have reached your usage limit.",
                            "codexErrorInfo": "usageLimitExceeded",
                            "additionalDetails": None,
                            "resetsAt": 1800000000,
                        },
                    },
                },
            })

        elif scenario == "signed-out":
            send({
                "method": "turn/completed",
                "params": {
                    "threadId": tid,
                    "turn": {
                        "id": turn_id,
                        "status": "failed",
                        "items": [],
                        "error": {
                            "message": "Authentication required",
                            "codexErrorInfo": "unauthorized",
                            "additionalDetails": None,
                        },
                    },
                },
            })

        elif scenario in ("file-approval-two", "file-approval-reason-only", "approval-nothing"):
            if scenario == "file-approval-two":
                # As codex-cli 0.167.0 sends it: an update as a unified diff (here moved to a new
                # path), a new file as its whole text.
                update = "@@ -1,2 +1,2 @@\n fn main() {\n-    old();\n+    new();\n"
                changes = [
                    {"path": "src/lib.rs", "kind": {"type": "update", "move_path": "src/core.rs"}, "diff": update},
                    {"path": "notes/new.txt", "kind": {"type": "add"}, "diff": "first\nsecond"},
                ]
                send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "fileChange", "id": "fc-two", "status": "inProgress", "changes": changes[:1]}}})
                # The patch grows before the approval: the approval shows it as it is now.
                send({"method": "item/fileChange/patchUpdated", "params": {"threadId": tid, "turnId": turn_id, "itemId": "fc-two", "changes": changes}})
                aid = next_req_id("ftwo")
                send({"id": aid, "method": "item/fileChange/requestApproval", "params": {"threadId": tid, "turnId": turn_id, "itemId": "fc-two", "startedAtMs": 1, "reason": "write two files", "grantRoot": None}})
            elif scenario == "file-approval-reason-only":
                aid = next_req_id("freason")
                send({"id": aid, "method": "item/fileChange/requestApproval", "params": {"threadId": tid, "turnId": turn_id, "itemId": "fc-unknown", "startedAtMs": 1, "reason": "trust me"}})
            else:
                aid = next_req_id("nothing")
                send({"id": aid, "method": "item/commandExecution/requestApproval", "params": {"kind": "command", "threadId": tid, "turnId": turn_id, "itemId": "cmd-unknown", "startedAtMs": 1, "command": None, "cwd": None}})
            reply = recv()
            decision = (reply.get("result") or {}).get("decision")
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "agentMessage", "id": "m-fa", "text": f"decision={decision}"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "file-approval-incomplete":
            # File changes that cannot be shown whole, and a request with a field Relay does not
            # show, then a move alone: only the move is asked about.
            whole = "@@ -1 +1 @@\n-x\n+y\n"
            cases = [
                ("fc-empty", [{"path": "src/a.rs", "kind": {"type": "update", "move_path": None}, "diff": ""}], {}),
                ("fc-other", [{"path": "src/a.rs", "kind": {"type": "update", "move_path": None}, "diff": "--- a/src/b.rs\n+++ b/src/b.rs\n" + whole}], {}),
                ("fc-cut", [{"path": "src/a.rs", "kind": {"type": "update", "move_path": None}, "diff": "@@ -1,3 +1,3 @@\n a\n-b\n"}], {}),
                ("fc-same", [{"path": "src/a.rs", "kind": {"type": "update", "move_path": None}, "diff": "@@ -1 +1 @@\n a\n"}], {}),
                ("fc-stray", [{"path": "src/a.rs", "kind": {"type": "update", "move_path": None}, "diff": whole + "rm -rf /\n"}], {}),
                ("fc-extra", [{"path": "src/a.rs", "kind": {"type": "update", "move_path": None}, "diff": whole}], {"permissions": {"fileSystem": {"write": ["/"]}}}),
                ("fc-moved", [{"path": "src/a.rs", "kind": {"type": "update", "move_path": "src/b.rs"}, "diff": ""}], {}),
            ]
            decisions = []
            for item_id, changes, extra in cases:
                send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "fileChange", "id": item_id, "status": "inProgress", "changes": changes}}})
                aid = next_req_id(item_id)
                request = {"threadId": tid, "turnId": turn_id, "itemId": item_id, "startedAtMs": 1, "reason": "why"}
                request.update(extra)
                send({"id": aid, "method": "item/fileChange/requestApproval", "params": request})
                reply = recv()
                decisions.append((reply.get("result") or {}).get("decision"))
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "agentMessage", "id": "m-fa", "text": "decisions=" + ",".join(decisions)}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "file-approval-changed":
            # The patch changes while its approval waits: that approval is declined, and the
            # agent asks again for the patch as it is now.
            first = [{"path": "a.txt", "kind": {"type": "add"}, "diff": "one"}]
            second = [{"path": "a.txt", "kind": {"type": "add"}, "diff": "two"}]
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "fileChange", "id": "fc-ch", "status": "inProgress", "changes": first}}})
            aid = next_req_id("fch")
            send({"id": aid, "method": "item/fileChange/requestApproval", "params": {"threadId": tid, "turnId": turn_id, "itemId": "fc-ch", "startedAtMs": 1}})
            send({"method": "item/fileChange/patchUpdated", "params": {"threadId": tid, "turnId": turn_id, "itemId": "fc-ch", "changes": second}})
            reply = recv()
            got_first = (reply.get("result") or {}).get("decision") if reply.get("id") == aid else f"other:{reply}"
            aid = next_req_id("fch")
            send({"id": aid, "method": "item/fileChange/requestApproval", "params": {"threadId": tid, "turnId": turn_id, "itemId": "fc-ch", "startedAtMs": 1}})
            reply = recv()
            got_second = (reply.get("result") or {}).get("decision")
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "agentMessage", "id": "m-fa", "text": f"first={got_first},second={got_second}"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "answer-not-delivered":
            # The server stops reading before the owner's answer comes: Relay cannot write it. It
            # stops before it asks, so the answer can never be written first (an answer written
            # before the close would sit unread while this server sleeps).
            aid = next_req_id("and")
            os.close(0)
            send({"id": aid, "method": "item/commandExecution/requestApproval", "params": {"kind": "command", "threadId": tid, "turnId": turn_id, "itemId": "cmd-and", "startedAtMs": 1, "command": "touch made.txt", "cwd": "/tmp"}})
            time.sleep(30)

        elif scenario == "stop-at-approval":
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "fileChange", "id": "fc-stop", "status": "inProgress", "changes": [{"path": "a.txt", "kind": {"type": "add"}, "diff": "+hi"}]}}})
            aid = next_req_id("fapr")
            send({"id": aid, "method": "item/fileChange/requestApproval", "params": {"threadId": tid, "turnId": turn_id, "itemId": "fc-stop", "startedAtMs": 1, "reason": "outside root", "grantRoot": "/etc"}})
            # Receive both the cancel decision and turn/interrupt (in either order).
            seen_cancel = False
            seen_int = False
            while not (seen_cancel and seen_int):
                m = recv()
                if m.get("id") == aid and (m.get("result") or {}).get("decision") == "cancel":
                    seen_cancel = True
                elif m.get("method") == "turn/interrupt":
                    send({"id": m["id"], "result": {}})
                    seen_int = True
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "interrupted", "items": [], "error": None}}})

        elif scenario == "stop-interrupt":
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "agentMessage", "id": "m-int", "text": ""}}})
            send({"method": "item/agentMessage/delta", "params": {"threadId": tid, "turnId": turn_id, "itemId": "m-int", "delta": "starting..."}})
            int_req = recv()
            if int_req.get("method") == "turn/interrupt":
                send({"id": int_req["id"], "result": {}})
                send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "interrupted", "items": [], "error": None}}})

        elif scenario == "stop-ignores":
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "agentMessage", "id": "m-hang", "text": ""}}})
            send({"method": "item/agentMessage/delta", "params": {"threadId": tid, "turnId": turn_id, "itemId": "m-hang", "delta": "hanging"}})
            # Read turn/interrupt and deliberately ignore it forever.
            recv()
            time.sleep(60)

        elif scenario == "dies-mid-turn":
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "agentMessage", "id": "m-die", "text": ""}}})
            send({"method": "item/agentMessage/delta", "params": {"threadId": tid, "turnId": turn_id, "itemId": "m-die", "delta": "before crash"}})
            sys.stderr.write("fatal server crash\n")
            sys.stderr.flush()
            sys.exit(7)

        elif scenario == "token-refresh":
            ref_id = next_req_id("auth")
            send({"id": ref_id, "method": "account/chatgptAuthTokens/refresh", "params": {"reason": "unauthorized", "previousAccountId": None}})
            reply = recv()
            assert "error" in reply, f"expected error response, got {reply}"
            att_id = next_req_id("att")
            send({"id": att_id, "method": "attestation/generate", "params": {}})
            reply2 = recv()
            assert "error" in reply2, f"expected error response, got {reply2}"
            elic_id = next_req_id("elic")
            send({"id": elic_id, "method": "mcpServer/elicitation/request", "params": {"threadId": tid, "turnId": turn_id, "serverName": "srv", "mode": "url", "message": "login", "url": "https://example.com", "elicitationId": "e1", "_meta": None}})
            reply3 = recv()
            assert reply3["result"]["action"] == "decline", f"expected decline, got {reply3}"
            unk_id = next_req_id("unk")
            send({"id": unk_id, "method": "item/tool/call", "params": {"threadId": tid, "turnId": turn_id, "callId": "c1", "tool": "foo", "arguments": {}}})
            reply4 = recv()
            assert "error" in reply4, f"expected unsupported error, got {reply4}"
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "permissions-approval":
            pid = next_req_id("perm")
            send({
                "id": pid,
                "method": "item/permissions/requestApproval",
                "params": {
                    "threadId": tid,
                    "turnId": turn_id,
                    "itemId": "perm-1",
                    "environmentId": None,
                    "startedAtMs": 1,
                    "cwd": "/tmp",
                    "reason": "need network",
                    "permissions": {"network": {"enabled": True}, "fileSystem": None},
                },
            })
            reply = recv()
            scope = reply["result"].get("scope")
            granted = reply["result"].get("permissions")
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "agentMessage", "id": "m-perm", "text": f"scope={scope} granted={json.dumps(granted, sort_keys=True)}"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "tools-variety":
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 1, "item": {"type": "mcpToolCall", "id": "mcp-1", "server": "docs", "tool": "search", "status": "completed", "arguments": {"q": "rust"}, "result": {"content": [{"type": "text", "text": "found"}], "structuredContent": None, "_meta": None}, "error": None}}})
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "dynamicToolCall", "id": "dyn-1", "namespace": "ext", "tool": "run", "status": "completed", "arguments": {"x": 1}, "contentItems": [{"type": "inputText", "text": "ok"}], "success": True}}})
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 3, "item": {"type": "webSearch", "id": "ws-1", "query": "codex protocol", "action": None, "results": None}}})
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 4, "item": {"type": "collabAgentToolCall", "id": "ca-1", "tool": "spawnAgent", "status": "completed", "senderThreadId": tid, "receiverThreadIds": ["sub-1"], "prompt": "check tests", "agentsStates": {}}}})
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 5, "item": {"type": "subAgentActivity", "id": "sa-1", "kind": "completed", "agentThreadId": "sub-1", "agentPath": "reviewer"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "run-cmd":
            # Starts a command and keeps the turn open until turn/interrupt (handled above).
            start_terminal(tid, turn_id, f"cmd-bg-{turn_id}")
            open_turns[tid] = turn_id

        elif scenario == "leave-cmd":
            # Leaves a command running on purpose (a development server) and completes.
            start_terminal(tid, turn_id, f"cmd-bg-{turn_id}")
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "agentMessage", "id": f"m-left-{turn_id}", "text": "server started"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "leave-short":
            # Leaves a command running that ends by itself a second later.
            start_terminal(tid, turn_id, f"cmd-short-{turn_id}", "1")
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "agentMessage", "id": f"m-short-{turn_id}", "text": "started"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "late-interrupt":
            # A large message that never finishes; the turn stays open until turn/interrupt,
            # which is answered late.
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "agentMessage", "id": f"m-big-{turn_id}", "text": ""}}})
            send({"method": "item/agentMessage/delta", "params": {"threadId": tid, "turnId": turn_id, "itemId": f"m-big-{turn_id}", "delta": "x" * 20000}})
            late_turns[tid] = turn_id

        elif scenario == "hold":
            # Keeps the turn open until the release file appears.
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "agentMessage", "id": f"m-held-{turn_id}", "text": ""}}})
            send({"method": "item/agentMessage/delta", "params": {"threadId": tid, "turnId": turn_id, "itemId": f"m-held-{turn_id}", "delta": "holding"}})
            held[tid] = turn_id

        elif scenario == "unknown-things":
            # Methods and an item type this client does not know, and the experimental API's
            # request for the client's time.
            send({"method": "thread/futureEvent", "params": {"threadId": tid, "turnId": turn_id, "whatever": 1}})
            send({"method": "item/futureKind/delta", "params": {"threadId": tid, "turnId": turn_id, "itemId": "fk-1", "delta": "x"}})
            send({"method": "item/started", "params": {"threadId": tid, "turnId": turn_id, "startedAtMs": 1, "item": {"type": "futureItem", "id": "fi-1", "payload": {"a": 1}}}})
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 2, "item": {"type": "futureItem", "id": "fi-1", "payload": {"a": 2}}}})
            send({"id": next_req_id("time"), "method": "currentTime/read", "params": {"threadId": tid}})
            recv()
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 3, "item": {"type": "agentMessage", "id": "m-after-unknown", "text": "still fine"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        elif scenario == "cmd-extra-perms":
            aid = next_req_id("xp")
            send({"id": aid, "method": "item/commandExecution/requestApproval", "params": {"kind": "command", "threadId": tid, "turnId": turn_id, "itemId": "cmd-xp", "startedAtMs": 1, "command": "curl example.com", "cwd": "/tmp", "additionalPermissions": {"network": {"enabled": True}, "fileSystem": None}, "networkApprovalContext": {"host": "example.com", "protocol": "https"}, "environmentId": "env-1", "reason": "fetch the page", "approvalId": None, "commandActions": [{"type": "unknown", "command": "curl example.com"}], "proposedExecpolicyAmendment": ["curl"]}})
            recv()
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})

        else:
            send({"method": "item/completed", "params": {"threadId": tid, "turnId": turn_id, "completedAtMs": 1, "item": {"type": "agentMessage", "id": "m-echo", "text": f"Echo: {text}"}}})
            send({"method": "turn/completed", "params": {"threadId": tid, "turn": {"id": turn_id, "status": "completed", "items": [], "error": None}}})
        continue

    if req_id is not None:
        send({"id": req_id, "result": {}})
"#;

struct Harness {
    _temp: tempfile::TempDir,
    work: PathBuf,
    exe: PathBuf,
    log: PathBuf,
    pids: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let temp = tempfile::Builder::new()
            .prefix("relay-codex-provider-")
            .tempdir()
            .unwrap();
        let root = temp.path().canonicalize().unwrap();
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let exe = root.join("codex");
        let log = root.join("rpc.log");
        let pids = root.join("pids.log");
        std::fs::write(&exe, STANDIN_SERVER).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            _temp: temp,
            work,
            exe,
            log,
            pids,
        }
    }

    fn env(&self) -> Env {
        Env::from([
            (
                "PATH".to_owned(),
                "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".to_owned(),
            ),
            (
                "CODEX_TEST_LOG".to_owned(),
                self.log.to_string_lossy().into_owned(),
            ),
            (
                "CODEX_TEST_PIDS".to_owned(),
                self.pids.to_string_lossy().into_owned(),
            ),
        ])
    }

    fn provider(&self) -> CodexProvider {
        CodexProvider::with_timeouts(
            self.exe.clone(),
            self.env(),
            Duration::from_millis(300),
            Duration::from_secs(120),
        )
    }

    fn sent(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn pids(&self) -> Vec<String> {
        std::fs::read_to_string(&self.pids)
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn request(&self, text: &str, native_id: Option<&str>, access: AccessMode) -> TurnRequest {
        TurnRequest {
            thread: Thread {
                id: "relay-thread-1".to_owned(),
                project_id: "proj-1".to_owned(),
                agent: Agent::Codex,
                account_id: None,
                account_name: None,
                native_id: native_id.map(str::to_owned),
                title: String::new(),
                model: None,
                effort: None,
                access,
                state: ThreadState::Running,
                unread: false,
                pinned: false,
                archived: false,
                error: None,
                turn: 1,
                created_at: 1,
                updated_at: 1,
                not_for_phones: false,
                background_commands: 0,
                continue_at: None,
                worktree: None,
                restore: None,
                parent_id: None,
            },
            folder: self.work.clone(),
            message_id: "msg-client-1".to_owned(),
            options: TurnOptions {
                model: None,
                effort: None,
                access,
            },
            text: text.to_owned(),
            files: Vec::new(),
            account: None,
            native_record: None,
            agents: None,
            runs: PathBuf::new(),
        }
    }
}

#[derive(Debug)]
enum Recorded {
    NativeId(String),
    Title(String),
    Started(String, ItemKind),
    Updated(String, ItemKind, ItemStatus),
    Append(String, AppendField, String),
    Approval(String, String, String, usize),
    Question(String, String, Vec<String>),
    Usage(TurnUsage),
    /// An approval or a question the CLI no longer waits for.
    Withdrawn(String),
    /// An approval whose answer the CLI did not get.
    NotDelivered(String),
}

type ApprovalCallback = Box<
    dyn Fn(
            &str,
            &str,
            Vec<relay_agents::model::ApprovalOption>,
            relay_agents::provider::Reply<ApprovalAnswer>,
        ) + Send
        + Sync,
>;
type QuestionCallback =
    Box<dyn Fn(&str, Vec<String>, relay_agents::provider::Reply<String>) + Send + Sync>;
type EventCallback = Box<dyn Fn(&Recorded) + Send + Sync>;

struct RecordingSink {
    events: Mutex<Vec<Recorded>>,
    /// The diffs of each approval, by its key.
    approval_diffs: Mutex<Vec<(String, Vec<FileDiff>)>>,
    on_approval: Option<ApprovalCallback>,
    on_question: Option<QuestionCallback>,
    on_event: Option<EventCallback>,
}

impl RecordingSink {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            approval_diffs: Mutex::new(Vec::new()),
            on_approval: None,
            on_question: None,
            on_event: None,
        }
    }

    fn diffs_of(&self, key: &str) -> Vec<FileDiff> {
        self.approval_diffs
            .lock()
            .unwrap()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, diffs)| diffs.clone())
            .unwrap_or_else(|| panic!("no approval {key}"))
    }

    fn recorded(&self) -> Vec<Recorded> {
        let guard = self.events.lock().unwrap();
        // Rebuild lightweight clones for inspection via Debug/fields by taking ownership?
        // Instead return count/refs via helper; here clone manually:
        guard
            .iter()
            .map(|e| match e {
                Recorded::NativeId(s) => Recorded::NativeId(s.clone()),
                Recorded::Title(s) => Recorded::Title(s.clone()),
                Recorded::Started(k, kind) => Recorded::Started(k.clone(), kind.clone()),
                Recorded::Updated(k, kind, st) => Recorded::Updated(k.clone(), kind.clone(), *st),
                Recorded::Append(k, f, c) => Recorded::Append(k.clone(), *f, c.clone()),
                Recorded::Approval(k, t, d, n) => {
                    Recorded::Approval(k.clone(), t.clone(), d.clone(), *n)
                }
                Recorded::Question(k, p, c) => Recorded::Question(k.clone(), p.clone(), c.clone()),
                Recorded::Usage(u) => Recorded::Usage(u.clone()),
                Recorded::Withdrawn(k) => Recorded::Withdrawn(k.clone()),
                Recorded::NotDelivered(k) => Recorded::NotDelivered(k.clone()),
            })
            .collect()
    }
}

impl Sink for RecordingSink {
    fn event(&self, event: ProviderEvent) {
        let rec = match event {
            ProviderEvent::NativeId(id) => Recorded::NativeId(id),
            ProviderEvent::Title(title) => Recorded::Title(title),
            ProviderEvent::Started { key, kind } => Recorded::Started(key, kind),
            ProviderEvent::Updated { key, kind, status } => Recorded::Updated(key, kind, status),
            ProviderEvent::Append { key, field, chunk } => Recorded::Append(key, field, chunk),
            ProviderEvent::Approval {
                key,
                tool,
                detail,
                diffs,
                options,
                reply,
            } => {
                self.approval_diffs
                    .lock()
                    .unwrap()
                    .push((key.clone(), diffs));
                let count = options.len();
                if let Some(cb) = &self.on_approval {
                    cb(&tool, &detail, options, reply);
                }
                Recorded::Approval(key, tool, detail, count)
            }
            ProviderEvent::NativeRecord(_) | ProviderEvent::DefaultModel(_) => return,
            ProviderEvent::ApprovalWithdrawn { key } | ProviderEvent::QuestionWithdrawn { key } => {
                Recorded::Withdrawn(key)
            }
            ProviderEvent::ApprovalNotDelivered { key } => Recorded::NotDelivered(key),
            ProviderEvent::Question {
                key,
                prompt,
                choices,
                reply,
            } => {
                if let Some(cb) = &self.on_question {
                    cb(&prompt, choices.clone(), reply);
                }
                Recorded::Question(key, prompt, choices)
            }
            ProviderEvent::Usage(usage) => Recorded::Usage(usage),
        };
        if let Some(cb) = &self.on_event {
            cb(&rec);
        }
        self.events.lock().unwrap().push(rec);
    }
}

#[test]
fn capabilities_and_models_match_spec() {
    let h = Harness::new();
    let provider = h.provider();

    let caps = provider.capabilities();
    assert_eq!(caps.agent, Agent::Codex);
    assert_eq!(
        caps.access,
        vec![
            AccessOffer {
                mode: AccessMode::Read,
                by: Enforcer::Sandbox
            },
            AccessOffer {
                mode: AccessMode::Ask,
                by: Enforcer::Prompts
            },
            AccessOffer {
                mode: AccessMode::Edit,
                by: Enforcer::Sandbox
            },
            AccessOffer {
                mode: AccessMode::Auto,
                by: Enforcer::Classifier
            },
            AccessOffer {
                mode: AccessMode::Full,
                by: Enforcer::None
            },
        ]
    );
    assert!(caps.images);
    assert_eq!(caps.image_max_bytes, 10 * 1024 * 1024);
    assert!(caps.questions);
    assert!(caps.interrupt);
    assert!(!caps.steer);
    assert!(caps.resume);
    assert!(caps.import);
    assert!(!caps.accounts);

    // Constructing the provider must not have started the server yet.
    assert!(h.pids().is_empty());

    let models = provider.models(None);
    assert_eq!(models.len(), 2, "hidden model must be filtered out");
    assert_eq!(models[0].id, "gpt-5.4");
    assert_eq!(models[0].name, "GPT 5.4");
    assert_eq!(models[0].note.as_deref(), Some("Flagship coding model"));
    assert_eq!(models[0].efforts, vec!["low", "medium", "high"]);
    assert_eq!(models[0].default_effort.as_deref(), Some("medium"));
    assert!(models[0].is_default);
    assert_eq!(models[1].id, "gpt-mini");
    assert!(!models[1].is_default);

    let sent = h.sent();
    assert_eq!(sent[0]["method"], "initialize");
    assert_eq!(sent[0]["params"]["clientInfo"]["name"], "relay");
    assert_eq!(sent[0]["params"]["clientInfo"]["title"], "Relay");
    assert_eq!(
        sent[0]["params"]["clientInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(sent[1]["method"], "initialized");
    assert_eq!(sent[2]["method"], "model/list");

    provider.shutdown();
}

#[test]
fn the_default_is_the_model_the_owner_s_configuration_names_before_the_list_s_own() {
    let h = Harness::new();
    let provider = h.provider();
    let default_when = |named: &str| -> Vec<String> {
        std::fs::write(h.log.with_file_name("config-model"), named).unwrap();
        let models = provider.models(None);
        assert_eq!(models.len(), 2);
        let marked = models.into_iter().filter(|model| model.is_default);
        marked.map(|model| model.id).collect()
    };
    assert_eq!(default_when("gpt-mini"), vec!["gpt-mini".to_owned()]);
    // One the list does not hold: none of its models is what Codex starts on.
    assert_eq!(default_when("my-own-model"), Vec::<String>::new());
    // A Codex that does not know the call: the list's own default stands.
    assert_eq!(default_when("refuse"), vec!["gpt-5.4".to_owned()]);
    provider.shutdown();
}

#[test]
fn a_configuration_read_that_is_only_slow_ends_no_running_turn_and_the_list_stands() {
    let h = Harness::new();
    let provider = h.provider();
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let held_tx = Mutex::new(held_tx);
    let mut sink = RecordingSink::new();
    sink.on_event = Some(Box::new(move |rec| {
        if matches!(rec, Recorded::Append(_, AppendField::Text, c) if c == "holding") {
            let _ = held_tx.lock().unwrap().send(());
        }
    }));
    let request = h.request("hold", None, AccessMode::Read);
    let end = thread::scope(|scope| {
        let turn = scope.spawn(|| provider.run_turn(&request, &sink, &Stop::new()));
        held_rx.recv_timeout(WAIT).expect("the turn never ran");
        // The turn and the list share one server, which goes on.
        std::fs::write(h.root().join("config-model"), "slow").unwrap();
        let asked = Instant::now();
        let models = provider.models(None);
        assert_eq!(models.len(), 2);
        assert!(models[0].is_default, "the list's own default stands");
        assert!(asked.elapsed() < Duration::from_secs(10), "the menu waits");
        h.release_held();
        turn.join().unwrap()
    });
    assert_eq!(end, TurnEnd::Completed);
    provider.shutdown();
}

#[test]
fn streamed_text_reasoning_usage_title_and_compaction_and_images_and_access_overrides() {
    let h = Harness::new();
    let provider = h.provider();
    let sink = RecordingSink::new();
    let mut req = h.request("stream", None, AccessMode::Auto);
    req.options.model = Some("gpt-5.4".to_owned());
    req.options.effort = Some("high".to_owned());
    req.files = vec![TurnFile {
        path: h.work.join("shot.png"),
        name: "shot.png".to_owned(),
        mime: "image/png".to_owned(),
    }];

    let end = provider.run_turn(&req, &sink, &Stop::new());
    assert_eq!(end, TurnEnd::Completed);

    let events = sink.recorded();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Recorded::NativeId(id) if id == "codex-thread-1"))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Recorded::Title(t) if t == "Streamed Greeting"))
    );

    let text_chunks: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Append(k, AppendField::Text, c) if k == "m-1" => Some(c.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text_chunks, vec!["Hello ", "world!"]);

    // Side-agent / other-thread delta must have been ignored.
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Recorded::Append(_, _, c) if c == "WRONG"))
    );

    // userMessage and unknownFutureThing skipped.
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Recorded::Started(k, _) if k == "u-1" || k == "unk-1"))
    );

    assert!(events.iter().any(|e| matches!(
        e,
        Recorded::Updated(k, ItemKind::Notice { level: NoticeLevel::Info, code, .. }, ItemStatus::Completed)
        if k == "cmp-1" && code == "compacted"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        Recorded::Usage(TurnUsage {
            input_tokens: Some(100),
            output_tokens: Some(50),
            context_used: Some(120),
            context_size: Some(200000),
        })
    )));

    // Verify turn/start payload carried clientUserMessageId, localImage, model, effort, and auto overrides.
    let sent = h.sent();
    let turn_start = sent.iter().find(|m| m["method"] == "turn/start").unwrap();
    let p = &turn_start["params"];
    assert_eq!(p["clientUserMessageId"], "msg-client-1");
    assert_eq!(p["model"], "gpt-5.4");
    assert_eq!(p["effort"], "high");
    assert_eq!(p["sandboxPolicy"]["type"], "workspaceWrite");
    assert_eq!(p["approvalPolicy"], "on-request");
    assert_eq!(p["approvalsReviewer"], "auto_review");
    assert_eq!(p["input"][0]["type"], "text");
    assert_eq!(p["input"][1]["type"], "localImage");
    assert_eq!(
        p["input"][1]["path"],
        h.work.join("shot.png").to_string_lossy().as_ref()
    );

    // Verify server refusal fails cleanly without fallback.
    let sink_refuse = RecordingSink::new();
    let refuse_req = h.request("refuse-setting", Some("codex-thread-1"), AccessMode::Auto);
    let refuse_end = provider.run_turn(&refuse_req, &sink_refuse, &Stop::new());
    match refuse_end {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::Provider);
            assert!(f.text.contains("auto_review is disabled"));
        }
        other => panic!("expected Failed on server refusal, got {other:?}"),
    }

    // The image goes beside the text as the schema's `LocalImageUserInput` (a path), and a turn
    // without images sends the text item alone, exactly as before.
    let sent = h.sent();
    let inputs: Vec<&Value> = sent
        .iter()
        .filter(|m| m["method"] == "turn/start")
        .map(|m| &m["params"]["input"])
        .collect();
    assert_eq!(
        *inputs[0],
        json!([
            { "type": "text", "text": "stream", "text_elements": [] },
            { "type": "localImage", "path": h.work.join("shot.png").to_string_lossy() },
        ])
    );
    assert_eq!(
        *inputs[1],
        json!([{ "type": "text", "text": "refuse-setting", "text_elements": [] }])
    );

    provider.shutdown();
}

#[test]
fn command_with_output_chunks_approval_allowed_and_denied_and_nonblocking_while_waiting() {
    let h = Harness::new();
    let provider = h.provider();

    // 1. Allowed: verify notification arriving while waiting is delivered BEFORE reply is sent!
    let saw_title_before_reply = Arc::new(Mutex::new(false));
    let title_flag = Arc::clone(&saw_title_before_reply);
    let pending_reply = Arc::new(Mutex::new(None));
    let pending_reply_cb = Arc::clone(&pending_reply);
    let pending_reply_evt = Arc::clone(&pending_reply);

    let mut sink_allow = RecordingSink::new();
    sink_allow.on_approval = Some(Box::new(move |tool, detail, options, reply| {
        assert_eq!(tool, "Shell");
        // The command and its folder, then every other field under the server's own name;
        // `environmentId: local` (this computer) is left out.
        assert_eq!(detail, "echo hi\nFolder: /tmp\n\nreason: needs shell");
        assert_eq!(options[0].id, "accept");
        assert_eq!(options[1].id, "acceptForSession");
        assert_eq!(options[2].id, "decline");
        // Hold the reply until the in-flight notification arrives.
        *pending_reply_cb.lock().unwrap() = Some(reply);
    }));
    sink_allow.on_event = Some(Box::new(move |rec| {
        if matches!(rec, Recorded::Title(t) if t == "During Approval") {
            *title_flag.lock().unwrap() = true;
            if let Some(reply) = pending_reply_evt.lock().unwrap().take() {
                reply.send(ApprovalAnswer {
                    option_id: "accept".to_owned(),
                    choice: ApprovalChoice::AllowOnce,
                });
            }
        }
    }));

    let req = h.request("cmd-approval", None, AccessMode::Ask);
    let end = provider.run_turn(&req, &sink_allow, &Stop::new());
    assert_eq!(end, TurnEnd::Completed);
    assert!(
        *saw_title_before_reply.lock().unwrap(),
        "turn loop must keep reading notifications while waiting for approval"
    );

    let events = sink_allow.recorded();
    let chunks: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Append(k, AppendField::Output, c) if k == "cmd-1" => Some(c.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(chunks, vec!["hi ", "there\n"]);
    assert!(events.iter().any(|e| matches!(
        e,
        Recorded::Updated(
            k,
            ItemKind::ToolCall {
                tool: ToolKind::Command,
                exit_code: Some(0),
                output: Some(out),
                ..
            },
            ItemStatus::Completed
        ) if k == "cmd-1" && out == "hi there\n"
    )));

    // 2. Denied:
    let mut sink_deny = RecordingSink::new();
    sink_deny.on_approval = Some(Box::new(|_tool, _detail, _options, reply| {
        reply.send(ApprovalAnswer {
            option_id: "decline".to_owned(),
            choice: ApprovalChoice::Deny,
        });
    }));
    let req2 = h.request("cmd-approval", Some("codex-thread-1"), AccessMode::Ask);
    let end2 = provider.run_turn(&req2, &sink_deny, &Stop::new());
    assert_eq!(end2, TurnEnd::Completed);
    let events2 = sink_deny.recorded();
    assert!(events2.iter().any(|e| matches!(
        e,
        Recorded::Updated(k, ItemKind::ToolCall { tool: ToolKind::Command, .. }, ItemStatus::Cancelled)
        if k == "cmd-1"
    )));
    assert!(events2.iter().any(|e| matches!(
        e,
        Recorded::Updated(k, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
        if k == "m-no" && text == "Command decline"
    )));

    // 3. Non-plain command approval kinds (writeStdin, humanCommand) and optional cwd line:
    let seen_approvals = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let seen_cb = Arc::clone(&seen_approvals);
    let mut sink_kinds = RecordingSink::new();
    sink_kinds.on_approval = Some(Box::new(move |tool, detail, _options, reply| {
        seen_cb
            .lock()
            .unwrap()
            .push((tool.to_owned(), detail.to_owned()));
        reply.send(ApprovalAnswer {
            option_id: "accept".to_owned(),
            choice: ApprovalChoice::AllowOnce,
        });
    }));
    let req3 = h.request("cmd-kinds", Some("codex-thread-1"), AccessMode::Ask);
    assert_eq!(
        provider.run_turn(&req3, &sink_kinds, &Stop::new()),
        TurnEnd::Completed
    );
    let recorded_kinds = seen_approvals.lock().unwrap();
    assert_eq!(recorded_kinds.len(), 2);
    assert_eq!(recorded_kinds[0].0, "Input to running command");
    assert!(
        recorded_kinds[0]
            .1
            .lines()
            .any(|line| line == "Folder: /work/app"),
        "expected working folder on its own line: {:?}",
        recorded_kinds[0].1
    );
    assert!(recorded_kinds[0].1.contains("yes"));
    assert!(recorded_kinds[0].1.contains("confirm prompt"));
    assert_eq!(recorded_kinds[1].0, "Shell (human command)");
    assert_eq!(recorded_kinds[1].1, "deploy prod");
    assert!(!recorded_kinds[1].1.contains("Folder:"));

    provider.shutdown();
}

#[test]
fn file_change_with_diff_question_plan_permissions_and_tools_variety() {
    let h = Harness::new();
    let provider = h.provider();

    // File change with diff
    let sink_diff = RecordingSink::new();
    let end = provider.run_turn(
        &h.request("file-diff", None, AccessMode::Edit),
        &sink_diff,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    let diff_events = sink_diff.recorded();
    assert!(diff_events.iter().any(|e| matches!(
        e,
        Recorded::Updated(
            k,
            ItemKind::ToolCall { tool: ToolKind::Edit, diffs, .. },
            ItemStatus::Completed
        ) if k == "fc-1" && diffs == &vec![FileDiff {
            path: "src/lib.rs".to_owned(),
            patch: "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +1,2 @@\n-old line\n+new line 1\n+new line 2\n".to_owned(),
            added: 2,
            removed: 1,
            exact: true,
        }]
    )));

    // Question and answer
    let mut sink_q = RecordingSink::new();
    sink_q.on_question = Some(Box::new(|prompt, choices, reply| {
        assert_eq!(prompt, "Pick a color");
        assert_eq!(choices, vec!["red", "blue"]);
        reply.send("blue".to_owned());
    }));
    let end = provider.run_turn(
        &h.request("question", Some("codex-thread-1"), AccessMode::Edit),
        &sink_q,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    assert!(sink_q.recorded().iter().any(|e| matches!(
        e,
        Recorded::Updated(k, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
        if k == "m-q" && text == "Picked blue"
    )));

    // Plan update (replaced whole)
    let sink_plan = RecordingSink::new();
    let end = provider.run_turn(
        &h.request("plan", Some("codex-thread-1"), AccessMode::Edit),
        &sink_plan,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    let plan_events = sink_plan.recorded();
    assert!(plan_events.iter().any(|e| matches!(
        e,
        Recorded::Started(_, ItemKind::Plan { entries })
        if entries == &vec![
            PlanEntry { text: "Read code".to_owned(), status: PlanStatus::InProgress },
            PlanEntry { text: "Write fix".to_owned(), status: PlanStatus::Pending },
        ]
    )));
    assert!(plan_events.iter().any(|e| matches!(
        e,
        Recorded::Updated(_, ItemKind::Plan { entries }, _)
        if entries == &vec![
            PlanEntry { text: "Read code".to_owned(), status: PlanStatus::Completed },
            PlanEntry { text: "Write fix".to_owned(), status: PlanStatus::Completed },
        ]
    )));

    // Permissions approval (protocol v2 uses { permissions, scope })
    let mut sink_perm = RecordingSink::new();
    sink_perm.on_approval = Some(Box::new(|tool, detail, _options, reply| {
        assert_eq!(tool, "Permissions");
        assert_eq!(
            detail,
            "permissions:\n{\n  \"network\": {\n    \"enabled\": true\n  }\n}\ncwd: /tmp\nreason: need network"
        );
        reply.send(ApprovalAnswer {
            option_id: "acceptForSession".to_owned(),
            choice: ApprovalChoice::AllowSession,
        });
    }));
    let end = provider.run_turn(
        &h.request(
            "permissions-approval",
            Some("codex-thread-1"),
            AccessMode::Ask,
        ),
        &sink_perm,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    assert!(sink_perm.recorded().iter().any(|e| matches!(
        e,
        Recorded::Updated(k, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
        if k == "m-perm" && text == r#"scope=session granted={"network": {"enabled": true}}"#
    )));

    // Variety of tool items: mcpToolCall, dynamicToolCall, webSearch, collabAgentToolCall, subAgentActivity
    let sink_tools = RecordingSink::new();
    let end = provider.run_turn(
        &h.request("tools-variety", Some("codex-thread-1"), AccessMode::Read),
        &sink_tools,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    let te = sink_tools.recorded();
    assert!(te.iter().any(|e| matches!(e, Recorded::Updated(k, ItemKind::ToolCall { tool: ToolKind::Mcp, title, output: Some(o), .. }, ItemStatus::Completed) if k == "mcp-1" && title == "docs.search" && o == "found")));
    assert!(te.iter().any(|e| matches!(e, Recorded::Updated(k, ItemKind::ToolCall { tool: ToolKind::Mcp, title, output: Some(o), .. }, ItemStatus::Completed) if k == "dyn-1" && title == "ext.run" && o == "ok")));
    assert!(te.iter().any(|e| matches!(e, Recorded::Updated(k, ItemKind::ToolCall { tool: ToolKind::Search, title, .. }, ItemStatus::Completed) if k == "ws-1" && title == "codex protocol")));
    assert!(te.iter().any(|e| matches!(e, Recorded::Updated(k, ItemKind::ToolCall { tool: ToolKind::Subagent, title, .. }, ItemStatus::Completed) if k == "ca-1" && title == "spawnAgent")));
    assert!(te.iter().any(|e| matches!(e, Recorded::Updated(k, ItemKind::ToolCall { tool: ToolKind::Subagent, title, .. }, ItemStatus::Completed) if k == "sa-1" && title == "reviewer (completed)")));

    provider.shutdown();
}

#[test]
fn every_question_of_a_request_is_asked_in_turn_and_answered_together() {
    let h = Harness::new();
    let provider = h.provider();

    let asked = Arc::new(Mutex::new(Vec::<(String, Vec<String>)>::new()));
    let asked_cb = Arc::clone(&asked);
    let mut sink = RecordingSink::new();
    sink.on_question = Some(Box::new(move |prompt, choices, reply| {
        asked_cb
            .lock()
            .unwrap()
            .push((prompt.to_owned(), choices.clone()));
        reply.send(choices[1].clone());
    }));
    let end = provider.run_turn(
        &h.request("three-questions", None, AccessMode::Ask),
        &sink,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    let asked = asked.lock().unwrap().clone();
    assert_eq!(
        asked.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
        vec!["Pick a color", "Pick a size", "Pick a shape"]
    );
    let keys: Vec<String> = sink
        .recorded()
        .into_iter()
        .filter_map(|e| match e {
            Recorded::Question(k, _, _) => Some(k),
            _ => None,
        })
        .collect();
    assert_eq!(keys.len(), 3);
    assert_eq!(keys.iter().collect::<HashSet<_>>().len(), 3);
    let expected = r#"answers={"color": {"answers": ["color-b"]}, "shape": {"answers": ["shape-b"]}, "size": {"answers": ["size-b"]}}"#;
    assert!(
        sink.recorded().iter().any(|e| matches!(
            e,
            Recorded::Updated(k, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
            if k == "m-q3" && text == expected
        )),
        "{:?}",
        sink.recorded()
    );

    // A question left without an answer in between declines the whole request.
    let count = Arc::new(Mutex::new(0usize));
    let count_cb = Arc::clone(&count);
    let mut sink_drop = RecordingSink::new();
    sink_drop.on_question = Some(Box::new(move |_prompt, choices, reply| {
        let mut n = count_cb.lock().unwrap();
        *n += 1;
        if *n == 1 {
            reply.send(choices[0].clone());
        } else {
            drop(reply);
        }
    }));
    let end = provider.run_turn(
        &h.request("three-questions", Some("codex-thread-1"), AccessMode::Ask),
        &sink_drop,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    assert_eq!(*count.lock().unwrap(), 2);
    assert!(sink_drop.recorded().iter().any(|e| matches!(
        e,
        Recorded::Updated(k, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
        if k == "m-q3" && text == "answers={}"
    )));

    provider.shutdown();
}

#[test]
fn an_approval_offers_only_the_decisions_the_server_lists() {
    let h = Harness::new();
    let provider = h.provider();

    // `decisions-live` is the list codex-cli 0.167.0 sends with the experimental API: `accept`,
    // `acceptWithExecpolicyAmendment` and `cancel`. Allow once and deny are offered, deny answers
    // `decline` (never `cancel`, which would end the turn), and the turn goes on to complete.
    for (scenario, native) in [
        ("decisions-limited", None),
        ("decisions-unknown", Some("codex-thread-1")),
        ("decisions-live", Some("codex-thread-1")),
    ] {
        let offered = Arc::new(Mutex::new(Vec::new()));
        let offered_cb = Arc::clone(&offered);
        let mut sink = RecordingSink::new();
        sink.on_approval = Some(Box::new(move |_tool, _detail, options, reply| {
            *offered_cb.lock().unwrap() = options.clone();
            reply.send(ApprovalAnswer {
                option_id: "decline".to_owned(),
                choice: ApprovalChoice::Deny,
            });
        }));
        let end = provider.run_turn(
            &h.request(scenario, native, AccessMode::Ask),
            &sink,
            &Stop::new(),
        );
        assert_eq!(end, TurnEnd::Completed, "{scenario}");
        assert_eq!(
            *offered.lock().unwrap(),
            vec![
                relay_agents::model::ApprovalOption {
                    id: "accept".to_owned(),
                    choice: ApprovalChoice::AllowOnce,
                },
                relay_agents::model::ApprovalOption {
                    id: "decline".to_owned(),
                    choice: ApprovalChoice::Deny,
                },
            ],
            "{scenario}"
        );
        assert!(sink.recorded().iter().any(|e| matches!(
            e,
            Recorded::Updated(k, ItemKind::AssistantMessage { text, .. }, _)
            if k == "m-dec" && text == "decision=decline"
        )));
    }

    // Nothing that allows is left: no card, the request is declined, and a notice says so.
    let mut sink = RecordingSink::new();
    sink.on_approval = Some(Box::new(|_, _, _, _| panic!("no card may be shown")));
    let end = provider.run_turn(
        &h.request(
            "decisions-no-allow",
            Some("codex-thread-1"),
            AccessMode::Ask,
        ),
        &sink,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    let events = sink.recorded();
    assert!(!events.iter().any(|e| matches!(e, Recorded::Approval(..))));
    assert!(events.iter().any(|e| matches!(
        e,
        Recorded::Updated(_, ItemKind::Notice { level: NoticeLevel::Warning, code, .. }, ItemStatus::Completed)
        if code == "approval-not-shown"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        Recorded::Updated(k, ItemKind::AssistantMessage { text, .. }, _)
        if k == "m-dec" && text == "decision=decline"
    )));

    provider.shutdown();
}

#[test]
fn a_file_change_approval_carries_the_changes_as_diffs_and_nothing_unknown_is_asked() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();

    // Two files: the server's unified diff for the update, passed on unchanged, and an exact diff
    // built from the new file's text. The move and the request's fields are in the text.
    let mut sink = RecordingSink::new();
    sink.on_approval = Some(Box::new(|tool, detail, _options, reply| {
        assert_eq!(tool, "Edit files");
        assert_eq!(
            detail,
            "src/lib.rs\nmove_path: src/core.rs\nreason: write two files"
        );
        reply.send(ApprovalAnswer {
            option_id: "accept".to_owned(),
            choice: ApprovalChoice::AllowOnce,
        });
    }));
    let end = provider.run_turn(
        &h.request("file-approval-two", None, AccessMode::Ask),
        &sink,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    let key = sink
        .recorded()
        .iter()
        .find_map(|e| match e {
            Recorded::Approval(k, ..) => Some(k.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        sink.diffs_of(&key),
        vec![
            FileDiff {
                path: "src/lib.rs".to_owned(),
                patch: "@@ -1,2 +1,2 @@\n fn main() {\n-    old();\n+    new();\n".to_owned(),
                added: 1,
                removed: 1,
                exact: false,
            },
            FileDiff {
                path: "notes/new.txt".to_owned(),
                patch: "--- /dev/null\n+++ b/notes/new.txt\n@@ -0,0 +1,2 @@\n+first\n+second\n\\ No newline at end of file\n".to_owned(),
                added: 2,
                removed: 0,
                exact: false,
            },
        ]
    );
    assert!(sink.recorded().iter().any(|e| matches!(
        e,
        Recorded::Updated(k, ItemKind::AssistantMessage { text, .. }, _)
        if k == "m-fa" && text == "decision=accept"
    )));

    // A file change whose changes are unknown, with only a reason, and a command approval with
    // neither a command nor network access: nothing that is allowed can be shown, so they carry
    // nothing (the engine refuses those unasked with its deny option: `decline`).
    for scenario in ["file-approval-reason-only", "approval-nothing"] {
        let seen = Arc::new(Mutex::new(None));
        let seen_cb = Arc::clone(&seen);
        let mut sink = RecordingSink::new();
        sink.on_approval = Some(Box::new(move |_tool, detail, options, reply| {
            *seen_cb.lock().unwrap() = Some(detail.to_owned());
            let deny = options
                .iter()
                .find(|o| o.choice == ApprovalChoice::Deny)
                .unwrap();
            reply.send(ApprovalAnswer {
                option_id: deny.id.clone(),
                choice: ApprovalChoice::Deny,
            });
        }));
        let end = provider.run_turn(
            &h.request(scenario, Some("codex-thread-1"), AccessMode::Ask),
            &sink,
            &Stop::new(),
        );
        assert_eq!(end, TurnEnd::Completed, "{scenario}");
        assert_eq!(seen.lock().unwrap().as_deref(), Some(""), "{scenario}");
        let key = sink
            .recorded()
            .iter()
            .find_map(|e| match e {
                Recorded::Approval(k, ..) => Some(k.clone()),
                _ => None,
            })
            .unwrap();
        assert!(sink.diffs_of(&key).is_empty(), "{scenario}");
        assert!(
            sink.recorded().iter().any(|e| matches!(
                e,
                Recorded::Updated(k, ItemKind::AssistantMessage { text, .. }, _)
                if k == "m-fa" && text == "decision=decline"
            )),
            "{scenario}"
        );
    }

    provider.shutdown();
}

#[test]
fn a_file_change_that_cannot_be_shown_whole_is_refused_unasked() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();

    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let asked_cb = Arc::clone(&asked);
    let mut sink = RecordingSink::new();
    sink.on_approval = Some(Box::new(move |_tool, detail, _options, reply| {
        asked_cb.lock().unwrap().push(detail.to_owned());
        reply.send(ApprovalAnswer {
            option_id: "accept".to_owned(),
            choice: ApprovalChoice::AllowOnce,
        });
    }));
    let end = provider.run_turn(
        &h.request("file-approval-incomplete", None, AccessMode::Ask),
        &sink,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);

    // An update with an empty patch, a patch of another file, a cut hunk, a hunk that changes
    // nothing, a patch with a stray line, and a request with a field Relay does not show: each
    // declined without a card. A move alone is asked about.
    assert_eq!(
        *asked.lock().unwrap(),
        vec!["src/a.rs\nmove_path: src/b.rs\nreason: why".to_owned()]
    );
    let events = sink.recorded();
    let refused = events
        .iter()
        .filter(|e| matches!(
            e,
            Recorded::Updated(_, ItemKind::Notice { code, text, .. }, _)
                if code == "approval-not-shown"
                    && text == "Codex asked to change files in a way Relay cannot show in full, so Relay refused it without asking."
        ))
        .count();
    assert_eq!(refused, 6, "{events:#?}");
    assert!(events.iter().any(|e| matches!(
        e,
        Recorded::Updated(k, ItemKind::AssistantMessage { text, .. }, _)
        if k == "m-fa" && text == "decisions=decline,decline,decline,decline,decline,decline,accept"
    )), "{events:#?}");

    provider.shutdown();
}

#[test]
fn a_file_change_approval_is_withdrawn_and_declined_when_its_patch_changes() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();

    // The first card is left open, as for an owner who has not answered yet; the second is
    // allowed.
    let held = Arc::new(Mutex::new(Vec::new()));
    let held_cb = Arc::clone(&held);
    let mut sink = RecordingSink::new();
    sink.on_approval = Some(Box::new(move |_tool, _detail, _options, reply| {
        let mut held = held_cb.lock().unwrap();
        if held.is_empty() {
            held.push(reply);
        } else {
            reply.send(ApprovalAnswer {
                option_id: "accept".to_owned(),
                choice: ApprovalChoice::AllowOnce,
            });
        }
    }));
    let end = provider.run_turn(
        &h.request("file-approval-changed", None, AccessMode::Ask),
        &sink,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);

    let events = sink.recorded();
    let keys: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Approval(k, ..) => Some(k.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(keys.len(), 2, "{events:#?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Recorded::Withdrawn(k) if *k == keys[0])),
        "{events:#?}"
    );
    assert!(sink.diffs_of(&keys[0])[0].patch.contains("+one"));
    assert!(sink.diffs_of(&keys[1])[0].patch.contains("+two"));
    assert!(
        events.iter().any(|e| matches!(
            e,
            Recorded::Updated(k, ItemKind::AssistantMessage { text, .. }, _)
            if k == "m-fa" && text == "first=decline,second=accept"
        )),
        "{events:#?}"
    );

    provider.shutdown();
}

#[test]
fn an_answer_the_server_cannot_be_sent_withdraws_its_card_and_fails_the_turn() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();

    let mut sink = RecordingSink::new();
    sink.on_approval = Some(Box::new(|_tool, _detail, _options, reply| {
        reply.send(ApprovalAnswer {
            option_id: "accept".to_owned(),
            choice: ApprovalChoice::AllowOnce,
        });
    }));
    let end = provider.run_turn(
        &h.request("answer-not-delivered", None, AccessMode::Ask),
        &sink,
        &Stop::new(),
    );
    let TurnEnd::Failed(failure) = end else {
        panic!("expected a failed turn, got {end:?}");
    };
    assert_eq!(
        failure.text,
        "Relay could not pass your answer to Codex, so nothing was allowed and the turn ended."
    );
    let events = sink.recorded();
    let key = events
        .iter()
        .find_map(|e| match e {
            Recorded::Approval(k, ..) => Some(k.clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Recorded::NotDelivered(k) if *k == key)),
        "{events:#?}"
    );

    provider.shutdown();
}

#[test]
fn a_request_the_server_resolved_elsewhere_is_withdrawn_and_never_answered() {
    let h = Harness::new();
    let provider = h.provider();

    let stop = Stop::new();
    let stop_cb = stop.clone();
    let held = Arc::new(Mutex::new(Vec::new()));
    let held_apr = Arc::clone(&held);
    let mut sink = RecordingSink::new();
    // Keep both replies alive, as a card waiting for the owner does.
    sink.on_approval = Some(Box::new(move |_, _, _, reply| {
        held_apr.lock().unwrap().push(Some(reply));
    }));
    let held_q = Arc::new(Mutex::new(Vec::new()));
    let held_q_cb = Arc::clone(&held_q);
    sink.on_question = Some(Box::new(move |_, _, reply| {
        held_q_cb.lock().unwrap().push(reply);
    }));
    let withdrawn = Arc::new(Mutex::new(Vec::<String>::new()));
    let withdrawn_cb = Arc::clone(&withdrawn);
    sink.on_event = Some(Box::new(move |rec| {
        if let Recorded::Withdrawn(key) = rec {
            let mut seen = withdrawn_cb.lock().unwrap();
            seen.push(key.clone());
            if seen.len() == 2 {
                stop_cb.set();
            }
        }
    }));

    let end = provider.run_turn(
        &h.request("resolved-elsewhere", None, AccessMode::Ask),
        &sink,
        &stop,
    );
    assert_eq!(end, TurnEnd::Interrupted);

    let events = sink.recorded();
    let approval_key = events
        .iter()
        .find_map(|e| match e {
            Recorded::Approval(k, ..) => Some(k.clone()),
            _ => None,
        })
        .unwrap();
    let question_key = events
        .iter()
        .find_map(|e| match e {
            Recorded::Question(k, ..) => Some(k.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(*withdrawn.lock().unwrap(), vec![approval_key, question_key]);

    // Neither request got an answer from Relay.
    let answered: Vec<Value> = h
        .sent()
        .into_iter()
        .filter(|m| m.get("method").is_none())
        .filter_map(|m| m.get("id").cloned())
        .collect();
    assert!(
        !answered
            .iter()
            .any(|id| id.as_str().is_some_and(|s| s.starts_with("gone-"))),
        "{answered:?}"
    );

    provider.shutdown();
}

#[test]
fn failed_turn_with_usage_limit_and_signed_out_and_stop_cancels_approval() {
    let h = Harness::new();
    let provider = h.provider();
    let sink = RecordingSink::new();
    let end = provider.run_turn(
        &h.request("usage-limit", None, AccessMode::Read),
        &sink,
        &Stop::new(),
    );
    match end {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::UsageLimit);
            assert!(f.text.contains("usage limit"));
            assert_eq!(f.resets_at, Some(1_800_000_000_000));
        }
        other => panic!("expected Failed(UsageLimit), got {other:?}"),
    }

    let end_auth = provider.run_turn(
        &h.request("signed-out", Some("codex-thread-1"), AccessMode::Read),
        &RecordingSink::new(),
        &Stop::new(),
    );
    match end_auth {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::SignedOut);
            assert!(f.text.contains("Authentication required"));
            assert_eq!(f.resets_at, None);
        }
        other => panic!("expected Failed(SignedOut), got {other:?}"),
    }

    // Stop while a fileChange approval is waiting must reply with "cancel" and finish Interrupted.
    let stop = Stop::new();
    let stop_trigger = stop.clone();
    let mut sink_stop = RecordingSink::new();
    sink_stop.on_approval = Some(Box::new(move |tool, detail, _options, reply| {
        assert_eq!(tool, "Edit files");
        assert_eq!(detail, "grantRoot: /etc\nreason: outside root");
        drop(reply);
        stop_trigger.set();
    }));
    let end_stop = provider.run_turn(
        &h.request("stop-at-approval", Some("codex-thread-1"), AccessMode::Ask),
        &sink_stop,
        &stop,
    );
    assert_eq!(end_stop, TurnEnd::Interrupted);
    // The new file comes as its whole text and is shown as an exact diff.
    let (_, stop_diffs) = sink_stop.approval_diffs.lock().unwrap()[0].clone();
    assert_eq!(
        stop_diffs,
        vec![FileDiff {
            path: "a.txt".to_owned(),
            patch:
                "--- /dev/null\n+++ b/a.txt\n@@ -0,0 +1,1 @@\n++hi\n\\ No newline at end of file\n"
                    .to_owned(),
            added: 1,
            removed: 0,
            exact: false,
        }]
    );
    let sent = h.sent();
    assert!(sent.iter().any(|m| {
        m["id"].as_str().is_some_and(|s| s.starts_with("fapr-"))
            && m["result"]["decision"] == "cancel"
    }));

    provider.shutdown();
}

#[test]
fn stop_answered_with_interrupted_turn_keeps_server_alive() {
    let h = Harness::new();
    let provider = h.provider();
    let stop = Stop::new();
    let stop_trigger = stop.clone();

    let mut sink = RecordingSink::new();
    sink.on_event = Some(Box::new(move |rec| {
        if matches!(rec, Recorded::Append(_, AppendField::Text, c) if c == "starting...") {
            stop_trigger.set();
        }
    }));

    let end = provider.run_turn(
        &h.request("stop-interrupt", None, AccessMode::Read),
        &sink,
        &stop,
    );
    assert_eq!(end, TurnEnd::Interrupted);

    // Same server process handles a subsequent turn cleanly.
    let end2 = provider.run_turn(
        &h.request("hello", Some("codex-thread-1"), AccessMode::Read),
        &RecordingSink::new(),
        &Stop::new(),
    );
    assert_eq!(end2, TurnEnd::Completed);
    assert_eq!(
        h.pids().len(),
        1,
        "clean interrupt must reuse the same server"
    );
    let sent = h.sent();
    assert!(sent.iter().any(|m| m["method"] == "turn/interrupt"));
    provider.shutdown();
}

#[test]
fn stop_ignored_by_server_ends_server_after_deadline_and_next_turn_restarts_and_resumes() {
    let h = Harness::new();
    let provider = h.provider();
    let stop = Stop::new();
    let stop_trigger = stop.clone();

    let mut sink = RecordingSink::new();
    sink.on_event = Some(Box::new(move |rec| {
        if matches!(rec, Recorded::Append(_, AppendField::Text, c) if c == "hanging") {
            stop_trigger.set();
        }
    }));

    let start = Instant::now();
    let end = provider.run_turn(
        &h.request("stop-ignores", None, AccessMode::Read),
        &sink,
        &stop,
    );
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(start.elapsed() < WAIT);

    // Next turn on the same thread must start a fresh app-server and call `thread/resume`.
    let sink2 = RecordingSink::new();
    let end2 = provider.run_turn(
        &h.request("after-hang", Some("codex-thread-1"), AccessMode::Read),
        &sink2,
        &Stop::new(),
    );
    assert_eq!(end2, TurnEnd::Completed);

    let pids = h.pids();
    assert_eq!(pids.len(), 2, "must have started a fresh app-server");
    assert_ne!(pids[0], pids[1]);

    let sent = h.sent();
    assert!(
        sent.iter()
            .any(|m| m["method"] == "thread/resume" && m["params"]["threadId"] == "codex-thread-1"),
        "new server must resume the existing thread: {sent:?}"
    );
    provider.shutdown();
}

/// Kills the listed processes when dropped, so a failed assertion leaves nothing running.
struct KillOnDrop(Vec<String>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        for pid in &self.0 {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-9", pid])
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

#[test]
fn a_turn_stopped_while_turn_start_is_unanswered_ends_as_interrupted_within_the_grace() {
    let h = Harness::new();
    let provider = Arc::new(h.provider());
    let stop = Stop::new();
    let stopper = stop.clone();
    let req = h.request("never-starts", None, AccessMode::Read);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let prov = Arc::clone(&provider);
    thread::spawn(move || {
        let end = prov.run_turn(&req, &RecordingSink::new(), &stop);
        let _ = done_tx.send(end);
    });

    let deadline = Instant::now() + WAIT;
    while !h.sent().iter().any(|m| m["method"] == "turn/start") {
        assert!(Instant::now() < deadline, "turn/start was never sent");
        thread::sleep(Duration::from_millis(20));
    }
    let _kill = KillOnDrop(h.pids());
    let started = Instant::now();
    stopper.set();
    let end = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the turn kept waiting for turn/start after Stop");
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(started.elapsed() < STOP_GRACE, "{:?}", started.elapsed());

    // The server that never answered was ended.
    let pids = h.pids();
    let reap = Instant::now() + Duration::from_secs(3);
    while Instant::now() < reap && pids.iter().any(|p| process_alive(p)) {
        thread::sleep(Duration::from_millis(25));
    }
    assert!(pids.iter().all(|p| !process_alive(p)), "{pids:?}");
    provider.shutdown();
}

#[test]
fn server_dying_mid_turn_returns_transport_failure_and_next_turn_recovers_with_resume() {
    let h = Harness::new();
    let provider = h.provider();

    let sink = RecordingSink::new();
    let end = provider.run_turn(
        &h.request("dies-mid-turn", None, AccessMode::Read),
        &sink,
        &Stop::new(),
    );
    match end {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::Transport);
            assert!(!f.text.trim().is_empty());
        }
        other => panic!("expected Failed(Transport), got {other:?}"),
    }

    // Next turn on the same thread starts a fresh server and resumes the thread.
    let sink2 = RecordingSink::new();
    let end2 = provider.run_turn(
        &h.request("recovered", Some("codex-thread-1"), AccessMode::Read),
        &sink2,
        &Stop::new(),
    );
    assert_eq!(end2, TurnEnd::Completed);

    let pids = h.pids();
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1]);
    assert!(h.sent().iter().any(|m| m["method"] == "thread/resume"));
    provider.shutdown();
}

#[test]
fn token_refresh_attestation_elicitation_and_unknown_requests_handled_without_emitting_events() {
    let h = Harness::new();
    let provider = h.provider();
    let sink = RecordingSink::new();

    let end = provider.run_turn(
        &h.request("token-refresh", None, AccessMode::Read),
        &sink,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);

    let events = sink.recorded();
    // Only NativeId should be emitted — no approval, question, or bogus items!
    assert_eq!(events.len(), 1, "unexpected events: {events:?}");
    assert!(matches!(events[0], Recorded::NativeId(_)));

    let sent = h.sent();
    let auth_err = sent
        .iter()
        .find(|m| m["id"].as_str().is_some_and(|s| s.starts_with("auth-")))
        .expect("must have answered token refresh");
    assert!(
        auth_err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("sign-in")
    );

    let att_err = sent
        .iter()
        .find(|m| m["id"].as_str().is_some_and(|s| s.starts_with("att-")))
        .expect("must have answered attestation/generate");
    assert!(
        att_err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("sign-in")
    );

    let elic_res = sent
        .iter()
        .find(|m| m["id"].as_str().is_some_and(|s| s.starts_with("elic-")))
        .expect("must have answered mcpServer/elicitation/request");
    assert_eq!(elic_res["result"]["action"], "decline");

    let unk_err = sent
        .iter()
        .find(|m| m["id"].as_str().is_some_and(|s| s.starts_with("unk-")))
        .expect("must have answered unknown request");
    assert!(
        unk_err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not supported")
    );

    provider.shutdown();
}

#[test]
fn second_turn_on_same_thread_resumes_rather_than_starts() {
    let h = Harness::new();

    // Turn 1 on provider A starts the thread.
    let provider_a = h.provider();
    let sink1 = RecordingSink::new();
    let end1 = provider_a.run_turn(
        &h.request("hello-1", None, AccessMode::Read),
        &sink1,
        &Stop::new(),
    );
    assert_eq!(end1, TurnEnd::Completed);
    let native_id = sink1
        .recorded()
        .into_iter()
        .find_map(|e| match e {
            Recorded::NativeId(id) => Some(id),
            _ => None,
        })
        .expect("first turn must emit NativeId");

    // Turn 2 on the SAME provider/server reuses the already-loaded thread without calling thread/start.
    let end2 = provider_a.run_turn(
        &h.request("hello-2", Some(&native_id), AccessMode::Read),
        &RecordingSink::new(),
        &Stop::new(),
    );
    assert_eq!(end2, TurnEnd::Completed);
    let starts_before: usize = h
        .sent()
        .iter()
        .filter(|m| m["method"] == "thread/start")
        .count();
    assert_eq!(starts_before, 1);
    provider_a.shutdown();

    // Turn 3 on a fresh provider/server process with the saved native_id must call `thread/resume`, not `thread/start`.
    let provider_b = h.provider();
    let end3 = provider_b.run_turn(
        &h.request("hello-3", Some(&native_id), AccessMode::Read),
        &RecordingSink::new(),
        &Stop::new(),
    );
    assert_eq!(end3, TurnEnd::Completed);

    let sent = h.sent();
    let starts_after: usize = sent
        .iter()
        .filter(|m| m["method"] == "thread/start")
        .count();
    let resumes: Vec<&Value> = sent
        .iter()
        .filter(|m| m["method"] == "thread/resume")
        .collect();
    assert_eq!(
        starts_after, 1,
        "must never call thread/start when native_id is present"
    );
    assert_eq!(resumes.len(), 1);
    assert_eq!(resumes[0]["params"]["threadId"], native_id);
    assert_eq!(resumes[0]["params"]["excludeTurns"], true);
    provider_b.shutdown();
}

#[test]
fn a_thread_is_opened_with_the_server_through_which_its_agent_gives_work() {
    let h = Harness::new();
    let mut native_id = None;
    for method in ["thread/start", "thread/resume"] {
        let provider = h.provider();
        let mut request = h.request("hello", native_id.as_deref(), AccessMode::Edit);
        request.agents = Some(AgentsServer {
            command: "/opt/relay".into(),
            dir: "/calls".into(),
        });
        let sink = RecordingSink::new();
        assert_eq!(
            provider.run_turn(&request, &sink, &Stop::new()),
            TurnEnd::Completed
        );
        provider.shutdown();
        native_id = native_id.or(sink.recorded().into_iter().find_map(|e| match e {
            Recorded::NativeId(id) => Some(id),
            _ => None,
        }));
        let sent = h.sent();
        let opened = sent.iter().find(|m| m["method"] == method).unwrap();
        assert_eq!(
            opened["params"]["config"]["mcp_servers"]["relay_agents"],
            json!({
                "command": "/opt/relay",
                "args": ["__agents"],
                "env": {
                    "RELAY_AGENTS_DIR": "/calls",
                    "RELAY_AGENTS_HOST_PID": std::process::id().to_string(),
                },
                "tool_timeout_sec": 3600,
                "default_tools_approval_mode": "approve",
            }),
            "{method}"
        );
    }
}

#[test]
fn idle_server_shuts_down_after_timeout_and_restarts_on_next_turn() {
    let h = Harness::new();
    let provider = CodexProvider::with_timeouts(
        h.exe.clone(),
        h.env(),
        Duration::from_millis(300),
        Duration::from_millis(150),
    );

    assert_eq!(
        provider.run_turn(
            &h.request("first", None, AccessMode::Read),
            &RecordingSink::new(),
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let initial_pids = h.pids();
    assert_eq!(initial_pids.len(), 1);

    // Wait generously until the idle reaper ends the first server process (returns as soon as gone).
    let deadline = Instant::now() + WAIT;
    while process_alive(&initial_pids[0]) {
        assert!(
            Instant::now() < deadline,
            "idle server did not shut down within timeout"
        );
        thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(
        provider.run_turn(
            &h.request("second", Some("codex-thread-1"), AccessMode::Read),
            &RecordingSink::new(),
            &Stop::new(),
        ),
        TurnEnd::Completed
    );
    let pids = h.pids();
    assert_eq!(pids.len(), 2, "idle server should have ended and restarted");
    assert_ne!(pids[0], pids[1]);
    provider.shutdown();
}

#[test]
fn engine_end_to_end_persists_codex_items_and_handles_approval() {
    let h = Harness::new();
    let store_dir = tempfile::tempdir().unwrap();
    let store = Store::open(store_dir.path(), LockBy::Cli).unwrap();

    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Codex, Arc::new(h.provider()));
    let engine = Engine::new(store, providers).unwrap();

    let project = engine.add_project(&h.work).unwrap();
    let thread = engine
        .create_thread(NewThread {
            project_id: project.id,
            agent: Agent::Codex,
            account_id: None,
            account_name: None,
            native_id: None,
            title: String::new(),
            model: None,
            effort: None,
            access: AccessMode::Ask,
        })
        .unwrap();

    engine
        .send(
            &thread.id,
            NewMessage {
                id: "e2e-msg-1".to_owned(),
                text: "cmd-approval".to_owned(),
                attachments: Vec::new(),
                options: Some(TurnOptions {
                    model: None,
                    effort: None,
                    access: AccessMode::Ask,
                }),
                device: None,
            },
        )
        .unwrap();

    // Wait for the approval item to appear and answer it with allow-once.
    let deadline = Instant::now() + WAIT;
    let approval_item_id = loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for approval item"
        );
        let snapshot = engine
            .call(&Caller::Desktop, "thread.open", json!({ "id": thread.id }))
            .unwrap();
        if let Some(item) = snapshot["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["type"] == "approval")
        {
            break item["id"].as_str().unwrap().to_owned();
        }
        thread::sleep(Duration::from_millis(15));
    };

    engine
        .call(
            &Caller::Desktop,
            "approval.answer",
            json!({
                "threadId": thread.id,
                "itemId": approval_item_id,
                "choice": "allow-once",
            }),
        )
        .unwrap();

    // Wait for the turn to complete.
    let deadline = Instant::now() + WAIT;
    let snapshot = loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for turn completion"
        );
        let snap = engine
            .call(&Caller::Desktop, "thread.open", json!({ "id": thread.id }))
            .unwrap();
        if snap["thread"]["state"] == "idle" {
            break snap;
        }
        thread::sleep(Duration::from_millis(15));
    };

    assert_eq!(snapshot["thread"]["nativeId"], "codex-thread-1");
    assert_eq!(snapshot["thread"]["title"], "During Approval");

    let items = snapshot["items"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|i| i["type"] == "user-message" && i["clientMsgId"] == "e2e-msg-1")
    );
    assert!(items.iter().any(|i| {
        i["type"] == "tool-call"
            && i["tool"] == "command"
            && i["status"] == "completed"
            && i["exitCode"] == 0
            && i["output"] == "hi there\n"
    }));
    assert!(items.iter().any(|i| {
        i["type"] == "approval"
            && i["tool"] == "Shell"
            && i["decision"] == "allow-once"
            && i["status"] == "completed"
    }));
    assert!(items.iter().any(|i| {
        i["type"] == "assistant-message"
            && i["text"] == "Command accept"
            && i["status"] == "completed"
    }));
    assert!(items.iter().any(|i| i["type"] == "turn-summary"));

    // Verify clientUserMessageId matched the engine's message id.
    let sent = h.sent();
    let turn_start = sent.iter().find(|m| m["method"] == "turn/start").unwrap();
    assert_eq!(turn_start["params"]["clientUserMessageId"], "e2e-msg-1");

    engine.shutdown();
}

#[test]
fn a_turn_sent_while_the_last_one_still_ends_on_the_server_waits_for_it_and_completes() {
    let h = Harness::new();
    let store_dir = tempfile::tempdir().unwrap();
    let store = Store::open(store_dir.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    // Room for the late answer to the interrupt (half a second) and the clean after it.
    providers.insert(
        Agent::Codex,
        Arc::new(CodexProvider::with_timeouts(
            h.exe.clone(),
            h.env(),
            Duration::from_secs(3),
            Duration::from_secs(120),
        )),
    );
    let engine = Engine::new(store, providers).unwrap();
    // A turn's unfinished output may be at most this large: the first turn goes past it.
    engine.set_memory_budgets(64 << 20, 64 << 20, 4096);
    let project = engine.add_project(&h.work).unwrap();
    let thread = engine
        .create_thread(NewThread {
            project_id: project.id,
            agent: Agent::Codex,
            account_id: None,
            account_name: None,
            native_id: None,
            title: String::new(),
            model: None,
            effort: None,
            access: AccessMode::Ask,
        })
        .unwrap();
    let send = |id: &str, text: &str| {
        engine
            .send(
                &thread.id,
                NewMessage {
                    id: id.to_owned(),
                    text: text.to_owned(),
                    attachments: Vec::new(),
                    options: None,
                    device: None,
                },
            )
            .unwrap();
    };
    let state_until = |want: &str, turn: i64| {
        let deadline = Instant::now() + WAIT;
        loop {
            let snap = engine
                .call(&Caller::Desktop, "thread.open", json!({ "id": thread.id }))
                .unwrap();
            if snap["thread"]["state"] == want && snap["thread"]["turn"] == turn {
                return snap;
            }
            assert!(
                Instant::now() < deadline,
                "the thread is {}",
                snap["thread"]
            );
            thread::sleep(Duration::from_millis(10));
        }
    };

    // A fails at once in the engine, while its worker waits for the server's late answer to
    // the interrupt; B is sent at once.
    send("m-a", "late-interrupt");
    state_until("failed", 1);
    send("m-b", "after the failure");

    // B waits for A's worker to end (its clean included) and completes on the same server.
    let snap = state_until("idle", 2);
    assert!(
        snap["items"].as_array().unwrap().iter().any(|i| {
            i["type"] == "assistant-message" && i["text"] == "Echo: after the failure"
        }),
        "{snap}"
    );
    assert_eq!(h.pids().len(), 1, "a second app-server was started");
    // A's clean came before B's turn started.
    let sent = h.sent();
    let at = |method: &str, skip: usize| {
        sent.iter()
            .enumerate()
            .filter(|(_, m)| m["method"] == method)
            .nth(skip)
            .map(|(n, _)| n)
            .unwrap_or_else(|| panic!("no {method} #{skip}"))
    };
    assert!(at("thread/backgroundTerminals/clean", 0) < at("turn/start", 1));
    engine.shutdown();
}

#[test]
fn all_access_modes_send_exact_protocol_overrides_and_refuse_is_rejected() {
    let h = Harness::new();
    let provider = h.provider();

    let cases = [
        (AccessMode::Read, "readOnly", "never", "user"),
        (AccessMode::Ask, "workspaceWrite", "untrusted", "user"),
        (AccessMode::Edit, "workspaceWrite", "on-request", "user"),
        (
            AccessMode::Auto,
            "workspaceWrite",
            "on-request",
            "auto_review",
        ),
        (AccessMode::Full, "dangerFullAccess", "never", "user"),
    ];

    let mut native_id: Option<String> = None;
    for (mode, expected_sandbox, expected_approval, expected_reviewer) in cases {
        let sink = RecordingSink::new();
        let req = h.request("echo-mode", native_id.as_deref(), mode);
        assert_eq!(
            provider.run_turn(&req, &sink, &Stop::new()),
            TurnEnd::Completed
        );
        if native_id.is_none() {
            native_id = sink.recorded().into_iter().find_map(|e| match e {
                Recorded::NativeId(id) => Some(id),
                _ => None,
            });
        }
        let sent = h.sent();
        let last_turn = sent
            .iter()
            .rev()
            .find(|m| m["method"] == "turn/start")
            .unwrap();
        let p = &last_turn["params"];
        assert_eq!(
            p["sandboxPolicy"]["type"], expected_sandbox,
            "mode={mode:?}"
        );
        if expected_sandbox == "readOnly" {
            assert_eq!(p["sandboxPolicy"]["networkAccess"], false);
        }
        assert_eq!(p["approvalPolicy"], expected_approval, "mode={mode:?}");
        assert_eq!(p["approvalsReviewer"], expected_reviewer, "mode={mode:?}");
    }

    // Refuse is not offered and must fail immediately without talking to the server.
    let sent_before = h.sent().len();
    let end = provider.run_turn(
        &h.request("echo-mode", native_id.as_deref(), AccessMode::Refuse),
        &RecordingSink::new(),
        &Stop::new(),
    );
    assert!(matches!(
        end,
        TurnEnd::Failed(f) if f.class == FailureClass::Validation
    ));
    assert_eq!(h.sent().len(), sent_before);

    provider.shutdown();
}

/// Runs against the real installed `codex` CLI on the signed-in account.
/// Only runs when explicitly invoked with `CODEX_LIVE=1 ... -- --ignored`.
#[test]
#[ignore = "runs the real Codex CLI; set CODEX_LIVE=1 to execute"]
fn live_codex_models_and_read_turn() {
    if std::env::var("CODEX_LIVE").as_deref() != Ok("1") {
        return;
    }
    let env: Env = std::env::vars().collect();
    let exe = find_executable(&env, Agent::Codex.binary())
        .expect("codex CLI must be installed to run CODEX_LIVE=1 test");
    let provider = CodexProvider::new(exe.clone(), provider_env(&env, &exe));

    let models = provider.models(None);
    assert!(
        !models.is_empty(),
        "expected non-empty models list from real Codex"
    );

    let folder = tempfile::tempdir().unwrap();
    let req = TurnRequest {
        thread: Thread {
            id: "live-thread".to_owned(),
            project_id: "live-project".to_owned(),
            agent: Agent::Codex,
            account_id: None,
            account_name: None,
            native_id: None,
            title: String::new(),
            model: None,
            effort: None,
            access: AccessMode::Read,
            state: ThreadState::Running,
            unread: false,
            pinned: false,
            archived: false,
            error: None,
            turn: 1,
            created_at: 1,
            updated_at: 1,
            not_for_phones: false,
            background_commands: 0,
            continue_at: None,
            worktree: None,
            restore: None,
            parent_id: None,
        },
        folder: folder.path().canonicalize().unwrap(),
        message_id: "live-msg-1".to_owned(),
        options: TurnOptions {
            model: None,
            effort: None,
            access: AccessMode::Read,
        },
        text: "Reply with the single word ok.".to_owned(),
        files: Vec::new(),
        account: None,
        native_record: None,
        agents: None,
        runs: PathBuf::new(),
    };

    let sink = RecordingSink::new();
    let end = provider.run_turn(&req, &sink, &Stop::new());
    provider.shutdown();

    assert_eq!(end, TurnEnd::Completed, "live read turn must complete");
    let events = sink.recorded();
    let has_assistant_msg = events.iter().any(|e| {
        matches!(
            e,
            Recorded::Updated(_, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
            if !text.trim().is_empty()
        )
    });
    assert!(
        has_assistant_msg,
        "expected completed assistant message in live turn events: {events:?}"
    );
}

// ---- Stop ends the commands a turn started; a removed thread leaves nothing running ----

impl Harness {
    fn root(&self) -> PathBuf {
        self.log.parent().unwrap().to_path_buf()
    }

    /// `refuse` or `hang` makes the stand-in's `thread/backgroundTerminals/clean` fail (`refuse`
    /// its list too); `refuse-clean` the clean alone, `refuse-list` the list alone.
    fn set_clean_mode(&self, mode: &str) {
        std::fs::write(self.root().join("clean-mode"), mode).unwrap();
    }

    /// Completes the turns the `hold` scenario keeps open.
    fn release_held(&self) {
        std::fs::write(self.root().join("release"), "").unwrap();
    }

    /// The PIDs of the commands the stand-in started for turns.
    fn bg_pids(&self) -> Vec<String> {
        std::fs::read_to_string(self.root().join("bg.pids"))
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn cleans(&self) -> Vec<Value> {
        self.sent()
            .into_iter()
            .filter(|m| m["method"] == "thread/backgroundTerminals/clean")
            .collect()
    }
}

/// Kills every server and every command the stand-in started when dropped, so a failed
/// assertion leaves nothing running.
struct Reaper<'a>(&'a Harness);

impl Drop for Reaper<'_> {
    fn drop(&mut self) {
        for pid in self.0.pids().into_iter().chain(self.0.bg_pids()) {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-9", &pid])
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

fn wait_for(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn native_of(sink: &RecordingSink) -> String {
    sink.recorded()
        .into_iter()
        .find_map(|e| match e {
            Recorded::NativeId(id) => Some(id),
            _ => None,
        })
        .expect("the turn must report its native id")
}

/// A sink that sets `stop` once a command item starts, and remembers when.
fn stop_at_command(stop: &Stop, stopped_at: Arc<Mutex<Option<Instant>>>) -> RecordingSink {
    let stopper = stop.clone();
    let mut sink = RecordingSink::new();
    sink.on_event = Some(Box::new(move |rec| {
        if matches!(
            rec,
            Recorded::Started(
                _,
                ItemKind::ToolCall {
                    tool: ToolKind::Command,
                    ..
                }
            )
        ) {
            stopped_at.lock().unwrap().get_or_insert_with(Instant::now);
            stopper.set();
        }
    }));
    sink
}

fn stop_left_running_notices(sink: &RecordingSink) -> Vec<(NoticeLevel, String)> {
    sink.recorded()
        .into_iter()
        .filter_map(|e| match e {
            Recorded::Started(_, ItemKind::Notice { level, code, text })
                if code == "stop-left-running" =>
            {
                Some((level, text))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn initialize_declares_the_experimental_api_capability() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();
    assert_eq!(
        provider.run_turn(
            &h.request("hello", None, AccessMode::Read),
            &RecordingSink::new(),
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let sent = h.sent();
    assert_eq!(sent[0]["method"], "initialize");
    assert_eq!(sent[0]["params"]["capabilities"]["experimentalApi"], true);
    assert_eq!(sent[0]["params"]["clientInfo"]["name"], "relay");
    provider.shutdown();
}

#[test]
fn stop_while_a_command_runs_ends_it_with_one_clean_after_the_interrupt() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();
    let stop = Stop::new();
    let sink = stop_at_command(&stop, Arc::new(Mutex::new(None)));

    let end = provider.run_turn(&h.request("run-cmd", None, AccessMode::Read), &sink, &stop);
    assert_eq!(end, TurnEnd::Interrupted);
    let native = native_of(&sink);

    let sent = h.sent();
    let interrupt_at = sent
        .iter()
        .position(|m| m["method"] == "turn/interrupt")
        .expect("turn/interrupt was sent");
    let cleans: Vec<usize> = sent
        .iter()
        .enumerate()
        .filter(|(_, m)| m["method"] == "thread/backgroundTerminals/clean")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(cleans.len(), 1, "{sent:?}");
    assert!(cleans[0] > interrupt_at);
    assert_eq!(sent[cleans[0]]["params"]["threadId"], native.as_str());

    // The command is gone; the server is kept and serves the next turn.
    let bg = h.bg_pids();
    assert_eq!(bg.len(), 1);
    wait_for("the command to end", Duration::from_secs(5), || {
        !process_alive(&bg[0])
    });
    assert!(stop_left_running_notices(&sink).is_empty());
    assert_eq!(
        provider.run_turn(
            &h.request("hello", Some(&native), AccessMode::Read),
            &RecordingSink::new(),
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    assert_eq!(h.pids().len(), 1);
    assert!(process_alive(&h.pids()[0]));
    provider.shutdown();
}

#[test]
fn a_turn_that_ends_by_itself_cleans_nothing_and_forget_thread_ends_what_it_left() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();

    assert_eq!(
        provider.run_turn(
            &h.request("hello", None, AccessMode::Read),
            &RecordingSink::new(),
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    assert!(matches!(
        provider.run_turn(
            &h.request("usage-limit", Some("codex-thread-1"), AccessMode::Read),
            &RecordingSink::new(),
            &Stop::new()
        ),
        TurnEnd::Failed(_)
    ));
    // A command left running on purpose (a development server) stays.
    let sink = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("leave-cmd", None, AccessMode::Read),
            &sink,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let native = native_of(&sink);
    assert!(h.cleans().is_empty(), "{:?}", h.cleans());
    let bg = h.bg_pids();
    assert_eq!(bg.len(), 1);
    thread::sleep(Duration::from_millis(200));
    assert!(process_alive(&bg[0]));

    // A thread this server never held is not asked about.
    provider.forget_thread("codex-thread-unknown");
    assert!(h.cleans().is_empty());

    // Forgetting the thread ends its command and keeps the server.
    provider.forget_thread(&native);
    let cleans = h.cleans();
    assert_eq!(cleans.len(), 1);
    assert_eq!(cleans[0]["params"]["threadId"], native.as_str());
    wait_for("the command to end", Duration::from_secs(5), || {
        !process_alive(&bg[0])
    });
    assert!(process_alive(&h.pids()[0]));

    // When the clean is refused and no other work is on the server (no turn runs, and the other
    // threads it holds were listed with no command left), the server is closed, which ends the
    // command. A thread never listed may have some: it keeps the server.
    assert_eq!(
        provider.background_commands("codex-thread-1"),
        Some(Vec::new())
    );
    h.set_clean_mode("refuse");
    let sink2 = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("leave-cmd", None, AccessMode::Read),
            &sink2,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let bg2 = h.bg_pids()[1].clone();
    provider.forget_thread(&native_of(&sink2));
    let server = h.pids()[0].clone();
    wait_for("the server to end", Duration::from_secs(5), || {
        !process_alive(&server)
    });
    wait_for("the command to end", Duration::from_secs(5), || {
        !process_alive(&bg2)
    });
    provider.shutdown();
}

#[test]
fn a_refused_clean_with_no_other_turn_closes_the_server_and_the_next_turn_resumes() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    h.set_clean_mode("refuse");
    let provider = h.provider();
    let stop = Stop::new();
    let sink = stop_at_command(&stop, Arc::new(Mutex::new(None)));

    let end = provider.run_turn(&h.request("run-cmd", None, AccessMode::Read), &sink, &stop);
    assert_eq!(end, TurnEnd::Interrupted);
    let native = native_of(&sink);
    assert_eq!(h.cleans().len(), 1);
    assert!(stop_left_running_notices(&sink).is_empty());

    let server = h.pids()[0].clone();
    let bg = h.bg_pids()[0].clone();
    wait_for("the server to end", Duration::from_secs(5), || {
        !process_alive(&server)
    });
    wait_for("the command to end", Duration::from_secs(5), || {
        !process_alive(&bg)
    });

    assert_eq!(
        provider.run_turn(
            &h.request("after", Some(&native), AccessMode::Read),
            &RecordingSink::new(),
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    assert_eq!(h.pids().len(), 2);
    assert!(
        h.sent()
            .iter()
            .any(|m| m["method"] == "thread/resume" && m["params"]["threadId"] == native.as_str())
    );
    provider.shutdown();
}

#[test]
fn a_refused_clean_while_another_turn_runs_leaves_the_server_and_its_work_alone() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    h.set_clean_mode("refuse");
    let provider = Arc::new(h.provider());

    // Another thread's turn is running on the same server.
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let held_tx = Mutex::new(held_tx);
    let mut other_sink = RecordingSink::new();
    other_sink.on_event = Some(Box::new(move |rec| {
        if matches!(rec, Recorded::Append(_, AppendField::Text, c) if c == "holding") {
            let _ = held_tx.lock().unwrap().send(());
        }
    }));
    let other_req = h.request("hold", None, AccessMode::Read);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let prov = Arc::clone(&provider);
    let other = thread::spawn(move || {
        let end = prov.run_turn(&other_req, &other_sink, &Stop::new());
        let _ = done_tx.send(end);
    });
    held_rx
        .recv_timeout(WAIT)
        .expect("the other turn never ran");

    let stop = Stop::new();
    let sink = stop_at_command(&stop, Arc::new(Mutex::new(None)));
    let end = provider.run_turn(&h.request("run-cmd", None, AccessMode::Read), &sink, &stop);
    assert_eq!(end, TurnEnd::Interrupted);
    let native = native_of(&sink);
    assert_eq!(
        stop_left_running_notices(&sink),
        vec![(
            NoticeLevel::Warning,
            "Codex may still be running a command this session started: Relay could not end it. Stop it from the session's header when it shows there."
                .to_owned()
        )]
    );

    // The other turn goes on undisturbed, on a server that is still there, with the command.
    let server = h.pids()[0].clone();
    let bg = h.bg_pids()[0].clone();
    thread::sleep(Duration::from_millis(300));
    assert!(done_rx.try_recv().is_err(), "the other turn was ended");
    assert!(process_alive(&server));
    assert!(process_alive(&bg));
    assert!(
        !h.sent()
            .iter()
            .any(|m| m["method"] == "turn/interrupt" && m["params"]["threadId"] != native.as_str())
    );

    // When it completes, the server is not closed after it: what the other thread may have left
    // running goes on.
    h.release_held();
    assert_eq!(
        done_rx
            .recv_timeout(WAIT)
            .expect("the other turn never ended"),
        TurnEnd::Completed
    );
    other.join().unwrap();
    thread::sleep(Duration::from_millis(300));
    assert!(process_alive(&server));
    assert!(process_alive(&bg));

    // The stopped thread's next message runs on the same server, which ends the command when
    // asked again.
    h.set_clean_mode("");
    assert_eq!(
        provider.run_turn(
            &h.request("after", Some(&native), AccessMode::Read),
            &RecordingSink::new(),
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    assert_eq!(h.pids().len(), 1);
    assert_eq!(provider.stop_commands(&native), Ok(()));
    wait_for("the command to end", Duration::from_secs(5), || {
        !process_alive(&bg)
    });
    provider.shutdown();
}

/// A clean that fails never closes the server while another thread on it left commands running,
/// as last listed: neither after a stopped turn nor on `thread.stopCommands`, which says so.
#[test]
fn a_failed_clean_never_ends_the_commands_another_thread_left_running() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();

    // Another thread left a command running, and it was listed.
    let other = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("leave-cmd", None, AccessMode::Read),
            &other,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let other_native = native_of(&other);
    assert_eq!(
        provider.background_commands(&other_native).map(|c| c.len()),
        Some(1)
    );
    let other_bg = h.bg_pids()[0].clone();

    // A turn stopped while its command runs, whose clean is refused: the server stays.
    h.set_clean_mode("refuse-clean");
    let stop = Stop::new();
    let sink = stop_at_command(&stop, Arc::new(Mutex::new(None)));
    let end = provider.run_turn(&h.request("run-cmd", None, AccessMode::Read), &sink, &stop);
    assert_eq!(end, TurnEnd::Interrupted);
    let native = native_of(&sink);
    assert_eq!(stop_left_running_notices(&sink).len(), 1);
    let server = h.pids()[0].clone();
    thread::sleep(Duration::from_millis(300));
    assert!(process_alive(&server));
    assert!(process_alive(&other_bg));
    // The command the notice speaks of is listed, as the engine reads it for the session's
    // header when the turn ends: the header shows it with its Stop, as the notice says.
    assert_eq!(
        provider.background_commands(&native).map(|c| c.len()),
        Some(1)
    );

    // Ending its commands on request fails the same way, and says so in one sentence.
    assert_eq!(
        provider.stop_commands(&native),
        Err("Relay could not end the commands this session left running in Codex.".to_owned())
    );
    thread::sleep(Duration::from_millis(300));
    assert!(process_alive(&server));
    assert!(process_alive(&other_bg));
    assert_eq!(h.pids().len(), 1);

    // Once the other thread's commands are gone (listed as none), a failed clean may close the
    // server: no other work is on it.
    h.set_clean_mode("");
    assert_eq!(provider.stop_commands(&other_native), Ok(()));
    wait_for("the other command to end", Duration::from_secs(5), || {
        !process_alive(&other_bg)
    });
    h.set_clean_mode("refuse-clean");
    assert_eq!(provider.stop_commands(&native), Ok(()));
    wait_for("the server to end", Duration::from_secs(5), || {
        !process_alive(&server)
    });
    provider.shutdown();
}

#[test]
fn a_server_left_running_after_a_refused_clean_is_found_by_forget_and_by_shutdown() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    h.set_clean_mode("refuse");
    let provider = Arc::new(h.provider());

    // Another thread's turn is running on the same server.
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let held_tx = Mutex::new(held_tx);
    let mut other_sink = RecordingSink::new();
    other_sink.on_event = Some(Box::new(move |rec| {
        if matches!(rec, Recorded::Append(_, AppendField::Text, c) if c == "holding") {
            let _ = held_tx.lock().unwrap().send(());
        }
    }));
    let other_req = h.request("hold", None, AccessMode::Read);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let prov = Arc::clone(&provider);
    let other = thread::spawn(move || {
        let end = prov.run_turn(&other_req, &other_sink, &Stop::new());
        let _ = done_tx.send(end);
    });
    held_rx
        .recv_timeout(WAIT)
        .expect("the other turn never ran");

    // A stopped turn whose clean is refused leaves the server running, with its command.
    let stop = Stop::new();
    let sink = stop_at_command(&stop, Arc::new(Mutex::new(None)));
    let end = provider.run_turn(&h.request("run-cmd", None, AccessMode::Read), &sink, &stop);
    assert_eq!(end, TurnEnd::Interrupted);
    let native = native_of(&sink);
    let server = h.pids()[0].clone();
    let bg = h.bg_pids()[0].clone();
    assert!(process_alive(&bg));

    // Removing the stopped thread still asks that server to end what the thread left running.
    h.set_clean_mode("");
    let before = h.cleans().len();
    provider.forget_thread(&native);
    let cleans = h.cleans();
    assert_eq!(cleans.len(), before + 1, "{cleans:?}");
    assert_eq!(cleans[before]["params"]["threadId"], native.as_str());
    wait_for("the command to end", Duration::from_secs(5), || {
        !process_alive(&bg)
    });
    assert!(process_alive(&server));
    assert!(done_rx.try_recv().is_err(), "the other turn was ended");

    // Shutting down ends that server too, with the turn that still ran on it.
    provider.shutdown();
    let end = done_rx
        .recv_timeout(WAIT)
        .expect("the other turn outlived the shutdown");
    assert_ne!(end, TurnEnd::Completed);
    other.join().unwrap();
    wait_for("the server to end", Duration::from_secs(5), || {
        !process_alive(&server)
    });
}

impl Harness {
    /// After `thread/start` the stand-in reads nothing more.
    fn make_deaf(&self) {
        std::fs::write(self.root().join("deaf"), "").unwrap();
    }

    /// A request whose `turn/start` is larger than a pipe holds, so its write cannot finish on a
    /// server that does not read.
    fn large_request(&self) -> TurnRequest {
        self.request(
            &format!("large {}", "x".repeat(4 << 20)),
            None,
            AccessMode::Read,
        )
    }
}

/// Runs `request` on a thread of its own; its end arrives on the returned channel.
fn run_in_background(
    provider: &Arc<CodexProvider>,
    request: TurnRequest,
    stop: &Stop,
) -> std::sync::mpsc::Receiver<TurnEnd> {
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let prov = Arc::clone(provider);
    let stop = stop.clone();
    thread::spawn(move || {
        let _ = done_tx.send(prov.run_turn(&request, &RecordingSink::new(), &stop));
    });
    done_rx
}

#[test]
fn stop_ends_a_turn_whose_turn_start_the_server_never_reads() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    h.make_deaf();
    let provider = Arc::new(h.provider());
    let stop = Stop::new();
    let done_rx = run_in_background(&provider, h.large_request(), &stop);
    wait_for("thread/start", WAIT, || {
        h.sent().iter().any(|m| m["method"] == "thread/start")
    });
    thread::sleep(Duration::from_millis(300));
    assert!(done_rx.try_recv().is_err(), "the turn ended before Stop");

    let started = Instant::now();
    stop.set();
    let end = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("Stop was held up by the write to the server");
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(started.elapsed() < STOP_GRACE, "{:?}", started.elapsed());
    let pids = h.pids();
    wait_for("the server to end", Duration::from_secs(5), || {
        pids.iter().all(|p| !process_alive(p))
    });
    provider.shutdown();
}

#[test]
fn shutdown_ends_a_turn_whose_turn_start_the_server_never_reads() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    h.make_deaf();
    let provider = Arc::new(h.provider());
    let done_rx = run_in_background(&provider, h.large_request(), &Stop::new());
    wait_for("thread/start", WAIT, || {
        h.sent().iter().any(|m| m["method"] == "thread/start")
    });
    thread::sleep(Duration::from_millis(300));
    assert!(
        done_rx.try_recv().is_err(),
        "the turn ended before the shutdown"
    );

    let started = Instant::now();
    provider.shutdown();
    let end = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the shutdown was held up by the write to the server");
    assert_ne!(end, TurnEnd::Completed);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    let pids = h.pids();
    wait_for("the server to end", Duration::from_secs(5), || {
        pids.iter().all(|p| !process_alive(p))
    });
}

#[test]
fn a_clean_that_never_answers_ends_the_turn_within_the_grace() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    h.set_clean_mode("hang");
    let provider = h.provider();
    let stop = Stop::new();
    let stopped_at = Arc::new(Mutex::new(None));
    let sink = stop_at_command(&stop, Arc::clone(&stopped_at));

    let end = provider.run_turn(&h.request("run-cmd", None, AccessMode::Read), &sink, &stop);
    let took = stopped_at.lock().unwrap().expect("stop was set").elapsed();
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(took < STOP_GRACE, "{took:?}");
    // The interrupt limit is 300 ms in these tests; closing the server adds its own wait.
    assert!(took < Duration::from_secs(4), "{took:?}");
    assert_eq!(h.cleans().len(), 1);

    // No other turn ran, so the server was closed, and the command with it.
    let server = h.pids()[0].clone();
    let bg = h.bg_pids()[0].clone();
    wait_for("the server to end", Duration::from_secs(5), || {
        !process_alive(&server)
    });
    wait_for("the command to end", Duration::from_secs(5), || {
        !process_alive(&bg)
    });
    provider.shutdown();
}

#[test]
fn unknown_notifications_and_item_types_do_not_break_a_turn() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();
    let sink = RecordingSink::new();
    let end = provider.run_turn(
        &h.request("unknown-things", None, AccessMode::Read),
        &sink,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);

    let events = sink.recorded();
    assert!(
        !events.iter().any(|e| matches!(
            e,
            Recorded::Started(k, _) | Recorded::Updated(k, _, _) | Recorded::Append(k, _, _)
                if k == "fi-1" || k == "fk-1"
        )),
        "{events:?}"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        Recorded::Updated(k, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
            if k == "m-after-unknown" && text == "still fine"
    )));

    // The experimental API's request for the client's time is answered with it.
    let answer = h
        .sent()
        .into_iter()
        .find(|m| m["id"].as_str().is_some_and(|s| s.starts_with("time-")))
        .expect("currentTime/read was answered");
    assert!(answer["result"]["currentTimeAt"].as_i64().unwrap() > 1_700_000_000);
    provider.shutdown();
}

#[test]
fn a_command_approval_shows_the_extra_permissions_it_asks_for() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();
    let seen = Arc::new(Mutex::new(String::new()));
    let seen_cb = Arc::clone(&seen);
    let mut sink = RecordingSink::new();
    sink.on_approval = Some(Box::new(move |_tool, detail, _options, reply| {
        *seen_cb.lock().unwrap() = detail.to_owned();
        drop(reply);
    }));
    let end = provider.run_turn(
        &h.request("cmd-extra-perms", None, AccessMode::Ask),
        &sink,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    let detail = seen.lock().unwrap().clone();
    // The command and folder, the extra permissions, then every other field that says what is
    // allowed, under the server's own names. The ids, the server's reading of the command and the
    // rule change it proposes (which only a decision Relay never sends would apply) are left out.
    assert_eq!(
        detail,
        "curl example.com\nFolder: /tmp\n\nAlso asks for these permissions:\n{\n  \"network\": {\n    \"enabled\": true\n  }\n}\n\nnetworkApprovalContext: {\"host\":\"example.com\",\"protocol\":\"https\"}\nenvironmentId: env-1\nreason: fetch the page"
    );
    provider.shutdown();
}

// ---- Sessions started elsewhere (B4a) ----

fn unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A stored Codex thread with `turns` turns of one owner message and one answer each.
fn stored_thread(
    id: &str,
    cwd: &str,
    name: Option<&str>,
    preview: &str,
    updated: i64,
    turns: usize,
) -> Value {
    let turns: Vec<Value> = (0..turns)
        .map(|n| {
            json!({
                "id": format!("{id}-turn-{n}"),
                "status": "completed",
                "startedAt": 1_000 + n as i64,
                "items": [
                    {"type": "userMessage", "id": format!("u{n}"), "content": [
                        {"type": "text", "text": format!("ask {n}"), "text_elements": []},
                        {"type": "localImage", "path": "/tmp/x.png"},
                    ]},
                    {"type": "commandExecution", "id": format!("c{n}"), "command": "ls"},
                    {"type": "agentMessage", "id": format!("a{n}"), "text": format!("  answer {n}  ")},
                ],
            })
        })
        .collect();
    json!({
        "id": id, "cwd": cwd, "name": name, "preview": preview, "updatedAt": updated,
        "createdAt": 900, "turns": turns,
    })
}

impl Harness {
    fn write_threads(&self, threads: &[Value]) {
        std::fs::write(
            self.root().join("threads.json"),
            serde_json::to_string(threads).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn sessions_started_elsewhere_are_listed_for_the_folder_only_and_read_back_in_order() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let work = h.work.to_string_lossy().into_owned();
    let other = h.root().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let link = h.root().join("work-link");
    std::os::unix::fs::symlink(&h.work, &link).unwrap();
    let now = unix_seconds();

    // 120 newer threads of another folder come first: the folder is kept before the limit.
    let mut threads: Vec<Value> = (0..120)
        .map(|n| {
            stored_thread(
                &format!("other-{n}"),
                &other.to_string_lossy(),
                None,
                "elsewhere",
                now - n,
                0,
            )
        })
        .collect();
    threads.push(stored_thread(
        "t-live",
        &work,
        None,
        "  First words\n of it ",
        now - 200,
        12,
    ));
    threads.push(stored_thread(
        "t-linked",
        &link.to_string_lossy(),
        Some("Through a link"),
        "ignored",
        now - 400,
        1,
    ));
    threads.push(stored_thread(
        "t-named",
        &work,
        Some("Named"),
        "x",
        now - 9_000,
        1,
    ));
    threads.push(stored_thread(
        "t-relative",
        "work",
        None,
        "rel",
        now - 300,
        1,
    ));
    threads.push(stored_thread("bad id!", &work, None, "bad", now - 300, 1));
    h.write_threads(&threads);

    let provider = h.provider();
    assert!(provider.capabilities().import);

    let all = provider.external_sessions(&h.work, 50).unwrap();
    let ids: Vec<&str> = all.iter().map(|s| s.native_id.as_str()).collect();
    assert_eq!(ids, ["t-live", "t-linked", "t-named"]);
    assert_eq!(all[0].title, "First words of it");
    assert_eq!(all[0].updated_at, (now - 200) * 1000);
    assert!(all.iter().all(|s| s.account_id.is_none() && !s.live));
    assert_eq!(all[1].title, "Through a link");
    assert_eq!(all[2].title, "Named");

    let two = provider.external_sessions(&h.work, 2).unwrap();
    assert_eq!(
        two.iter().map(|s| s.native_id.as_str()).collect::<Vec<_>>(),
        ["t-live", "t-linked"]
    );
    // The folder went to the server as its filter.
    let lists: Vec<Value> = h
        .sent()
        .into_iter()
        .filter(|m| m["method"] == "thread/list")
        .collect();
    assert!(lists.len() >= 2, "the client must page past other folders");
    assert_eq!(lists[0]["params"]["cwd"], json!([work]));
    assert_eq!(lists[0]["params"]["sortKey"], "updated_at");

    // Found again only for its own folder.
    assert_eq!(
        provider
            .external_session(&h.work, "t-named", None)
            .unwrap()
            .map(|s| s.title),
        Some("Named".to_owned())
    );
    assert_eq!(
        provider.external_session(&h.work, "other-3", None).unwrap(),
        None
    );
    assert_eq!(
        provider
            .external_session(&h.work, "t-missing", None)
            .unwrap(),
        None
    );
    assert_eq!(
        provider
            .external_session(&h.work, "t-named", Some("acct"))
            .unwrap(),
        None
    );

    // The last messages, oldest first, across pages of turns; only the words, trimmed.
    let said = provider
        .external_messages(&h.work, "t-live", None, 3)
        .unwrap();
    assert_eq!(
        said,
        vec![
            ExternalMessage {
                from_owner: false,
                text: "answer 10".to_owned(),
                at: Some(1_010_000),
            },
            ExternalMessage {
                from_owner: true,
                text: "ask 11".to_owned(),
                at: Some(1_011_000),
            },
            ExternalMessage {
                from_owner: false,
                text: "answer 11".to_owned(),
                at: Some(1_011_000),
            },
        ]
    );
    assert_eq!(
        provider
            .external_messages(&h.work, "t-live", None, 500)
            .unwrap()
            .len(),
        24
    );
    // Another folder's conversation is not read.
    assert!(
        provider
            .external_messages(&h.work, "other-1", None, 10)
            .is_err()
    );

    // A conversation written to a moment ago looks open elsewhere.
    h.write_threads(&[stored_thread("t-now", &work, None, "now", now, 0)]);
    let live = provider.external_sessions(&h.work, 50).unwrap();
    assert!(live[0].live);
    provider.shutdown();
}

#[test]
fn an_imported_codex_session_continues_in_place_on_the_next_message() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let now = unix_seconds();
    h.write_threads(&[stored_thread(
        "t-import",
        &h.work.to_string_lossy(),
        Some("Started in a terminal"),
        "x",
        now - 3_600,
        2,
    )]);
    let store_dir = tempfile::tempdir().unwrap();
    let store = Store::open(store_dir.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Codex, Arc::new(h.provider()));
    let engine = Engine::new(store, providers).unwrap();
    let sub = engine.subscribe(Caller::Desktop);
    let project = engine.add_project(&h.work).unwrap();

    let listed = engine
        .call(
            &Caller::Desktop,
            "external.list",
            json!({ "projectId": project.id }),
        )
        .unwrap();
    assert_eq!(listed["failed"], json!([]));
    assert_eq!(listed["sessions"][0]["nativeId"], "t-import");
    assert_eq!(listed["sessions"][0]["title"], "Started in a terminal");

    let thread = engine
        .call(
            &Caller::Desktop,
            "thread.import",
            json!({ "projectId": project.id, "agent": "codex", "nativeId": "t-import" }),
        )
        .unwrap()["thread"]
        .clone();
    let thread: Thread = serde_json::from_value(thread).unwrap();
    assert_eq!(thread.title, "Started in a terminal");
    // The conversation's own times: created when Codex says (900 s), last active when Codex last
    // changed it (an hour ago), which is later than the start of its last turn (1001 s): a long
    // turn never looks as if it ended when it started. Its messages at the start of their turns,
    // the notice now.
    assert_eq!(
        (thread.created_at, thread.updated_at),
        (900_000, (now - 3_600) * 1000)
    );
    let items = engine
        .with_store(|s| s.items(&thread.id, None, 50))
        .unwrap();
    let times: Vec<i64> = items.iter().map(|i| i.created_at).collect();
    assert_eq!(times[..4], [1_000_000, 1_000_000, 1_001_000, 1_001_000]);
    assert!(times[4] >= (now - 60) * 1000, "{times:?}");
    let texts: Vec<String> = items
        .iter()
        .map(|i| match &i.kind {
            ItemKind::UserMessage { text, .. } => format!("owner: {text}"),
            ItemKind::AssistantMessage { text, .. } => format!("agent: {text}"),
            ItemKind::Notice { code, .. } => format!("notice: {code}"),
            other => panic!("unexpected item {other:?}"),
        })
        .collect();
    assert_eq!(
        texts,
        [
            "owner: ask 0",
            "agent: answer 0",
            "owner: ask 1",
            "agent: answer 1",
            "notice: imported"
        ]
    );

    engine
        .send(
            &thread.id,
            NewMessage {
                id: "after-import".to_owned(),
                text: "carry on".to_owned(),
                attachments: Vec::new(),
                options: None,
                device: None,
            },
        )
        .unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .expect("the turn after the import did not end");
        let env = sub.recv_timeout(left).unwrap();
        if let relay_agents::model::Op::ThreadUpsert { thread: t } = &env.op
            && t.id == thread.id
            && t.turn == 1
            && t.state == ThreadState::Idle
        {
            break;
        }
    }
    let sent = h.sent();
    assert!(sent.iter().all(|m| m["method"] != "thread/start"));
    let resumes: Vec<&Value> = sent
        .iter()
        .filter(|m| m["method"] == "thread/resume")
        .collect();
    assert_eq!(resumes.len(), 1);
    assert_eq!(resumes[0]["params"]["threadId"], "t-import");
    let turn = sent.iter().find(|m| m["method"] == "turn/start").unwrap();
    assert_eq!(turn["params"]["threadId"], "t-import");
    engine.shutdown();
}

#[test]
fn rate_limit_notifications_of_the_app_server_become_the_cli_entry() {
    use relay_agents::model::{LimitSource, LimitWindow};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let h = Harness::new();
    let _reaper = Reaper(&h);
    let provider = h.provider();
    let told = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&told);
    provider.on_limits_changed(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));

    // Before any turn: an entry with no figures, and no app server started to ask.
    let before = provider.limits().unwrap();
    assert_eq!(before.agent, Agent::Codex);
    assert_eq!(before.source, LimitSource::Cli);
    assert!(before.windows.is_empty());
    assert_eq!(before.as_of, None);
    assert_eq!(before.name, None);
    assert!(h.pids().is_empty());

    let end = provider.run_turn(
        &h.request("rate-limits", None, AccessMode::Read),
        &RecordingSink::new(),
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    wait_for("the third notification", WAIT, || {
        told.load(Ordering::SeqCst) >= 3
    });
    let entry = provider.limits().unwrap();
    assert_eq!(entry.name.as_deref(), Some("plus"));
    assert_eq!(entry.signed_in, Some(true));
    assert!(entry.as_of.is_some());
    assert!(!entry.stale);
    assert_eq!(
        entry.windows,
        vec![
            // The second update named only the five-hour window: the weekly one stays.
            LimitWindow {
                id: "five-hour".to_owned(),
                label: "5h".to_owned(),
                used_percent: 50.0,
                resets_at: Some(1_800_000_100_000),
                model: None,
            },
            LimitWindow {
                id: "weekly".to_owned(),
                label: "weekly".to_owned(),
                used_percent: 7.5,
                resets_at: Some(1_800_500_000_000),
                model: None,
            },
            LimitWindow {
                id: "codex_other-five-hour".to_owned(),
                label: "Other models (5h)".to_owned(),
                used_percent: 3.0,
                resets_at: None,
                model: None,
            },
        ]
    );

    // Another account (another plan) signed in: the old figures go.
    let told_before = told.load(Ordering::SeqCst);
    let end = provider.run_turn(
        &h.request("account-change", None, AccessMode::Read),
        &RecordingSink::new(),
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    wait_for("the account change", WAIT, || {
        told.load(Ordering::SeqCst) > told_before
    });
    let entry = provider.limits().unwrap();
    assert_eq!(entry.name.as_deref(), Some("pro"));
    assert_eq!(entry.signed_in, Some(true));
    assert!(entry.windows.is_empty());
    assert_eq!(entry.as_of, None);

    provider.shutdown();
}

// ---- The commands a turn left running: listed, ended on request, ending by themselves ----

impl Harness {
    fn lists(&self) -> Vec<Value> {
        self.sent()
            .into_iter()
            .filter(|m| m["method"] == "thread/backgroundTerminals/list")
            .collect()
    }
}

#[test]
fn the_commands_a_turn_left_running_are_listed_and_ended_on_request() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();
    let sink = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("leave-cmd", None, AccessMode::Read),
            &sink,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let native = native_of(&sink);
    assert_eq!(
        provider.background_commands(&native),
        Some(vec![BackgroundCommand {
            command: "sleep 60".to_owned(),
            cwd: "/tmp".to_owned(),
        }])
    );
    assert_eq!(h.lists().len(), 1);
    assert_eq!(h.lists()[0]["params"]["threadId"], native.as_str());
    // A thread the server never held is not asked about.
    assert_eq!(
        provider.background_commands("codex-thread-unknown"),
        Some(Vec::new())
    );
    assert_eq!(h.lists().len(), 1);

    // Ending them on request: one clean, the command is gone, the server stays.
    assert_eq!(provider.stop_commands(&native), Ok(()));
    assert_eq!(h.cleans().len(), 1);
    let bg = h.bg_pids();
    wait_for("the command to end", Duration::from_secs(5), || {
        !process_alive(&bg[0])
    });
    assert_eq!(provider.background_commands(&native), Some(Vec::new()));
    assert!(process_alive(&h.pids()[0]));

    // One that ends by itself leaves the list.
    let short = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("leave-short", None, AccessMode::Read),
            &short,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let short_native = native_of(&short);
    assert_eq!(
        provider.background_commands(&short_native).map(|c| c.len()),
        Some(1)
    );
    wait_for(
        "the command to end by itself",
        Duration::from_secs(5),
        || provider.background_commands(&short_native) == Some(Vec::new()),
    );

    // A server that refuses to list them gives no list: what was known stays.
    let left = RecordingSink::new();
    provider.run_turn(
        &h.request("leave-cmd", None, AccessMode::Read),
        &left,
        &Stop::new(),
    );
    h.set_clean_mode("refuse");
    assert_eq!(provider.background_commands(&native_of(&left)), None);
    provider.shutdown();
}

fn commands_of(env: &Envelope, thread: &str) -> Option<u32> {
    match &env.op {
        Op::ThreadUpsert { thread: t } if t.id == thread => Some(t.background_commands),
        _ => None,
    }
}

fn recv_until(
    sub: &relay_agents::engine::Subscription,
    what: &str,
    mut done: impl FnMut(&Envelope) -> bool,
) {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_else(|| panic!("no {what}"));
        let env = sub
            .recv_timeout(left)
            .unwrap_or_else(|err| panic!("no {what} ({err:?})"));
        if done(&env) {
            return;
        }
    }
}

#[test]
fn a_thread_shows_the_commands_its_turn_left_and_stop_commands_ends_them() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let store_dir = tempfile::tempdir().unwrap();
    let store = Store::open(store_dir.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Codex, Arc::new(h.provider()));
    let engine = Engine::new(store, providers).unwrap();
    engine.set_commands_every(Duration::from_millis(100));
    let desk = engine.subscribe(Caller::Desktop);
    let project = engine.add_project(&h.work).unwrap();
    let thread = engine
        .create_thread(NewThread {
            project_id: project.id,
            agent: Agent::Codex,
            account_id: None,
            account_name: None,
            native_id: None,
            title: String::new(),
            model: None,
            effort: None,
            access: AccessMode::Read,
        })
        .unwrap()
        .id;
    let send = |id: &str, text: &str| {
        engine
            .call(
                &Caller::Desktop,
                "thread.send",
                json!({ "id": thread, "clientMsgId": id, "text": text }),
            )
            .unwrap();
    };

    // A turn that completes leaving a command running: the thread says so.
    send("m-1", "leave-cmd");
    recv_until(&desk, "the command count", |env| {
        commands_of(env, &thread) == Some(1)
    });
    let snapshot = engine
        .call(&Caller::Desktop, "thread.open", json!({ "id": thread }))
        .unwrap();
    assert_eq!(snapshot["thread"]["backgroundCommands"], 1);
    let state = engine
        .call(&Caller::Desktop, "state.get", json!({}))
        .unwrap();
    assert_eq!(state["threads"][0]["backgroundCommands"], 1);

    // The owner ends it with no turn running.
    let answer = engine
        .call(
            &Caller::Desktop,
            "thread.stopCommands",
            json!({ "id": thread }),
        )
        .unwrap();
    assert_eq!(answer, json!({}));
    recv_until(&desk, "no command left", |env| {
        commands_of(env, &thread) == Some(0)
    });
    let bg = h.bg_pids();
    wait_for("the command to end", Duration::from_secs(5), || {
        !process_alive(&bg[0])
    });
    assert_eq!(h.cleans().len(), 1);
    let saved = engine.with_store(|s| s.thread(&thread)).unwrap().unwrap();
    assert_eq!(saved.background_commands, 0);

    // One that ends by itself is seen going.
    send("m-2", "leave-short");
    recv_until(&desk, "the short command", |env| {
        commands_of(env, &thread) == Some(1)
    });
    recv_until(&desk, "the short command to end", |env| {
        commands_of(env, &thread) == Some(0)
    });

    // While a turn runs, its own Stop ends them: stopCommands is refused.
    send("m-3", "hold");
    recv_until(
        &desk,
        "the held turn",
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread && t.state == ThreadState::Running),
    );
    let err = engine
        .call(
            &Caller::Desktop,
            "thread.stopCommands",
            json!({ "id": thread }),
        )
        .unwrap_err();
    assert_eq!(err.message, COMMANDS_TURN_RUNNING_TEXT);
    h.release_held();
    recv_until(
        &desk,
        "the held turn to end",
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread && t.state == ThreadState::Idle && t.turn == 3),
    );
    engine.shutdown();
}

/// Codex sends a new or deleted file as its whole text: the timeline gets a real diff of it. Only
/// a diff that gives the file back when reversed is exact, so a move's is not.
#[test]
fn file_changes_become_diffs_that_say_whether_they_are_exact() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();
    let sink = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("file-kinds", None, AccessMode::Edit),
            &sink,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let diffs = sink
        .recorded()
        .into_iter()
        .find_map(|e| match e {
            Recorded::Updated(k, ItemKind::ToolCall { diffs, .. }, _) if k == "fc-kinds" => {
                Some(diffs)
            }
            _ => None,
        })
        .unwrap();
    let hunk = "@@ -10,1 +10,1 @@\n-old\n+new\n";
    let seen: Vec<(&str, u32, u32, bool)> = diffs
        .iter()
        .map(|d| (d.patch.as_str(), d.added, d.removed, d.exact))
        .collect();
    assert_eq!(
        seen,
        [
            (
                "--- /dev/null\n+++ b/made.txt\n@@ -0,0 +1,2 @@\n+one\n++two\n\\ No newline at end of file\n",
                2,
                0,
                true
            ),
            (
                "--- a/gone.txt\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-last\n",
                0,
                1,
                true
            ),
            (hunk, 1, 1, true),
            (hunk, 1, 1, false),
        ]
    );
    provider.shutdown();
}

/// Runs a `hold` turn of another thread on `provider`'s server until it is released; its end
/// comes on the returned channel, with its native id.
fn hold_another_turn(
    h: &Harness,
    provider: &Arc<CodexProvider>,
) -> std::sync::mpsc::Receiver<(TurnEnd, String)> {
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let held_tx = Mutex::new(held_tx);
    let mut sink = RecordingSink::new();
    sink.on_event = Some(Box::new(move |rec| {
        if matches!(rec, Recorded::Append(_, AppendField::Text, c) if c == "holding") {
            let _ = held_tx.lock().unwrap().send(());
        }
    }));
    let request = h.request("hold", None, AccessMode::Read);
    let provider = Arc::clone(provider);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let end = provider.run_turn(&request, &sink, &Stop::new());
        let _ = done_tx.send((end, native_of(&sink)));
    });
    held_rx
        .recv_timeout(WAIT)
        .expect("the other turn never ran");
    done_rx
}

/// A removed thread whose clean is refused while another turn runs is not forgotten: its command
/// ends when that turn ends, or with the server once nothing else is on it.
#[test]
fn a_removed_threads_commands_end_once_the_other_turn_does() {
    for still_refused in [false, true] {
        let h = Harness::new();
        let _reap = Reaper(&h);
        let provider = Arc::new(h.provider());
        let sink = RecordingSink::new();
        assert_eq!(
            provider.run_turn(
                &h.request("leave-cmd", None, AccessMode::Read),
                &sink,
                &Stop::new()
            ),
            TurnEnd::Completed
        );
        let bg = h.bg_pids()[0].clone();
        let other = hold_another_turn(&h, &provider);

        h.set_clean_mode("refuse-clean");
        provider.forget_thread(&native_of(&sink));
        assert!(process_alive(&bg));
        let server = h.pids()[0].clone();
        assert!(process_alive(&server), "the other turn still runs on it");

        if !still_refused {
            h.set_clean_mode("");
        }
        h.release_held();
        let (end, other_native) = other.recv_timeout(WAIT).unwrap();
        assert_eq!(end, TurnEnd::Completed);
        if still_refused {
            // The engine reads what the other turn left: none, so the server may close.
            assert!(process_alive(&bg));
            assert_eq!(
                provider.background_commands(&other_native),
                Some(Vec::new())
            );
            wait_for("the server to end", Duration::from_secs(5), || {
                !process_alive(&server)
            });
        }
        wait_for("the command to end", Duration::from_secs(5), || {
            !process_alive(&bg)
        });
        assert_eq!(process_alive(&server), !still_refused);
        provider.shutdown();
    }
}

/// A Codex without the list method lists nothing, and is asked only once; an answer that does not
/// come, or another refusal, still says nothing.
#[test]
fn a_codex_that_does_not_know_the_list_method_lists_none() {
    let h = Harness::new();
    let _reap = Reaper(&h);
    let provider = h.provider();
    let sink = RecordingSink::new();
    provider.run_turn(
        &h.request("leave-cmd", None, AccessMode::Read),
        &sink,
        &Stop::new(),
    );
    let native = native_of(&sink);
    h.set_clean_mode("refuse-list");
    assert_eq!(provider.background_commands(&native), None);
    h.set_clean_mode("no-list");
    assert_eq!(provider.background_commands(&native), Some(Vec::new()));
    let asked = h.lists().len();
    assert_eq!(provider.background_commands(&native), Some(Vec::new()));
    assert_eq!(h.lists().len(), asked);
    provider.shutdown();
}
