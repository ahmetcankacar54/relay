//! One Antigravity turn through `agy acp`, so that its permission requests can be answered.
//!
//! `agy acp` speaks the Agent Client Protocol: JSON-RPC, one message a line, over its stdin
//! and stdout. A turn is `initialize`, then `session/new` (or `session/resume` for a
//! conversation that exists), then one `session/prompt`. While the prompt runs the agent
//! sends `session/update` notifications (its text, its tool calls) and asks before it runs
//! a command or edits a file with a `session/request_permission` request, which is answered
//! from the owner's device through [`crate::approval::ask`].
//!
//! No client capability is advertised (`fs/*`, `terminal/*`): the agent then reads, writes
//! and runs commands with its own tools, which are the ones its sandbox and its permission
//! questions cover.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::approval::{ANSWER_TIMEOUT, ask};
use crate::delegate::{Live, Outcome, end, spawn_piped};

/// The protocol version this client speaks.
const PROTOCOL: u64 = 1;
/// How long each step before the prompt may take: starting, creating or opening a session.
const HANDSHAKE: Duration = Duration::from_secs(30);
/// How long the agent gets to exit by itself once its input is closed.
const GOODBYE: Duration = Duration::from_secs(2);
/// How often a wait looks at whether the turn must end.
const TICK: Duration = Duration::from_millis(100);
/// How much of the agent's error output is kept for an error message.
const ERROR_TAIL: usize = 800;
/// JSON-RPC's code for a method the other side does not have.
const METHOD_NOT_FOUND: i64 = -32601;

/// Why a request got no result.
enum Failed {
    /// The agent answered with an error.
    Refused { code: i64, message: String },
    /// The agent's output ended: it exited or crashed.
    Gone,
    /// The turn must end, or the step took too long.
    Stopped,
}

/// The agent's process and the two ends of the conversation with it.
struct Agent {
    child: Child,
    stdin: Option<ChildStdin>,
    /// Every JSON message the agent prints, in order; closed when its output ends.
    incoming: Receiver<Value>,
    /// The end of what it printed as errors.
    errors: Arc<Mutex<String>>,
    next_id: u64,
}

/// What a turn has gathered from the agent's updates so far.
#[derive(Default)]
struct Heard {
    /// The message the agent is writing, or the last one it wrote.
    message: String,
    /// The next piece of text starts a new message: a tool ran in between.
    closed: bool,
}

impl Agent {
    /// Starts `agy acp` in the turn's folder. The sandbox is the one the headless mode runs
    /// in, so an allowed command is still held to it; the other folders are the ones the
    /// headless mode is given too.
    fn start(live: &Live<'_>) -> Option<Agent> {
        let request = live.request;
        let mut args: Vec<String> = vec!["acp".into(), "--sandbox".into()];
        if request.out != request.cwd {
            let _ = std::fs::create_dir_all(&request.out);
            args.extend([
                "--add-dir".into(),
                request.out.to_string_lossy().into_owned(),
            ]);
        }
        for dir in &request.extra_dirs {
            args.extend(["--add-dir".into(), dir.to_string_lossy().into_owned()]);
        }
        let mut child = spawn_piped(live.exe, &args, &request.cwd, live.env.clone()).ok()?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            end(&mut child);
            return None;
        };
        let (send, incoming) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                // Anything that is not a message (a banner, a log line) is not for us.
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if send.send(message).is_err() {
                    break;
                }
            }
        });
        let errors = Arc::new(Mutex::new(String::new()));
        let kept = Arc::clone(&errors);
        std::thread::spawn(move || {
            let mut stderr = stderr;
            let mut buffer = [0u8; 4096];
            while let Ok(read) = stderr.read(&mut buffer) {
                if read == 0 {
                    break;
                }
                let Ok(mut kept) = kept.lock() else { break };
                kept.push_str(&String::from_utf8_lossy(&buffer[..read]));
                if kept.len() > ERROR_TAIL * 4 {
                    *kept = tail(&kept, ERROR_TAIL);
                }
            }
        });
        Some(Agent {
            child,
            stdin: Some(stdin),
            incoming,
            errors,
            next_id: 0,
        })
    }

    /// Writes one message as one line. False when the agent no longer reads.
    fn write(&mut self, message: &Value) -> bool {
        let Some(stdin) = self.stdin.as_mut() else {
            return false;
        };
        let mut line = message.to_string();
        line.push('\n');
        stdin.write_all(line.as_bytes()).is_ok() && stdin.flush().is_ok()
    }

    /// Sends a request and waits for its result. Everything else the agent sends meanwhile
    /// goes to `other`. `limit` bounds the wait; `stopped` ends it at once.
    fn call(
        &mut self,
        method: &str,
        params: Value,
        limit: Option<Duration>,
        stopped: &dyn Fn() -> bool,
        other: &mut dyn FnMut(&mut Agent, &Value),
    ) -> Result<Value, Failed> {
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if !self.write(&request) {
            return Err(Failed::Gone);
        }
        let deadline = limit.map(|limit| Instant::now() + limit);
        loop {
            if stopped() || deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Err(Failed::Stopped);
            }
            let message = match self.incoming.recv_timeout(TICK) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(Failed::Gone),
            };
            // A message with a method is the agent's own request or notification; one
            // without is an answer, and ours carries the id we sent.
            if message.get("method").is_some() {
                other(self, &message);
                continue;
            }
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                return Err(Failed::Refused {
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("the agent refused the request")
                        .to_string(),
                });
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    /// Answers a request of the agent's that this client has no method for.
    fn decline(&mut self, message: &Value) {
        let Some(id) = message.get("id").filter(|id| !id.is_null()) else {
            return;
        };
        let method = message["method"].as_str().unwrap_or_default();
        self.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": METHOD_NOT_FOUND, "message": format!("Method not found: {method}") },
        }));
    }

    /// Lets the agent exit by itself for a moment, so that it can finish writing the
    /// conversation down, then ends it and everything it started.
    fn finish(mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + GOODBYE;
        while Instant::now() < deadline && !matches!(self.child.try_wait(), Ok(Some(_))) {
            std::thread::sleep(Duration::from_millis(25));
        }
        end(&mut self.child);
    }

    /// Ends the agent now.
    fn kill(mut self) {
        end(&mut self.child);
    }
}

/// The last `max` bytes of `text`, cut at a character.
fn tail(text: &str, max: usize) -> String {
    let mut start = text.len().saturating_sub(max);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

/// What a tool call is about: the command it runs or the path it touches, else its title.
fn subject(call: &Value) -> String {
    const KEYS: &[&str] = &[
        "CommandLine",
        "command",
        "Path",
        "path",
        "AbsolutePath",
        "TargetFile",
        "file_path",
        "Url",
        "url",
        "Query",
        "query",
    ];
    let input = [&call["rawInput"], &call["args"]];
    let named = input
        .iter()
        .find_map(|input| KEYS.iter().find_map(|key| input.get(key)?.as_str()));
    let located = || call.pointer("/locations/0/path").and_then(Value::as_str);
    let title = || call.get("title").and_then(Value::as_str);
    named
        .or_else(located)
        .or_else(title)
        .unwrap_or_default()
        .to_string()
}

/// The name a tool call goes by: the tool's own name, else its title or its kind.
fn tool_name(call: &Value) -> String {
    ["name", "title", "kind"]
        .iter()
        .find_map(|key| call.get(key)?.as_str().filter(|name| !name.is_empty()))
        .unwrap_or("tool")
        .to_string()
}

/// The id of the option of `kinds` the agent offered, the first kind first.
fn option_of<'a>(options: &'a Value, kinds: &[&str]) -> Option<&'a Value> {
    let options = options.as_array()?;
    kinds.iter().find_map(|kind| {
        options
            .iter()
            .find(|option| option["kind"] == *kind)
            .map(|option| &option["optionId"])
    })
}

/// Asks the owner about one `session/request_permission` and answers the agent. A yes
/// picks the option that allows this one call, never one that allows the tool from now on;
/// everything else picks the agent's reject option, or cancels when it offered none.
fn permission(agent: &mut Agent, message: &Value, live: &Live<'_>) {
    let Some(id) = message.get("id").filter(|id| !id.is_null()) else {
        return;
    };
    let call = &message["params"]["toolCall"];
    let options = &message["params"]["options"];
    let allow = option_of(options, &["allow_once"]);
    let mut tool = tool_name(call);
    // The agent asks a second time when a command must leave the sandbox: say so, or the
    // owner sees the same question twice.
    if call.pointer("/rawInput/BypassSandbox") == Some(&Value::Bool(true)) {
        tool.push_str(" (outside the sandbox)");
    }
    let allowed = match (&live.request.approval_dir, allow) {
        (Some(dir), Some(_)) => {
            ask(dir, &tool, &subject(call), ANSWER_TIMEOUT, live.stopped) == Some(true)
        }
        _ => false,
    };
    let chosen = if allowed {
        allow
    } else {
        option_of(options, &["reject_once", "reject_always"])
    };
    let outcome = match chosen {
        Some(option) => json!({ "outcome": "selected", "optionId": option }),
        None => json!({ "outcome": "cancelled" }),
    };
    agent.write(&json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } }));
}

/// Takes one message the agent sent while the prompt runs.
fn during_prompt(
    agent: &mut Agent,
    message: &Value,
    live: &Live<'_>,
    session: &str,
    heard: &mut Heard,
) {
    match message["method"].as_str().unwrap_or_default() {
        "session/request_permission" => permission(agent, message, live),
        "session/update" if message["params"]["sessionId"] == session => {
            let update = &message["params"]["update"];
            match update["sessionUpdate"].as_str().unwrap_or_default() {
                "agent_message_chunk" => {
                    let Some(text) = update.pointer("/content/text").and_then(Value::as_str) else {
                        return;
                    };
                    if std::mem::take(&mut heard.closed) {
                        heard.message.clear();
                    }
                    heard.message.push_str(text);
                    if let Some(progress) = &live.request.progress {
                        progress("delta", text);
                    }
                }
                "tool_call" => {
                    heard.closed = !heard.message.is_empty();
                    if let Some(progress) = &live.request.progress {
                        let line = format!("{} {}", tool_name(update), subject(update));
                        let line: String = line.trim().chars().take(200).collect();
                        progress("tool", &line);
                    }
                }
                _ => {}
            }
        }
        _ => agent.decline(message),
    }
}

/// Runs one turn and waits for it. `None` means this way of running the agent is not
/// available here, and the caller falls back to the CLI's plain headless mode.
pub fn turn(live: &Live<'_>) -> Option<Outcome> {
    let request = live.request;
    let mut agent = Agent::start(live)?;
    // Before the prompt nothing the agent sends matters, except that a request of its own
    // must not be left waiting.
    let mut early = |agent: &mut Agent, message: &Value| agent.decline(message);
    let limit = Some(HANDSHAKE);

    let hello = json!({
        "protocolVersion": PROTOCOL,
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
        },
        "clientInfo": { "name": "relay", "version": env!("CARGO_PKG_VERSION") },
    });
    let Ok(greeting) = agent.call("initialize", hello, limit, live.stopped, &mut early) else {
        agent.kill();
        return None;
    };
    if greeting.get("protocolVersion").and_then(Value::as_u64) != Some(PROTOCOL) {
        agent.kill();
        return None;
    }

    let cwd = request.cwd.to_string_lossy();
    let opened = match &request.resume {
        // `session/resume` opens a conversation without sending its history again;
        // `session/load` sends it first, and those updates are dropped here.
        Some(id) => {
            let params = json!({ "sessionId": id, "cwd": cwd, "mcpServers": [] });
            match agent.call(
                "session/resume",
                params.clone(),
                limit,
                live.stopped,
                &mut early,
            ) {
                Err(Failed::Refused { .. }) => {
                    agent.call("session/load", params, limit, live.stopped, &mut early)
                }
                done => done,
            }
            .map(|_| id.clone())
        }
        None => {
            let params = json!({ "cwd": cwd, "mcpServers": [] });
            agent
                .call("session/new", params, limit, live.stopped, &mut early)
                .map(|made| made["sessionId"].as_str().unwrap_or_default().to_string())
        }
    };
    let session = match opened {
        Ok(session) if !session.is_empty() => session,
        // No session: the caller's headless mode says why, or works.
        _ => {
            agent.kill();
            return None;
        }
    };

    if let Some(model) = &request.model {
        let params = json!({ "sessionId": session, "modelId": model });
        match agent.call("session/set_model", params, limit, live.stopped, &mut early) {
            Ok(_) => {}
            // The model is not one of this account's: the turn must not quietly run on
            // another one.
            Err(Failed::Refused { code, message }) if code != METHOD_NOT_FOUND => {
                agent.kill();
                return Some(Outcome {
                    ok: false,
                    session,
                    response: String::new(),
                    error: Some(message),
                });
            }
            Err(_) => {
                agent.kill();
                return None;
            }
        }
    }

    let mut heard = Heard::default();
    let prompt = json!({
        "sessionId": session,
        "prompt": [{ "type": "text", "text": request.task }],
    });
    let answered = agent.call(
        "session/prompt",
        prompt,
        None,
        live.stopped,
        &mut |agent, message| during_prompt(agent, message, live, &session, &mut heard),
    );
    let response = heard.message.trim().to_string();
    let error = match answered {
        Ok(result) => {
            agent.finish();
            match result["stopReason"].as_str().unwrap_or_default() {
                "end_turn" if !response.is_empty() => None,
                "end_turn" => Some("The agent ended the turn without an answer.".to_string()),
                reason => Some(format!("The agent stopped early: {reason}.")),
            }
        }
        Err(Failed::Refused { message, .. }) => {
            agent.finish();
            Some(message)
        }
        Err(Failed::Gone) => {
            // Ended first: its last words are all written once it is gone.
            let errors = Arc::clone(&agent.errors);
            agent.kill();
            let said = errors
                .lock()
                .map(|kept| tail(kept.trim(), ERROR_TAIL))
                .unwrap_or_default();
            Some(if said.is_empty() {
                "agy acp ended before the turn was over.".to_string()
            } else {
                format!("agy acp ended before the turn was over: {said}")
            })
        }
        Err(Failed::Stopped) => {
            // Told first, so that the conversation is left as a cancelled turn.
            agent.write(&json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": session },
            }));
            agent.kill();
            Some("The turn was stopped before it finished.".to_string())
        }
    };
    Some(Outcome {
        ok: error.is_none(),
        session,
        response,
        error,
    })
}

/// The agent's own conversations on this computer, newest first, for `relay remote` to list.
/// Empty when they cannot be read.
pub fn sessions(_exe: &std::path::Path, _env: crate::io::Env) -> Vec<crate::delegate::Listed> {
    Vec::new()
}

/// The last messages of one of them, oldest first: who spoke ("user" or "assistant") and
/// what they said. `None` when it cannot be read.
pub fn transcript(
    _exe: &std::path::Path,
    _env: crate::io::Env,
    _id: &str,
) -> Option<Vec<(String, String)>> {
    None
}
