//! Tests for `relay_agents::providers::claude`: scripted stand-in `claude` scenarios,
//! an end-to-end `Engine` test with `Accounts`, and an ignored live test gated on
//! `CLAUDE_LIVE_ACCOUNT`.
#![cfg(unix)]

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use relay_agents::engine::{
    AccountInfo, Accounts, DefaultPolicy, Engine, OpenAccount, Subscription,
};
use relay_agents::env::Env;
use relay_agents::model::{
    AccessMode, AccessOffer, Agent, AppendField, ApprovalChoice, Caller, Enforcer, Envelope,
    FailureClass, FileDiff, Item, ItemKind, ItemStatus, Model, NoticeLevel, Op, PlanEntry,
    PlanStatus, Thread, ThreadState, ToolKind, TurnOptions, TurnUsage,
};
use relay_agents::provider::{
    AgentsServer, ApprovalAnswer, Provider, ProviderEvent, Reply, Sink, Stop, TurnEnd, TurnFile,
    TurnRequest,
};
use relay_agents::providers::claude::{ClaudeProvider, claude_models};
use relay_agents::providers::{InstalledOptions, claude_env, installed};
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(30);

fn process_alive(pid: &str) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// Python stand-in for `claude -p --output-format stream-json ...`.
/// Logs argv, cwd, and selected environment variables as one JSON line to `CLAUDE_TEST_LOG`.
/// Executes scenarios keyed by the first word of the prompt (the arg after `--`).
const STANDIN_CLAUDE: &str = r#"#!/usr/bin/env python3
import json
import os
import subprocess
import sys
import time

args = sys.argv[1:]
if args == ["--version"]:
    print(os.environ.get("STANDIN_TEST_VERSION", "2.1.353") + " (Claude Code)")
    sys.exit(0)
log_path = os.environ["STANDIN_TEST_LOG"]

prompt = ""
if "--" in args:
    idx = args.index("--")
    if idx + 1 < len(args):
        prompt = args[idx + 1]

# `--input-format stream-json`: the messages come on stdin, one JSON object per line, until EOF.
stdin_messages = None
if "--input-format" in args and args[args.index("--input-format") + 1] == "stream-json":
    stdin_messages = [json.loads(line) for line in sys.stdin.read().splitlines() if line.strip()]
    for msg in stdin_messages:
        for block in (msg.get("message") or {}).get("content") or []:
            if block.get("type") == "text" and not prompt:
                prompt = block.get("text", "")

mcp_config = None
if "--mcp-config" in args:
    i = args.index("--mcp-config")
    if i + 1 < len(args):
        try:
            mcp_config = json.loads(args[i + 1])
        except Exception:
            mcp_config = None

record = {
    "pid": os.getpid(),
    "args": args,
    "cwd": os.getcwd(),
    "prompt": prompt,
    "stdin": stdin_messages,
    "env": {
        "CLAUDE_CONFIG_DIR": os.environ.get("CLAUDE_CONFIG_DIR"),
        "ANTHROPIC_API_KEY": os.environ.get("ANTHROPIC_API_KEY"),
        "CLAUDECODE": os.environ.get("CLAUDECODE"),
        "RELAY_SECRET": os.environ.get("RELAY_SECRET"),
        "TERM": os.environ.get("TERM"),
        "KEEP_ME": os.environ.get("KEEP_ME"),
        "PATH": os.environ.get("PATH"),
    },
}
with open(log_path, "a") as f:
    f.write(json.dumps(record) + "\n")

def emit(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def approval_dir():
    if not mcp_config:
        return None
    servers = mcp_config.get("mcpServers") or {}
    srv = servers.get("relay_approval") or {}
    return (srv.get("env") or {}).get("RELAY_APPROVAL_DIR")

def ask_approver(ask_id, tool, command):
    return ask_tool(ask_id, tool, {"command": command})

def ask_tool(ask_id, tool, tool_input):
    # As `relay __approver` writes it: the tool's raw input as JSON text, cut just past 64 KiB.
    return ask_text(ask_id, tool, json.dumps(tool_input)[:64 * 1024 + 1])

def ask_text(ask_id, tool, input_text):
    d = approval_dir()
    if not d:
        return "no-dir"
    req_path = os.path.join(d, f"{ask_id}.request.json")
    dec_path = os.path.join(d, f"{ask_id}.decision")
    with open(req_path, "w") as f:
        json.dump({"tool": tool, "input": input_text}, f)
    deadline = time.time() + 15.0
    while time.time() < deadline:
        if os.path.exists(dec_path):
            with open(dec_path, "r") as f:
                decision = f.read().strip()
            try:
                os.remove(req_path)
            except OSError:
                pass
            try:
                os.remove(dec_path)
            except OSError:
                pass
            return decision
        if not os.path.isdir(d):
            return "dir-gone"
        time.sleep(0.02)
    return "timeout"

scenario = prompt.split()[0] if prompt.strip() else "ok"

if scenario == "stream-partials":
    sys.stdout.write("not json noise line\n")
    sys.stdout.flush()
    emit({"type": "unknown_future_event", "payload": 123})
    emit({"type": "system", "subtype": "init", "session_id": "sess-stream-1"})
    # Sub-agent messages carry a non-null parent_tool_use_id and must be skipped.
    emit({
        "type": "stream_event",
        "parent_tool_use_id": "toolu_sub_1",
        "event": {"type": "message_start", "message": {"id": "msg_sub", "role": "assistant", "content": []}},
    })
    emit({
        "type": "assistant",
        "parent_tool_use_id": "toolu_sub_1",
        "message": {"id": "msg_sub", "role": "assistant", "content": [{"type": "text", "text": "SUBAGENT SECRET"}]},
    })
    # Top-level message with parent_tool_use_id: null MUST be processed.
    emit({
        "type": "stream_event",
        "parent_tool_use_id": None,
        "event": {"type": "message_start", "message": {"id": "msg_01", "role": "assistant", "content": []}},
    })
    emit({
        "type": "stream_event",
        "parent_tool_use_id": None,
        "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}},
    })
    emit({
        "type": "stream_event",
        "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Step 1. "}},
    })
    emit({
        "type": "stream_event",
        "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Step 2."}},
    })
    emit({
        "type": "stream_event",
        "event": {"type": "content_block_stop", "index": 0},
    })
    emit({
        "type": "stream_event",
        "event": {"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}},
    })
    emit({
        "type": "stream_event",
        "event": {"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Hello "}},
    })
    emit({
        "type": "stream_event",
        "event": {"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "world"}},
    })
    emit({
        "type": "stream_event",
        "event": {"type": "content_block_stop", "index": 1},
    })
    # Whole assistant message arrives after partials with final text ("Hello world!").
    emit({
        "type": "assistant",
        "parent_tool_use_id": None,
        "message": {
            "id": "msg_01",
            "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "Step 1. Step 2."},
                {"type": "text", "text": "Hello world!"},
            ],
            "usage": {"input_tokens": 50, "cache_read_input_tokens": 1000, "output_tokens": 25},
        },
    })
    emit({
        "type": "result",
        "subtype": "success",
        "is_error": False,
        "result": "Hello world!",
        "session_id": "sess-stream-1",
        "usage": {"input_tokens": 50, "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 200, "output_tokens": 25},
        "modelUsage": {"claude-sonnet-4-6": {"contextWindow": 200000}},
    })

elif scenario == "bash-tools":
    emit({"type": "system", "subtype": "init", "session_id": "sess-bash"})
    emit({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_b1", "role": "assistant", "content": []}}})
    emit({"type": "stream_event", "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "toolu_bash_ok", "name": "Bash", "input": {}}}})
    emit({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":"}}})
    emit({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "\"ls -la\"}"}}})
    emit({"type": "stream_event", "event": {"type": "content_block_stop", "index": 0}})
    emit({
        "type": "assistant",
        "message": {
            "id": "msg_b1",
            "role": "assistant",
            "content": [{"type": "tool_use", "id": "toolu_bash_ok", "name": "Bash", "input": {"command": "ls -la"}}],
        },
    })
    emit({
        "type": "user",
        "message": {
            "role": "user",
            "content": [{"type": "tool_result", "tool_use_id": "toolu_bash_ok", "content": "README.md\nsrc/", "is_error": False}],
        },
    })
    # Second Bash tool call whose result is an error with array content blocks.
    emit({
        "type": "assistant",
        "message": {
            "id": "msg_b2",
            "role": "assistant",
            "content": [{"type": "tool_use", "id": "toolu_bash_err", "name": "Bash", "input": {"command": "false"}}],
        },
    })
    emit({
        "type": "user",
        "message": {
            "role": "user",
            "content": [{
                "type": "tool_result",
                "tool_use_id": "toolu_bash_err",
                "content": [{"type": "text", "text": "exit status 1"}],
                "is_error": True,
            }],
        },
    })
    emit({"type": "result", "subtype": "success", "is_error": False, "result": "Done", "session_id": "sess-bash"})

elif scenario == "all-tools":
    emit({"type": "system", "subtype": "init", "session_id": "sess-tools"})
    emit({
        "type": "assistant",
        "message": {
            "id": "msg_t1",
            "role": "assistant",
            "content": [
                {"type": "tool_use", "id": "t_edit", "name": "Edit", "input": {"file_path": "src/lib.rs", "old_string": "a\nb\nc\n", "new_string": "a\nB1\nB2\nc\n"}},
                {"type": "tool_use", "id": "t_multi", "name": "MultiEdit", "input": {"file_path": "src/app.rs", "edits": [{"old_string": "one\n", "new_string": "ONE\n"}, {"old_string": "two\n", "new_string": "TWO\n"}]}},
                {"type": "tool_use", "id": "t_write", "name": "Write", "input": {"file_path": "new.txt", "content": "line 1\nline 2\n"}},
                {"type": "tool_use", "id": "t_nb", "name": "NotebookEdit", "input": {"notebook_path": "analysis.ipynb", "old_source": "x = 1\n", "new_source": "x = 2\n"}},
                {"type": "tool_use", "id": "t_read", "name": "Read", "input": {"file_path": "Cargo.toml"}},
                {"type": "tool_use", "id": "t_grep", "name": "Grep", "input": {"pattern": "fn main"}},
                {"type": "tool_use", "id": "t_glob", "name": "Glob", "input": {"pattern": "**/*.rs"}},
                {"type": "tool_use", "id": "t_fetch", "name": "WebFetch", "input": {"url": "https://example.com"}},
                {"type": "tool_use", "id": "t_search", "name": "WebSearch", "input": {"query": "rust std"}},
                {"type": "tool_use", "id": "t_task", "name": "Task", "input": {"description": "Run audit"}},
                {"type": "tool_use", "id": "t_agent", "name": "Agent", "input": {"description": "Explore repo"}},
                {"type": "tool_use", "id": "t_mcp", "name": "mcp__github__list_issues", "input": {"repo": "relay"}},
                {"type": "tool_use", "id": "t_other", "name": "CustomMagic", "input": {"x": 1}},
            ],
        },
    })
    emit({
        "type": "user",
        "message": {
            "role": "user",
            "content": [
                {"type": "tool_result", "tool_use_id": tid, "content": "ok", "is_error": False}
                for tid in [
                    "t_edit", "t_multi", "t_write", "t_nb", "t_read", "t_grep",
                    "t_glob", "t_fetch", "t_search", "t_task", "t_agent", "t_mcp", "t_other"
                ]
            ],
        },
    })
    emit({"type": "result", "subtype": "success", "is_error": False, "result": "All done", "session_id": "sess-tools"})

elif scenario == "file-writes":
    emit({"type": "system", "subtype": "init", "session_id": "sess-writes"})
    calls = [
        ("w_new", "Write", {"file_path": "made.txt", "content": "one\ntwo"}),
        ("w_old", "Write", {"file_path": "there.txt", "content": "after\n"}),
        ("e_new", "Edit", {"file_path": "made-by-edit.txt", "old_string": "", "new_string": "x\n"}),
        ("e_empty", "Edit", {"file_path": "empty.txt", "old_string": "", "new_string": "x\n"}),
        ("e_mid", "Edit", {"file_path": "there.txt", "old_string": "mid\n", "new_string": "MID\n"}),
        ("m_new", "MultiEdit", {"file_path": "made-by-multi.txt", "edits": [{"old_string": "", "new_string": "x\n"}]}),
        ("m_two", "MultiEdit", {"file_path": "made-by-two.txt", "edits": [{"old_string": "", "new_string": "x\n"}, {"old_string": "x", "new_string": "y"}]}),
    ]
    message = {"type": "assistant", "message": {"id": "msg_w1", "role": "assistant", "content": [
        {"type": "tool_use", "id": tid, "name": name, "input": tool_input} for tid, name, tool_input in calls
    ]}}
    emit(message)
    # The calls ran, and the same message comes again: the files are there by now.
    time.sleep(0.5)
    for made in ("made.txt", "made-by-edit.txt", "made-by-multi.txt", "made-by-two.txt"):
        open(made, "w").close()
    emit(message)
    emit({"type": "user", "message": {"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": tid, "content": "ok", "is_error": False} for tid, _, _ in calls
    ]}})
    emit({"type": "result", "subtype": "success", "is_error": False, "result": "Done", "session_id": "sess-writes"})

elif scenario == "todo-plan":
    emit({"type": "system", "subtype": "init", "session_id": "sess-plan"})
    emit({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_p1", "role": "assistant", "content": []}}})
    emit({"type": "stream_event", "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "toolu_todo_1", "name": "TodoWrite", "input": {}}}})
    todo_1 = json.dumps({"todos": [{"id": "1", "content": "Read code", "status": "in_progress"}, {"id": "2", "content": "Write fix", "status": "pending"}]})
    emit({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": todo_1[:20]}}})
    emit({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": todo_1[20:]}}})
    emit({"type": "stream_event", "event": {"type": "content_block_stop", "index": 0}})
    emit({
        "type": "assistant",
        "message": {"id": "msg_p1", "role": "assistant", "content": [{"type": "tool_use", "id": "toolu_todo_1", "name": "TodoWrite", "input": json.loads(todo_1)}]},
    })
    emit({
        "type": "user",
        "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_todo_1", "content": "Todos updated", "is_error": False}]},
    })
    # Second TodoWrite updates the same plan item.
    emit({
        "type": "assistant",
        "message": {
            "id": "msg_p2",
            "role": "assistant",
            "content": [{"type": "tool_use", "id": "toolu_todo_2", "name": "TodoWrite", "input": {"todos": [{"id": "1", "content": "Read code", "status": "completed"}, {"id": "2", "content": "Write fix", "status": "in_progress"}]}}],
        },
    })
    emit({
        "type": "user",
        "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_todo_2", "content": "Todos updated", "is_error": False}]},
    })
    emit({"type": "result", "subtype": "success", "is_error": False, "result": "Planned", "session_id": "sess-plan"})

elif scenario == "approvals":
    emit({"type": "system", "subtype": "init", "session_id": "sess-apr"})
    d1 = ask_approver("ask1", "Bash", "echo ok\u202E\u0007\tnow")
    d2 = ask_approver("ask2", "Bash", "rm -rf /tmp/nope")
    d3 = ask_approver("ask3", "Bash", "unanswered command")
    d4 = ask_approver("ask4", "Bash", "x" * 70000)
    d5 = ask_approver("ask5", "Bash", "   \n ")
    emit({
        "type": "assistant",
        "message": {"id": "msg_a1", "role": "assistant", "content": [{"type": "text", "text": f"decisions:{d1},{d2},{d3},{d4},{d5}"}]},
    })
    emit({"type": "result", "subtype": "success", "is_error": False, "result": f"decisions:{d1},{d2},{d3},{d4},{d5}", "session_id": "sess-apr"})

elif scenario == "file-approvals":
    emit({"type": "system", "subtype": "init", "session_id": "sess-files"})
    results = [
        ask_tool("fa1", "Edit", {"file_path": "src/a.rs", "old_string": "a\n", "new_string": "b", "replace_all": True}),
        ask_tool("fa2", "MultiEdit", {"file_path": "win.txt", "edits": [{"old_string": "x\r\n", "new_string": "y\r\n"}, {"old_string": "p", "new_string": "q", "replace_all": True}]}),
        ask_tool("fa3", "Write", {"file_path": "new.md", "content": "hello\tworld\n"}),
        ask_tool("fa4", "mcp__deploy__run", {"command": "status", "server": "prod"}),
        ask_tool("fa5", "Edit", {"file_path": "src/a.rs", "old_string": "only old"}),
        ask_tool("fa6", "Write", {"file_path": "big.txt", "content": "z" * 70000}),
        ask_text("fa7", "Edit", "{not json"),
        ask_tool("fa8", "Write", {"file_path": "existing.md", "content": "new\n"}),
    ]
    text = "files:" + ",".join(results)
    emit({"type": "assistant", "message": {"id": "msg_f1", "role": "assistant", "content": [{"type": "text", "text": text}]}})
    emit({"type": "result", "subtype": "success", "is_error": False, "result": text, "session_id": "sess-files"})

elif scenario == "withdraw-approval":
    emit({"type": "system", "subtype": "init", "session_id": "sess-wdr"})
    d = approval_dir()
    req_path = os.path.join(d, "askgone.request.json")
    with open(req_path, "w") as f:
        json.dump({"tool": "Bash", "input": json.dumps({"command": "echo vanished"})}, f)
    # Wait until the test sink confirms it received the approval event.
    marker = os.environ["STANDIN_TEST_DECISION_OUT"]
    deadline = time.time() + 10.0
    while time.time() < deadline and not os.path.exists(marker):
        time.sleep(0.02)
    os.remove(req_path)
    # Wait long enough for several 100 ms approval-dir scans to prove ApprovalWithdrawn fires once.
    time.sleep(0.35)
    emit({"type": "result", "subtype": "success", "is_error": False, "result": "done", "session_id": "sess-wdr"})

elif scenario == "readonly-approval":
    emit({"type": "system", "subtype": "init", "session_id": "sess-ro"})
    d = approval_dir()
    req_path = os.path.join(d, "askro.request.json")
    dec_path = os.path.join(d, "askro.decision")
    with open(req_path, "w") as f:
        json.dump({"tool": "Bash", "input": json.dumps({"command": "echo readonly"})}, f)
    # The test has seen the question: make the folder read-only before the answer comes.
    marker = os.environ["STANDIN_TEST_DECISION_OUT"]
    deadline = time.time() + 10.0
    while time.time() < deadline and not os.path.exists(marker):
        time.sleep(0.02)
    os.chmod(d, 0o500)
    with open(os.environ["STANDIN_TEST_CHILD_PID"], "w") as f:
        f.write("read-only\n")
    time.sleep(0.6)
    os.chmod(d, 0o700)
    decision = "timeout"
    deadline = time.time() + 10.0
    while time.time() < deadline:
        if os.path.exists(dec_path):
            with open(dec_path, "r") as f:
                decision = f.read().strip()
            break
        time.sleep(0.02)
    emit({
        "type": "assistant",
        "message": {"id": "msg_ro", "role": "assistant", "content": [{"type": "text", "text": f"decision:{decision}"}]},
    })
    emit({"type": "result", "subtype": "success", "is_error": False, "result": f"decision:{decision}", "session_id": "sess-ro"})

elif scenario == "die-signed-out":
    sys.stderr.write("Error: Not logged in. Please run /login to continue.\n")
    sys.stderr.flush()
    sys.exit(1)

elif scenario == "die-signed-out-stdout":
    sys.stdout.write("Failed to authenticate: please run claude auth login\n")
    sys.stdout.flush()
    sys.exit(1)

elif scenario == "die-usage-limit":
    emit({
        "type": "rate_limit_event",
        "rate_limit_info": {"status": "rejected", "resetsAt": 1765202400},
    })
    sys.stderr.write("You've hit your usage limit · resets 2pm\n")
    sys.stderr.flush()
    sys.exit(1)

elif scenario == "signed-out":
    emit({"type": "system", "subtype": "init", "session_id": "sess-auth"})
    emit({
        "type": "result",
        "subtype": "error_during_execution",
        "is_error": True,
        "result": "Failed to authenticate: this login reached its time limit. Please run claude auth login.",
        "session_id": "sess-auth",
    })

elif scenario == "signed-out-slash":
    emit({
        "type": "result",
        "is_error": True,
        "result": "Not logged in · Please run /login",
        "session_id": "sess-auth2",
    })

elif scenario == "usage-limit":
    emit({"type": "system", "subtype": "init", "session_id": "sess-lim"})
    emit({
        "type": "rate_limit_event",
        "rate_limit_info": {"status": "rejected", "resetsAt": 1765202400},
    })
    emit({
        "type": "result",
        "is_error": True,
        "result": "You've hit your usage limit · resets 2pm",
        "session_id": "sess-lim",
    })

elif scenario == "usage-limit-iso":
    emit({
        "type": "result",
        "is_error": True,
        "result": "Rate limit reached",
        "resets_at": "2026-12-08T14:00:00Z",
        "session_id": "sess-lim2",
    })

elif scenario == "refuse-mode":
    emit({
        "type": "result",
        "is_error": True,
        "result": "Permission mode auto is disabled for this account",
        "session_id": "sess-refuse",
    })

elif scenario == "die":
    sys.stderr.write("fatal: unexpected crash detail on stderr\n")
    sys.stderr.flush()
    sys.exit(2)

elif scenario == "hang":
    pid_file = os.environ["STANDIN_TEST_CHILD_PID"]
    sub = subprocess.Popen(["/bin/sleep", "30"])
    with open(pid_file, "w") as f:
        f.write(f"{os.getpid()}\n{sub.pid}\n")
    emit({"type": "system", "subtype": "init", "session_id": "sess-hang"})
    emit({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_h", "role": "assistant", "content": []}}})
    emit({"type": "stream_event", "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}})
    emit({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "waiting..."}}})
    time.sleep(30)

elif scenario == "background":
    # A program the agent started in the background keeps stdout and stderr open after
    # `claude` itself has printed its result and exited.
    pid_file = os.environ["STANDIN_TEST_CHILD_PID"]
    sub = subprocess.Popen(["/bin/sleep", "30"])
    with open(pid_file, "w") as f:
        f.write(f"{os.getpid()}\n{sub.pid}\n")
    emit({"type": "system", "subtype": "init", "session_id": "sess-bg"})
    emit({
        "type": "assistant",
        "message": {"id": "msg_bg", "role": "assistant", "content": [{"type": "text", "text": "started it"}]},
    })
    emit({"type": "result", "subtype": "success", "is_error": False, "result": "started it", "session_id": "sess-bg"})
    os._exit(0)

elif scenario == "hang-approval":
    pid_file = os.environ["STANDIN_TEST_CHILD_PID"]
    with open(pid_file, "w") as f:
        f.write(f"{os.getpid()}\n")
    emit({"type": "system", "subtype": "init", "session_id": "sess-hang-apr"})
    d = ask_approver("askhang", "Bash", "sleep 30")
    with open(os.environ["STANDIN_TEST_DECISION_OUT"], "w") as f:
        f.write(d)
    time.sleep(30)

elif scenario == "e2e":
    emit({"type": "system", "subtype": "init", "session_id": "sess-e2e-1"})
    emit({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_e1", "role": "assistant", "content": []}}})
    emit({"type": "stream_event", "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}})
    emit({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Checking files."}}})
    emit({"type": "stream_event", "event": {"type": "content_block_stop", "index": 0}})
    emit({"type": "stream_event", "event": {"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "tu_todo", "name": "TodoWrite", "input": {}}}})
    emit({"type": "stream_event", "event": {"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": json.dumps({"todos": [{"id": "1", "content": "Inspect", "status": "completed"}]})}}})
    emit({"type": "stream_event", "event": {"type": "content_block_stop", "index": 1}})
    emit({"type": "stream_event", "event": {"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "tu_bash", "name": "Bash", "input": {}}}})
    emit({"type": "stream_event", "event": {"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": json.dumps({"command": "echo hi"})}}})
    emit({"type": "stream_event", "event": {"type": "content_block_stop", "index": 2}})
    d_ok = ask_approver("e2eok", "Bash", "echo hi")
    d_big = ask_approver("e2ebig", "Bash", "x" * 70000)
    emit({
        "type": "user",
        "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "tu_todo", "content": "ok", "is_error": False},
            {"type": "tool_result", "tool_use_id": "tu_bash", "content": f"hi ({d_ok},{d_big})", "is_error": False},
        ]},
    })
    emit({
        "type": "assistant",
        "message": {
            "id": "msg_e2",
            "role": "assistant",
            "content": [
                {"type": "tool_use", "id": "tu_edit", "name": "Edit", "input": {"file_path": "src/main.rs", "old_string": "old\n", "new_string": "new\n"}},
            ],
        },
    })
    emit({
        "type": "user",
        "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "tu_edit", "content": "edited", "is_error": False}]},
    })
    emit({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_e3", "role": "assistant", "content": []}}})
    emit({"type": "stream_event", "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}})
    emit({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "All "}}})
    emit({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "done."}}})
    emit({"type": "stream_event", "event": {"type": "content_block_stop", "index": 0}})
    emit({
        "type": "assistant",
        "message": {"id": "msg_e3", "role": "assistant", "content": [{"type": "text", "text": "All done."}]},
    })
    emit({
        "type": "result",
        "subtype": "success",
        "is_error": False,
        "result": "All done.",
        "session_id": "sess-e2e-1",
        "usage": {"input_tokens": 120, "output_tokens": 30},
    })

else:
    sid = "sess-first"
    if "--resume" in args:
        i = args.index("--resume")
        if i + 1 < len(args):
            sid = args[i + 1]
    emit({"type": "system", "subtype": "init", "session_id": sid, "model": "claude-opus-5-5"})
    emit({
        "type": "assistant",
        "message": {"id": "msg_ok", "role": "assistant", "content": [{"type": "text", "text": f"echo:{prompt}"}]},
    })
    emit({"type": "result", "subtype": "success", "is_error": False, "result": f"echo:{prompt}", "session_id": sid})
"#;

struct DropFlag(Arc<AtomicBool>);
impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct TestAccounts {
    list: Mutex<Vec<AccountInfo>>,
    profiles_root: PathBuf,
    guards: Mutex<Vec<Arc<AtomicBool>>>,
}

impl TestAccounts {
    fn new(profiles_root: PathBuf, entries: Vec<(&str, &str)>) -> Self {
        for (id, _) in &entries {
            std::fs::create_dir_all(profiles_root.join(id)).unwrap();
        }
        Self {
            list: Mutex::new(
                entries
                    .into_iter()
                    .map(|(id, name)| AccountInfo {
                        id: id.to_owned(),
                        name: name.to_owned(),
                        signed_in: None,
                    })
                    .collect(),
            ),
            profiles_root,
            guards: Mutex::new(Vec::new()),
        }
    }

    fn profile(&self, id: &str) -> PathBuf {
        self.profiles_root.join(id)
    }

    fn guards(&self) -> Vec<Arc<AtomicBool>> {
        self.guards.lock().unwrap().clone()
    }
}

impl Accounts for TestAccounts {
    fn list(&self, agent: Agent) -> Vec<AccountInfo> {
        if agent == Agent::Claude {
            self.list.lock().unwrap().clone()
        } else {
            Vec::new()
        }
    }

    fn open(&self, agent: Agent, account_id: &str) -> Result<OpenAccount, String> {
        if agent != Agent::Claude {
            return Err("Not Claude.".to_owned());
        }
        let info = self
            .list
            .lock()
            .unwrap()
            .iter()
            .find(|a| a.id == account_id)
            .cloned()
            .ok_or_else(|| "Account not found.".to_owned())?;
        let dropped = Arc::new(AtomicBool::new(false));
        self.guards.lock().unwrap().push(Arc::clone(&dropped));
        Ok(OpenAccount {
            name: info.name,
            profile: self.profiles_root.join(&info.id),
            guard: Box::new(DropFlag(dropped)),
        })
    }
}

#[derive(Debug)]
enum Recorded {
    NativeId(String),
    Started {
        key: String,
        kind: ItemKind,
    },
    Updated {
        key: String,
        kind: ItemKind,
        status: ItemStatus,
    },
    Append {
        key: String,
        field: AppendField,
        chunk: String,
    },
    Approval {
        key: String,
        tool: String,
        detail: String,
        diffs: Vec<FileDiff>,
        options: Vec<ApprovalChoice>,
    },
    ApprovalWithdrawn(String),
    ApprovalNotDelivered(String),
    Usage(TurnUsage),
    DefaultModel(String),
}

type ApprovalHandler = Box<dyn Fn(&str, &str, Reply<ApprovalAnswer>) + Send + Sync>;

struct CollectingSink {
    events: Mutex<Vec<Recorded>>,
    on_approval: Option<ApprovalHandler>,
}

impl CollectingSink {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            on_approval: None,
        }
    }

    fn with_approvals(
        handler: impl Fn(&str, &str, Reply<ApprovalAnswer>) + Send + Sync + 'static,
    ) -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            on_approval: Some(Box::new(handler)),
        }
    }

    fn take(&self) -> Vec<Recorded> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }
}

impl Sink for CollectingSink {
    fn event(&self, event: ProviderEvent) {
        match event {
            ProviderEvent::NativeId(id) => self.events.lock().unwrap().push(Recorded::NativeId(id)),
            ProviderEvent::Title(_) => {}
            ProviderEvent::Started { key, kind } => self
                .events
                .lock()
                .unwrap()
                .push(Recorded::Started { key, kind }),
            ProviderEvent::Updated { key, kind, status } => self
                .events
                .lock()
                .unwrap()
                .push(Recorded::Updated { key, kind, status }),
            ProviderEvent::Append { key, field, chunk } => self
                .events
                .lock()
                .unwrap()
                .push(Recorded::Append { key, field, chunk }),
            ProviderEvent::Approval {
                key,
                tool,
                detail,
                diffs,
                options,
                reply,
            } => {
                let choices: Vec<ApprovalChoice> = options.iter().map(|o| o.choice).collect();
                self.events.lock().unwrap().push(Recorded::Approval {
                    key,
                    tool: tool.clone(),
                    detail: detail.clone(),
                    diffs,
                    options: choices,
                });
                if let Some(handler) = &self.on_approval {
                    handler(&tool, &detail, reply);
                }
            }
            ProviderEvent::ApprovalWithdrawn { key } => self
                .events
                .lock()
                .unwrap()
                .push(Recorded::ApprovalWithdrawn(key)),
            ProviderEvent::ApprovalNotDelivered { key } => self
                .events
                .lock()
                .unwrap()
                .push(Recorded::ApprovalNotDelivered(key)),
            ProviderEvent::Question { .. }
            | ProviderEvent::QuestionWithdrawn { .. }
            | ProviderEvent::NativeRecord(_) => {}
            ProviderEvent::Usage(u) => self.events.lock().unwrap().push(Recorded::Usage(u)),
            ProviderEvent::DefaultModel(model) => self
                .events
                .lock()
                .unwrap()
                .push(Recorded::DefaultModel(model)),
        }
    }
}

struct Harness {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    bin_dir: PathBuf,
    project: PathBuf,
    exe: PathBuf,
    approver: PathBuf,
    log_path: PathBuf,
    child_pid_file: PathBuf,
    decision_out_file: PathBuf,
    accounts: Arc<TestAccounts>,
}

impl Harness {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let bin_dir = root.join("bin");
        let project = root.join("project");
        let profiles = root.join("profiles");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&profiles).unwrap();

        let exe = bin_dir.join("claude");
        std::fs::write(&exe, STANDIN_CLAUDE).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();

        let approver = bin_dir.join("relay");
        std::fs::write(&approver, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&approver, std::fs::Permissions::from_mode(0o755)).unwrap();

        let accounts = Arc::new(TestAccounts::new(
            profiles,
            vec![("acct-work", "Work"), ("acct-empty", "Fresh")],
        ));

        Self {
            _tmp: tmp,
            log_path: root.join("claude.log"),
            child_pid_file: root.join("child.pids"),
            decision_out_file: root.join("decision.out"),
            root,
            bin_dir,
            project,
            exe,
            approver,
            accounts,
        }
    }

    fn env(&self) -> Env {
        let mut env = Env::new();
        env.insert("HOME".to_owned(), self.root.to_string_lossy().into_owned());
        env.insert(
            "PATH".to_owned(),
            format!("{}:/usr/bin:/bin", self.bin_dir.display()),
        );
        env.insert("ANTHROPIC_API_KEY".to_owned(), "leaked-key".to_owned());
        env.insert("CLAUDECODE".to_owned(), "1".to_owned());
        env.insert("RELAY_SECRET".to_owned(), "drop-me".to_owned());
        env.insert("TERM".to_owned(), "xterm-custom".to_owned());
        env.insert("KEEP_ME".to_owned(), "present".to_owned());
        env.insert(
            "STANDIN_TEST_LOG".to_owned(),
            self.log_path.to_string_lossy().into_owned(),
        );
        env.insert(
            "STANDIN_TEST_CHILD_PID".to_owned(),
            self.child_pid_file.to_string_lossy().into_owned(),
        );
        env.insert(
            "STANDIN_TEST_DECISION_OUT".to_owned(),
            self.decision_out_file.to_string_lossy().into_owned(),
        );
        env
    }

    fn provider(&self) -> ClaudeProvider {
        ClaudeProvider::new(
            self.exe.clone(),
            self.env(),
            Some(self.approver.clone()),
            Arc::clone(&self.accounts) as Arc<dyn Accounts>,
        )
    }

    fn turn_request(&self, text: &str, access: AccessMode, native_id: Option<&str>) -> TurnRequest {
        let opened = self.accounts.open(Agent::Claude, "acct-work").unwrap();
        TurnRequest {
            thread: Thread {
                id: "thread-1".to_owned(),
                project_id: "proj-1".to_owned(),
                agent: Agent::Claude,
                account_id: Some("acct-work".to_owned()),
                account_name: Some("Work".to_owned()),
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
                created_at: 0,
                updated_at: 0,
                not_for_phones: false,
                background_commands: 0,
                continue_at: None,
                worktree: None,
                restore: None,
                parent_id: None,
            },
            folder: self.project.clone(),
            message_id: "msg-1".to_owned(),
            options: TurnOptions {
                model: None,
                effort: None,
                access,
            },
            text: text.to_owned(),
            files: Vec::new(),
            account: Some(Arc::new(opened)),
            native_record: None,
            agents: None,
            runs: self.root.join("runs"),
        }
    }

    fn logs(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log_path)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn clear_logs(&self) {
        let _ = std::fs::remove_file(&self.log_path);
    }
}

#[test]
fn capabilities_models_and_installed_discovery_match_spec() {
    let h = Harness::new();
    let cfg = json!({
        "additionalModelOptionsCache": [
            { "value": "claude-fable-5-2[1m]", "label": "Fable", "description": "Fable 5.2 · Most capable" },
            { "value": "--bad", "label": "Bad" },
        ],
        "additionalModelCostsCache": {
            "claude-opus-4-8": {}, "claude-opus-5-5": {}, "claude-opus-5": {},
            "claude-haiku-4-5-20251001": {}, "claude-haiku-5-5": {}, "claude-sonnet-5-5": {},
        },
    });
    std::fs::write(
        h.accounts.profile("acct-work").join(".claude.json"),
        cfg.to_string(),
    )
    .unwrap();

    let provider = h.provider();
    let caps = provider.capabilities();
    assert_eq!(caps.agent, Agent::Claude);
    assert_eq!(
        caps.access,
        vec![
            AccessOffer {
                mode: AccessMode::Read,
                by: Enforcer::PlanMode
            },
            AccessOffer {
                mode: AccessMode::Ask,
                by: Enforcer::Prompts
            },
            AccessOffer {
                mode: AccessMode::Edit,
                by: Enforcer::Prompts
            },
            AccessOffer {
                mode: AccessMode::Auto,
                by: Enforcer::Classifier
            },
            AccessOffer {
                mode: AccessMode::Full,
                by: Enforcer::None
            },
            AccessOffer {
                mode: AccessMode::Refuse,
                by: Enforcer::Prompts
            },
        ]
    );
    assert!(caps.images);
    assert_eq!(caps.image_max_bytes, 5 * 1024 * 1024);
    assert!(!caps.questions);
    assert!(caps.interrupt);
    assert!(!caps.steer);
    assert!(caps.resume);
    assert!(caps.import);
    assert!(caps.accounts);

    // No account chosen yet -> the short names every account takes, their versions not known.
    let open: Vec<_> = provider.models(None);
    let pairs: Vec<(&str, &str, usize)> = open
        .iter()
        .map(|m| (m.id.as_str(), m.name.as_str(), m.efforts.len()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("opus", "Opus", 5),
            ("sonnet", "Sonnet", 5),
            ("haiku", "Haiku", 5),
            ("fable", "Fable", 5),
        ]
    );
    // Unknown account -> empty list.
    assert!(provider.models(Some("missing")).is_empty());

    // Configured account -> reads .claude.json and drops guard immediately.
    let models = provider.models(Some("acct-work"));
    let pairs: Vec<(&str, &str)> = models
        .iter()
        .map(|m| (m.id.as_str(), m.name.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("opus", "Opus 5.5"),
            ("sonnet", "Sonnet 5.5"),
            ("haiku", "Haiku 5.5"),
            ("claude-fable-5-2[1m]", "Fable"),
        ]
    );
    assert_eq!(models[3].note.as_deref(), Some("Fable 5.2 · Most capable"));
    assert_eq!(
        models[0].efforts,
        vec!["low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(models[2].efforts, models[0].efforts);
    assert!(
        h.accounts.guards().iter().all(|g| g.load(Ordering::SeqCst)),
        "account guard must be dropped immediately after reading models"
    );

    // Knowing no later Haiku than 4.5, which takes no effort, the short name offers none.
    let old = json!({ "additionalModelCostsCache": { "claude-haiku-4-5-20251001": {} } });
    let models = claude_models(&[old]);
    let haiku = models.iter().find(|m| m.id == "haiku").unwrap();
    assert_eq!((haiku.name.as_str(), haiku.efforts.len()), ("Haiku 4.5", 0));
    let opus = models.iter().find(|m| m.id == "opus").unwrap();
    assert_eq!((opus.name.as_str(), opus.efforts.len()), ("Opus", 5));

    // Account with no .claude.json -> short names still offered.
    let bare = provider.models(Some("acct-empty"));
    assert_eq!(bare.len(), 4);
    assert_eq!(bare[3].name, "Fable");

    // Direct claude_models helper deduplicates across configs.
    let dedup = claude_models(&[cfg.clone(), cfg]);
    assert_eq!(dedup.len(), 4);

    // `providers::installed` discovers `claude` (chosen path first) without starting it.
    let custom_dir = h.root.join("chosen-bin");
    std::fs::create_dir_all(&custom_dir).unwrap();
    let custom_claude = custom_dir.join("claude");
    std::fs::write(&custom_claude, STANDIN_CLAUDE).unwrap();
    std::fs::set_permissions(&custom_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

    let found = installed(
        &h.env(),
        InstalledOptions {
            accounts: Arc::clone(&h.accounts) as Arc<dyn Accounts>,
            approver: Some(h.approver.clone()),
            claude_executable: Some(custom_claude.to_string_lossy().into_owned()),
            ..InstalledOptions::default()
        },
    );
    assert!(found.contains_key(&Agent::Claude));
    assert!(
        h.logs().is_empty(),
        "installed() must not start claude during discovery"
    );

    // `claude_env` sets CLAUDE_CONFIG_DIR, strips inherited keys, keeps TERM, and applies PATH rule.
    let built_env = claude_env(&h.accounts.profile("acct-work"), &h.env(), &custom_claude);
    assert_eq!(
        built_env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some(h.accounts.profile("acct-work").to_string_lossy().as_ref())
    );
    assert!(!built_env.contains_key("ANTHROPIC_API_KEY"));
    assert!(!built_env.contains_key("CLAUDECODE"));
    assert!(!built_env.contains_key("RELAY_SECRET"));
    assert_eq!(
        built_env.get("TERM").map(String::as_str),
        Some("xterm-custom")
    );
    let path_parts: Vec<PathBuf> = std::env::split_paths(built_env.get("PATH").unwrap()).collect();
    assert_eq!(path_parts[0], custom_dir);
}

/// A list as Claude Code saves it: the current versions, then the earlier ones.
fn catalog(fetched_at: i64, main: &[(&str, &str)], older: &[(&str, &str)]) -> String {
    let row = |section: &str, (id, name): &(&str, &str)| {
        json!({
            "id": id, "name": name, "section": section,
            "runtime": { "effort_levels": ["low", "high"], "default_effort": "high" },
        })
    };
    let models: Vec<Value> = main
        .iter()
        .map(|model| row("main", model))
        .chain(older.iter().map(|model| row("overflow", model)))
        .collect();
    json!({
        "version": 2, "fetchedAt": fetched_at,
        "catalog": { "config": { "models": models } },
    })
    .to_string()
}

#[test]
fn an_account_is_offered_every_version_claude_lists_for_it() {
    let h = Harness::new();
    let save = |config: &Path, name: &str, list: String| {
        let folder = config.join("cache/model-catalog");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(name), list).unwrap();
    };
    let work = h.accounts.profile("acct-work");
    let app = h.root.join(".claude");
    let old = [("claude-opus-5-5", "Opus 5.5")];
    save(&work, "org-1-aaaa-cc.json", catalog(10, &old, &[]));
    save(
        &app,
        "org-1-aaaa-ccd.json",
        catalog(
            30,
            &[
                ("claude-opus-5-6", "Opus 5.6"),
                ("claude-haiku-5-5", "Haiku 5.5"),
            ],
            &[("claude-opus-5-5", "Opus 5.5"), ("claude-opus-5", "Opus 5")],
        ),
    );
    let config = |organization: &str, disabled: bool| {
        json!({
            "oauthAccount": { "organizationUuid": organization },
            "additionalModelOptionsCache": disabled.then(|| json!([{
                "value": "cc-update-required-1", "label": "Opus 5.6 (disabled)",
                "description": "Update to 2.1.354+ to use Opus 5.6", "disabled": true,
            }])),
        })
        .to_string()
    };
    std::fs::write(work.join(".claude.json"), config("org-1", true)).unwrap();
    std::fs::write(work.join("settings.json"), r#"{ "model": "opus" }"#).unwrap();

    let provider_at = |version: &str| {
        let mut env = h.env();
        env.insert("STANDIN_TEST_VERSION".to_owned(), version.to_owned());
        ClaudeProvider::new(
            h.exe.clone(),
            env,
            Some(h.approver.clone()),
            Arc::clone(&h.accounts) as Arc<dyn Accounts>,
        )
    };
    let shown = |models: Vec<Model>| -> Vec<String> {
        models
            .iter()
            .map(|m| {
                format!(
                    "{}{}{}{}",
                    m.id,
                    if m.older { " older" } else { "" },
                    if m.is_default { " default" } else { "" },
                    m.needs_version
                        .as_ref()
                        .map(|needs| format!(" needs {needs}"))
                        .unwrap_or_default(),
                )
            })
            .collect()
    };

    // The app's list for the same organization is newer than the profile's own. This Claude Code
    // is too old for its first model, so "opus" means the newest one that it runs.
    let before = provider_at("2.1.353");
    let too_old = [
        "claude-opus-5-6 needs 2.1.354",
        "claude-haiku-5-5",
        "claude-opus-5-5 older default",
        "claude-opus-5 older",
    ];
    assert_eq!(shown(before.models(Some("acct-work"))), too_old);
    // Updated, it runs them all.
    let after = provider_at("2.1.354").models(Some("acct-work"));
    assert_eq!(after[0].efforts, ["low", "high"]);
    assert_eq!(after[0].default_effort.as_deref(), Some("high"));
    assert_eq!(
        shown(after),
        [
            "claude-opus-5-6 default",
            "claude-haiku-5-5",
            "claude-opus-5-5 older",
            "claude-opus-5 older",
        ]
    );

    // No account yet, or one that has no list: the newest there is. What another account was told
    // about this Claude Code holds here too, and no default is known.
    let undecided = [
        "claude-opus-5-6 needs 2.1.354",
        "claude-haiku-5-5",
        "claude-opus-5-5 older",
        "claude-opus-5 older",
    ];
    assert_eq!(shown(before.models(None)), undecided);
    assert_eq!(shown(before.models(Some("acct-empty"))), undecided);

    // An organization with a list of its own is not given another one's, however new.
    let fresh = h.accounts.profile("acct-empty");
    std::fs::write(fresh.join(".claude.json"), config("org-2", false)).unwrap();
    save(&fresh, "org-2-bbbb-cc.json", catalog(5, &old, &[]));
    assert_eq!(
        shown(before.models(Some("acct-empty"))),
        ["claude-opus-5-5"]
    );
    assert!(
        h.logs().is_empty(),
        "listing models starts no turn of Claude Code"
    );
}

#[test]
fn the_default_is_the_model_the_profile_names_or_the_one_claude_code_last_chose() {
    let h = Harness::new();
    let profile = h.accounts.profile("acct-work");
    let cfg = json!({
        "additionalModelOptionsCache": [
            { "value": "claude-fable-5-2[1m]", "label": "Fable", "description": "Fable 5.2" },
        ],
        "additionalModelCostsCache": {
            "claude-opus-4-8": {}, "claude-opus-5-5": {}, "claude-haiku-5-5": {},
            "claude-sonnet-5-5": {},
        },
    });
    std::fs::write(profile.join(".claude.json"), cfg.to_string()).unwrap();
    let provider = h.provider();
    let marked = |models: &[Model]| -> Vec<(String, String, usize)> {
        models
            .iter()
            .filter(|m| m.is_default)
            .map(|m| (m.id.clone(), m.name.clone(), m.efforts.len()))
            .collect()
    };
    let one = |id: &str, name: &str, efforts: usize| vec![(id.into(), name.into(), efforts)];

    // What the profile's `settings.json` says, and how many models the list then has.
    for (settings, expected, listed) in [
        (json!({ "model": "opus" }), one("opus", "Opus 5.5", 5), 4),
        (
            json!({ "model": "claude-sonnet-5-5" }),
            one("sonnet", "Sonnet 5.5", 5),
            4,
        ),
        (
            json!({ "model": "opus[1m]" }),
            one("opus", "Opus 5.5", 5),
            4,
        ),
        (
            json!({ "model": "claude-fable-5-2" }),
            one("claude-fable-5-2[1m]", "Fable", 5),
            4,
        ),
        // The setting for a variable goes before the setting for the model.
        (
            json!({ "model": "sonnet", "env": { "ANTHROPIC_MODEL": "opus" } }),
            one("opus", "Opus 5.5", 5),
            4,
        ),
        // Not what a short name stands for: it joins the list under its own name.
        (
            json!({ "model": "claude-opus-4-8" }),
            one("claude-opus-4-8", "Opus 4.8", 5),
            5,
        ),
        (
            json!({ "model": "claude-haiku-4-5-20251001" }),
            one("claude-haiku-4-5-20251001", "Haiku 4.5", 0),
            5,
        ),
        (
            json!({ "model": "opusplan" }),
            one("opusplan", "opusplan", 5),
            5,
        ),
        // Left to the account, or nothing Relay would pass on.
        (json!({ "model": "default" }), vec![], 4),
        (json!({ "model": "--fast" }), vec![], 4),
        (json!({ "model": 5 }), vec![], 4),
        (json!({}), vec![], 4),
    ] {
        std::fs::write(profile.join("settings.json"), settings.to_string()).unwrap();
        let models = provider.models(Some("acct-work"));
        assert_eq!(marked(&models), expected, "{settings}");
        assert_eq!(models.len(), listed, "{settings}");
    }
    std::fs::remove_file(profile.join("settings.json")).unwrap();

    // What Claude Code said it chose, as the engine keeps it, marks the same way.
    let mut models = provider.models(Some("acct-work"));
    provider.mark_default(&mut models, "claude-opus-5-5[1m]");
    assert_eq!(marked(&models), one("opus", "Opus 5.5", 5));
    // The short names alone say no version, so a full name is not taken for one of them.
    let mut bare = provider.models(Some("acct-empty"));
    provider.mark_default(&mut bare, "claude-opus-5-5");
    assert_eq!(marked(&bare), one("claude-opus-5-5", "Opus 5.5", 5));
}

#[test]
fn a_new_session_that_names_no_model_says_which_one_claude_code_chose() {
    let h = Harness::new();
    let provider = h.provider();
    let chosen = |req: &TurnRequest| -> Vec<String> {
        let sink = CollectingSink::new();
        assert_eq!(
            provider.run_turn(req, &sink, &Stop::new()),
            TurnEnd::Completed
        );
        sink.take()
            .into_iter()
            .filter_map(|e| match e {
                Recorded::DefaultModel(model) => Some(model),
                _ => None,
            })
            .collect()
    };

    // An effort goes without a model: Claude Code takes it for the one it chooses.
    let mut req = h.turn_request("hello", AccessMode::Read, None);
    req.options.effort = Some("high".to_owned());
    assert_eq!(chosen(&req), vec!["claude-opus-5-5".to_owned()]);
    let args: Vec<String> = serde_json::from_value(h.logs()[0]["args"].clone()).unwrap();
    let at = args.iter().position(|a| a == "--effort").unwrap();
    assert_eq!(args[at + 1], "high");
    assert!(!args.iter().any(|a| a == "--model"), "{args:?}");

    // Not Claude Code's own choice: the turn's model, or a resumed session's.
    let mut named = h.turn_request("hello", AccessMode::Read, None);
    named.options.model = Some("sonnet".to_owned());
    assert!(chosen(&named).is_empty());
    let resumed = h.turn_request("hello", AccessMode::Read, Some("sess-first"));
    assert!(chosen(&resumed).is_empty());

    // Nor a project's, which speaks for that project alone.
    let project_settings = h.project.join(".claude");
    std::fs::create_dir_all(&project_settings).unwrap();
    std::fs::write(
        project_settings.join("settings.local.json"),
        json!({ "model": "haiku" }).to_string(),
    )
    .unwrap();
    assert!(chosen(&h.turn_request("hello", AccessMode::Read, None)).is_empty());
}

#[test]
fn streamed_partials_then_whole_message_produce_one_item_with_final_text_and_skip_subagents() {
    let h = Harness::new();
    let provider = h.provider();
    let sink = CollectingSink::new();
    let req = h.turn_request("stream-partials", AccessMode::Read, None);

    let end = provider.run_turn(&req, &sink, &Stop::new());
    assert_eq!(end, TurnEnd::Completed);

    let events = sink.take();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Recorded::NativeId(id) if id == "sess-stream-1"))
    );

    // Exactly one reasoning item and one assistant message (no duplicate from final `assistant`,
    // and nothing from the sub-agent with parent_tool_use_id).
    let started_texts: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Started {
                key,
                kind: ItemKind::AssistantMessage { .. },
            } => Some(key.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(started_texts.len(), 1, "events: {events:#?}");

    let started_thinking: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Started {
                key,
                kind: ItemKind::Reasoning { .. },
            } => Some(key.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(started_thinking.len(), 1, "events: {events:#?}");

    // Streaming appends arrived for both thinking and text.
    let text_appends: String = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Append {
                key,
                field: AppendField::Text,
                chunk,
            } if key == started_texts[0] => Some(chunk.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text_appends, "Hello world");

    let thinking_appends: String = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Append {
                key,
                field: AppendField::Text,
                chunk,
            } if key == started_thinking[0] => Some(chunk.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(thinking_appends, "Step 1. Step 2.");

    // Final `assistant` updated the text item to hold the final content ("Hello world!").
    let final_text = events
        .iter()
        .rev()
        .find_map(|e| match e {
            Recorded::Updated {
                key,
                kind: ItemKind::AssistantMessage { text, .. },
                status,
            } if key == started_texts[0] => Some((text.as_str(), *status)),
            _ => None,
        })
        .unwrap();
    assert_eq!(final_text, ("Hello world!", ItemStatus::Completed));

    // Sub-agent secret never leaked.
    let debug = format!("{events:?}");
    assert!(!debug.contains("SUBAGENT SECRET"), "{debug}");

    // Usage from `result` reported.
    let usage = events.iter().find_map(|e| match e {
        Recorded::Usage(u) => Some(u.clone()),
        _ => None,
    });
    assert_eq!(
        usage,
        Some(TurnUsage {
            input_tokens: Some(1250),
            output_tokens: Some(25),
            context_used: Some(1050),
            context_size: Some(200_000),
        })
    );
}

#[test]
fn bash_tool_call_collects_input_json_silently_and_pairs_with_result_and_error() {
    let h = Harness::new();
    let provider = h.provider();
    let sink = CollectingSink::new();
    let req = h.turn_request("bash-tools", AccessMode::Edit, None);

    let end = provider.run_turn(&req, &sink, &Stop::new());
    assert_eq!(end, TurnEnd::Completed);

    let events = sink.take();
    // input_json_delta must never be emitted as Append.
    assert!(
        !events.iter().any(|e| matches!(e, Recorded::Append { .. })),
        "input_json_delta must not be streamed as Append: {events:#?}"
    );

    // Exactly two tool calls started (no duplicate from `assistant` after partials).
    let started_tools: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Started {
                key,
                kind: ItemKind::ToolCall { .. },
            } => Some(key.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(started_tools.len(), 2, "{events:#?}");

    // First Bash call completed with title=input="ls -la" and output.
    let first_final = events
        .iter()
        .rev()
        .find_map(|e| match e {
            Recorded::Updated {
                key,
                kind:
                    ItemKind::ToolCall {
                        tool,
                        title,
                        input,
                        output,
                        ..
                    },
                status,
            } if key == &started_tools[0] => {
                Some((*tool, title.clone(), input.clone(), output.clone(), *status))
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(
        first_final,
        (
            ToolKind::Command,
            "ls -la".to_owned(),
            Some("ls -la".to_owned()),
            Some("README.md\nsrc/".to_owned()),
            ItemStatus::Completed,
        )
    );

    // Second Bash call marked Failed when is_error=true.
    let second_final = events
        .iter()
        .rev()
        .find_map(|e| match e {
            Recorded::Updated {
                key,
                kind:
                    ItemKind::ToolCall {
                        tool,
                        title,
                        output,
                        ..
                    },
                status,
            } if key == &started_tools[1] => Some((*tool, title.clone(), output.clone(), *status)),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        second_final,
        (
            ToolKind::Command,
            "false".to_owned(),
            Some("exit status 1".to_owned()),
            ItemStatus::Failed,
        )
    );
}

#[test]
fn edit_diffs_and_all_tool_kinds_are_mapped() {
    let h = Harness::new();
    let provider = h.provider();
    let sink = CollectingSink::new();
    let req = h.turn_request("all-tools", AccessMode::Edit, None);

    assert_eq!(
        provider.run_turn(&req, &sink, &Stop::new()),
        TurnEnd::Completed
    );

    let events = sink.take();
    let final_tools: Vec<(ToolKind, String, usize, u32, u32, String)> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Updated {
                kind:
                    ItemKind::ToolCall {
                        tool, title, diffs, ..
                    },
                status: ItemStatus::Completed,
                ..
            } => {
                let added: u32 = diffs.iter().map(|d| d.added).sum();
                let removed: u32 = diffs.iter().map(|d| d.removed).sum();
                let patch = diffs.first().map(|d| d.patch.clone()).unwrap_or_default();
                Some((*tool, title.clone(), diffs.len(), added, removed, patch))
            }
            _ => None,
        })
        .collect();

    assert_eq!(final_tools.len(), 13, "{final_tools:#?}");
    // Edit
    assert_eq!(final_tools[0].0, ToolKind::Edit);
    assert_eq!(final_tools[0].1, "src/lib.rs");
    assert_eq!(final_tools[0].2, 1);
    assert_eq!((final_tools[0].3, final_tools[0].4), (2, 1));
    assert!(final_tools[0].5.contains("-b\n+B1\n+B2\n"));
    // MultiEdit
    assert_eq!(final_tools[1].0, ToolKind::Edit);
    assert_eq!(final_tools[1].1, "src/app.rs");
    assert_eq!(final_tools[1].2, 1);
    assert_eq!((final_tools[1].3, final_tools[1].4), (2, 2));
    // Write
    assert_eq!(final_tools[2].0, ToolKind::Edit);
    assert_eq!(final_tools[2].1, "new.txt");
    assert_eq!((final_tools[2].3, final_tools[2].4), (2, 0));
    assert!(final_tools[2].5.contains("--- /dev/null\n+++ b/new.txt\n"));
    // NotebookEdit
    assert_eq!(final_tools[3].0, ToolKind::Edit);
    assert_eq!(final_tools[3].1, "analysis.ipynb");
    assert_eq!((final_tools[3].3, final_tools[3].4), (1, 1));
    // Read, Grep, Glob, WebFetch, WebSearch, Task, Agent, mcp__, other
    assert_eq!(
        (final_tools[4].0, final_tools[4].1.as_str()),
        (ToolKind::Read, "Cargo.toml")
    );
    assert_eq!(final_tools[5].0, ToolKind::Search);
    assert_eq!(final_tools[6].0, ToolKind::Search);
    assert_eq!(final_tools[7].0, ToolKind::Fetch);
    assert_eq!(final_tools[8].0, ToolKind::Search);
    assert_eq!(final_tools[9].0, ToolKind::Subagent);
    assert_eq!(final_tools[10].0, ToolKind::Subagent);
    assert_eq!(
        (final_tools[11].0, final_tools[11].1.as_str()),
        (ToolKind::Mcp, "mcp__github__list_issues")
    );
    assert_eq!(
        (final_tools[12].0, final_tools[12].1.as_str()),
        (ToolKind::Other, "CustomMagic")
    );
}

#[test]
fn todo_write_becomes_plan_and_never_a_tool_call() {
    let h = Harness::new();
    let provider = h.provider();
    let sink = CollectingSink::new();
    let req = h.turn_request("todo-plan", AccessMode::Edit, None);

    assert_eq!(
        provider.run_turn(&req, &sink, &Stop::new()),
        TurnEnd::Completed
    );

    let events = sink.take();
    assert!(
        !events.iter().any(|e| matches!(
            e,
            Recorded::Started {
                kind: ItemKind::ToolCall { .. },
                ..
            }
        )),
        "TodoWrite must never produce a ToolCall: {events:#?}"
    );
    let plan_starts: Vec<Vec<PlanEntry>> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Started {
                kind: ItemKind::Plan { entries },
                ..
            } => Some(entries.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(plan_starts.len(), 1);
    assert_eq!(
        plan_starts[0],
        vec![
            PlanEntry {
                text: "Read code".to_owned(),
                status: PlanStatus::InProgress
            },
            PlanEntry {
                text: "Write fix".to_owned(),
                status: PlanStatus::Pending
            },
        ]
    );

    let plan_last = events
        .iter()
        .rev()
        .find_map(|e| match e {
            Recorded::Updated {
                kind: ItemKind::Plan { entries },
                ..
            } => Some(entries.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        plan_last,
        vec![
            PlanEntry {
                text: "Read code".to_owned(),
                status: PlanStatus::Completed
            },
            PlanEntry {
                text: "Write fix".to_owned(),
                status: PlanStatus::InProgress
            },
        ]
    );
}

#[test]
fn permission_questions_are_allowed_and_denied_through_approver_folder_protocol() {
    let h = Harness::new();
    let provider = h.provider();
    let sink = CollectingSink::with_approvals(|_tool, detail, reply| {
        if detail.starts_with("echo ok") {
            reply.send(ApprovalAnswer {
                option_id: "allow".to_owned(),
                choice: ApprovalChoice::AllowOnce,
            });
        } else if detail.contains("rm -rf") || !relay_agents::approval::showable(detail) {
            reply.send(ApprovalAnswer {
                option_id: "deny".to_owned(),
                choice: ApprovalChoice::Deny,
            });
        } else {
            // Dropping reply without answering (e.g. cancelled/stopped) must write `deny`.
            drop(reply);
        }
    });
    let req = h.turn_request("approvals", AccessMode::Ask, None);

    assert_eq!(
        provider.run_turn(&req, &sink, &Stop::new()),
        TurnEnd::Completed
    );

    let events = sink.take();
    let approvals: Vec<(String, String, String, Vec<ApprovalChoice>)> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Approval {
                key,
                tool,
                detail,
                options,
                ..
            } => Some((key.clone(), tool.clone(), detail.clone(), options.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(approvals.len(), 5, "{events:#?}");
    assert_eq!(approvals[0].0, "approval:ask1");
    assert_eq!(approvals[0].1, "Bash");
    // The provider passes the action on as it came; the engine writes it out, once.
    assert!(approvals[0].2.contains('\u{202E}'));
    assert_eq!(
        relay_agents::approval::visible(&approvals[0].2),
        "echo ok\\u{202E}\\u{0007}⇥now"
    );
    assert_eq!(
        approvals[0].3,
        vec![ApprovalChoice::AllowOnce, ApprovalChoice::Deny]
    );
    assert_eq!(approvals[1].0, "approval:ask2");
    assert_eq!(approvals[1].2, "rm -rf /tmp/nope");
    assert_eq!(approvals[2].0, "approval:ask3");
    assert_eq!(approvals[3].0, "approval:ask4");
    assert_eq!(approvals[4].0, "approval:ask5");

    let text = events
        .iter()
        .rev()
        .find_map(|e| match e {
            Recorded::Updated {
                kind: ItemKind::AssistantMessage { text, .. },
                ..
            } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(text, "decisions:allow,deny,deny,unshown,unshown");
}

#[test]
fn a_file_tool_is_asked_with_exact_diffs_and_an_input_too_long_to_show_is_refused() {
    let h = Harness::new();
    let provider = h.provider();
    // A file the last `Write` replaces, in the turn's folder.
    std::fs::write(h.project.join("existing.md"), "what it holds now\n").unwrap();
    // Allow what can be shown; the engine refuses an approval with nothing to show by answering
    // with its deny option, as this handler does.
    let sink = CollectingSink::with_approvals(|_tool, detail, reply| {
        let choice = if detail.is_empty() {
            ApprovalChoice::Deny
        } else {
            ApprovalChoice::AllowOnce
        };
        let option_id = if choice == ApprovalChoice::Deny {
            "deny"
        } else {
            "allow"
        };
        reply.send(ApprovalAnswer {
            option_id: option_id.to_owned(),
            choice,
        });
    });
    assert_eq!(
        provider.run_turn(
            &h.turn_request("file-approvals", AccessMode::Ask, None),
            &sink,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let events = sink.take();
    let approvals: Vec<(String, String, String, Vec<FileDiff>)> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Approval {
                key,
                tool,
                detail,
                diffs,
                ..
            } => Some((key.clone(), tool.clone(), detail.clone(), diffs.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(approvals.len(), 8, "{events:#?}");

    // Edit, with `replace_all` and a missing final newline.
    let (key, tool, detail, diffs) = &approvals[0];
    assert_eq!((key.as_str(), tool.as_str()), ("approval:fa1", "Edit"));
    assert_eq!(
        detail,
        "{\n  \"file_path\": \"src/a.rs\",\n  \"replace_all\": true\n}"
    );
    assert_eq!(
        diffs,
        &vec![FileDiff {
            path: "src/a.rs".to_owned(),
            patch: "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,1 +1,1 @@\n-a\n\\ Ends with a line break\n+b\n".to_owned(),
            added: 1,
            removed: 1,
            exact: false,
        }]
    );

    // MultiEdit with CRLF: one diff per edit, in order; the carriage return is written out.
    let (_, tool, detail, diffs) = &approvals[1];
    assert_eq!(tool, "MultiEdit");
    let shown: Value = serde_json::from_str(detail).unwrap();
    assert_eq!(
        shown,
        json!({ "file_path": "win.txt", "edits": [{}, { "replace_all": true }] })
    );
    assert_eq!(diffs.len(), 2);
    assert_eq!(
        relay_agents::approval::visible_whole(&diffs[0].patch),
        "--- a/win.txt\n+++ b/win.txt\n@@ -1,1 +1,1 @@\n-x\\u{000D}\n\\ Ends with a line break\n+y\\u{000D}\n\\ Ends with a line break\n"
    );
    // A part of a file with no final line break has no mark.
    assert_eq!(
        diffs[1].patch,
        "--- a/win.txt\n+++ b/win.txt\n@@ -1,1 +1,1 @@\n-p\n+q\n"
    );

    // Write: no old text, the content as the new text (a tab shown as its mark).
    let (_, tool, detail, diffs) = &approvals[2];
    assert_eq!(tool, "Write");
    assert_eq!(detail, "{\n  \"file_path\": \"new.md\"\n}");
    assert_eq!(
        relay_agents::approval::visible_whole(&diffs[0].patch),
        "--- /dev/null\n+++ b/new.md\n@@ -0,0 +1,1 @@\n+hello⇥world\n"
    );

    // Another tool with a `command` field shows its whole input; so does a file tool missing a
    // field.
    assert_eq!(
        approvals[3].2,
        "{\n  \"command\": \"status\",\n  \"server\": \"prod\"\n}"
    );
    assert!(approvals[3].3.is_empty());
    assert_eq!(
        approvals[4].2,
        "{\n  \"file_path\": \"src/a.rs\",\n  \"old_string\": \"only old\"\n}"
    );
    assert!(approvals[4].3.is_empty());

    // An input past the limit (cut by the approver) or not readable: nothing to show.
    // A Write over a file that is there says so first; what the file holds now is never shown.
    let (_, tool, detail, diffs) = &approvals[7];
    assert_eq!(tool, "Write");
    assert_eq!(
        detail,
        "Replaces the file that is there now; what it holds now is not shown.\n{\n  \"file_path\": \"existing.md\"\n}"
    );
    assert_eq!(
        diffs[0].patch,
        "--- /dev/null\n+++ b/existing.md\n@@ -0,0 +1,1 @@\n+new\n"
    );

    for (key, _, detail, diffs) in &approvals[5..7] {
        assert!(detail.is_empty() && diffs.is_empty(), "{key}");
    }

    let text = events
        .iter()
        .rev()
        .find_map(|e| match e {
            Recorded::Updated {
                kind: ItemKind::AssistantMessage { text, .. },
                ..
            } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        text,
        "files:allow,allow,allow,allow,allow,unshown,unshown,allow"
    );
}

/// A sink that answers `choice` to the approval of the `readonly-approval` stand-in once its
/// folder is read-only, so that the first write of the answer fails.
fn answer_when_read_only(h: &Harness, choice: ApprovalChoice) -> CollectingSink {
    let marker = h.decision_out_file.clone();
    let read_only = h.child_pid_file.clone();
    CollectingSink::with_approvals(move |_tool, _detail, reply| {
        std::fs::write(&marker, "seen").unwrap();
        let read_only = read_only.clone();
        std::thread::spawn(move || {
            let deadline = Instant::now() + WAIT;
            while !read_only.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            let option_id = if choice == ApprovalChoice::Deny {
                "deny"
            } else {
                "allow"
            };
            reply.send(ApprovalAnswer {
                option_id: option_id.to_owned(),
                choice,
            });
        });
    })
}

#[test]
fn an_allow_that_cannot_be_written_withdraws_its_card_and_fails_the_turn() {
    let h = Harness::new();
    let provider = h.provider();
    let sink = answer_when_read_only(&h, ApprovalChoice::AllowOnce);

    let end = provider.run_turn(
        &h.turn_request("readonly-approval", AccessMode::Ask, None),
        &sink,
        &Stop::new(),
    );
    let TurnEnd::Failed(failure) = end else {
        panic!("expected a failed turn, got {end:?}");
    };
    assert_eq!(
        failure.text,
        "Relay could not pass your permission to Claude Code, so nothing was allowed and the turn ended."
    );

    let events = sink.take();
    let key = events
        .iter()
        .find_map(|e| match e {
            Recorded::Approval { key, .. } => Some(key.clone()),
            _ => None,
        })
        .unwrap();
    // The card is let go: the engine no longer shows it as allowed.
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Recorded::ApprovalNotDelivered(k) if *k == key)),
        "{events:#?}"
    );
    // Claude Code never reported that it went on.
    assert!(
        !events.iter().any(|e| matches!(
            e,
            Recorded::Updated { kind: ItemKind::AssistantMessage { text, .. }, .. }
                if text.starts_with("decision:")
        )),
        "{events:#?}"
    );
}

#[test]
fn a_refusal_that_cannot_be_written_is_tried_again_with_one_notice() {
    let h = Harness::new();
    let provider = h.provider();
    let sink = answer_when_read_only(&h, ApprovalChoice::Deny);

    assert_eq!(
        provider.run_turn(
            &h.turn_request("readonly-approval", AccessMode::Ask, None),
            &sink,
            &Stop::new(),
        ),
        TurnEnd::Completed
    );

    let events = sink.take();
    let notices: Vec<&ItemKind> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Updated {
                kind: kind @ ItemKind::Notice { .. },
                status: ItemStatus::Completed,
                ..
            } => Some(kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        notices,
        vec![&ItemKind::Notice {
            level: NoticeLevel::Warning,
            code: "approval-not-delivered".to_owned(),
            text: "Relay could not pass your answer to Claude Code. It will keep trying while this turn runs."
                .to_owned(),
        }],
        "{events:#?}"
    );
    let text = events
        .iter()
        .rev()
        .find_map(|e| match e {
            Recorded::Updated {
                kind: ItemKind::AssistantMessage { text, .. },
                ..
            } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(text, "decision:deny");
}

#[test]
fn vanished_question_file_emits_approval_withdrawn_once() {
    let h = Harness::new();
    let provider = h.provider();
    let marker = h.decision_out_file.clone();
    let held_reply: Arc<Mutex<Option<Reply<ApprovalAnswer>>>> = Arc::new(Mutex::new(None));
    let held_reply_sink = Arc::clone(&held_reply);
    let sink = CollectingSink::with_approvals(move |_tool, _detail, reply| {
        *held_reply_sink.lock().unwrap() = Some(reply);
        std::fs::write(&marker, "seen").unwrap();
    });

    assert_eq!(
        provider.run_turn(
            &h.turn_request("withdraw-approval", AccessMode::Ask, None),
            &sink,
            &Stop::new(),
        ),
        TurnEnd::Completed
    );

    let events = sink.take();
    let withdrawn: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::ApprovalWithdrawn(key) => Some(key.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(withdrawn, vec!["approval:askgone".to_owned()]);
}

#[test]
fn signed_out_usage_limit_and_refused_mode_results_classify_properly() {
    let h = Harness::new();
    let provider = h.provider();

    // Signed out wording #1
    let end = provider.run_turn(
        &h.turn_request("signed-out", AccessMode::Read, None),
        &CollectingSink::new(),
        &Stop::new(),
    );
    match end {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::SignedOut);
            assert!(f.text.contains("Work"), "{}", f.text);
            assert!(f.text.contains("Accounts"), "{}", f.text);
        }
        other => panic!("expected signed-out failure, got {other:?}"),
    }

    // Signed out wording #2 (`/login` / `Not logged in`)
    let end = provider.run_turn(
        &h.turn_request("signed-out-slash", AccessMode::Read, None),
        &CollectingSink::new(),
        &Stop::new(),
    );
    assert!(matches!(
        end,
        TurnEnd::Failed(ref f) if f.class == FailureClass::SignedOut && f.text.contains("Work")
    ));

    // Usage limit with Unix seconds reset time from rate_limit_event
    let end = provider.run_turn(
        &h.turn_request("usage-limit", AccessMode::Read, None),
        &CollectingSink::new(),
        &Stop::new(),
    );
    match end {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::UsageLimit);
            assert_eq!(f.resets_at, Some(1_765_202_400_000));
        }
        other => panic!("expected usage-limit failure, got {other:?}"),
    }

    // Usage limit with ISO timestamp directly on `result`
    let end = provider.run_turn(
        &h.turn_request("usage-limit-iso", AccessMode::Read, None),
        &CollectingSink::new(),
        &Stop::new(),
    );
    match end {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::UsageLimit);
            assert!(f.resets_at.is_some());
        }
        other => panic!("expected usage-limit failure, got {other:?}"),
    }

    // Refused permission mode fails with CLI's text and never retries with another mode.
    h.clear_logs();
    let end = provider.run_turn(
        &h.turn_request("refuse-mode", AccessMode::Auto, None),
        &CollectingSink::new(),
        &Stop::new(),
    );
    match end {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::Provider);
            assert_eq!(f.text, "Permission mode auto is disabled for this account");
        }
        other => panic!("expected provider failure, got {other:?}"),
    }
    assert_eq!(h.logs().len(), 1, "must never retry with another mode");
}

#[test]
fn stop_ends_process_group_leaving_nothing_running_and_denies_pending_approval() {
    let h = Harness::new();
    let provider = Arc::new(h.provider());
    let stop = Stop::new();
    let stop_trigger = stop.clone();
    let _stop_guard = StopOnDrop(stop.clone());
    let pid_file = h.child_pid_file.clone();

    let req = h.turn_request("hang", AccessMode::Edit, None);
    let prov = Arc::clone(&provider);
    let handle = thread::spawn(move || prov.run_turn(&req, &CollectingSink::new(), &stop));

    let deadline = Instant::now() + WAIT;
    let pids = loop {
        if let Ok(text) = std::fs::read_to_string(&pid_file) {
            let lines: Vec<String> = text
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            if lines.len() >= 2 {
                break lines;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for stand-in pids"
        );
        thread::sleep(Duration::from_millis(20));
    };

    let started = Instant::now();
    stop_trigger.set();
    let end = handle.join().unwrap();
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(started.elapsed() < Duration::from_secs(10));

    // Give the kernel a brief moment to reap the killed group.
    let reap_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < reap_deadline && pids.iter().any(|p| process_alive(p)) {
        thread::sleep(Duration::from_millis(25));
    }
    for pid in &pids {
        assert!(!process_alive(pid), "process {pid} still alive after stop");
    }

    // Stop while waiting on an approval leaves nothing running and treats unanswered as deny.
    let _ = std::fs::remove_file(&h.child_pid_file);
    let stop2 = Stop::new();
    let stop2_trigger = stop2.clone();
    let _stop2_guard = StopOnDrop(stop2.clone());
    let approval_seen = Arc::new(AtomicBool::new(false));
    let approval_seen_sink = Arc::clone(&approval_seen);
    let held_reply: Arc<Mutex<Option<Reply<ApprovalAnswer>>>> = Arc::new(Mutex::new(None));
    let held_reply_sink = Arc::clone(&held_reply);
    let sink2 = CollectingSink::with_approvals(move |_tool, _detail, reply| {
        *held_reply_sink.lock().unwrap() = Some(reply);
        approval_seen_sink.store(true, Ordering::SeqCst);
    });
    let req2 = h.turn_request("hang-approval", AccessMode::Ask, None);
    let prov2 = Arc::clone(&provider);
    let handle2 = thread::spawn(move || prov2.run_turn(&req2, &sink2, &stop2));

    let deadline2 = Instant::now() + WAIT;
    while !approval_seen.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline2, "timed out waiting for approval");
        thread::sleep(Duration::from_millis(20));
    }
    stop2_trigger.set();
    drop(held_reply.lock().unwrap().take());
    assert_eq!(handle2.join().unwrap(), TurnEnd::Interrupted);

    if let Ok(pid_text) = std::fs::read_to_string(&h.child_pid_file) {
        for pid in pid_text.lines().filter(|s| !s.trim().is_empty()) {
            let reap = Instant::now() + Duration::from_secs(3);
            while Instant::now() < reap && process_alive(pid) {
                thread::sleep(Duration::from_millis(25));
            }
            assert!(!process_alive(pid), "process {pid} still alive after stop");
        }
    }
}

/// Reads the stand-in's pid file once it lists `count` pids.
fn wait_for_pids(pid_file: &std::path::Path, count: usize) -> Vec<String> {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Ok(text) = std::fs::read_to_string(pid_file) {
            let lines: Vec<String> = text
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            if lines.len() >= count {
                return lines;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for stand-in pids"
        );
        thread::sleep(Duration::from_millis(20));
    }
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

/// Sets a turn's Stop when dropped, so a failed assertion never leaves a turn running.
struct StopOnDrop(Stop);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.set();
    }
}

#[test]
fn a_background_program_holding_the_output_open_does_not_hold_the_turn() {
    let h = Harness::new();
    let provider = Arc::new(h.provider());
    let req = h.turn_request("background", AccessMode::Read, None);
    let stop = Stop::new();
    let _stop_guard = StopOnDrop(stop.clone());
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let started = Instant::now();
    let prov = Arc::clone(&provider);
    thread::spawn(move || {
        let end = prov.run_turn(&req, &CollectingSink::new(), &stop);
        let _ = done_tx.send(end);
    });

    let pids = wait_for_pids(&h.child_pid_file, 2);
    let _kill_guard = KillOnDrop(pids.clone());
    let end = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the turn did not return while a background program held its output");
    assert_eq!(end, TurnEnd::Completed);
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "{:?}",
        started.elapsed()
    );

    // The whole process group was ended, the background program with it.
    let reap = Instant::now() + Duration::from_secs(3);
    while Instant::now() < reap && process_alive(&pids[1]) {
        thread::sleep(Duration::from_millis(25));
    }
    assert!(!process_alive(&pids[1]), "background program still alive");
}

#[test]
fn process_dying_without_result_returns_transport_failure_with_stderr_tail() {
    let h = Harness::new();
    let provider = h.provider();
    let end = provider.run_turn(
        &h.turn_request("die", AccessMode::Read, None),
        &CollectingSink::new(),
        &Stop::new(),
    );
    match end {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::Transport);
            assert!(
                f.text.contains("unexpected crash detail on stderr"),
                "{}",
                f.text
            );
        }
        other => panic!("expected transport failure, got {other:?}"),
    }

    // Dying without a `result` line when stderr says sign-in ended classifies as SignedOut.
    let end_signed_out = provider.run_turn(
        &h.turn_request("die-signed-out", AccessMode::Read, None),
        &CollectingSink::new(),
        &Stop::new(),
    );
    match end_signed_out {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::SignedOut);
            assert!(f.text.contains("Work"), "{}", f.text);
            assert!(f.text.contains("Accounts"), "{}", f.text);
        }
        other => panic!("expected signed-out failure, got {other:?}"),
    }

    // Plain stdout sign-in failure without a `result` line also classifies as SignedOut.
    let end_stdout_auth = provider.run_turn(
        &h.turn_request("die-signed-out-stdout", AccessMode::Read, None),
        &CollectingSink::new(),
        &Stop::new(),
    );
    assert!(matches!(
        end_stdout_auth,
        TurnEnd::Failed(ref f) if f.class == FailureClass::SignedOut && f.text.contains("Work")
    ));

    // Dying without a `result` line on a usage limit classifies as UsageLimit with resets_at.
    let end_limit = provider.run_turn(
        &h.turn_request("die-usage-limit", AccessMode::Read, None),
        &CollectingSink::new(),
        &Stop::new(),
    );
    match end_limit {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::UsageLimit);
            assert_eq!(f.resets_at, Some(1_765_202_400_000));
        }
        other => panic!("expected usage-limit failure, got {other:?}"),
    }
}

#[test]
fn resume_access_modes_leading_dash_text_and_refusals() {
    let h = Harness::new();
    let provider = h.provider();

    // 1. First turn gets NativeId, second turn passes --resume with first turn's id.
    let sink1 = CollectingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.turn_request("hello", AccessMode::Read, None),
            &sink1,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let first_id = sink1
        .take()
        .into_iter()
        .find_map(|e| match e {
            Recorded::NativeId(id) => Some(id),
            _ => None,
        })
        .unwrap();
    assert_eq!(first_id, "sess-first");

    h.clear_logs();
    let mut req2 = h.turn_request("follow up", AccessMode::Edit, Some(&first_id));
    req2.options.model = Some("opus".to_owned());
    req2.options.effort = Some("high".to_owned());
    assert_eq!(
        provider.run_turn(&req2, &CollectingSink::new(), &Stop::new()),
        TurnEnd::Completed
    );
    let args2: Vec<String> = serde_json::from_value(h.logs()[0]["args"].clone()).unwrap();
    let pos = |flag: &str| args2.iter().position(|a| a == flag).unwrap();
    assert_eq!(args2[pos("--resume") + 1], "sess-first");
    assert_eq!(args2[pos("--model") + 1], "opus");
    assert_eq!(args2[pos("--effort") + 1], "high");
    assert!(args2.iter().any(|a| a == "--include-partial-messages"));
    assert!(args2.iter().any(|a| a == "--verbose"));

    // 2. Arguments for every access mode.
    for (access, expected_mode, expect_approver) in [
        (AccessMode::Read, "plan", false),
        (AccessMode::Ask, "manual", true),
        (AccessMode::Edit, "acceptEdits", true),
        (AccessMode::Auto, "auto", true),
        (AccessMode::Full, "bypassPermissions", true),
        (AccessMode::Refuse, "dontAsk", true),
    ] {
        h.clear_logs();
        let req = h.turn_request("check mode", access, None);
        assert_eq!(
            provider.run_turn(&req, &CollectingSink::new(), &Stop::new()),
            TurnEnd::Completed
        );
        let args: Vec<String> = serde_json::from_value(h.logs()[0]["args"].clone()).unwrap();
        let mode_at = args
            .iter()
            .rposition(|a| a == "--permission-mode")
            .unwrap_or_else(|| panic!("missing --permission-mode in {args:?}"));
        assert_eq!(args[mode_at + 1], expected_mode, "{access:?}");
        assert_eq!(
            args.iter().any(|a| a == "--permission-prompt-tool"),
            expect_approver,
            "{access:?}: {args:?}"
        );
        assert_eq!(
            args.iter().any(|a| a == "--mcp-config"),
            expect_approver,
            "{access:?}: {args:?}"
        );
        if expect_approver {
            let mcp_at = args.iter().position(|a| a == "--mcp-config").unwrap();
            let cfg: Value = serde_json::from_str(&args[mcp_at + 1]).unwrap();
            let srv = &cfg["mcpServers"]["relay_approval"];
            assert_eq!(srv["timeout"], json!(86_400_000));
            assert_eq!(srv["env"]["RELAY_APPROVAL_WAIT_SECS"], json!("86280"));
            // Among Relay's own files: whoever writes there answers for the owner.
            let dir = Path::new(srv["env"]["RELAY_APPROVAL_DIR"].as_str().unwrap());
            assert!(dir.starts_with(&req.runs), "{dir:?}");
            assert_eq!(
                srv["env"]["RELAY_APPROVAL_HOST_PID"],
                json!(std::process::id().to_string())
            );
        }
    }

    // The server through which its agent gives work to others stands beside the approver, or
    // alone in a turn that only reads; its tools are there from the start and need no approval.
    for access in [AccessMode::Read, AccessMode::Edit] {
        h.clear_logs();
        let mut req = h.turn_request("give work", access, None);
        req.agents = Some(AgentsServer {
            command: "/opt/relay".into(),
            dir: "/calls".into(),
        });
        assert_eq!(
            provider.run_turn(&req, &CollectingSink::new(), &Stop::new()),
            TurnEnd::Completed
        );
        let args: Vec<String> = serde_json::from_value(h.logs()[0]["args"].clone()).unwrap();
        let after = |flag: &str| args[args.iter().position(|a| a == flag).unwrap() + 1].as_str();
        let cfg: Value = serde_json::from_str(after("--mcp-config")).unwrap();
        assert_eq!(
            cfg["mcpServers"]["relay_agents"],
            json!({
                "command": "/opt/relay",
                "args": ["__agents"],
                "timeout": 3_600_000,
                "alwaysLoad": true,
                "env": {
                    "RELAY_AGENTS_DIR": "/calls",
                    "RELAY_AGENTS_HOST_PID": std::process::id().to_string(),
                },
            })
        );
        assert_eq!(
            after("--allowedTools"),
            "mcp__relay_agents__delegate,mcp__relay_agents__delegate_result"
        );
        assert_eq!(
            cfg["mcpServers"]["relay_approval"].is_object(),
            access == AccessMode::Edit
        );
        assert_eq!(args[args.len() - 2..], ["--", "give work"]);
    }

    // 3. Owner's text starting with a dash arrives unchanged after `--`.
    h.clear_logs();
    let dash_prompt = "--help me\n- keep leading dash";
    let sink_dash = CollectingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.turn_request(dash_prompt, AccessMode::Read, None),
            &sink_dash,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let args: Vec<String> = serde_json::from_value(h.logs()[0]["args"].clone()).unwrap();
    assert_eq!(&args[args.len() - 2..], ["--", dash_prompt]);
    assert_eq!(h.logs()[0]["prompt"], dash_prompt);

    // A turn without images reads nothing from stdin.
    assert!(h.logs()[0]["stdin"].is_null());

    // 4. With images the turn reads one user message from stdin: the text exactly as written,
    //    then one base64 image block per file, typed by its own bytes; nothing goes after `--`.
    h.clear_logs();
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRpixels".to_vec();
    let jpeg = b"\xff\xd8\xff\xe0jpeg-bytes".to_vec();
    std::fs::write(h.root.join("a-id"), &png).unwrap();
    std::fs::write(h.root.join("b-id"), &jpeg).unwrap();
    let text = "-look at these\nboth";
    let mut with_files = h.turn_request(text, AccessMode::Ask, None);
    for (file, name, mime) in [
        ("a-id", "a.png", "image/png"),
        // The stored type is the detected one; the provider reads the bytes again all the same.
        ("b-id", "b.png", "image/png"),
    ] {
        with_files.files.push(TurnFile {
            path: h.root.join(file),
            name: name.to_owned(),
            mime: mime.to_owned(),
        });
    }
    let sink_files = CollectingSink::new();
    assert_eq!(
        provider.run_turn(&with_files, &sink_files, &Stop::new()),
        TurnEnd::Completed
    );
    let log = &h.logs()[0];
    let args: Vec<String> = serde_json::from_value(log["args"].clone()).unwrap();
    assert!(!args.iter().any(|a| a == "--"), "{args:?}");
    assert!(!args.iter().any(|a| a == text), "{args:?}");
    let input_at = args.iter().position(|a| a == "--input-format").unwrap();
    assert_eq!(args[input_at + 1], "stream-json");
    assert_eq!(
        &args[..5],
        [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages"
        ]
    );
    assert!(args.iter().any(|a| a == "--mcp-config"));
    assert_eq!(args[args.len() - 2..], ["--permission-mode", "manual"]);
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    assert_eq!(
        log["stdin"],
        json!([{
            "type": "user",
            "message": {
                "role": "user",
                "content": [
                    { "type": "text", "text": text },
                    {
                        "type": "image",
                        "source": { "type": "base64", "media_type": "image/png", "data": b64(&png) },
                    },
                    {
                        "type": "image",
                        "source": { "type": "base64", "media_type": "image/jpeg", "data": b64(&jpeg) },
                    },
                ],
            },
            "parent_tool_use_id": null,
        }])
    );

    // A file that is not an image (or is gone) fails the turn with a sentence, before `claude`
    // starts.
    h.clear_logs();
    std::fs::write(h.root.join("c-id"), b"%PDF-1.7").unwrap();
    let mut not_image = h.turn_request("look", AccessMode::Read, None);
    not_image.files.push(TurnFile {
        path: h.root.join("c-id"),
        name: "c.png".to_owned(),
        mime: "image/png".to_owned(),
    });
    match provider.run_turn(&not_image, &CollectingSink::new(), &Stop::new()) {
        TurnEnd::Failed(f) => assert_eq!(f.text, "c.png is not a PNG, JPEG, GIF or WebP image."),
        other => panic!("expected a failure, got {other:?}"),
    }
    not_image.files[0].path = h.root.join("missing-id");
    assert!(matches!(
        provider.run_turn(&not_image, &CollectingSink::new(), &Stop::new()),
        TurnEnd::Failed(f) if f.text.starts_with("Could not read the image c.png")
    ));
    assert!(h.logs().is_empty());

    // 5. Turn with no account fails with a plain sentence.
    let mut no_acct = h.turn_request("hello", AccessMode::Read, None);
    no_acct.account = None;
    assert!(matches!(
        provider.run_turn(&no_acct, &CollectingSink::new(), &Stop::new()),
        TurnEnd::Failed(_)
    ));
    assert!(h.logs().is_empty());

    // 6. Missing approver: `read` mode still runs without an approver, while other modes fail
    //    with a sentence saying the approver is missing.
    let no_approver_provider = ClaudeProvider::new(
        h.exe.clone(),
        h.env(),
        None,
        Arc::clone(&h.accounts) as Arc<dyn Accounts>,
    );
    h.clear_logs();
    let read_end = no_approver_provider.run_turn(
        &h.turn_request("hello read", AccessMode::Read, None),
        &CollectingSink::new(),
        &Stop::new(),
    );
    assert_eq!(read_end, TurnEnd::Completed);
    assert_eq!(h.logs().len(), 1);

    h.clear_logs();
    let missing_end = no_approver_provider.run_turn(
        &h.turn_request("hello", AccessMode::Ask, None),
        &CollectingSink::new(),
        &Stop::new(),
    );
    match missing_end {
        TurnEnd::Failed(f) => {
            assert!(
                f.text.to_ascii_lowercase().contains("approver"),
                "expected approver mention, got: {}",
                f.text
            );
        }
        other => panic!("expected failure when approver missing, got {other:?}"),
    }
    assert!(h.logs().is_empty());
}

fn recv_until(
    sub: &Subscription,
    timeout: Duration,
    mut pred: impl FnMut(&Envelope) -> bool,
) -> Vec<Envelope> {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_else(|| panic!("timed out; seen={seen:#?}"));
        let env = sub.recv_timeout(remaining).unwrap();
        let done = pred(&env);
        seen.push(env);
        if done {
            return seen;
        }
    }
}

#[test]
fn end_to_end_through_engine_uses_account_profile_env_and_stores_items() {
    let h = Harness::new();
    let store_dir = h.root.join("sessions");
    let store = Store::open(&store_dir, LockBy::Cli).unwrap();

    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, Arc::new(h.provider()));
    let engine = Engine::with_policy_and_accounts(
        store,
        providers,
        Arc::new(DefaultPolicy),
        Arc::clone(&h.accounts) as Arc<dyn Accounts>,
    )
    .unwrap();

    let desktop = Caller::Desktop;
    let sub = engine.subscribe(desktop.clone());

    let project_id = engine
        .call(
            &desktop,
            "project.add",
            json!({ "path": h.project.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let thread_id = engine
        .call(
            &desktop,
            "thread.create",
            json!({
                "projectId": project_id,
                "agent": "claude",
                "accountId": "acct-work",
                "access": "ask",
            }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    engine
        .call(
            &desktop,
            "thread.send",
            json!({
                "id": thread_id,
                "clientMsgId": "m-e2e",
                "text": "e2e",
            }),
        )
        .unwrap();

    // Wait for the approval item to appear, then answer AllowOnce.
    let wait_apr = recv_until(&sub, WAIT, |env| {
        matches!(
            &env.op,
            Op::ItemUpsert { item }
                if item.thread_id == thread_id
                    && matches!(item.kind, ItemKind::Approval { decision: None, .. })
        )
    });
    let apr_item_id = wait_apr
        .iter()
        .rev()
        .find_map(|env| match &env.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Approval { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();

    engine
        .call(
            &desktop,
            "approval.answer",
            json!({
                "threadId": thread_id,
                "itemId": apr_item_id,
                "choice": "allow-once",
            }),
        )
        .unwrap();

    // Wait for turn completion (thread back to Idle).
    recv_until(&sub, WAIT, |env| {
        matches!(
            &env.op,
            Op::ThreadUpsert { thread }
                if thread.id == thread_id && thread.state == ThreadState::Idle && thread.turn == 1
        )
    });

    // Verify account profile environment reached the stand-in CLI.
    let logs = h.logs();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0]["cwd"], h.project.to_string_lossy().as_ref());
    assert_eq!(
        logs[0]["env"]["CLAUDE_CONFIG_DIR"],
        h.accounts.profile("acct-work").to_string_lossy().as_ref()
    );
    assert!(logs[0]["env"]["ANTHROPIC_API_KEY"].is_null());
    assert!(logs[0]["env"]["CLAUDECODE"].is_null());
    assert!(logs[0]["env"]["RELAY_SECRET"].is_null());
    assert_eq!(logs[0]["env"]["TERM"], "xterm-custom");
    assert_eq!(logs[0]["env"]["KEEP_ME"], "present");

    // Verify opened account guard was dropped when turn ended.
    assert!(h.accounts.guards().iter().all(|g| g.load(Ordering::SeqCst)));

    // Verify stored items via thread.open.
    let opened = engine
        .call(&desktop, "thread.open", json!({ "id": thread_id }))
        .unwrap();
    let thread: Thread = serde_json::from_value(opened["thread"].clone()).unwrap();
    assert_eq!(thread.native_id.as_deref(), Some("sess-e2e-1"));
    assert_eq!(thread.account_id.as_deref(), Some("acct-work"));
    assert_eq!(thread.account_name.as_deref(), Some("Work"));

    let items: Vec<Item> = serde_json::from_value(opened["items"].clone()).unwrap();
    assert!(items.iter().any(|i| matches!(
        &i.kind,
        ItemKind::Reasoning { text, .. } if text == "Checking files."
    )));
    assert!(items.iter().any(|i| matches!(
        &i.kind,
        ItemKind::Plan { entries } if entries.len() == 1 && entries[0].text == "Inspect"
    )));
    assert!(items.iter().any(|i| matches!(
        &i.kind,
        ItemKind::ToolCall { tool: ToolKind::Command, title, output: Some(out), .. }
            if title == "echo hi" && out == "hi (allow,unshown)"
    )));
    assert!(items.iter().any(|i| matches!(
        &i.kind,
        ItemKind::Approval { tool, detail, decision: Some(ApprovalChoice::AllowOnce), .. }
            if tool == "Bash" && detail == "echo hi"
    )));
    assert!(items.iter().any(|i| matches!(
        &i.kind,
        ItemKind::Notice { code, .. } if code == "approval-not-shown"
    )));
    assert!(items.iter().any(|i| matches!(
        &i.kind,
        ItemKind::ToolCall { tool: ToolKind::Edit, title, diffs, .. }
            if title == "src/main.rs" && diffs.len() == 1 && diffs[0].added == 1 && diffs[0].removed == 1
    )));
    let assistant_msgs: Vec<&str> = items
        .iter()
        .filter_map(|i| match &i.kind {
            ItemKind::AssistantMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(assistant_msgs, vec!["All done."]);
    assert!(items.iter().any(|i| matches!(
        &i.kind,
        ItemKind::TurnSummary { files, usage: Some(u), .. }
            if files == &vec!["src/main.rs".to_owned()]
                && u.input_tokens == Some(120)
                && u.output_tokens == Some(30)
    )));

    engine.shutdown();
}

// ---- Sessions started elsewhere (B4a) ----

/// When the `n`th message of a made-up transcript was written: a minute apart from
/// 2026-12-01T10:00:00Z.
fn written(n: usize) -> String {
    format!("2026-12-01T10:{n:02}:00.000Z")
}

fn written_ms(n: usize) -> i64 {
    relay_core::shared::types::js::date_parse(&written(n)) as i64
}

/// Writes a Claude Code transcript into an account's made-up profile: one record per message,
/// owner and agent in turn, each a minute after the one before ([`written`]), in `cwd`, last
/// written `ago` seconds before now.
fn write_transcript(
    profile: &std::path::Path,
    id: &str,
    cwd: &std::path::Path,
    title: Option<&str>,
    messages: &[&str],
    ago: u64,
) -> PathBuf {
    let dir = profile.join("projects").join("-made-up-folder");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{id}.jsonl"));
    let mut lines = Vec::new();
    if let Some(title) = title {
        lines.push(json!({ "type": "custom-title", "customTitle": title, "sessionId": id }));
    }
    for (n, text) in messages.iter().enumerate() {
        let (kind, content) = if n % 2 == 0 {
            ("user", json!(text))
        } else {
            ("assistant", json!([{ "type": "text", "text": text }]))
        };
        lines.push(json!({
            "type": kind, "cwd": cwd.to_string_lossy(), "sessionId": id,
            "timestamp": written(n),
            "message": { "role": kind, "content": content },
        }));
    }
    // A step of the agent's own, which is not a message.
    lines.push(
        json!({ "type": "user", "isMeta": true, "cwd": cwd.to_string_lossy(),
        "message": { "role": "user", "content": "<meta>" } }),
    );
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(&file, text).unwrap();
    let when = std::time::SystemTime::now() - Duration::from_secs(ago);
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(when)
        .unwrap();
    file
}

const ID_A: &str = "11111111-1111-4111-8111-111111111111";
const ID_B: &str = "22222222-2222-4222-8222-222222222222";
const ID_C: &str = "33333333-3333-4333-8333-333333333333";
const ID_OTHER: &str = "44444444-4444-4444-8444-444444444444";
const ID_LINK: &str = "55555555-5555-4555-8555-555555555555";

#[test]
fn sessions_started_elsewhere_are_listed_per_account_for_the_folder_and_read_back_in_order() {
    let h = Harness::new();
    let work = h.accounts.profile("acct-work");
    let fresh = h.accounts.profile("acct-empty");
    let other = h.root.join("other");
    std::fs::create_dir_all(&other).unwrap();

    write_transcript(
        &work,
        ID_A,
        &h.project,
        None,
        &[
            "  Fix the\nlogin form ",
            "Done.",
            "Thanks",
            "You are welcome.",
        ],
        7_200,
    );
    write_transcript(
        &work,
        ID_B,
        &h.project,
        Some("Named here"),
        &["hi", "hello"],
        10,
    );
    write_transcript(
        &fresh,
        ID_C,
        &h.project,
        None,
        &["from the other account"],
        3_600,
    );
    write_transcript(&work, ID_OTHER, &other, None, &["elsewhere"], 5);
    // A transcript that is a link out of the profile is never read.
    let outside = h.root.join("outside.jsonl");
    std::fs::write(
        &outside,
        format!(
            "{}\n",
            json!({ "type": "user", "cwd": h.project.to_string_lossy(), "message": { "role": "user", "content": "secret" } })
        ),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        &outside,
        work.join("projects/-made-up-folder")
            .join(format!("{ID_LINK}.jsonl")),
    )
    .unwrap();

    let provider = h.provider();
    assert!(provider.capabilities().import);
    let all = provider.external_sessions(&h.project, 50).unwrap();
    let seen: Vec<String> = all
        .iter()
        .map(|s| {
            format!(
                "{} {} {} {} {}",
                s.native_id,
                s.account_id.as_deref().unwrap_or("-"),
                s.account_name.as_deref().unwrap_or("-"),
                s.title,
                s.live,
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            format!("{ID_B} acct-work Work Named here true"),
            format!("{ID_C} acct-empty Fresh from the other account false"),
            // No title: the first words of the first message.
            format!("{ID_A} acct-work Work Fix the login form false"),
        ]
    );
    assert_eq!(provider.external_sessions(&h.project, 1).unwrap().len(), 1);
    // Every profile was opened through the seam and let go at once.
    assert!(!h.accounts.guards().is_empty());
    assert!(h.accounts.guards().iter().all(|g| g.load(Ordering::SeqCst)));

    // Found again only under its own account and for its own folder.
    assert!(
        provider
            .external_session(&h.project, ID_A, Some("acct-work"))
            .unwrap()
            .is_some()
    );
    for (id, account) in [
        (ID_A, Some("acct-empty")),
        (ID_A, None),
        (ID_A, Some("acct-gone")),
        (ID_OTHER, Some("acct-work")),
        (ID_LINK, Some("acct-work")),
    ] {
        assert_eq!(
            provider.external_session(&h.project, id, account).unwrap(),
            None,
            "{id} {account:?}"
        );
    }

    // The last messages, oldest first; the agent's own steps are not messages.
    let said = provider
        .external_messages(&h.project, ID_A, Some("acct-work"), 3)
        .unwrap();
    let said: Vec<(bool, &str, Option<i64>)> = said
        .iter()
        .map(|m| (m.from_owner, m.text.as_str(), m.at))
        .collect();
    // Each with the time its record names.
    assert_eq!(
        said,
        [
            (false, "Done.", Some(written_ms(1))),
            (true, "Thanks", Some(written_ms(2))),
            (false, "You are welcome.", Some(written_ms(3)))
        ]
    );
    assert!(
        provider
            .external_messages(&h.project, ID_LINK, Some("acct-work"), 3)
            .is_err()
    );
    assert!(
        provider
            .external_messages(&h.project, ID_OTHER, Some("acct-work"), 3)
            .is_err()
    );
    assert!(h.accounts.guards().iter().all(|g| g.load(Ordering::SeqCst)));
    // Listing and reading start no `claude`.
    assert!(h.logs().is_empty());
}

#[test]
fn an_imported_claude_session_keeps_its_account_and_continues_in_place() {
    let h = Harness::new();
    write_transcript(
        &h.accounts.profile("acct-work"),
        ID_A,
        &h.project,
        Some("From the terminal"),
        &["first", "second"],
        600,
    );
    let store = Store::open(&h.root.join("sessions"), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, Arc::new(h.provider()));
    let engine = Engine::with_policy_and_accounts(
        store,
        providers,
        Arc::new(DefaultPolicy),
        Arc::clone(&h.accounts) as Arc<dyn Accounts>,
    )
    .unwrap();
    let sub = engine.subscribe(Caller::Desktop);
    let project_id = engine
        .call(
            &Caller::Desktop,
            "project.add",
            json!({ "path": h.project.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let listed = engine
        .call(
            &Caller::Desktop,
            "external.list",
            json!({ "projectId": project_id }),
        )
        .unwrap();
    assert_eq!(
        listed["sessions"],
        json!([{
            "agent": "claude", "nativeId": ID_A, "title": "From the terminal",
            "updatedAt": listed["sessions"][0]["updatedAt"], "accountId": "acct-work",
            "accountName": "Work", "live": false,
        }])
    );

    // The account is part of the key: under another account it is not found.
    let wrong = engine
        .call(
            &Caller::Desktop,
            "thread.import",
            json!({ "projectId": project_id, "agent": "claude", "nativeId": ID_A, "accountId": "acct-empty" }),
        )
        .unwrap_err();
    assert_eq!(wrong.code, relay_agents::api::ApiCode::NotFound);
    let without = engine
        .call(
            &Caller::Desktop,
            "thread.import",
            json!({ "projectId": project_id, "agent": "claude", "nativeId": ID_A }),
        )
        .unwrap_err();
    assert_eq!(without.code, relay_agents::api::ApiCode::Invalid);

    let thread: Thread = serde_json::from_value(
        engine
            .call(
                &Caller::Desktop,
                "thread.import",
                json!({ "projectId": project_id, "agent": "claude", "nativeId": ID_A, "accountId": "acct-work" }),
            )
            .unwrap()["thread"]
            .clone(),
    )
    .unwrap();
    assert_eq!(thread.account_id.as_deref(), Some("acct-work"));
    assert_eq!(thread.account_name.as_deref(), Some("Work"));
    assert_eq!(thread.native_id.as_deref(), Some(ID_A));
    // The conversation's own times: created at its first message (earlier than the file, written
    // just now), last active at the later of its last message and the file's last change (here
    // the file, written after the messages' dates); each message at its own, the notice now.
    let file_changed = listed["sessions"][0]["updatedAt"].as_i64().unwrap();
    assert!(file_changed > written_ms(1));
    assert_eq!(
        (thread.created_at, thread.updated_at),
        (written_ms(0), file_changed)
    );
    let items = engine
        .with_store(|s| s.items(&thread.id, None, 10))
        .unwrap();
    let times: Vec<i64> = items.iter().map(|i| i.created_at).collect();
    assert_eq!(times[..2], [written_ms(0), written_ms(1)]);
    assert!(times[2] > written_ms(1), "{times:?}");
    assert!(matches!(
        items.last().map(|i| &i.kind),
        Some(ItemKind::Notice { code, text, .. })
            if code == "imported" && text.contains("are in Claude Code.")
    ));

    engine
        .call(
            &Caller::Desktop,
            "thread.send",
            json!({ "id": thread.id, "clientMsgId": "after-import", "text": "carry on" }),
        )
        .unwrap();
    recv_until(&sub, WAIT, |env| {
        matches!(&env.op, Op::ThreadUpsert { thread: t }
            if t.id == thread.id && t.turn == 1 && t.state == ThreadState::Idle)
    });
    let logs = h.logs();
    assert_eq!(logs.len(), 1);
    let args: Vec<&str> = logs[0]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    let at = args.iter().position(|a| *a == "--resume").unwrap();
    assert_eq!(args[at + 1], ID_A);
    assert_eq!(
        logs[0]["env"]["CLAUDE_CONFIG_DIR"],
        h.accounts.profile("acct-work").to_string_lossy().as_ref()
    );
    let after = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    assert_eq!(after.native_id.as_deref(), Some(ID_A));
    assert_eq!(after.error, None);
    engine.shutdown();
}

/// Live test against the real `claude` CLI and a real Relay account.
/// Ignored unless `CLAUDE_LIVE_ACCOUNT` names a saved Relay account.
#[test]
#[ignore = "requires CLAUDE_LIVE_ACCOUNT pointing to a signed-in Relay account"]
fn live_claude_read_turn() {
    let Ok(account_query) = std::env::var("CLAUDE_LIVE_ACCOUNT") else {
        eprintln!("CLAUDE_LIVE_ACCOUNT is not set; skipping live test.");
        return;
    };
    let account_query = account_query.trim().to_owned();
    if account_query.is_empty() {
        eprintln!("CLAUDE_LIVE_ACCOUNT is empty; skipping live test.");
        return;
    }

    let env: Env = std::env::vars().collect();
    let home = relay_core::relay_paths::home_dir();
    let store = relay_core::store::Store::open(&home, relay_core::store::StoreOptions::default())
        .expect("open Relay account store");
    let state = store.state();
    let account = state
        .accounts
        .iter()
        .find(|a| a.id == account_query || a.name.eq_ignore_ascii_case(&account_query))
        .unwrap_or_else(|| panic!("no Relay account matching CLAUDE_LIVE_ACCOUNT={account_query}"));
    let profile = store.profile(&account.id).expect("account profile folder");
    let exe = relay_agents::providers::find_claude_executable(&env, state.executable.as_deref())
        .expect("Claude Code CLI not found");

    // Prefer a built `relay` binary next to the test target, else installed `relay`.
    let approver = std::env::current_exe()
        .ok()
        .and_then(|p| {
            let dir = p.parent()?;
            let bin = if dir.file_name().is_some_and(|n| n == "deps") {
                dir.parent()?.join("relay")
            } else {
                dir.join("relay")
            };
            bin.is_file().then_some(bin)
        })
        .or_else(|| {
            relay_core::relay_cli_path::find_relay_cli(
                relay_core::relay_cli_path::FindRelayCliOptions::default(),
            )
        })
        .unwrap_or_else(|| PathBuf::from("relay"));

    struct LiveAccount {
        id: String,
        name: String,
        profile: PathBuf,
    }
    impl Accounts for LiveAccount {
        fn list(&self, agent: Agent) -> Vec<AccountInfo> {
            if agent == Agent::Claude {
                vec![AccountInfo {
                    id: self.id.clone(),
                    name: self.name.clone(),
                    signed_in: None,
                }]
            } else {
                Vec::new()
            }
        }
        fn open(&self, agent: Agent, account_id: &str) -> Result<OpenAccount, String> {
            if agent == Agent::Claude && account_id == self.id {
                Ok(OpenAccount {
                    name: self.name.clone(),
                    profile: self.profile.clone(),
                    guard: Box::new(()),
                })
            } else {
                Err("Account not found.".to_owned())
            }
        }
    }

    let accounts = Arc::new(LiveAccount {
        id: account.id.clone(),
        name: account.name.clone(),
        profile: profile.clone(),
    });
    let provider = ClaudeProvider::new(exe, env, Some(approver), accounts);
    let tmp = tempfile::tempdir().unwrap();
    let sink = CollectingSink::new();
    let request = TurnRequest {
        thread: Thread {
            id: "live-1".to_owned(),
            project_id: "live-proj".to_owned(),
            agent: Agent::Claude,
            account_id: Some(account.id.clone()),
            account_name: Some(account.name.clone()),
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
            created_at: 0,
            updated_at: 0,
            not_for_phones: false,
            background_commands: 0,
            continue_at: None,
            worktree: None,
            restore: None,
            parent_id: None,
        },
        folder: tmp.path().to_path_buf(),
        message_id: "live-msg-1".to_owned(),
        options: TurnOptions {
            model: None,
            effort: None,
            access: AccessMode::Read,
        },
        text: "Reply with the single word ok.".to_owned(),
        files: Vec::new(),
        account: Some(Arc::new(OpenAccount {
            name: account.name.clone(),
            profile,
            guard: Box::new(()),
        })),
        native_record: None,
        agents: None,
        runs: tmp.path().join("runs"),
    };

    let end = provider.run_turn(&request, &sink, &Stop::new());
    let events = sink.take();
    assert_eq!(end, TurnEnd::Completed, "events: {events:#?}");
    assert!(
        events.iter().any(|e| matches!(
            e,
            Recorded::Updated { kind: ItemKind::AssistantMessage { text, .. }, .. } if !text.trim().is_empty()
        )),
        "expected an assistant message: {events:#?}"
    );
}

/// Only a call that makes a file has an exact diff: what a `Write` replaces and where an edit's
/// text sits are not known. A file that was there is never shown as new.
#[test]
fn only_a_file_a_call_makes_has_an_exact_diff() {
    let h = Harness::new();
    std::fs::write(h.project.join("there.txt"), "before\nmid\n").unwrap();
    std::fs::write(h.project.join("empty.txt"), "").unwrap();
    let provider = h.provider();
    let sink = CollectingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.turn_request("file-writes", AccessMode::Edit, None),
            &sink,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let seen: Vec<(String, String, bool)> = sink
        .take()
        .into_iter()
        .filter_map(|e| match e {
            Recorded::Updated {
                kind: ItemKind::ToolCall { diffs, .. },
                status: ItemStatus::Completed,
                ..
            } => {
                let diff = diffs.into_iter().next().unwrap();
                let old = diff.patch.lines().next().unwrap().to_owned();
                Some((diff.path, old, diff.exact))
            }
            _ => None,
        })
        .collect();
    let row = |path: &str, old: &str, exact: bool| (path.to_owned(), old.to_owned(), exact);
    assert_eq!(
        seen,
        [
            row("made.txt", "--- /dev/null", true),
            row("there.txt", "--- a/there.txt", false),
            row("made-by-edit.txt", "--- /dev/null", true),
            row("empty.txt", "--- a/empty.txt", false),
            row("there.txt", "--- a/there.txt", false),
            row("made-by-multi.txt", "--- /dev/null", true),
            row("made-by-two.txt", "--- a/made-by-two.txt", false),
        ]
    );
}
