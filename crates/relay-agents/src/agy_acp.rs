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
//!
//! The same protocol reads the conversations the CLI keeps on this computer, for `relay
//! remote` to list and show: [`sessions`] is `session/list`, and [`transcript`] is
//! `session/load`, which sends a conversation's history again as `session/update`
//! notifications before it answers. Neither runs the model.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use crate::approval::{ANSWER_TIMEOUT, ask};
use crate::delegate::{Access, Listed, Live, Outcome, end, is_session_id, spawn_piped};
use crate::env::Env;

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
/// How long listing the conversations, or reading one, may take from start to end.
const READING: Duration = Duration::from_secs(20);
/// How many conversations a list holds.
const LISTED: usize = 100;
/// How many pages of `session/list` are read. The agent's order is not by time, so the
/// newest can be on any page; this only bounds an agent that never stops paging.
const PAGES: usize = 50;
/// How long a listed title may be, in characters.
const TITLE: usize = 120;
/// How many messages a transcript holds: the last ones.
const MESSAGES: usize = 60;
/// How long one message of a transcript may be, in characters.
const MESSAGE: usize = 12_000;
/// The longest line of the agent's output that is read; a longer one ends the reading, as if
/// the agent had gone.
const MAX_LINE: usize = 16 * 1024 * 1024;
/// How many messages of the agent's are read ahead of the one handled. A reader this far ahead
/// waits, which holds the agent back through its pipe.
const READ_AHEAD: usize = 64;
/// How many messages to the agent may wait to be written. A write past it fails, as to an agent
/// that no longer reads.
const WRITE_AHEAD: usize = 64;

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
    /// The lines for the thread that writes them to the agent's input, in order; dropping it
    /// closes that input once they are written.
    outgoing: Option<SyncSender<Vec<u8>>>,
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
    /// The permissions the agent asked for and was refused, as `tool` and `detail`.
    denied: Vec<Value>,
}

impl Agent {
    /// Starts `agy acp` in the turn's folder. The sandbox is the one the headless mode runs
    /// in, so an allowed command is still held to it; the other folders are the ones the
    /// headless mode is given too.
    fn start(live: &Live<'_>) -> Option<Agent> {
        let request = live.request;
        // Full access is the agent's own flag for it; everything else runs in the sandbox.
        let sandbox = if request.access == Some(Access::Full) {
            "--dangerously-skip-permissions"
        } else {
            "--sandbox"
        };
        let mut args: Vec<String> = vec!["acp".into(), sandbox.into()];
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
        let agent = Agent::spawn(live.exe, &args, &request.cwd, live.env.clone())?;
        if let Some(started) = live.started {
            started(agent.child.id());
        }
        Some(agent)
    }

    /// Starts the CLI in `cwd` and the two threads that read what it prints.
    fn spawn(exe: &Path, args: &[String], cwd: &Path, env: Env) -> Option<Agent> {
        let mut child = spawn_piped(exe, args, cwd, env).ok()?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            end(&mut child);
            return None;
        };
        let (send, incoming) = sync_channel(READ_AHEAD);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            loop {
                line.clear();
                match (&mut reader)
                    .take(MAX_LINE as u64 + 1)
                    .read_until(b'\n', &mut line)
                {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                // A line longer than any message is not read on: the agent counts as gone.
                if line.len() > MAX_LINE {
                    break;
                }
                // Anything that is not a message (a banner, a log line) is not for us.
                let Ok(message) = serde_json::from_slice::<Value>(&line) else {
                    continue;
                };
                if send.send(message).is_err() {
                    break;
                }
            }
        });
        // Written on a thread of its own, so a write to an agent that stopped reading holds
        // nobody: a call's time limit covers its write, and ending the agent ends the write.
        let (outgoing, lines) = sync_channel::<Vec<u8>>(WRITE_AHEAD);
        std::thread::spawn(move || {
            let mut stdin = stdin;
            for line in lines {
                if stdin.write_all(&line).and_then(|()| stdin.flush()).is_err() {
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
            outgoing: Some(outgoing),
            incoming,
            errors,
            next_id: 0,
        })
    }

    /// Hands one message, as one line, to the thread that writes it; it does not wait for the
    /// write. False when the agent no longer reads, or has [`WRITE_AHEAD`] messages unread.
    fn write(&mut self, message: &Value) -> bool {
        let Some(outgoing) = self.outgoing.as_ref() else {
            return false;
        };
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        match outgoing.try_send(line) {
            Ok(()) => true,
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
        }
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

    /// Says hello and gives back what the agent can do (`agentCapabilities`). An error when
    /// it does not answer, or speaks another version of the protocol.
    fn greet(
        &mut self,
        limit: Option<Duration>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Value, Failed> {
        let hello = json!({
            "protocolVersion": PROTOCOL,
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false,
            },
            "clientInfo": { "name": "relay", "version": env!("CARGO_PKG_VERSION") },
        });
        // Before a session exists nothing the agent sends matters, except that a request
        // of its own must not be left waiting.
        let mut early = |agent: &mut Agent, message: &Value| agent.decline(message);
        let greeting = self.call("initialize", hello, limit, stopped, &mut early)?;
        if greeting.get("protocolVersion").and_then(Value::as_u64) != Some(PROTOCOL) {
            return Err(Failed::Stopped);
        }
        Ok(greeting
            .get("agentCapabilities")
            .cloned()
            .unwrap_or(Value::Null))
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
        drop(self.outgoing.take());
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
    if let Some(known) = named.or_else(located) {
        return known.to_string();
    }
    // A tool this does not know: its arguments as they are, before the title the agent wrote.
    match input
        .iter()
        .find(|i| i.as_object().is_some_and(|o| !o.is_empty()))
    {
        Some(arguments) => serde_json::to_string_pretty(arguments).unwrap_or_default(),
        None => call
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    }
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
/// everything else picks the agent's reject option, or cancels when it offered none, and is
/// added to `denied`: with nobody to ask (no approval folder) every request is refused so.
fn permission(agent: &mut Agent, message: &Value, live: &Live<'_>, denied: &mut Vec<Value>) {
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
        denied.push(json!({ "tool": tool, "detail": subject(call) }));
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
        "session/request_permission" => permission(agent, message, live, &mut heard.denied),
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
/// The images of a request as prompt blocks. `None` when one cannot be read or is not a
/// kind the protocol names, so that the caller's other way of running the turn is used.
fn image_blocks(paths: &[String]) -> Option<Vec<Value>> {
    paths
        .iter()
        .map(|path| {
            let kind = match Path::new(path).extension()?.to_str()? {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "gif" => "image/gif",
                "webp" => "image/webp",
                _ => return None,
            };
            let bytes = std::fs::read(path).ok()?;
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            Some(json!({ "type": "image", "mimeType": kind, "data": data }))
        })
        .collect()
}

pub fn turn(live: &Live<'_>) -> Option<Outcome> {
    let images = image_blocks(&live.request.images)?;
    let request = live.request;
    let mut agent = Agent::start(live)?;
    // Before the prompt nothing the agent sends matters, except that a request of its own
    // must not be left waiting.
    let mut early = |agent: &mut Agent, message: &Value| agent.decline(message);
    let limit = Some(HANDSHAKE);

    if agent.greet(limit, live.stopped).is_err() {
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
                    denied: Vec::new(),
                });
            }
            Err(_) => {
                agent.kill();
                return None;
            }
        }
    }

    // A session that may change nothing runs in the agent's own plan mode; here there is
    // nobody to ask either, so any permission it still asks for is refused. The other
    // accesses are the agent's modes; asking about everything is its default.
    let mode = match (request.read_only, request.access) {
        (true, _) => Some("plan"),
        (_, Some(Access::Edit)) => Some("accept-edits"),
        (_, Some(Access::Auto)) => Some("auto"),
        _ => None,
    };
    if let Some(mode) = mode {
        let params = json!({ "sessionId": session, "modeId": mode });
        if agent
            .call("session/set_mode", params, limit, live.stopped, &mut early)
            .is_err()
        {
            agent.kill();
            return None;
        }
    }

    let mut heard = Heard::default();
    // The task is the owner's words and nothing else; an image goes beside it as an image.
    let mut blocks = vec![json!({ "type": "text", "text": request.task })];
    blocks.extend(images);
    let prompt = json!({ "sessionId": session, "prompt": blocks });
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
    // A refused permission means the task was not done as asked, whatever the agent said.
    let denied = std::mem::take(&mut heard.denied);
    Some(Outcome {
        ok: error.is_none() && denied.is_empty(),
        session,
        response,
        error,
        denied,
    })
}

/// An agent started only to read what the CLI keeps: no session is made, no prompt is sent.
struct Reader {
    agent: Agent,
    /// What the agent says it can do.
    can: Value,
    /// The empty folder it was started in, which is removed with it.
    dir: PathBuf,
    /// When the whole reading must be over.
    deadline: Instant,
}

impl Reader {
    /// Starts the agent in an empty folder of its own and says hello. The folder matters:
    /// for a conversation that has no folder the agent reports the one it was started in,
    /// and in a folder no conversation can be in, those are told apart from the real ones.
    fn open(exe: &Path, env: Env) -> Option<Reader> {
        let deadline = Instant::now() + READING;
        let dir = std::env::temp_dir().join(format!("relay-agy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).ok()?;
        // The agent reports its folder as the system names it, with links resolved.
        let dir = relay_core::fs_util::real_path(&dir).unwrap_or(dir);
        let Some(mut agent) = Agent::spawn(exe, &["acp".to_string()], &dir, env) else {
            let _ = std::fs::remove_dir_all(&dir);
            return None;
        };
        let left = deadline.saturating_duration_since(Instant::now());
        match agent.greet(Some(left), &|| false) {
            Ok(can) => Some(Reader {
                agent,
                can,
                dir,
                deadline,
            }),
            Err(_) => {
                agent.kill();
                let _ = std::fs::remove_dir_all(&dir);
                None
            }
        }
    }

    /// Sends a request and waits for its result, for as long as the reading still has.
    fn call(
        &mut self,
        method: &str,
        params: Value,
        other: &mut dyn FnMut(&mut Agent, &Value),
    ) -> Result<Value, Failed> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        self.agent
            .call(method, params, Some(left), &|| false, other)
    }

    /// Ends the agent: after a reading that worked it may exit by itself first, so that it
    /// closes its files; after one that did not it is not waited for.
    fn close(self, worked: bool) {
        if worked {
            self.agent.finish();
        } else {
            self.agent.kill();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Days from 1970-01-01 to a date of the Gregorian calendar.
fn days_to(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// Seconds since 1970 as an RFC 3339 time in UTC; empty for a year that takes no four digits.
fn stamp(seconds: i64) -> String {
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let of_era = shifted.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = (shifted_month + 2) % 12 + 1;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    if !(0..=9999).contains(&year) {
        return String::new();
    }
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// The seconds since 1970 of a written time: a date and a time of day, with or without
/// fractions of a second, in UTC unless it ends in an offset.
pub(crate) fn written_time(text: &str) -> Option<i64> {
    let text = text.trim();
    let bytes = text.as_bytes();
    if !text.is_ascii() || bytes.len() < 19 {
        return None;
    }
    let number = |from: usize, to: usize| {
        let digits = &text[from..to];
        digits
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| digits.parse::<i64>().ok())
            .flatten()
    };
    let marks = bytes[4] == b'-'
        && bytes[7] == b'-'
        && matches!(bytes[10], b'T' | b't' | b' ')
        && bytes[13] == b':'
        && bytes[16] == b':';
    if !marks {
        return None;
    }
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let zone = text[19..].trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match zone {
        "" | "Z" | "z" => 0,
        _ => {
            let sign = match zone.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let digits: String = zone[1..].chars().filter(|c| *c != ':').collect();
            if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let (hours, minutes) = digits.split_at(2);
            sign * (hours.parse::<i64>().ok()? * 3600 + minutes.parse::<i64>().ok()? * 60)
        }
    };
    Some(days_to(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// A time as the agent gave it, as an RFC 3339 time in UTC to the second: written out, or
/// counted from 1970 in seconds or milliseconds. Empty when it is neither.
fn utc(time: &Value) -> String {
    let seconds = match time {
        Value::String(text) => written_time(text),
        // Counted in seconds, a number this large is a year past 5000: it is milliseconds.
        Value::Number(number) => number.as_f64().map(|count| {
            if count.abs() >= 1e11 {
                (count / 1000.0) as i64
            } else {
                count as i64
            }
        }),
        _ => None,
    };
    seconds.map(stamp).unwrap_or_default()
}

/// One row of `session/list` as a conversation to show. `own` is the folder the agent was
/// started in, which it reports for a conversation that has none: such a conversation is
/// left out, since nobody could tell where it would continue.
fn listed(row: &Value, own: &Path) -> Option<Listed> {
    let id = row["sessionId"].as_str().filter(|id| !id.is_empty())?;
    let folder = row["cwd"].as_str()?;
    if !Path::new(folder).is_absolute() || Path::new(folder) == own {
        return None;
    }
    let title = row["title"].as_str().unwrap_or_default();
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(Listed {
        id: id.to_string(),
        folder: folder.to_string(),
        title: title.chars().take(TITLE).collect(),
        updated_at: utc(&row["updatedAt"]),
    })
}

/// The agent's own conversations on this computer, newest first, for `relay remote` to list.
/// Empty when they cannot be read.
pub fn sessions(exe: &Path, env: Env) -> Vec<Listed> {
    list(exe, env, &|_| true, LISTED).unwrap_or_default()
}

/// The conversations `keep` takes, newest first, at most `limit`: `keep` is asked before any
/// is left out for the limit. `None` when the list cannot be read whole.
pub(crate) fn list(
    exe: &Path,
    env: Env,
    keep: &dyn Fn(&Listed) -> bool,
    limit: usize,
) -> Option<Vec<Listed>> {
    let mut reader = Reader::open(exe, env)?;
    if reader
        .can
        .pointer("/sessionCapabilities/list")
        .is_none_or(Value::is_null)
    {
        reader.close(true);
        return None;
    }
    let mut rows: Vec<Listed> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut whole = false;
    for _ in 0..PAGES {
        let params = match &cursor {
            Some(cursor) => json!({ "cursor": cursor }),
            None => json!({}),
        };
        let mut meanwhile = |agent: &mut Agent, message: &Value| agent.decline(message);
        let Ok(page) = reader.call("session/list", params, &mut meanwhile) else {
            break;
        };
        for row in page["sessions"].as_array().into_iter().flatten() {
            if let Some(row) = listed(row, &reader.dir)
                && keep(&row)
                && !rows.iter().any(|known| known.id == row.id)
            {
                rows.push(row);
            }
        }
        cursor = page["nextCursor"]
            .as_str()
            .filter(|next| !next.is_empty())
            .map(str::to_string);
        if cursor.is_none() {
            whole = true;
            break;
        }
    }
    reader.close(whole);
    // The agent's order is not by time, so a part of the list could lack the newest ones
    // and still look whole: it is not shown.
    if !whole {
        return None;
    }
    // One format, so the order of the text is the order in time; no time sorts last.
    rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    rows.truncate(limit);
    Some(rows)
}

/// The messages of a conversation, put together from the updates the agent sends again
/// when it is loaded. Only the last ones are kept.
struct Replay {
    /// How many messages are kept: the last ones.
    most: usize,
    /// How many characters of each are kept.
    chars: usize,
    messages: VecDeque<(&'static str, String)>,
    /// How many characters the last message has.
    length: usize,
    /// The id the last message's pieces carried, when the agent gives one.
    piece_of: Option<String>,
    /// The next piece of text starts a new message: a step of the agent's came in between.
    closed: bool,
}

impl Replay {
    fn new(most: usize, chars: usize) -> Self {
        Self {
            most,
            chars,
            messages: VecDeque::new(),
            length: 0,
            piece_of: None,
            closed: false,
        }
    }

    /// Takes one `session/update`. Text of the user and of the agent is kept; the agent's
    /// thoughts and tool calls only end the message before them.
    fn take(&mut self, update: &Value) {
        let role = match update["sessionUpdate"].as_str().unwrap_or_default() {
            "user_message_chunk" => "user",
            "agent_message_chunk" => "assistant",
            "agent_thought_chunk" | "tool_call" => {
                self.closed = true;
                return;
            }
            _ => return,
        };
        let Some(text) = update.pointer("/content/text").and_then(Value::as_str) else {
            return;
        };
        let piece_of = update["messageId"].as_str().map(str::to_string);
        let same_speaker = self.messages.back().is_some_and(|(last, _)| *last == role);
        let same_message = match (&self.piece_of, &piece_of) {
            (Some(last), Some(this)) => last == this,
            _ => true,
        };
        if self.closed || !same_speaker || !same_message {
            if text.trim().is_empty() {
                return;
            }
            self.messages.push_back((role, String::new()));
            if self.messages.len() > self.most {
                self.messages.pop_front();
            }
            self.length = 0;
            self.closed = false;
        }
        self.piece_of = piece_of;
        let room = self.chars.saturating_sub(self.length);
        if let Some((_, message)) = self.messages.back_mut() {
            message.extend(text.chars().take(room));
            self.length += text.chars().take(room).count();
        }
    }

    /// The messages kept, oldest first.
    fn messages(self) -> Vec<(String, String)> {
        self.messages
            .into_iter()
            .map(|(role, text)| (role.to_string(), text.trim().to_string()))
            .collect()
    }
}

/// The last messages of one of them, oldest first: who spoke ("user" or "assistant") and
/// what they said. `None` when it cannot be read.
///
/// The conversation is loaded, not resumed with a prompt: the agent sends its history and
/// answers, and nothing is asked of the model or written to the conversation.
pub fn transcript(exe: &Path, env: Env, id: &str) -> Option<Vec<(String, String)>> {
    transcript_last(exe, env, id, MESSAGES, MESSAGE)
}

/// The same, at most the last `most` messages, each at most `chars` characters long.
pub(crate) fn transcript_last(
    exe: &Path,
    env: Env,
    id: &str,
    most: usize,
    chars: usize,
) -> Option<Vec<(String, String)>> {
    if !is_session_id(id) {
        return None;
    }
    let mut reader = Reader::open(exe, env)?;
    if reader.can["loadSession"] != true {
        reader.close(true);
        return None;
    }
    let mut replay = Replay::new(most, chars);
    // A folder must be named. The agent's own one is: the conversation keeps its folder,
    // and no turn runs here that would work in this one.
    let params = json!({
        "sessionId": id,
        "cwd": reader.dir.to_string_lossy(),
        "mcpServers": [],
    });
    let loaded = reader.call("session/load", params, &mut |agent, message| {
        if message["method"] != "session/update" {
            agent.decline(message);
        } else if message["params"]["sessionId"] == id {
            replay.take(&message["params"]["update"]);
        }
    });
    reader.close(loaded.is_ok());
    loaded.ok()?;
    Some(replay.messages())
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// A stand-in `agy` running `body` (Python), written to `dir` and runnable when this returns.
    fn stand_in(dir: &Path, body: &str) -> PathBuf {
        let exe = dir.join("agy");
        let script = format!(
            "#!/usr/bin/env python3\nimport json, sys, time\nif sys.argv[1:] == ['ready']:\n    sys.exit(0)\n{body}"
        );
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A process another test starts at the moment the file is written may hold it open for
        // writing until it runs its own program ("text file busy"): wait until it can be run.
        for _ in 0..100 {
            match std::process::Command::new(&exe).arg("ready").status() {
                Err(error) if error.raw_os_error() == Some(libc::ETXTBSY) => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => break,
            }
        }
        exe
    }

    fn env() -> Env {
        Env::from([(
            "PATH".to_owned(),
            "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".to_owned(),
        )])
    }

    #[test]
    fn a_call_to_an_agent_that_stopped_reading_ends_at_its_time_limit() {
        let dir = tempfile::tempdir().unwrap();
        // Thousands of requests that each want an answer, and not one line of them read: the
        // answers fill its input.
        let exe = stand_in(
            dir.path(),
            "for i in range(5000):\n    sys.stdout.write(json.dumps({'jsonrpc': '2.0', 'id': i, 'method': 'fs/read_text_file', 'params': {}}) + '\\n')\nsys.stdout.flush()\ntime.sleep(60)\n",
        );
        let mut agent = Agent::spawn(&exe, &["acp".to_owned()], dir.path(), env()).unwrap();
        let started = Instant::now();
        let answered = agent.call(
            "session/list",
            json!({}),
            Some(Duration::from_secs(1)),
            &|| false,
            &mut |agent, message| agent.decline(message),
        );
        assert!(matches!(answered, Err(Failed::Stopped)));
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        agent.kill();
    }

    #[test]
    fn a_line_longer_than_any_message_ends_the_reading() {
        let dir = tempfile::tempdir().unwrap();
        let exe = stand_in(
            dir.path(),
            &format!(
                "sys.stdout.write('x' * {})\nsys.stdout.flush()\ntime.sleep(60)\n",
                MAX_LINE + 10
            ),
        );
        let mut agent = Agent::spawn(&exe, &["acp".to_owned()], dir.path(), env()).unwrap();
        let answered = agent.call(
            "session/list",
            json!({}),
            Some(Duration::from_secs(30)),
            &|| false,
            &mut |agent, message| agent.decline(message),
        );
        assert!(matches!(answered, Err(Failed::Gone)));
        agent.kill();
    }
}
