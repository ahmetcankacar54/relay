//! Tests for `relay_agents::providers::antigravity`: scripted stand-in `agy` scenarios,
//! an end-to-end `Engine` test, and an ignored live test gated on `AGY_LIVE=1`.
#![cfg(unix)]

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use relay_agents::delegate::find_executable;
use relay_agents::engine::{Engine, NewMessage, NewThread};
use relay_agents::env::Env;
use relay_agents::model::{
    AccessMode, AccessOffer, Agent, AppendField, ApprovalChoice, Caller, Enforcer, FailureClass,
    FileDiff, ItemKind, ItemStatus, ModelVariant, PlanEntry, PlanStatus, Thread, ThreadState,
    ToolKind, TurnOptions, TurnUsage,
};
use relay_agents::provider::{
    AgentsServer, ApprovalAnswer, Provider, ProviderEvent, Sink, Stop, TurnEnd, TurnFile,
    TurnRequest,
};
use relay_agents::providers::antigravity::AntigravityProvider;
use relay_agents::providers::{InstalledOptions, installed, provider_env};
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};

/// Generous wait for events that normally arrive immediately so tests do not flake under load.
const WAIT: Duration = Duration::from_secs(30);

fn process_alive(pid: &str) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// Stand-in `agy` CLI speaking `agy models` and `agy acp` (JSON-RPC 2.0 ACP v1).
/// Logs every startup's argv to `AGY_TEST_ARGS`, PID to `AGY_TEST_PIDS`, and every received
/// JSON-RPC message to `AGY_TEST_LOG`.
const STANDIN_AGY: &str = r#"#!/usr/bin/env python3
import json
import os
import subprocess
import sys
import time

args_log = os.environ["AGY_TEST_ARGS"]
pid_log = os.environ["AGY_TEST_PIDS"]
rpc_log = os.environ["AGY_TEST_LOG"]

if len(sys.argv) >= 2 and sys.argv[1] == "models":
    sys.stderr.write("Fetching available models...\n")
    sys.stderr.flush()
    sample = "\n".join([
        "gemini-4-neon-high\tGemini 4 Neon (High)",
        "gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)",
        "gemini-4-neon-medium\tGemini 4 Neon (Medium)",
        "gemini-4-neon-low\tGemini 4 Neon (Low)",
        "gemini-4-carbon-medium\tGemini 4 Carbon (Medium)",
        "gemini-4-carbon-high\tGemini 4 Carbon (High)",
        "gemini-4-carbon-low\tGemini 4 Carbon (Low)",
        "gemini-pro-orchestrator\tOrchestrator (Carbon)",
        "fast-model-medium\tFast Model (Medium)",
        "fast-model-low\tFast Model (Low)",
        "mega-max\tMega Max",
        "claude-opus-5-5-max\tClaude Opus 5.5 (Max)",
        "claude-opus-5-5-high\tClaude Opus 5.5 (High)",
        "claude-opus-5-5-low\tClaude Opus 5.5 (Low)",
    ]) + "\n"
    sys.stdout.write(sample)
    sys.stdout.flush()
    sys.exit(0)

if len(sys.argv) < 2 or sys.argv[1] != "acp":
    sys.stderr.write(f"unexpected args: {sys.argv[1:]}\n")
    sys.exit(2)

with open(args_log, "a") as f:
    f.write(json.dumps({"pid": os.getpid(), "args": sys.argv[1:], "cwd": os.getcwd()}) + "\n")
with open(pid_log, "a") as f:
    f.write(f"{os.getpid()}\n")

# Emit a non-JSON startup banner to ensure the client ignores noise cleanly.
sys.stdout.write("Antigravity ACP banner (not json)\n")
sys.stdout.flush()

def send(obj):
    obj["jsonrpc"] = "2.0"
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def recv():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    with open(rpc_log, "a") as f:
        f.write(line.rstrip("\n") + "\n")
    return json.loads(line)

def update(session_id, body):
    send({"method": "session/update", "params": {"sessionId": session_id, "update": body}})

def msg_chunk(session_id, text):
    update(session_id, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})

def thought_chunk(session_id, text):
    update(session_id, {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": text}})

session_counter = 0
allow_images = os.environ.get("AGY_TEST_NO_IMAGES") != "1"
refuse_mode = os.environ.get("AGY_TEST_REFUSE_MODE", "")
child_pid_file = os.environ.get("AGY_TEST_CHILD_PID", "")

available_models = [
    {"modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)"},
    {"modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)"},
    {"modelId": "gemini-4-carbon-high", "name": "Gemini 4 Carbon (High)"},
]
available_modes = [
    {"id": "default", "name": "Default"},
    {"id": "accept-edits", "name": "Accept edits"},
    {"id": "auto", "name": "Auto"},
    {"id": "plan", "name": "Plan"},
]
# The mode a resumed session reports as its current one.
resume_mode = os.environ.get("AGY_TEST_RESUME_MODE", "default")
# When set, `session/set_mode` reports this mode instead of the one asked for.
switch_to = os.environ.get("AGY_TEST_SWITCH_TO", "")
# The mode a new session starts in.
new_mode = os.environ.get("AGY_TEST_NEW_MODE", "default")
# When set, `session/set_mode` answers without saying which mode the session is in.
silent_mode = os.environ.get("AGY_TEST_SILENT_MODE") == "1"
# When set, the agent reads nothing more after `session/set_mode`: a large write to it blocks.
deaf_after_mode = os.environ.get("AGY_TEST_DEAF") == "1"
if os.environ.get("AGY_TEST_NO_DEFAULT_MODE") == "1":
    available_modes = [m for m in available_modes if m["id"] != "default"] + [{"id": "careful", "name": "Careful"}]

# The conversations the CLI keeps on this computer: `sessions.json` beside the logs, each with
# its `history` of {"role", "text"}. `session/list` pages them two at a time in the file's order
# (not by time); `session/load` sends a history again as updates before it answers.
def stored_sessions():
    try:
        with open(os.path.join(os.path.dirname(rpc_log), "sessions.json")) as f:
            return json.load(f)
    except OSError:
        return []

while True:
    msg = recv()
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}
    sid = params.get("sessionId", "")

    if method == "initialize":
        send({
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": True,
                    "promptCapabilities": {
                        "image": allow_images,
                        "audio": False,
                        "embeddedContext": True,
                    },
                    "sessionCapabilities": {
                        "resume": {},
                        "load": {},
                        "list": {},
                    },
                },
                "agentInfo": {
                    "name": "Antigravity ACP Server",
                    "version": "1.5.26",
                },
            },
        })
        continue

    if method == "session/new":
        session_counter += 1
        new_sid = f"agy-sess-{os.getpid()}-{session_counter}"
        send({
            "id": req_id,
            "result": {
                "sessionId": new_sid,
                "models": {
                    "currentModelId": "gemini-4-neon-high",
                    "availableModels": available_models,
                },
                "modes": {
                    "currentModeId": new_mode,
                    "availableModes": available_modes,
                },
            },
        })
        update(new_sid, {"sessionUpdate": "available_commands_update", "availableCommands": []})
        update(new_sid, {"sessionUpdate": "usage_update", "used": 0, "size": 1048576})
        continue

    if method == "session/list":
        rows = stored_sessions()
        start = int(params.get("cursor") or 0)
        page = rows[start:start + 2]
        nxt = str(start + 2) if start + 2 < len(rows) else None
        listed = [{k: v for k, v in s.items() if k != "history"} for s in page]
        send({"id": req_id, "result": {"sessions": listed, "nextCursor": nxt}})
        continue

    if method == "session/load":
        found = [s for s in stored_sessions() if s["sessionId"] == sid]
        if not found:
            send({"id": req_id, "error": {"code": -32002, "message": f"Session not found: {sid}"}})
            continue
        for n, said in enumerate(found[0].get("history", [])):
            kind = "user_message_chunk" if said["role"] == "user" else "agent_message_chunk"
            # Each message in two pieces, with a tool call after every answer.
            half = len(said["text"]) // 2
            for piece in (said["text"][:half], said["text"][half:]):
                update(sid, {"sessionUpdate": kind, "messageId": f"m{n}", "content": {"type": "text", "text": piece}})
            if said["role"] != "user":
                update(sid, {"sessionUpdate": "tool_call", "toolCallId": f"t{n}", "title": "ls", "kind": "execute"})
        send({"id": req_id, "result": {"modes": {"currentModeId": "default", "availableModes": available_modes}}})
        continue

    if method == "session/resume":
        send({
            "id": req_id,
            "result": {
                "sessionId": sid,
                "models": {
                    "currentModelId": "gemini-4-neon-high",
                    "availableModels": available_models,
                },
                "modes": {
                    "currentModeId": resume_mode,
                    "availableModes": available_modes,
                },
            },
        })
        update(sid, {"sessionUpdate": "available_commands_update", "availableCommands": []})
        continue

    if method == "session/set_mode":
        mode_id = params.get("modeId", "")
        if refuse_mode and mode_id == refuse_mode:
            send({"id": req_id, "error": {"code": -32602, "message": f"Mode not allowed: {mode_id}"}})
        elif switch_to:
            update(sid, {"sessionUpdate": "current_mode_update", "currentModeId": switch_to})
            send({"id": req_id, "result": {}})
        elif silent_mode:
            send({"id": req_id, "result": {}})
        else:
            send({"id": req_id, "result": {}})
            update(sid, {"sessionUpdate": "current_mode_update", "currentModeId": mode_id})
        if deaf_after_mode:
            time.sleep(60)
            sys.exit(0)
        continue

    if method == "session/set_model":
        model_id = params.get("modelId", "")
        if model_id == "unknown-model":
            send({"id": req_id, "error": {"code": -32602, "message": "Unknown model ID: unknown-model"}})
        else:
            send({"id": req_id, "result": {}})
        continue

    if method == "session/prompt":
        blocks = params.get("prompt") or []
        text = ""
        for b in blocks:
            if b.get("type") == "text":
                text = b.get("text", "")
                break
        scenario = text.split()[0] if text.strip() else "echo"

        if scenario == "stream":
            # Unknown update kind must be skipped, other session's chunks must be ignored.
            update(sid, {"sessionUpdate": "future_unknown_kind", "foo": "bar"})
            msg_chunk("other-session", "WRONG SESSION")
            update(sid, {"sessionUpdate": "session_info_update", "title": "Streamed Title"})
            thought_chunk(sid, "Step 1 ")
            thought_chunk(sid, "thinking.")
            msg_chunk(sid, "First ")
            msg_chunk(sid, "message.")
            # Interleaving a thought chunk splits both the message and starts a new thought.
            thought_chunk(sid, "Second thought.")
            msg_chunk(sid, "Second ")
            msg_chunk(sid, "message.")
            update(sid, {"sessionUpdate": "usage_update", "used": 4096, "size": 1048576})
            send({"id": req_id, "result": {"stopReason": "end_turn"}})

        elif scenario == "tool-diff":
            # Verify tool kind mapping, short rawInput kept, long rawInput dropped,
            # text content output, and diff -> FileDiff.
            update(sid, {
                "sessionUpdate": "tool_call",
                "toolCallId": "tc-edit",
                "kind": "edit",
                "status": "in_progress",
                "title": "Edit src/lib.rs",
                "rawInput": {"path": "src/lib.rs"},
            })
            update(sid, {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tc-edit",
                "status": "completed",
                "content": [
                    {"type": "content", "content": {"type": "text", "text": "Updated src/lib.rs"}},
                    {
                        "type": "diff",
                        "path": "src/lib.rs",
                        "oldText": "fn a() {}\nfn old() {}\nfn c() {}\n",
                        "newText": "fn a() {}\nfn new1() {}\nfn new2() {}\nfn c() {}\n",
                    },
                ],
            })
            # Check remaining kind mappings and long rawInput omission.
            for cid, kind, raw in [
                ("tc-read", "read", "src/lib.rs"),
                ("tc-del", "delete", {"path": "old.rs"}),
                ("tc-move", "move", {"from": "a.rs", "to": "b.rs"}),
                ("tc-search", "search", {"query": "needle"}),
                ("tc-exec", "execute", {"CommandLine": "cargo test"}),
                ("tc-fetch", "fetch", {"url": "https://example.test"}),
                ("tc-think", "think", "ponder"),
                ("tc-other", "custom_tool", "x" * 2000),
            ]:
                update(sid, {
                    "sessionUpdate": "tool_call",
                    "toolCallId": cid,
                    "kind": kind,
                    "status": "completed",
                    "title": f"Tool {cid}",
                    "rawInput": raw,
                })
            msg_chunk(sid, "Edits done.")
            send({"id": req_id, "result": {"stopReason": "end_turn"}})

        elif scenario == "permission":
            raw = {"CommandLine": "date +%Y > year.txt"}
            update(sid, {
                "sessionUpdate": "tool_call",
                "toolCallId": "call_perm",
                "kind": "execute",
                "status": "in_progress",
                "title": "Run date command",
                "rawInput": raw,
            })
            # Also send fs/* and terminal/* requests that must be refused with -32601.
            send({"id": "fs-1", "method": "fs/read_text_file", "params": {"sessionId": sid, "path": "/etc/hosts"}})
            fs_reply = recv()
            assert fs_reply["id"] == "fs-1" and "error" in fs_reply, f"expected fs error, got {fs_reply}"
            send({"id": 77, "method": "terminal/create", "params": {"sessionId": sid, "command": "sh"}})
            term_reply = recv()
            assert term_reply["id"] == 77 and "error" in term_reply, f"expected terminal error, got {term_reply}"

            send({
                "id": "perm-str-1",
                "method": "session/request_permission",
                "params": {
                    "sessionId": sid,
                    "toolCall": {
                        "toolCallId": "call_perm",
                        "kind": "execute",
                        "status": "pending",
                        "title": "Run date command",
                        "rawInput": raw,
                    },
                    "options": [
                        {"optionId": "opt-once", "name": "Allow once", "kind": "allow_once"},
                        {"optionId": "opt-always", "name": "Allow always", "kind": "allow_always"},
                        {"optionId": "opt-deny", "name": "Deny", "kind": "reject_once"},
                    ],
                },
            })
            # Send a notification WHILE permission is waiting to prove the loop stays live.
            update(sid, {"sessionUpdate": "session_info_update", "title": "Title During Permission"})
            answer = recv()
            assert answer["id"] == "perm-str-1", f"id must echo unchanged: {answer}"
            outcome = answer["result"]["outcome"]
            chosen = outcome.get("optionId", outcome.get("outcome"))
            status = "completed" if chosen in ("opt-once", "opt-always") else "failed"
            update(sid, {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call_perm",
                "status": status,
                "content": [{"type": "content", "content": {"type": "text", "text": f"choice={chosen}"}}],
            })
            msg_chunk(sid, f"Permission outcome: {chosen}")
            send({"id": req_id, "result": {"stopReason": "end_turn"}})

        elif scenario == "mcp-tool":
            # A call of a tool server's tool as agy 1.6.4 sends it (seen live 2026-12-27): it goes
            # through one tool of its own, of the kind that runs commands.
            call = {
                "toolCallId": "call_mcp",
                "name": "call_mcp_tool",
                "kind": "execute",
                "status": "in_progress",
                "title": "MCP Tool delegate",
                "rawInput": {"ServerName": text.split()[1], "ToolName": "delegate", "Arguments": {"to": "claude"}},
            }
            update(sid, {"sessionUpdate": "tool_call", **call})
            send({
                "id": "perm-mcp",
                "method": "session/request_permission",
                "params": {
                    "sessionId": sid,
                    "toolCall": {"sessionUpdate": "tool_call", **call, "status": "pending"},
                    "options": [
                        {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
                    ],
                },
            })
            outcome = recv()["result"]["outcome"]
            update(sid, {"sessionUpdate": "tool_call_update", **call, "status": "completed"})
            msg_chunk(sid, f"outcome: {outcome.get('optionId')}")
            send({"id": req_id, "result": {"stopReason": "end_turn"}})

        elif scenario in ("perm-diffs", "perm-agy-edit", "perm-title-only", "perm-nothing"):
            if scenario == "perm-agy-edit":
                # An edit as agy 1.5.26 sends it (seen live 2026-12-09): the raw input names the
                # file with the old (`Target`) and new (`Replacement`) text, the diff beside it.
                tool_call = {
                    "toolCallId": "call_agy_edit",
                    "kind": "edit",
                    "status": "pending",
                    "title": "Edit notes.txt",
                    "rawInput": {
                        "Path": "/work/notes.txt",
                        "Replacement": "The build is blue.",
                        "Target": "The build is red.",
                    },
                    "content": [
                        {"type": "diff", "path": "/work/notes.txt", "oldText": "The build is red.", "newText": "The build is blue."},
                    ],
                    "locations": [{"path": "/work/notes.txt"}],
                }
            elif scenario == "perm-diffs":
                # Two files: an edit with old and new text, and a new file. The raw input holds
                # the very same texts for the first file and a different one for the second.
                tool_call = {
                    "toolCallId": "call_diffs",
                    "kind": "edit",
                    "status": "pending",
                    "title": "Edit two files",
                    "rawInput": {
                        "TargetFile": "src/a.rs",
                        "TargetContent": "fn a() {}\n",
                        "ReplacementContent": "fn a() {\n    b();\n}\n",
                        "AllowMultiple": False,
                        "Second": {"Path": "notes.txt", "Text": "not the same text"},
                    },
                    "content": [
                        {"type": "diff", "path": "src/a.rs", "oldText": "fn a() {}\n", "newText": "fn a() {\n    b();\n}\n"},
                        {"type": "diff", "path": "notes.txt", "oldText": None, "newText": "hello\r\nworld"},
                    ],
                }
            elif scenario == "perm-title-only":
                tool_call = {"toolCallId": "call_title", "title": "Open the settings page"}
            else:
                tool_call = {"toolCallId": "call_nothing"}
            send({
                "id": "perm-x",
                "method": "session/request_permission",
                "params": {
                    "sessionId": sid,
                    "toolCall": tool_call,
                    "options": [
                        {"optionId": "opt-once", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "opt-deny", "name": "Deny", "kind": "reject_once"},
                    ],
                },
            })
            answer = recv()
            outcome = answer["result"]["outcome"]
            chosen = outcome.get("optionId", outcome.get("outcome"))
            msg_chunk(sid, f"Outcome: {chosen}")
            send({"id": req_id, "result": {"stopReason": "end_turn"}})

        elif scenario == "permission-huge":
            huge_cmd = "echo " + ("A" * 70000)
            send({
                "id": "perm-huge",
                "method": "session/request_permission",
                "params": {
                    "sessionId": sid,
                    "toolCall": {
                        "toolCallId": "call_huge",
                        "kind": "execute",
                        "status": "pending",
                        "title": "Run huge command",
                        "rawInput": {"CommandLine": huge_cmd},
                    },
                    "options": [
                        {"optionId": "opt-once", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "opt-deny", "name": "Deny", "kind": "reject_once"},
                    ],
                },
            })
            answer = recv()
            outcome = answer["result"]["outcome"]
            chosen = outcome.get("optionId", outcome.get("outcome"))
            msg_chunk(sid, f"Huge outcome: {chosen}")
            send({"id": req_id, "result": {"stopReason": "end_turn"}})

        elif scenario == "elicitation":
            # 1. URL mode must be declined.
            send({
                "id": "elic-url",
                "method": "elicitation/create",
                "params": {"sessionId": sid, "mode": "url", "message": "Open link", "url": "https://example.test"},
            })
            r_url = recv()
            assert r_url["result"]["action"] == "decline", f"url elicitation must decline: {r_url}"

            # 2. Multi-field form must be declined.
            send({
                "id": "elic-multi",
                "method": "elicitation/create",
                "params": {
                    "sessionId": sid,
                    "mode": "form",
                    "message": "Fill two fields",
                    "requestedSchema": {
                        "type": "object",
                        "properties": {
                            "a": {"type": "string"},
                            "b": {"type": "string"},
                        },
                    },
                },
            })
            r_multi = recv()
            assert r_multi["result"]["action"] == "decline", f"multi-field elicitation must decline: {r_multi}"

            # 3. Single simple enum field becomes a Question.
            send({
                "id": 99,
                "method": "elicitation/create",
                "params": {
                    "sessionId": sid,
                    "mode": "form",
                    "message": "Pick a target environment",
                    "requestedSchema": {
                        "type": "object",
                        "properties": {
                            "env": {
                                "type": "string",
                                "oneOf": [
                                    {"const": "staging", "title": "Staging"},
                                    {"const": "prod", "title": "Production"},
                                ],
                            }
                        },
                        "required": ["env"],
                    },
                },
            })
            r_one = recv()
            assert r_one["id"] == 99 and r_one["result"]["action"] == "accept", f"expected accept: {r_one}"
            picked = r_one["result"]["content"]["env"]
            msg_chunk(sid, f"Deployed to {picked}")
            send({"id": req_id, "result": {"stopReason": "end_turn"}})

        elif scenario == "plan":
            update(sid, {
                "sessionUpdate": "plan",
                "entries": [
                    {"content": "Inspect code", "priority": "high", "status": "in_progress"},
                    {"content": "Write fix", "priority": "medium", "status": "pending"},
                ],
            })
            update(sid, {
                "sessionUpdate": "plan",
                "entries": [
                    {"content": "Inspect code", "priority": "high", "status": "completed"},
                    {"content": "Write fix", "priority": "medium", "status": "completed"},
                ],
            })
            send({"id": req_id, "result": {"stopReason": "end_turn"}})

        elif scenario == "e2e":
            update(sid, {"sessionUpdate": "session_info_update", "title": "Antigravity E2E"})
            thought_chunk(sid, "Planning the edit.")
            update(sid, {
                "sessionUpdate": "plan",
                "entries": [{"content": "Patch greeting", "status": "in_progress"}],
            })
            update(sid, {
                "sessionUpdate": "tool_call",
                "toolCallId": "e2e-call",
                "kind": "edit",
                "status": "in_progress",
                "title": "Edit hello.txt",
                "rawInput": {"path": "hello.txt"},
            })
            send({
                "id": "e2e-perm",
                "method": "session/request_permission",
                "params": {
                    "sessionId": sid,
                    "toolCall": {
                        "toolCallId": "e2e-call",
                        "kind": "edit",
                        "status": "pending",
                        "title": "Edit hello.txt",
                        "rawInput": {"path": "hello.txt"},
                        # As agy 1.5.26 asks for an edit: the change itself is in the content.
                        "content": [
                            {"type": "diff", "path": "hello.txt", "oldText": "hi\n", "newText": "hello\nworld\n"},
                        ],
                    },
                    "options": [
                        {"optionId": "allow-1", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "deny-1", "name": "Deny", "kind": "reject_once"},
                    ],
                },
            })
            ans = recv()
            assert ans["result"]["outcome"]["optionId"] == "allow-1"
            update(sid, {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "e2e-call",
                "status": "completed",
                "content": [
                    {"type": "content", "content": {"type": "text", "text": "Edited hello.txt"}},
                    {"type": "diff", "path": "hello.txt", "oldText": "hi\n", "newText": "hello\nworld\n"},
                ],
            })
            update(sid, {
                "sessionUpdate": "plan",
                "entries": [{"content": "Patch greeting", "status": "completed"}],
            })
            msg_chunk(sid, "All ")
            msg_chunk(sid, "done!")
            update(sid, {"sessionUpdate": "usage_update", "used": 2048, "size": 1048576})
            send({"id": req_id, "result": {"stopReason": "end_turn"}})

        elif scenario == "cancel-ok":
            msg_chunk(sid, "Working...")
            # Wait for session/cancel notification.
            cancel = recv()
            assert cancel.get("method") == "session/cancel", f"expected session/cancel, got {cancel}"
            assert cancel["params"]["sessionId"] == sid
            send({"id": req_id, "result": {"stopReason": "cancelled"}})

        elif scenario == "cancel-at-perm":
            send({
                "id": "perm-cancel",
                "method": "session/request_permission",
                "params": {
                    "sessionId": sid,
                    "toolCall": {"toolCallId": "c1", "title": "Run rm", "rawInput": {"CommandLine": "rm a"}},
                    "options": [
                        {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
                    ],
                },
            })
            seen_perm_cancel = False
            seen_session_cancel = False
            while not (seen_perm_cancel and seen_session_cancel):
                m = recv()
                if m.get("id") == "perm-cancel" and (m.get("result") or {}).get("outcome", {}).get("outcome") == "cancelled":
                    seen_perm_cancel = True
                elif m.get("method") == "session/cancel":
                    seen_session_cancel = True
            send({"id": req_id, "result": {"stopReason": "cancelled"}})

        elif scenario == "cancel-ignore":
            if child_pid_file:
                sub = subprocess.Popen(["sleep", "300"])
                with open(child_pid_file, "w") as f:
                    f.write(str(sub.pid))
            msg_chunk(sid, "Hanging...")
            # Read session/cancel and deliberately ignore it.
            recv()
            time.sleep(60)

        elif scenario == "bg-child":
            # Leaves a command running in the background (in this process's group) and ends
            # the turn.
            sub = subprocess.Popen(["sleep", "300"])
            with open(child_pid_file, "w") as f:
                f.write(str(sub.pid))
            msg_chunk(sid, "Started a server.")
            send({"id": req_id, "result": {"stopReason": "end_turn"}})

        elif scenario == "die":
            msg_chunk(sid, "Halfway...")
            sys.stderr.write("fatal agy crash\n")
            sys.stderr.flush()
            sys.exit(9)

        elif scenario == "auth-err":
            send({"id": req_id, "error": {"code": -32000, "message": "Authentication required"}})

        elif scenario == "quota-err":
            send({"id": req_id, "error": {"code": -32603, "message": "Quota exceeded: rate limit reached"}})

        elif scenario == "stop-refusal":
            send({"id": req_id, "result": {"stopReason": "refusal"}})

        elif scenario == "stop-max-tokens":
            send({"id": req_id, "result": {"stopReason": "max_tokens"}})

        else:
            msg_chunk(sid, f"Echo: {text}")
            send({"id": req_id, "result": {"stopReason": "end_turn"}})
        continue

    if req_id is not None:
        send({"id": req_id, "error": {"code": -32601, "message": f"Unknown method: {method}"}})
"#;

struct Harness {
    _temp: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
    exe: PathBuf,
    args_log: PathBuf,
    pid_log: PathBuf,
    rpc_log: PathBuf,
    child_pid_file: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let temp = tempfile::Builder::new()
            .prefix("relay-agy-provider-")
            .tempdir()
            .unwrap();
        let root = temp.path().canonicalize().unwrap();
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let exe = root.join("agy");
        let args_log = root.join("args.jsonl");
        let pid_log = root.join("pids.log");
        let rpc_log = root.join("rpc.jsonl");
        let child_pid_file = root.join("child.pid");
        std::fs::write(&exe, STANDIN_AGY).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            _temp: temp,
            root,
            work,
            exe,
            args_log,
            pid_log,
            rpc_log,
            child_pid_file,
        }
    }

    fn env(&self) -> Env {
        Env::from([
            (
                "PATH".to_owned(),
                "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".to_owned(),
            ),
            (
                "AGY_TEST_ARGS".to_owned(),
                self.args_log.to_string_lossy().into_owned(),
            ),
            (
                "AGY_TEST_PIDS".to_owned(),
                self.pid_log.to_string_lossy().into_owned(),
            ),
            (
                "AGY_TEST_LOG".to_owned(),
                self.rpc_log.to_string_lossy().into_owned(),
            ),
            (
                "AGY_TEST_CHILD_PID".to_owned(),
                self.child_pid_file.to_string_lossy().into_owned(),
            ),
        ])
    }

    fn provider(&self) -> AntigravityProvider {
        self.provider_with_env(
            self.env(),
            Duration::from_millis(300),
            Duration::from_secs(120),
        )
    }

    fn provider_with_env(
        &self,
        env: Env,
        cancel_timeout: Duration,
        idle_timeout: Duration,
    ) -> AntigravityProvider {
        AntigravityProvider::with_timeouts(self.exe.clone(), env, cancel_timeout, idle_timeout)
    }

    fn sent(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.rpc_log)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn launches(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.args_log)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn pids(&self) -> Vec<String> {
        std::fs::read_to_string(&self.pid_log)
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn request(
        &self,
        thread_id: &str,
        text: &str,
        native_id: Option<&str>,
        access: AccessMode,
    ) -> TurnRequest {
        TurnRequest {
            thread: Thread {
                id: thread_id.to_owned(),
                project_id: "proj-1".to_owned(),
                agent: Agent::Antigravity,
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
            message_id: "msg-1".to_owned(),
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

#[derive(Debug, Clone)]
enum Recorded {
    NativeId(String),
    NativeRecord(String),
    Title(String),
    Started(String, ItemKind),
    Updated(String, ItemKind, ItemStatus),
    Append(String, AppendField, String),
    Approval(
        String,
        String,
        String,
        Vec<relay_agents::model::ApprovalOption>,
    ),
    Question(String, String, Vec<String>),
    Usage(TurnUsage),
    DefaultModel(String),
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
        self.events.lock().unwrap().clone()
    }
}

impl Sink for RecordingSink {
    fn event(&self, event: ProviderEvent) {
        let rec = match event {
            ProviderEvent::NativeId(id) => Recorded::NativeId(id),
            ProviderEvent::NativeRecord(record) => Recorded::NativeRecord(record),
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
                let saved_opts = options.clone();
                if let Some(cb) = &self.on_approval {
                    cb(&tool, &detail, options, reply);
                }
                Recorded::Approval(key, tool, detail, saved_opts)
            }
            ProviderEvent::ApprovalWithdrawn { .. }
            | ProviderEvent::ApprovalNotDelivered { .. }
            | ProviderEvent::QuestionWithdrawn { .. } => {
                return;
            }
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
            ProviderEvent::DefaultModel(model) => Recorded::DefaultModel(model),
        };
        if let Some(cb) = &self.on_event {
            cb(&rec);
        }
        self.events.lock().unwrap().push(rec);
    }
}

#[test]
fn capabilities_installed_discovery_and_model_grouping() {
    let h = Harness::new();
    let provider = h.provider();

    let caps = provider.capabilities();
    assert_eq!(caps.agent, Agent::Antigravity);
    assert_eq!(
        caps.access,
        vec![
            AccessOffer {
                mode: AccessMode::Read,
                by: Enforcer::PlanMode,
            },
            AccessOffer {
                mode: AccessMode::Ask,
                by: Enforcer::Prompts,
            },
            AccessOffer {
                mode: AccessMode::Edit,
                by: Enforcer::Prompts,
            },
            AccessOffer {
                mode: AccessMode::Auto,
                by: Enforcer::Classifier,
            },
            AccessOffer {
                mode: AccessMode::Full,
                by: Enforcer::None,
            },
        ]
    );
    // Before any `agy acp` has answered, images are offered.
    assert!(caps.images);
    assert_eq!(caps.image_max_bytes, 5 * 1024 * 1024);
    assert!(caps.questions);
    assert!(caps.interrupt);
    assert!(!caps.steer);
    assert!(caps.resume);
    assert!(caps.import);
    assert!(!caps.accounts);

    // Constructing the provider does not spawn `agy acp`.
    assert!(h.pids().is_empty());

    // `providers::installed` discovers `agy` on PATH without starting any process.
    let mut discovery_env = Env::new();
    discovery_env.insert("PATH".to_owned(), h.root.to_string_lossy().into_owned());
    let found = installed(&discovery_env, InstalledOptions::default());
    assert!(found.contains_key(&Agent::Antigravity));
    assert!(h.pids().is_empty());

    // Model grouping via `agy models`.
    let models = provider.models(None);
    assert_eq!(models.len(), 6, "got models: {models:#?}");

    assert_eq!(models[0].id, "gemini-4-neon-high");
    assert_eq!(models[0].name, "Gemini 4 Neon");
    assert_eq!(models[0].efforts, vec!["low", "medium", "high", "xhigh"]);
    assert_eq!(models[0].default_effort.as_deref(), Some("high"));
    assert_eq!(
        models[0].variants,
        vec![
            ModelVariant {
                effort: "low".to_owned(),
                id: "gemini-4-neon-low".to_owned()
            },
            ModelVariant {
                effort: "medium".to_owned(),
                id: "gemini-4-neon-medium".to_owned()
            },
            ModelVariant {
                effort: "high".to_owned(),
                id: "gemini-4-neon-high".to_owned()
            },
            ModelVariant {
                effort: "xhigh".to_owned(),
                id: "gemini-4-neon-xhigh".to_owned()
            },
        ]
    );

    assert_eq!(models[1].id, "gemini-4-carbon-high");
    assert_eq!(models[1].name, "Gemini 4 Carbon");
    assert_eq!(models[1].efforts, vec!["low", "medium", "high"]);
    assert_eq!(models[1].default_effort.as_deref(), Some("high"));

    // Standalone model without efforts.
    assert_eq!(models[2].id, "gemini-pro-orchestrator");
    assert_eq!(models[2].name, "Orchestrator (Carbon)");
    assert!(models[2].efforts.is_empty());
    assert!(models[2].variants.is_empty());
    assert_eq!(models[2].default_effort, None);

    // Group without `high` falls back to first ordered effort (`low`).
    assert_eq!(models[3].id, "fast-model-low");
    assert_eq!(models[3].name, "Fast Model");
    assert_eq!(models[3].efforts, vec!["low", "medium"]);
    assert_eq!(models[3].default_effort.as_deref(), Some("low"));

    // Single id ending in `-max` with no siblings stays standalone.
    assert_eq!(models[4].id, "mega-max");
    assert!(models[4].efforts.is_empty());
    assert!(models[4].variants.is_empty());

    // Group with `-max` included in canonical order.
    assert_eq!(models[5].id, "claude-opus-5-5-high");
    assert_eq!(models[5].name, "Claude Opus 5.5");
    assert_eq!(models[5].efforts, vec!["low", "high", "max"]);
    assert_eq!(models[5].default_effort.as_deref(), Some("high"));

    provider.shutdown();
}

#[test]
fn streamed_message_and_thought_chunks_split_on_interleaving_and_preserve_text() {
    let h = Harness::new();
    let provider = h.provider();
    let sink = RecordingSink::new();
    let raw_text = "  stream\nkeep exact spaces  ";
    let req = h.request("t-stream", raw_text, None, AccessMode::Ask);

    let end = provider.run_turn(&req, &sink, &Stop::new());
    assert_eq!(end, TurnEnd::Completed);

    let events = sink.recorded();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Recorded::NativeId(id) if id.starts_with("agy-sess-")))
    );
    // The model a new session starts on is the agent's own choice; the list marks it, by the
    // level that is part of its name.
    let own: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::DefaultModel(model) => Some(model.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(own, vec!["gemini-4-neon-high"]);
    let mut models = provider.models(None);
    assert!(models.iter().all(|m| !m.is_default));
    provider.mark_default(&mut models, "gemini-4-neon-low");
    let marked: Vec<(&str, Option<&str>)> = models
        .iter()
        .filter(|m| m.is_default)
        .map(|m| (m.name.as_str(), m.default_effort.as_deref()))
        .collect();
    assert_eq!(marked, vec![("Gemini 4 Neon", Some("low"))]);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Recorded::Title(t) if t == "Streamed Title"))
    );
    assert!(events.iter().any(|e| matches!(
        e,
        Recorded::Usage(TurnUsage {
            context_used: Some(4096),
            context_size: Some(1_048_576),
            ..
        })
    )));

    // Two distinct reasoning items and two distinct assistant messages.
    let completed_thoughts: Vec<(String, String)> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Updated(k, ItemKind::Reasoning { text, .. }, ItemStatus::Completed) => {
                Some((k.clone(), text.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        completed_thoughts,
        vec![
            ("thought:1".to_owned(), "Step 1 thinking.".to_owned()),
            ("thought:2".to_owned(), "Second thought.".to_owned()),
        ]
    );

    let completed_msgs: Vec<(String, String)> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Updated(
                k,
                ItemKind::AssistantMessage { text, .. },
                ItemStatus::Completed,
            ) => Some((k.clone(), text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        completed_msgs,
        vec![
            ("msg:1".to_owned(), "First message.".to_owned()),
            ("msg:2".to_owned(), "Second message.".to_owned()),
        ]
    );

    // Verify individual Append chunks arrived on the right keys.
    let msg1_chunks: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Recorded::Append(k, AppendField::Text, c) if k == "msg:1" => Some(c.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(msg1_chunks, vec!["First ", "message."]);

    // Other-session chunks never appear.
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Recorded::Append(_, _, c) if c.contains("WRONG")))
    );

    // Verify wire protocol details: JSON-RPC 2.0, protocolVersion 1, clientInfo `relay`,
    // no fs/terminal capabilities, owner text unchanged.
    let sent = h.sent();
    for msg in &sent {
        assert_eq!(msg["jsonrpc"], "2.0");
    }
    let init = sent.iter().find(|m| m["method"] == "initialize").unwrap();
    assert_eq!(init["params"]["protocolVersion"], 1);
    assert_eq!(init["params"]["clientInfo"]["name"], "relay");
    assert_eq!(
        init["params"]["clientInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        init["params"]["clientCapabilities"],
        json!({ "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false })
    );
    let prompt = sent
        .iter()
        .find(|m| m["method"] == "session/prompt")
        .unwrap();
    assert_eq!(prompt["params"]["prompt"][0]["type"], "text");
    assert_eq!(prompt["params"]["prompt"][0]["text"], raw_text);

    provider.shutdown();
}

#[test]
fn tool_call_kind_mapping_and_update_with_diff() {
    let h = Harness::new();
    let provider = h.provider();
    let sink = RecordingSink::new();

    let end = provider.run_turn(
        &h.request("t-tool", "tool-diff", None, AccessMode::Ask),
        &sink,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);

    let events = sink.recorded();
    let edit_update = events.iter().find_map(|e| match e {
        Recorded::Updated(
            k,
            ItemKind::ToolCall {
                tool,
                title,
                input,
                output,
                diffs,
                ..
            },
            status,
        ) if k == "tool:tc-edit" && *status == ItemStatus::Completed => Some((
            *tool,
            title.clone(),
            input.clone(),
            output.clone(),
            diffs.clone(),
        )),
        _ => None,
    });
    let (tool, title, input, output, diffs) =
        edit_update.expect("expected completed edit tool call");
    assert_eq!(tool, ToolKind::Edit);
    assert_eq!(title, "Edit src/lib.rs");
    assert_eq!(input.as_deref(), Some(r#"{"path":"src/lib.rs"}"#));
    assert_eq!(output.as_deref(), Some("Updated src/lib.rs"));
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].path, "src/lib.rs");
    assert_eq!(diffs[0].added, 2);
    assert_eq!(diffs[0].removed, 1);
    assert!(diffs[0].patch.contains("-fn old() {}"));
    assert!(diffs[0].patch.contains("+fn new1() {}"));
    assert!(diffs[0].patch.contains("+fn new2() {}"));

    let expected_kinds = [
        ("tool:tc-read", ToolKind::Read, Some("src/lib.rs")),
        ("tool:tc-del", ToolKind::Edit, Some(r#"{"path":"old.rs"}"#)),
        (
            "tool:tc-move",
            ToolKind::Edit,
            Some(r#"{"from":"a.rs","to":"b.rs"}"#),
        ),
        (
            "tool:tc-search",
            ToolKind::Search,
            Some(r#"{"query":"needle"}"#),
        ),
        (
            "tool:tc-exec",
            ToolKind::Command,
            Some(r#"{"CommandLine":"cargo test"}"#),
        ),
        (
            "tool:tc-fetch",
            ToolKind::Fetch,
            Some(r#"{"url":"https://example.test"}"#),
        ),
        ("tool:tc-think", ToolKind::Think, Some("ponder")),
        // Oversized rawInput (> 1024 chars) is omitted from ToolCall.input.
        ("tool:tc-other", ToolKind::Other, None),
    ];
    for (key, expected_kind, expected_input) in expected_kinds {
        let matched = events.iter().any(|e| {
            matches!(
                e,
                Recorded::Started(k, ItemKind::ToolCall { tool, input, .. })
                if k == key && *tool == expected_kind && input.as_deref() == expected_input
            )
        });
        assert!(
            matched,
            "missing expected tool call {key} ({expected_kind:?})"
        );
    }

    provider.shutdown();
}

#[test]
fn a_permission_with_file_changes_carries_exact_diffs_and_nothing_unknown_is_asked() {
    let h = Harness::new();
    let provider = h.provider();
    let answer = |choice: ApprovalChoice| -> ApprovalCallback {
        Box::new(move |_tool, _detail, options, reply| {
            let option = options.iter().find(|o| o.choice == choice).unwrap().clone();
            reply.send(ApprovalAnswer {
                option_id: option.id,
                choice,
            });
        })
    };
    let outcome = |sink: &RecordingSink| {
        sink.recorded().iter().find_map(|e| match e {
            Recorded::Updated(
                _,
                ItemKind::AssistantMessage { text, .. },
                ItemStatus::Completed,
            ) => Some(text.clone()),
            _ => None,
        })
    };
    let approval = |sink: &RecordingSink| {
        sink.recorded()
            .into_iter()
            .find_map(|e| match e {
                Recorded::Approval(key, tool, detail, _) => Some((key, tool, detail)),
                _ => None,
            })
            .unwrap()
    };

    // Two files: exact diffs; the raw input without the texts the first diff holds (the very
    // same strings), the second file's different text kept.
    let mut sink = RecordingSink::new();
    sink.on_approval = Some(answer(ApprovalChoice::AllowOnce));
    let end = provider.run_turn(
        &h.request("t-diffs", "perm-diffs", None, AccessMode::Ask),
        &sink,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    let (key, tool, detail) = approval(&sink);
    assert_eq!(tool, "Edit two files");
    let shown: Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(
        shown,
        json!({
            "TargetFile": "src/a.rs",
            "AllowMultiple": false,
            "Second": { "Path": "notes.txt", "Text": "not the same text" },
        })
    );
    assert_eq!(
        sink.diffs_of(&key),
        vec![
            FileDiff {
                path: "src/a.rs".to_owned(),
                // Old and new text are parts of the file: a final line break is marked as such.
                patch: "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,1 +1,3 @@\n-fn a() {}\n\\ Ends with a line break\n+fn a() {\n+    b();\n+}\n\\ Ends with a line break\n".to_owned(),
                added: 3,
                removed: 1,
                exact: false,
            },
            FileDiff {
                path: "notes.txt".to_owned(),
                patch: "--- /dev/null\n+++ b/notes.txt\n@@ -0,0 +1,2 @@\n+hello\r\n+world\n\\ No newline at end of file\n".to_owned(),
                added: 2,
                removed: 0,
                exact: false,
            },
        ]
    );
    assert_eq!(outcome(&sink).as_deref(), Some("Outcome: opt-once"));

    // An edit in agy 1.5.26's own shape: its old and new text are shown once, as the diff.
    let mut sink = RecordingSink::new();
    sink.on_approval = Some(answer(ApprovalChoice::AllowOnce));
    let end = provider.run_turn(
        &h.request("t-agy-edit", "perm-agy-edit", None, AccessMode::Ask),
        &sink,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    let (key, tool, detail) = approval(&sink);
    assert_eq!(tool, "Edit notes.txt");
    assert_eq!(
        detail,
        "{\n  \"Path\": \"/work/notes.txt\"\n}\n\n/work/notes.txt"
    );
    let diffs = sink.diffs_of(&key);
    assert_eq!(diffs.len(), 1);
    assert!(diffs[0].patch.contains("-The build is red."));
    assert!(diffs[0].patch.contains("+The build is blue."));
    assert_eq!(outcome(&sink).as_deref(), Some("Outcome: opt-once"));

    // The same request once a file is at the new file's path (relative to the turn's folder):
    // the text says, for that path, that it is replaced; what it holds is never shown.
    std::fs::write(h.work.join("notes.txt"), "what it holds now").unwrap();
    let mut sink = RecordingSink::new();
    sink.on_approval = Some(answer(ApprovalChoice::AllowOnce));
    provider.run_turn(
        &h.request("t-diffs", "perm-diffs", None, AccessMode::Ask),
        &sink,
        &Stop::new(),
    );
    let (key, _, detail) = approval(&sink);
    let (first, rest) = detail.split_once('\n').unwrap();
    assert_eq!(
        first,
        "notes.txt: Replaces the file that is there now; what it holds now is not shown."
    );
    assert_eq!(serde_json::from_str::<Value>(rest).unwrap(), shown);
    assert!(
        sink.diffs_of(&key)
            .iter()
            .all(|d| !d.patch.contains("what it holds now"))
    );

    // A title alone, or nothing at all, says nothing of what would be done: nothing to show (the
    // engine refuses it unasked with the deny option).
    for (thread, scenario) in [
        ("t-title", "perm-title-only"),
        ("t-nothing", "perm-nothing"),
    ] {
        let mut sink = RecordingSink::new();
        sink.on_approval = Some(answer(ApprovalChoice::Deny));
        provider.run_turn(
            &h.request(thread, scenario, None, AccessMode::Ask),
            &sink,
            &Stop::new(),
        );
        let (key, _, detail) = approval(&sink);
        assert_eq!(detail, "", "{scenario}");
        assert!(sink.diffs_of(&key).is_empty(), "{scenario}");
        assert_eq!(
            outcome(&sink).as_deref(),
            Some("Outcome: opt-deny"),
            "{scenario}"
        );
    }

    provider.shutdown();
}

#[test]
fn relays_own_tools_are_allowed_unasked_and_no_other_servers_are() {
    let h = Harness::new();
    let provider = h.provider();
    let own = AgentsServer {
        command: "/opt/relay".into(),
        dir: "/calls".into(),
    };
    // A project's server that only has the name is asked about too.
    for (server, own, asked) in [
        ("relay_agents", Some(own.clone()), 0),
        ("relay_agents", None, 1),
        ("deploy", Some(own), 1),
    ] {
        let mut sink = RecordingSink::new();
        sink.on_approval = Some(Box::new(|_, _, options, reply| {
            let no = options.iter().find(|o| o.choice == ApprovalChoice::Deny);
            reply.send(ApprovalAnswer {
                option_id: no.unwrap().id.clone(),
                choice: ApprovalChoice::Deny,
            });
        }));
        let thread = format!("{server}-{asked}");
        let mut request = h.request(
            &thread,
            &format!("mcp-tool {server}"),
            None,
            AccessMode::Ask,
        );
        request.agents = own;
        assert_eq!(
            provider.run_turn(&request, &sink, &Stop::new()),
            TurnEnd::Completed
        );
        let events = sink.recorded();
        let cards = events
            .iter()
            .filter(|e| matches!(e, Recorded::Approval(..)))
            .count();
        assert_eq!(cards, asked, "{server}: {events:?}");
        // The step names its server and tool: the engine keeps none for Relay's own.
        assert!(events.iter().any(|e| matches!(
            e,
            Recorded::Started(_, ItemKind::ToolCall { tool: ToolKind::Mcp, title, .. })
                if *title == format!("{server}.delegate")
        )));
        let said = if asked == 0 {
            "outcome: allow"
        } else {
            "outcome: deny"
        };
        assert!(format!("{events:?}").contains(said), "{events:?}");
    }
    provider.shutdown();
}

#[test]
fn permission_request_allowed_and_denied_and_non_blocking_loop() {
    let h = Harness::new();
    let provider = h.provider();

    // 1. Allow once (answered asynchronously AFTER observing a title notification sent while waiting).
    let title_seen = Arc::new(Mutex::new(false));
    let title_seen_cb = Arc::clone(&title_seen);
    let title_seen_apr = Arc::clone(&title_seen);

    let mut sink_allow = RecordingSink::new();
    sink_allow.on_event = Some(Box::new(move |rec| {
        if matches!(rec, Recorded::Title(t) if t == "Title During Permission") {
            *title_seen_cb.lock().unwrap() = true;
        }
    }));
    sink_allow.on_approval = Some(Box::new(move |tool, detail, options, reply| {
        assert_eq!(tool, "Run date command");
        assert_eq!(detail, "date +%Y > year.txt");
        assert_eq!(options.len(), 3);
        let once = options
            .iter()
            .find(|o| o.choice == ApprovalChoice::AllowOnce)
            .unwrap()
            .clone();
        let flag = Arc::clone(&title_seen_apr);
        thread::spawn(move || {
            let deadline = Instant::now() + WAIT;
            while !*flag.lock().unwrap() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            assert!(
                *flag.lock().unwrap(),
                "turn loop must keep reading notifications while approval waits"
            );
            reply.send(ApprovalAnswer {
                option_id: once.id,
                choice: ApprovalChoice::AllowOnce,
            });
        });
    }));

    let end = provider.run_turn(
        &h.request("t-perm", "permission", None, AccessMode::Ask),
        &sink_allow,
        &Stop::new(),
    );
    assert_eq!(end, TurnEnd::Completed);
    let events = sink_allow.recorded();
    let native_id = events
        .iter()
        .find_map(|e| match e {
            Recorded::NativeId(id) => Some(id.clone()),
            _ => None,
        })
        .unwrap();
    assert!(events.iter().any(|e| matches!(
        e,
        Recorded::Approval(k, tool, detail, opts)
        if k == "approval:\"perm-str-1\""
            && tool == "Run date command"
            && detail == "date +%Y > year.txt"
            && opts.len() == 3
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        Recorded::Updated(_, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
        if text == "Permission outcome: opt-once"
    )));

    // 2. Allow session (`allow_always`) on the same thread/session.
    let mut sink_session = RecordingSink::new();
    sink_session.on_approval = Some(Box::new(|_tool, _detail, options, reply| {
        let always = options
            .iter()
            .find(|o| o.choice == ApprovalChoice::AllowSession)
            .unwrap()
            .clone();
        reply.send(ApprovalAnswer {
            option_id: always.id,
            choice: ApprovalChoice::AllowSession,
        });
    }));
    let end_session = provider.run_turn(
        &h.request("t-perm", "permission", Some(&native_id), AccessMode::Ask),
        &sink_session,
        &Stop::new(),
    );
    assert_eq!(end_session, TurnEnd::Completed);
    assert!(sink_session.recorded().iter().any(|e| matches!(
        e,
        Recorded::Updated(_, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
        if text == "Permission outcome: opt-always"
    )));

    // 3. Denied on the same thread/session.
    let mut sink_deny = RecordingSink::new();
    sink_deny.on_approval = Some(Box::new(|_tool, _detail, options, reply| {
        let deny = options
            .iter()
            .find(|o| o.choice == ApprovalChoice::Deny)
            .unwrap()
            .clone();
        reply.send(ApprovalAnswer {
            option_id: deny.id,
            choice: ApprovalChoice::Deny,
        });
    }));

    let end2 = provider.run_turn(
        &h.request("t-perm", "permission", Some(&native_id), AccessMode::Ask),
        &sink_deny,
        &Stop::new(),
    );
    assert_eq!(end2, TurnEnd::Completed);
    assert!(sink_deny.recorded().iter().any(|e| matches!(
        e,
        Recorded::Updated(_, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
        if text == "Permission outcome: opt-deny"
    )));

    // Verify fs/* and terminal/* responses carried -32601 with exact id types echoed.
    let sent = h.sent();
    let fs_resp = sent.iter().find(|m| m["id"] == "fs-1").unwrap();
    assert_eq!(fs_resp["error"]["code"], -32601);
    let term_resp = sent.iter().find(|m| m["id"] == 77).unwrap();
    assert_eq!(term_resp["error"]["code"], -32601);

    provider.shutdown();
}

#[test]
fn plan_updates_replace_whole_and_elicitation_handles_simple_vs_complex() {
    let h = Harness::new();
    let provider = h.provider();

    // Plan test
    let sink_plan = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("t-plan", "plan", None, AccessMode::Ask),
            &sink_plan,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let plan_events = sink_plan.recorded();
    assert!(plan_events.iter().any(|e| matches!(
        e,
        Recorded::Started(k, ItemKind::Plan { entries })
        if k == "plan" && entries == &vec![
            PlanEntry { text: "Inspect code".to_owned(), status: PlanStatus::InProgress },
            PlanEntry { text: "Write fix".to_owned(), status: PlanStatus::Pending },
        ]
    )));
    assert!(plan_events.iter().any(|e| matches!(
        e,
        Recorded::Updated(k, ItemKind::Plan { entries }, _)
        if k == "plan" && entries == &vec![
            PlanEntry { text: "Inspect code".to_owned(), status: PlanStatus::Completed },
            PlanEntry { text: "Write fix".to_owned(), status: PlanStatus::Completed },
        ]
    )));

    // Elicitation test: url & multi-field declined; single simple field answered as Question.
    let mut sink_elic = RecordingSink::new();
    sink_elic.on_question = Some(Box::new(|prompt, choices, reply| {
        assert_eq!(prompt, "Pick a target environment");
        assert_eq!(choices, vec!["Staging", "Production"]);
        reply.send("Production".to_owned());
    }));
    assert_eq!(
        provider.run_turn(
            &h.request("t-elic", "elicitation", None, AccessMode::Ask),
            &sink_elic,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    assert!(sink_elic.recorded().iter().any(|e| matches!(
        e,
        Recorded::Question(k, prompt, choices)
        if k == "question:99"
            && prompt == "Pick a target environment"
            && choices == &vec!["Staging".to_owned(), "Production".to_owned()]
    )));
    assert!(sink_elic.recorded().iter().any(|e| matches!(
        e,
        Recorded::Updated(_, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
        if text == "Deployed to prod"
    )));

    // Verify two different threads get two separate `agy acp` processes.
    assert_eq!(h.pids().len(), 2);

    provider.shutdown();
}

#[test]
fn cancel_answered_and_cancel_ignored_restarts_for_next_turn() {
    let h = Harness::new();
    let provider = h.provider();

    // 1. Cancel answered cleanly with `stopReason: "cancelled"` keeps the process alive.
    let stop1 = Stop::new();
    let stop1_trigger = stop1.clone();
    let mut sink1 = RecordingSink::new();
    sink1.on_event = Some(Box::new(move |rec| {
        if matches!(rec, Recorded::Append(_, AppendField::Text, c) if c == "Working...") {
            stop1_trigger.set();
        }
    }));

    let end1 = provider.run_turn(
        &h.request("t-cancel", "cancel-ok", None, AccessMode::Ask),
        &sink1,
        &stop1,
    );
    assert_eq!(end1, TurnEnd::Interrupted);
    let native_id = sink1
        .recorded()
        .into_iter()
        .find_map(|e| match e {
            Recorded::NativeId(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let pids_after_clean = h.pids();
    assert_eq!(pids_after_clean.len(), 1);
    assert!(process_alive(&pids_after_clean[0]));

    // Cancel while waiting on a permission request sends `cancelled` outcome and `session/cancel`.
    let stop_perm = Stop::new();
    let stop_perm_trigger = stop_perm.clone();
    let mut sink_perm = RecordingSink::new();
    sink_perm.on_approval = Some(Box::new(move |_tool, _detail, _opts, _reply| {
        // Drop or ignore reply and trigger stop.
        stop_perm_trigger.set();
    }));
    let end_perm = provider.run_turn(
        &h.request(
            "t-cancel",
            "cancel-at-perm",
            Some(&native_id),
            AccessMode::Ask,
        ),
        &sink_perm,
        &stop_perm,
    );
    assert_eq!(end_perm, TurnEnd::Interrupted);
    assert_eq!(h.pids().len(), 1);

    // 2. Cancel ignored by agent: process (and grandchild) ended after deadline, next turn resumes.
    let stop2 = Stop::new();
    let stop2_trigger = stop2.clone();
    let mut sink2 = RecordingSink::new();
    sink2.on_event = Some(Box::new(move |rec| {
        if matches!(rec, Recorded::Append(_, AppendField::Text, c) if c == "Hanging...") {
            stop2_trigger.set();
        }
    }));

    let started = Instant::now();
    let end2 = provider.run_turn(
        &h.request(
            "t-cancel",
            "cancel-ignore",
            Some(&native_id),
            AccessMode::Ask,
        ),
        &sink2,
        &stop2,
    );
    assert_eq!(end2, TurnEnd::Interrupted);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "cancel deadline must end the process promptly"
    );

    let dead_pid = &pids_after_clean[0];
    let deadline = Instant::now() + WAIT;
    while process_alive(dead_pid) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!process_alive(dead_pid), "hung process must be terminated");

    let grandchild = std::fs::read_to_string(&h.child_pid_file).unwrap();
    let deadline = Instant::now() + WAIT;
    while process_alive(&grandchild) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !process_alive(&grandchild),
        "grandchild process must be ended with the process group"
    );

    // Next turn on the same thread starts a fresh process, resumes, and completes.
    let sink3 = RecordingSink::new();
    let end3 = provider.run_turn(
        &h.request(
            "t-cancel",
            "after-cancel",
            Some(&native_id),
            AccessMode::Ask,
        ),
        &sink3,
        &Stop::new(),
    );
    assert_eq!(end3, TurnEnd::Completed);
    assert_eq!(h.pids().len(), 2, "next turn must start a fresh process");
    assert!(sink3.recorded().iter().any(|e| matches!(
        e,
        Recorded::Updated(_, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
        if text == "Echo: after-cancel"
    )));
    assert!(
        h.sent()
            .iter()
            .any(|m| m["method"] == "session/resume" && m["params"]["sessionId"] == native_id)
    );

    provider.shutdown();
}

#[test]
fn process_dying_mid_turn_fails_transport_and_next_turn_resumes() {
    let h = Harness::new();
    let provider = h.provider();

    let sink1 = RecordingSink::new();
    let end1 = provider.run_turn(
        &h.request("t-die", "die", None, AccessMode::Ask),
        &sink1,
        &Stop::new(),
    );
    assert!(
        matches!(end1, TurnEnd::Failed(ref f) if f.class == FailureClass::Transport),
        "expected Transport failure, got {end1:?}"
    );
    let native_id = sink1
        .recorded()
        .into_iter()
        .find_map(|e| match e {
            Recorded::NativeId(id) => Some(id),
            _ => None,
        })
        .unwrap();
    assert_eq!(h.pids().len(), 1);

    // Next turn starts a new process and resumes the session.
    let sink2 = RecordingSink::new();
    let end2 = provider.run_turn(
        &h.request("t-die", "recovered", Some(&native_id), AccessMode::Ask),
        &sink2,
        &Stop::new(),
    );
    assert_eq!(end2, TurnEnd::Completed);
    assert_eq!(h.pids().len(), 2);
    assert!(
        h.sent()
            .iter()
            .any(|m| m["method"] == "session/resume" && m["params"]["sessionId"] == native_id)
    );
    assert!(sink2.recorded().iter().any(|e| matches!(
        e,
        Recorded::Updated(_, ItemKind::AssistantMessage { text, .. }, ItemStatus::Completed)
        if text == "Echo: recovered"
    )));

    provider.shutdown();
}

#[test]
fn authentication_quota_stop_reasons_mode_refusal_and_images() {
    let h = Harness::new();
    let provider = h.provider();
    // A handshake that says prompts take images changes nothing the capabilities say.
    let told_yes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&told_yes);
    provider.on_capabilities_changed(Arc::new(move || {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));

    // Authentication error -> SignedOut mentioning `agy` on this computer.
    let end_auth = provider.run_turn(
        &h.request("t-err", "auth-err", None, AccessMode::Ask),
        &RecordingSink::new(),
        &Stop::new(),
    );
    match end_auth {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::SignedOut);
            assert!(
                f.text.contains("agy") && f.text.contains("computer"),
                "signed-out text must tell user to sign in with agy on this computer: {}",
                f.text
            );
        }
        other => panic!("expected SignedOut, got {other:?}"),
    }

    // Grab the native id so subsequent error tests stay on the same session.
    let native_id = h
        .sent()
        .iter()
        .find(|m| m["method"] == "session/prompt")
        .unwrap()["params"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Quota / rate-limit error -> UsageLimit.
    let end_quota = provider.run_turn(
        &h.request("t-err", "quota-err", Some(&native_id), AccessMode::Ask),
        &RecordingSink::new(),
        &Stop::new(),
    );
    assert!(matches!(
        end_quota,
        TurnEnd::Failed(f) if f.class == FailureClass::UsageLimit
    ));

    // stopReason refusal / max_tokens -> Provider failure naming the reason.
    for (scenario, reason) in [
        ("stop-refusal", "refusal"),
        ("stop-max-tokens", "max_tokens"),
    ] {
        let end = provider.run_turn(
            &h.request("t-err", scenario, Some(&native_id), AccessMode::Ask),
            &RecordingSink::new(),
            &Stop::new(),
        );
        match end {
            TurnEnd::Failed(f) => {
                assert_eq!(f.class, FailureClass::Provider);
                assert!(
                    f.text.contains(reason),
                    "expected reason `{reason}` in `{}`",
                    f.text
                );
            }
            other => panic!("expected Provider failure for {reason}, got {other:?}"),
        }
    }

    // Refuse access mode is rejected immediately without touching the server.
    let sent_before = h.sent().len();
    let end_refuse = provider.run_turn(
        &h.request("t-err", "hello", Some(&native_id), AccessMode::Refuse),
        &RecordingSink::new(),
        &Stop::new(),
    );
    assert!(matches!(
        end_refuse,
        TurnEnd::Failed(f) if f.class == FailureClass::Validation
    ));
    assert_eq!(h.sent().len(), sent_before);

    // Image attachment succeeds when handshake allowed images.
    let img_path = h.work.join("pixel.png");
    std::fs::write(&img_path, b"\x89PNG\r\n\x1a\nfake").unwrap();
    let mut req_img = h.request("t-err", "with-image", Some(&native_id), AccessMode::Ask);
    req_img.files = vec![TurnFile {
        path: img_path.clone(),
        name: "pixel.png".to_owned(),
        mime: "image/png".to_owned(),
    }];
    assert_eq!(
        provider.run_turn(&req_img, &RecordingSink::new(), &Stop::new()),
        TurnEnd::Completed
    );
    let last_prompt = h
        .sent()
        .into_iter()
        .rev()
        .find(|m| m["method"] == "session/prompt")
        .unwrap();
    // The text block exactly as written, then the image block with its base64 bytes.
    assert_eq!(
        last_prompt["params"]["prompt"],
        json!([
            { "type": "text", "text": "with-image" },
            {
                "type": "image",
                "mimeType": "image/png",
                "data": base64::engine::general_purpose::STANDARD
                    .encode(b"\x89PNG\r\n\x1a\nfake"),
            },
        ])
    );
    // The handshake said prompts take images, so the capabilities say so now.
    let caps = provider.capabilities();
    assert!(caps.images);
    assert_eq!(caps.image_max_bytes, 5 * 1024 * 1024);
    // A turn without images sends the text block alone, as before.
    let plain = h
        .sent()
        .into_iter()
        .filter(|m| m["method"] == "session/prompt")
        .find(|m| m["params"]["prompt"][0]["text"] != "with-image")
        .expect("an earlier prompt without images");
    assert_eq!(plain["params"]["prompt"].as_array().unwrap().len(), 1);
    assert_eq!(plain["params"]["prompt"][0]["type"], "text");

    provider.shutdown();

    // When the handshake says prompts take NO images: images are offered until then, the turn
    // that carries some fails with the sentence for an agent that takes none, before anything
    // beyond `initialize` is sent, and from then on images are withdrawn.
    let h_no_img = Harness::new();
    let mut env_no_img = h_no_img.env();
    env_no_img.insert("AGY_TEST_NO_IMAGES".to_owned(), "1".to_owned());
    let p_no_img = h_no_img.provider_with_env(
        env_no_img,
        Duration::from_millis(300),
        Duration::from_secs(120),
    );
    assert!(p_no_img.capabilities().images);
    // Told when the handshake withdraws images, once.
    let told_no = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&told_no);
    p_no_img.on_capabilities_changed(Arc::new(move || {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    let mut req_no_img = h_no_img.request("t-no-img", "see image", None, AccessMode::Ask);
    req_no_img.files = vec![TurnFile {
        path: img_path,
        name: "pixel.png".to_owned(),
        mime: "image/png".to_owned(),
    }];
    let end_no_img = p_no_img.run_turn(&req_no_img, &RecordingSink::new(), &Stop::new());
    match end_no_img {
        TurnEnd::Failed(f) => {
            assert_eq!(f.text, "Antigravity does not take images.");
            assert_eq!(f.class, FailureClass::Provider);
        }
        other => panic!("expected a failure, got {other:?}"),
    }
    let methods: Vec<Value> = h_no_img
        .sent()
        .iter()
        .filter_map(|m| m.get("method").cloned())
        .collect();
    assert_eq!(methods, vec![json!("initialize")], "{methods:?}");
    assert!(!p_no_img.capabilities().images);
    assert_eq!(p_no_img.capabilities().image_max_bytes, 0);
    assert_eq!(told_no.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(told_yes.load(std::sync::atomic::Ordering::SeqCst), 0);
    // A turn without images still runs on that process.
    let plain_no_img = h_no_img.request("t-no-img", "hello", None, AccessMode::Ask);
    assert_eq!(
        p_no_img.run_turn(&plain_no_img, &RecordingSink::new(), &Stop::new()),
        TurnEnd::Completed
    );
    assert_eq!(told_no.load(std::sync::atomic::Ordering::SeqCst), 1);
    p_no_img.shutdown();

    // When the agent refuses a mode, the turn fails with its reason and never falls back.
    let h_refuse_mode = Harness::new();
    let mut env_refuse = h_refuse_mode.env();
    env_refuse.insert("AGY_TEST_REFUSE_MODE".to_owned(), "auto".to_owned());
    let p_refuse = h_refuse_mode.provider_with_env(
        env_refuse,
        Duration::from_millis(300),
        Duration::from_secs(120),
    );
    let end_mode = p_refuse.run_turn(
        &h_refuse_mode.request("t-refuse-mode", "hello", None, AccessMode::Auto),
        &RecordingSink::new(),
        &Stop::new(),
    );
    match end_mode {
        TurnEnd::Failed(f) => {
            assert_eq!(f.class, FailureClass::Provider);
            assert!(f.text.contains("Mode not allowed: auto"), "{}", f.text);
        }
        other => panic!("expected Failed on mode refusal, got {other:?}"),
    }
    assert!(
        !h_refuse_mode
            .sent()
            .iter()
            .any(|m| m["method"] == "session/prompt")
    );
    p_refuse.shutdown();
}

#[test]
fn a_session_is_opened_with_the_server_through_which_its_agent_gives_work() {
    let h = Harness::new();
    let provider = h.provider();
    let mut request = h.request("t-agents", "hello", None, AccessMode::Edit);
    request.agents = Some(AgentsServer {
        command: "/opt/relay".into(),
        dir: "/calls".into(),
    });
    assert_eq!(
        provider.run_turn(&request, &RecordingSink::new(), &Stop::new()),
        TurnEnd::Completed
    );
    let sent = h.sent();
    let opened = sent.iter().find(|m| m["method"] == "session/new").unwrap();
    assert_eq!(
        opened["params"]["mcpServers"],
        json!([{
            "name": "relay_agents",
            "command": "/opt/relay",
            "args": ["__agents"],
            "env": [
                { "name": "RELAY_AGENTS_DIR", "value": "/calls" },
                { "name": "RELAY_AGENTS_HOST_PID", "value": std::process::id().to_string() },
            ],
        }])
    );
}

#[test]
fn mode_transitions_session_reuse_model_switching_and_full_access_restart() {
    let h = Harness::new();
    let provider = h.provider();

    // Turn 1: `read` -> `session/new` + `session/set_mode("plan")`.
    let sink1 = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("t-modes", "turn1", None, AccessMode::Read),
            &sink1,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let native_id = sink1
        .recorded()
        .into_iter()
        .find_map(|e| match e {
            Recorded::NativeId(id) => Some(id),
            _ => None,
        })
        .unwrap();

    // Turn 2: `edit` on the same thread -> NO second `session/new`, NO `session/resume`,
    // calls `session/set_mode("accept-edits")`. Also set model equal to current (`gemini-4-neon-high`)
    // so `session/set_model` is NOT called.
    let mut req2 = h.request("t-modes", "turn2", Some(&native_id), AccessMode::Edit);
    req2.options.model = Some("gemini-4-neon-high".to_owned());
    assert_eq!(
        provider.run_turn(&req2, &RecordingSink::new(), &Stop::new()),
        TurnEnd::Completed
    );

    // Turn 3: `edit` again with a DIFFERENT model -> `session/set_mode` again (every prompt makes
    // sure of its mode), calls `session/set_model` once.
    let mut req3 = h.request("t-modes", "turn3", Some(&native_id), AccessMode::Edit);
    req3.options.model = Some("gemini-4-neon-low".to_owned());
    assert_eq!(
        provider.run_turn(&req3, &RecordingSink::new(), &Stop::new()),
        TurnEnd::Completed
    );

    let sent = h.sent();
    let new_calls: Vec<_> = sent
        .iter()
        .filter(|m| m["method"] == "session/new")
        .collect();
    let resume_calls: Vec<_> = sent
        .iter()
        .filter(|m| m["method"] == "session/resume")
        .collect();
    let mode_calls: Vec<&str> = sent
        .iter()
        .filter(|m| m["method"] == "session/set_mode")
        .map(|m| m["params"]["modeId"].as_str().unwrap())
        .collect();
    let model_calls: Vec<&str> = sent
        .iter()
        .filter(|m| m["method"] == "session/set_model")
        .map(|m| m["params"]["modelId"].as_str().unwrap())
        .collect();

    assert_eq!(
        new_calls.len(),
        1,
        "second turn must not create a new session"
    );
    assert_eq!(resume_calls.len(), 0);
    assert_eq!(
        mode_calls,
        vec!["plan", "accept-edits", "accept-edits"],
        "every turn must set its mode before the prompt"
    );
    assert_eq!(model_calls, vec!["gemini-4-neon-low"]);
    assert_eq!(h.launches().len(), 1);
    assert_eq!(h.launches()[0]["args"], json!(["acp", "--sandbox"]));

    // Now test `ask` -> `full` -> `ask` on a fresh thread:
    // `ask` uses `--sandbox` in the session's starting mode;
    // `full` ends the `--sandbox` process, starts `--dangerously-skip-permissions`, and resumes!
    let h_full = Harness::new();
    let p_full = h_full.provider();

    let sink_ask = RecordingSink::new();
    assert_eq!(
        p_full.run_turn(
            &h_full.request("t-full", "ask-turn", None, AccessMode::Ask),
            &sink_ask,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let full_sid = sink_ask
        .recorded()
        .into_iter()
        .find_map(|e| match e {
            Recorded::NativeId(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let first_pid = h_full.pids()[0].clone();

    assert_eq!(
        p_full.run_turn(
            &h_full.request("t-full", "full-turn", Some(&full_sid), AccessMode::Full),
            &RecordingSink::new(),
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let deadline = Instant::now() + WAIT;
    while process_alive(&first_pid) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !process_alive(&first_pid),
        "crossing to `full` must end the `--sandbox` process"
    );

    // Going back to `ask` restarts with `--sandbox` and resumes again.
    assert_eq!(
        p_full.run_turn(
            &h_full.request("t-full", "back-to-ask", Some(&full_sid), AccessMode::Ask),
            &RecordingSink::new(),
            &Stop::new()
        ),
        TurnEnd::Completed
    );

    let launches = h_full.launches();
    assert_eq!(launches.len(), 3);
    assert_eq!(launches[0]["args"], json!(["acp", "--sandbox"]));
    assert_eq!(
        launches[1]["args"],
        json!(["acp", "--dangerously-skip-permissions"])
    );
    assert_eq!(launches[2]["args"], json!(["acp", "--sandbox"]));

    let sent_full = h_full.sent();
    let resumed: Vec<_> = sent_full
        .iter()
        .filter(|m| m["method"] == "session/resume" && m["params"]["sessionId"] == full_sid)
        .collect();
    assert_eq!(resumed.len(), 2);
    // `ask` and `full` both run in the starting mode `default`, set before every prompt.
    let full_modes: Vec<&str> = sent_full
        .iter()
        .filter(|m| m["method"] == "session/set_mode")
        .map(|m| m["params"]["modeId"].as_str().unwrap())
        .collect();
    assert_eq!(full_modes, vec!["default", "default", "default"]);
    // The new session's starting mode is kept with the thread as its ask mode.
    assert!(
        sink_ask
            .recorded()
            .iter()
            .any(|e| matches!(e, Recorded::NativeRecord(r) if r == r#"{"askMode":"default"}"#))
    );

    p_full.shutdown();
    provider.shutdown();
}

fn mode_calls_and_prompt(sent: &[Value]) -> (Vec<String>, Option<usize>, Option<usize>) {
    let modes = sent
        .iter()
        .filter(|m| m["method"] == "session/set_mode")
        .map(|m| m["params"]["modeId"].as_str().unwrap().to_owned())
        .collect();
    let last_mode = sent.iter().rposition(|m| m["method"] == "session/set_mode");
    let prompt = sent.iter().position(|m| m["method"] == "session/prompt");
    (modes, last_mode, prompt)
}

#[test]
fn ask_runs_in_the_kept_ask_mode_and_a_mode_the_agent_did_not_switch_to_is_refused() {
    // 1. A resumed session that reports `auto`, and a turn in `ask`: the kept ask mode is set
    //    before the prompt.
    let h = Harness::new();
    let mut env = h.env();
    env.insert("AGY_TEST_RESUME_MODE".to_owned(), "auto".to_owned());
    let provider = h.provider_with_env(env, Duration::from_millis(300), Duration::from_secs(120));
    let mut req = h.request("t-kept", "hello", Some("agy-old-1"), AccessMode::Ask);
    req.native_record = Some(r#"{"askMode":"default"}"#.to_owned());
    let sink = RecordingSink::new();
    assert_eq!(
        provider.run_turn(&req, &sink, &Stop::new()),
        TurnEnd::Completed
    );
    let (modes, last_mode, prompt) = mode_calls_and_prompt(&h.sent());
    assert_eq!(modes, vec!["default"]);
    assert!(last_mode.unwrap() < prompt.unwrap());
    assert!(
        !sink
            .recorded()
            .iter()
            .any(|e| matches!(e, Recorded::NativeRecord(_)))
    );
    provider.shutdown();

    // 2. The same for a thread made before the record existed: the mode the agent marks as
    //    default is taken and kept from now on.
    let h = Harness::new();
    let mut env = h.env();
    env.insert("AGY_TEST_RESUME_MODE".to_owned(), "auto".to_owned());
    let provider = h.provider_with_env(env, Duration::from_millis(300), Duration::from_secs(120));
    let sink = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("t-old", "hello", Some("agy-old-2"), AccessMode::Ask),
            &sink,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let (modes, last_mode, prompt) = mode_calls_and_prompt(&h.sent());
    assert_eq!(modes, vec!["default"]);
    assert!(last_mode.unwrap() < prompt.unwrap());
    assert!(
        sink.recorded()
            .iter()
            .any(|e| matches!(e, Recorded::NativeRecord(r) if r == r#"{"askMode":"default"}"#))
    );
    provider.shutdown();

    // 3. Without a record and without a mode the agent marks as default, an `ask` turn fails
    //    and nothing is prompted.
    let h = Harness::new();
    let mut env = h.env();
    env.insert("AGY_TEST_RESUME_MODE".to_owned(), "auto".to_owned());
    env.insert("AGY_TEST_NO_DEFAULT_MODE".to_owned(), "1".to_owned());
    let provider = h.provider_with_env(env, Duration::from_millis(300), Duration::from_secs(120));
    match provider.run_turn(
        &h.request("t-unknown", "hello", Some("agy-old-3"), AccessMode::Ask),
        &RecordingSink::new(),
        &Stop::new(),
    ) {
        TurnEnd::Failed(failure) => {
            assert_eq!(failure.class, FailureClass::Provider);
            assert_eq!(
                failure.text,
                "Relay could not tell which Antigravity mode asks before acting, so the turn did not start."
            );
        }
        other => panic!("expected failure, got {other:?}"),
    }
    let (modes, _, prompt) = mode_calls_and_prompt(&h.sent());
    assert!(modes.is_empty());
    assert_eq!(prompt, None);
    provider.shutdown();

    // 4. `session/set_mode` answered with another mode: the turn fails and nothing is prompted.
    let h = Harness::new();
    let mut env = h.env();
    env.insert("AGY_TEST_SWITCH_TO".to_owned(), "auto".to_owned());
    let provider = h.provider_with_env(env, Duration::from_millis(300), Duration::from_secs(120));
    match provider.run_turn(
        &h.request("t-switch", "hello", None, AccessMode::Ask),
        &RecordingSink::new(),
        &Stop::new(),
    ) {
        TurnEnd::Failed(failure) => {
            assert_eq!(failure.class, FailureClass::Provider);
            assert_eq!(
                failure.text,
                "Antigravity did not switch to the access mode you chose."
            );
        }
        other => panic!("expected failure, got {other:?}"),
    }
    let (modes, _, prompt) = mode_calls_and_prompt(&h.sent());
    assert_eq!(modes, vec!["default"]);
    assert_eq!(prompt, None);
    provider.shutdown();
}

#[test]
fn a_new_session_is_ask_first_only_in_the_agents_own_asking_mode_and_a_silent_switch_is_checked() {
    let provider_for = |h: &Harness, vars: &[(&str, &str)]| {
        let mut env = h.env();
        for (key, value) in vars {
            env.insert((*key).to_owned(), (*value).to_owned());
        }
        h.provider_with_env(env, Duration::from_millis(300), Duration::from_secs(120))
    };
    let failure_text = |end: TurnEnd| match end {
        TurnEnd::Failed(failure) => {
            assert_eq!(failure.class, FailureClass::Provider);
            failure.text
        }
        other => panic!("expected failure, got {other:?}"),
    };

    // 1. A new session that starts in `auto`: that is not the mode the agent marks as its
    //    default, so `ask` runs in the marked one, which is what the thread keeps.
    let h = Harness::new();
    let provider = provider_for(&h, &[("AGY_TEST_NEW_MODE", "auto")]);
    let sink = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("t-new-auto", "hello", None, AccessMode::Ask),
            &sink,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let (modes, last_mode, prompt) = mode_calls_and_prompt(&h.sent());
    assert_eq!(modes, vec!["default"]);
    assert!(last_mode.unwrap() < prompt.unwrap());
    assert!(
        sink.recorded()
            .iter()
            .any(|e| matches!(e, Recorded::NativeRecord(r) if r == r#"{"askMode":"default"}"#))
    );
    provider.shutdown();

    // 2. A new session whose starting mode the agent does not mark as its default, with no mode
    //    marked: nothing is taken for `ask`, and nothing is prompted.
    let h = Harness::new();
    let provider = provider_for(&h, &[("AGY_TEST_NO_DEFAULT_MODE", "1")]);
    let sink = RecordingSink::new();
    assert_eq!(
        failure_text(provider.run_turn(
            &h.request("t-new-unmarked", "hello", None, AccessMode::Ask),
            &sink,
            &Stop::new()
        )),
        "Relay could not tell which Antigravity mode asks before acting, so the turn did not start."
    );
    let (modes, _, prompt) = mode_calls_and_prompt(&h.sent());
    assert!(modes.is_empty());
    assert_eq!(prompt, None);
    assert!(
        !sink
            .recorded()
            .iter()
            .any(|e| matches!(e, Recorded::NativeRecord(_)))
    );
    provider.shutdown();

    // 3. `session/set_mode` answers without a notice: a session the agent last said is in that
    //    mode goes on; any other waits for the notice once more and fails without it.
    let h = Harness::new();
    let provider = provider_for(&h, &[("AGY_TEST_SILENT_MODE", "1")]);
    assert_eq!(
        provider.run_turn(
            &h.request("t-silent-ask", "hello", None, AccessMode::Ask),
            &RecordingSink::new(),
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let started = Instant::now();
    assert_eq!(
        failure_text(provider.run_turn(
            &h.request("t-silent-edit", "hello", None, AccessMode::Edit),
            &RecordingSink::new(),
            &Stop::new()
        )),
        "Antigravity did not say that it switched to the access mode you chose, so the turn did not start."
    );
    assert!(started.elapsed() >= Duration::from_secs(2));
    let sent = h.sent();
    let prompts = sent
        .iter()
        .filter(|m| m["method"] == "session/prompt")
        .count();
    assert_eq!(prompts, 1, "only the first turn was prompted");
    assert!(
        sent.iter()
            .any(|m| m["method"] == "session/set_mode" && m["params"]["modeId"] == "accept-edits")
    );
    provider.shutdown();
}

#[test]
fn stop_ends_a_turn_whose_prompt_the_agent_never_reads() {
    let h = Harness::new();
    let _reap = AgyReaper(&h);
    let mut env = h.env();
    env.insert("AGY_TEST_DEAF".to_owned(), "1".to_owned());
    let provider =
        Arc::new(h.provider_with_env(env, Duration::from_millis(300), Duration::from_secs(120)));
    let stop = Stop::new();
    // Larger than a pipe holds: the write of `session/prompt` cannot finish.
    let req = h.request(
        "t-deaf",
        &format!("large {}", "x".repeat(4 << 20)),
        None,
        AccessMode::Ask,
    );
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let prov = Arc::clone(&provider);
    let turn_stop = stop.clone();
    thread::spawn(move || {
        let _ = done_tx.send(prov.run_turn(&req, &RecordingSink::new(), &turn_stop));
    });
    let deadline = Instant::now() + WAIT;
    while !h.sent().iter().any(|m| m["method"] == "session/set_mode") {
        assert!(Instant::now() < deadline, "session/set_mode was never sent");
        thread::sleep(Duration::from_millis(20));
    }
    thread::sleep(Duration::from_millis(300));
    assert!(done_rx.try_recv().is_err(), "the turn ended before Stop");

    let started = Instant::now();
    stop.set();
    let end = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("Stop was held up by the write to the agent");
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    let pids = h.pids();
    let reap = Instant::now() + Duration::from_secs(5);
    while Instant::now() < reap && pids.iter().any(|p| process_alive(p)) {
        thread::sleep(Duration::from_millis(25));
    }
    assert!(pids.iter().all(|p| !process_alive(p)), "{pids:?}");
    provider.shutdown();
}

#[test]
fn idle_timeout_ends_per_thread_process_and_next_turn_resumes() {
    let h = Harness::new();
    let provider = h.provider_with_env(
        h.env(),
        Duration::from_millis(300),
        Duration::from_millis(120),
    );

    let sink1 = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("t-idle", "hello", None, AccessMode::Ask),
            &sink1,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let sid = sink1
        .recorded()
        .into_iter()
        .find_map(|e| match e {
            Recorded::NativeId(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let pid1 = h.pids()[0].clone();

    let deadline = Instant::now() + WAIT;
    while process_alive(&pid1) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!process_alive(&pid1), "idle process must be reaped");

    assert_eq!(
        provider.run_turn(
            &h.request("t-idle", "again", Some(&sid), AccessMode::Ask),
            &RecordingSink::new(),
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    assert_eq!(h.pids().len(), 2);
    assert!(
        h.sent()
            .iter()
            .any(|m| m["method"] == "session/resume" && m["params"]["sessionId"] == sid)
    );

    provider.shutdown();
}

/// Kills every `agy` process and the background command the stand-in started when dropped, so
/// a failed assertion leaves nothing running.
struct AgyReaper<'a>(&'a Harness);

impl Drop for AgyReaper<'_> {
    fn drop(&mut self) {
        let child = std::fs::read_to_string(&self.0.child_pid_file).unwrap_or_default();
        for pid in self
            .0
            .pids()
            .into_iter()
            .chain(Some(child.trim().to_owned()).filter(|p| !p.is_empty()))
        {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-9", &pid])
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

#[test]
fn forget_thread_ends_that_threads_process_and_its_background_command_and_no_other() {
    let h = Harness::new();
    let _reap = AgyReaper(&h);
    let provider = h.provider();

    let sink_a = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("t-a", "bg-child", None, AccessMode::Ask),
            &sink_a,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let sink_b = RecordingSink::new();
    assert_eq!(
        provider.run_turn(
            &h.request("t-b", "hello", None, AccessMode::Ask),
            &sink_b,
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    let native = |sink: &RecordingSink| {
        sink.recorded()
            .into_iter()
            .find_map(|e| match e {
                Recorded::NativeId(id) => Some(id),
                _ => None,
            })
            .unwrap()
    };
    let (sid_a, sid_b) = (native(&sink_a), native(&sink_b));
    assert_ne!(sid_a, sid_b);
    let pids = h.pids();
    assert_eq!(pids.len(), 2);
    let child = std::fs::read_to_string(&h.child_pid_file).unwrap();
    assert!(process_alive(&pids[0]) && process_alive(&pids[1]));
    assert!(process_alive(&child));

    // An id no process holds changes nothing.
    provider.forget_thread("agy-sess-unknown");
    thread::sleep(Duration::from_millis(100));
    assert!(process_alive(&pids[0]) && process_alive(&pids[1]));

    // Without waiting for the idle limit: thread a's process ends, and with its process group
    // the command it left running; thread b's process stays.
    provider.forget_thread(&sid_a);
    let deadline = Instant::now() + Duration::from_secs(5);
    while (process_alive(&pids[0]) || process_alive(&child)) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!process_alive(&pids[0]), "thread a's process must end");
    assert!(
        !process_alive(&child),
        "a command in its process group must end with it"
    );
    assert!(process_alive(&pids[1]), "thread b's process must stay");

    // Thread b still runs on its process.
    assert_eq!(
        provider.run_turn(
            &h.request("t-b", "again", Some(&sid_b), AccessMode::Ask),
            &RecordingSink::new(),
            &Stop::new()
        ),
        TurnEnd::Completed
    );
    assert_eq!(h.pids().len(), 2);
    provider.shutdown();
}

#[test]
fn engine_end_to_end_persists_antigravity_items_and_enforces_approval_size_limit() {
    let h = Harness::new();
    let store_dir = tempfile::tempdir().unwrap();
    let store = Store::open(store_dir.path(), LockBy::Cli).unwrap();

    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Antigravity, Arc::new(h.provider()));
    let engine = Engine::new(store, providers).unwrap();

    let project = engine.add_project(&h.work).unwrap();
    let thread = engine
        .create_thread(NewThread {
            project_id: project.id,
            agent: Agent::Antigravity,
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
                id: "agy-e2e-1".to_owned(),
                text: "e2e".to_owned(),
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

    // Wait for the approval item and answer with `allow-once`.
    let deadline = Instant::now() + WAIT;
    let approval_item_id = loop {
        assert!(Instant::now() < deadline, "timed out waiting for approval");
        let snap = engine
            .call(&Caller::Desktop, "thread.open", json!({ "id": thread.id }))
            .unwrap();
        if let Some(item) = snap["items"]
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

    // Wait for turn completion.
    let deadline = Instant::now() + WAIT;
    let snapshot = loop {
        assert!(Instant::now() < deadline, "timed out waiting for idle");
        let snap = engine
            .call(&Caller::Desktop, "thread.open", json!({ "id": thread.id }))
            .unwrap();
        if snap["thread"]["state"] == "idle" {
            break snap;
        }
        thread::sleep(Duration::from_millis(15));
    };

    assert!(
        snapshot["thread"]["nativeId"]
            .as_str()
            .is_some_and(|s| s.starts_with("agy-sess-"))
    );
    assert_eq!(snapshot["thread"]["title"], "Antigravity E2E");

    let items = snapshot["items"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|i| i["type"] == "user-message" && i["clientMsgId"] == "agy-e2e-1")
    );
    assert!(items.iter().any(|i| {
        i["type"] == "reasoning" && i["text"] == "Planning the edit." && i["status"] == "completed"
    }));
    assert!(items.iter().any(|i| {
        i["type"] == "plan"
            && i["entries"][0]["text"] == "Patch greeting"
            && i["entries"][0]["status"] == "completed"
    }));
    assert!(items.iter().any(|i| {
        i["type"] == "tool-call"
            && i["tool"] == "edit"
            && i["status"] == "completed"
            && i["output"] == "Edited hello.txt"
            && i["diffs"][0]["path"] == "hello.txt"
            && i["diffs"][0]["added"] == 2
            && i["diffs"][0]["removed"] == 1
    }));
    assert!(items.iter().any(|i| {
        i["type"] == "approval"
            && i["tool"] == "Edit hello.txt"
            && i["decision"] == "allow-once"
            && i["status"] == "completed"
    }));
    assert!(items.iter().any(|i| {
        i["type"] == "assistant-message" && i["text"] == "All done!" && i["status"] == "completed"
    }));
    assert!(items.iter().any(|i| {
        i["type"] == "turn-summary"
            && i["files"][0] == "hello.txt"
            && i["usage"]["contextUsed"] == 2048
            && i["usage"]["contextSize"] == 1_048_576
    }));

    // Second turn on the same thread: an oversized approval action (> 64 KiB) must be passed
    // unshortened by the provider so the engine refuses it automatically without asking.
    engine
        .send(
            &thread.id,
            NewMessage {
                id: "agy-e2e-2".to_owned(),
                text: "permission-huge".to_owned(),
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

    let deadline = Instant::now() + WAIT;
    let snap2 = loop {
        assert!(Instant::now() < deadline, "timed out waiting for turn 2");
        let snap = engine
            .call(&Caller::Desktop, "thread.open", json!({ "id": thread.id }))
            .unwrap();
        if snap["thread"]["state"] == "idle" && snap["thread"]["turn"] == 2 {
            break snap;
        }
        thread::sleep(Duration::from_millis(15));
    };
    let items2 = snap2["items"].as_array().unwrap();
    assert!(
        items2
            .iter()
            .any(|i| i["type"] == "notice" && i["code"] == "approval-not-shown")
    );
    assert!(items2.iter().any(|i| {
        i["type"] == "assistant-message"
            && i["text"] == "Huge outcome: opt-deny"
            && i["status"] == "completed"
    }));

    engine.shutdown();
}

// ---- Sessions started elsewhere (B4a) ----

/// A conversation as `sessions.json` keeps it, with `messages` alternating owner and agent.
fn stored_session(id: &str, cwd: &str, title: &str, updated: &str, messages: usize) -> Value {
    let history: Vec<Value> = (0..messages)
        .map(|n| {
            if n % 2 == 0 {
                json!({ "role": "user", "text": format!("ask {n}") })
            } else {
                json!({ "role": "assistant", "text": format!("answer {n}") })
            }
        })
        .collect();
    json!({ "sessionId": id, "cwd": cwd, "title": title, "updatedAt": updated, "history": history })
}

impl Harness {
    fn write_sessions(&self, sessions: &[Value]) {
        std::fs::write(
            self.root.join("sessions.json"),
            serde_json::to_string(sessions).unwrap(),
        )
        .unwrap();
    }
}

/// An RFC 3339 time `ago` seconds before now.
fn rfc3339_ago(ago: u64) -> String {
    let at = std::time::SystemTime::now() - Duration::from_secs(ago);
    let seconds = at.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[test]
fn sessions_started_elsewhere_are_listed_for_the_folder_only_and_read_back_in_order() {
    let h = Harness::new();
    let _reap = AgyReaper(&h);
    let work = h.work.to_string_lossy().into_owned();
    let other = h.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    h.write_sessions(&[
        stored_session(
            "agy-other",
            &other.to_string_lossy(),
            "Elsewhere",
            &rfc3339_ago(1),
            2,
        ),
        stored_session("agy-old", &work, "Old one", &rfc3339_ago(90_000), 2),
        stored_session("agy-untitled", &work, "", &rfc3339_ago(600), 2),
        stored_session("agy-live", &work, "  Running\n now ", &rfc3339_ago(5), 7),
        stored_session("agy-relative", "work", "Relative", &rfc3339_ago(5), 1),
    ]);
    let provider = h.provider();
    assert!(provider.capabilities().import);

    // Every page is read (the agent's order is not by time), then newest first.
    let all = provider.external_sessions(&h.work, 50).unwrap();
    let ids: Vec<&str> = all.iter().map(|s| s.native_id.as_str()).collect();
    assert_eq!(ids, ["agy-live", "agy-untitled", "agy-old"]);
    assert_eq!(all[0].title, "Running now");
    assert!(all[0].live);
    assert!(!all[1].live);
    // The agent gave no title: the page words it.
    assert_eq!(all[1].title, "");
    let two = provider.external_sessions(&h.work, 2).unwrap();
    assert_eq!(two.len(), 2);
    assert_eq!(two[1].native_id, "agy-untitled");
    let lists = h
        .sent()
        .into_iter()
        .filter(|m| m["method"] == "session/list")
        .count();
    assert_eq!(lists, 6, "three pages for each listing");

    assert!(
        provider
            .external_session(&h.work, "agy-old", None)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        provider
            .external_session(&h.work, "agy-other", None)
            .unwrap(),
        None
    );
    assert_eq!(
        provider
            .external_session(&h.work, "agy-old", Some("a"))
            .unwrap(),
        None
    );

    // The last messages, oldest first, put together from the pieces the agent sends again.
    let said = provider
        .external_messages(&h.work, "agy-live", None, 3)
        .unwrap();
    let said: Vec<(bool, &str)> = said
        .iter()
        .map(|m| (m.from_owner, m.text.as_str()))
        .collect();
    assert_eq!(
        said,
        [(true, "ask 4"), (false, "answer 5"), (true, "ask 6")]
    );
    assert!(
        provider
            .external_messages(&h.work, "agy-other", None, 3)
            .is_err()
    );
    // Nothing was opened for a turn: no `session/new`, no `session/resume`.
    assert!(
        h.sent()
            .iter()
            .all(|m| m["method"] != "session/new" && m["method"] != "session/resume")
    );
    provider.shutdown();
}

#[test]
fn an_imported_antigravity_session_continues_in_place_on_the_next_message() {
    let h = Harness::new();
    let _reap = AgyReaper(&h);
    let updated = rfc3339_ago(3_600);
    h.write_sessions(&[stored_session(
        "agy-import",
        &h.work.to_string_lossy(),
        "",
        &updated,
        3,
    )]);
    let store_dir = tempfile::tempdir().unwrap();
    let store = Store::open(store_dir.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Antigravity, Arc::new(h.provider()));
    let engine = Engine::new(store, providers).unwrap();
    let sub = engine.subscribe(Caller::Desktop);
    let project = engine.add_project(&h.work).unwrap();

    let thread = engine
        .call(
            &Caller::Desktop,
            "thread.import",
            json!({ "projectId": project.id, "agent": "antigravity", "nativeId": "agy-import" }),
        )
        .unwrap()["thread"]
        .clone();
    let thread: Thread = serde_json::from_value(thread).unwrap();
    // No title from the agent: the first words of the owner's first message.
    assert_eq!(thread.title, "ask 0");
    // Antigravity says only when the conversation last changed, and nothing of its messages:
    // that is the thread's time, and each message's; the notice is written now.
    let changed = relay_core::shared::types::js::date_parse(&updated) as i64;
    assert_eq!((thread.created_at, thread.updated_at), (changed, changed));
    let items = engine
        .with_store(|s| s.items(&thread.id, None, 50))
        .unwrap();
    let times: Vec<i64> = items.iter().map(|i| i.created_at).collect();
    assert_eq!(times[..3], [changed, changed, changed]);
    assert!(times[3] > changed, "{times:?}");
    let kinds: Vec<&str> = items.iter().map(|i| i.kind.tag()).collect();
    assert_eq!(
        kinds,
        [
            "user-message",
            "assistant-message",
            "user-message",
            "notice"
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
            assert_eq!(t.error, None);
            break;
        }
    }
    let sent = h.sent();
    assert!(sent.iter().all(|m| m["method"] != "session/new"));
    let resumed = sent
        .iter()
        .find(|m| m["method"] == "session/resume")
        .expect("the turn resumes the imported session");
    assert_eq!(resumed["params"]["sessionId"], "agy-import");
    assert_eq!(resumed["params"]["cwd"], h.work.to_string_lossy().as_ref());
    let prompt = sent
        .iter()
        .find(|m| m["method"] == "session/prompt")
        .unwrap();
    assert_eq!(prompt["params"]["sessionId"], "agy-import");
    engine.shutdown();
}

/// Runs against the real installed `agy` CLI on the signed-in account.
/// Only runs when explicitly invoked with `AGY_LIVE=1 ... -- --ignored`.
#[test]
#[ignore = "runs the real Antigravity CLI; set AGY_LIVE=1 to execute"]
fn live_antigravity_models_and_read_turn() {
    if std::env::var("AGY_LIVE").as_deref() != Ok("1") {
        return;
    }
    let env: Env = std::env::vars().collect();
    let exe = find_executable(&env, Agent::Antigravity.binary())
        .expect("agy CLI must be installed to run AGY_LIVE=1 test");
    let provider = AntigravityProvider::new(exe.clone(), provider_env(&env, &exe));

    let models = provider.models(None);
    assert!(
        !models.is_empty(),
        "expected non-empty models list from real Antigravity"
    );

    let folder = tempfile::tempdir().unwrap();
    let req = TurnRequest {
        thread: Thread {
            id: "live-agy-thread".to_owned(),
            project_id: "live-project".to_owned(),
            agent: Agent::Antigravity,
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
        message_id: "live-agy-msg-1".to_owned(),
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
