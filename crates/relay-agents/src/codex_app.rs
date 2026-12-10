//! One Codex turn through `codex app-server`, so that Codex's approval requests can be answered.
//!
//! The app-server speaks JSON-RPC over its standard streams, one message a line: this client
//! starts it, opens or resumes a thread with the same sandbox `codex exec` is given, starts one
//! turn with the task as the user's words, and reads what the server reports until the turn is
//! over. When Codex wants to do something its sandbox does not allow it asks the client, and
//! each such question goes to the turn's approval folder for the owner's device to answer.
//!
//! The same server also lists Codex's own conversations and reads one back, which is what
//! [`sessions`] and [`transcript`] ask it for: neither starts a turn or loads the thread.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::approval;
use crate::delegate::{
    Access, Listed, Live, Outcome, Request, end, is_effort, is_model, is_session_id, spawn_piped,
};
use crate::env::Env;

/// How long the server has to answer the first request before it counts as unusable.
const HANDSHAKE: Duration = Duration::from_secs(30);
/// How long opening or resuming the thread may take.
const THREAD: Duration = Duration::from_secs(120);
/// How often the stop flag is looked at while nothing arrives.
const POLL: Duration = Duration::from_millis(100);
/// How much of the server's error output is kept for the caller.
const ERROR_TAIL: usize = 800;
const STOPPED: &str = "Stopped before it finished.";
const ENDED: &str = "Codex ended before the turn was over.";
/// What the server would otherwise report that nothing here reads.
const UNREAD: &[&str] = &[
    "item/commandExecution/outputDelta",
    "item/fileChange/outputDelta",
    "item/reasoning/textDelta",
    "item/reasoning/summaryTextDelta",
    "item/reasoning/summaryPartAdded",
    "item/plan/delta",
    "thread/tokenUsage/updated",
    "account/rateLimits/updated",
    "mcpServer/startupStatus/updated",
];

/// Runs one turn and waits for it. `None` means this way of running the agent is not
/// available here, and the caller falls back to the CLI's plain headless mode.
pub fn turn(live: &Live<'_>) -> Option<Outcome> {
    let request = live.request;
    let mut server = Server::start(live.exe, live.env.clone(), &request.cwd)?;
    if let Some(started) = live.started {
        started(server.child.id());
    }
    // No answer to the first request: an older CLI without this subcommand, or one that
    // will not start. Nothing has been asked of Codex yet, so the plain mode can still run.
    match server.hello(live.stopped, HANDSHAKE) {
        Reply::Result(_) => {}
        // Stopped already: the plain mode would only be started to be stopped as well.
        Reply::Stopped => {
            end(&mut server.child);
            let session = request.resume.clone().unwrap_or_default();
            return Some(failure(session, String::new(), STOPPED.into()));
        }
        _ => {
            end(&mut server.child);
            return None;
        }
    }

    let (method, params) = thread_request(request);
    let session = match server.call(live.stopped, method, params, THREAD) {
        Reply::Result(result) => result
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        other => {
            let error = server.why(other, "Codex did not open the conversation.");
            end(&mut server.child);
            return Some(failure(
                request.resume.clone().unwrap_or_default(),
                String::new(),
                error,
            ));
        }
    };
    let outcome = run_turn(live, &mut server, session);
    end(&mut server.child);
    Some(outcome)
}

fn failure(session: String, response: String, error: String) -> Outcome {
    Outcome {
        ok: false,
        session,
        response,
        error: Some(error),
        denied: Vec::new(),
    }
}

/// The request that opens the thread: a new one, or the one to continue. Both carry the
/// sandbox, because a resumed thread otherwise takes whatever the user's config says.
fn thread_request(request: &Request) -> (&'static str, Value) {
    // Codex asks before it leaves the sandbox, and it is the owner who answers; asked to
    // ask about everything it does not trust, it does; with full access it asks nothing.
    let (sandbox, policy) = match request.access {
        Some(Access::Full) => ("danger-full-access", "never"),
        Some(Access::Ask) => ("workspace-write", "untrusted"),
        _ => ("workspace-write", "on-request"),
    };
    // On auto, Codex's own reviewer answers its questions instead of the owner.
    let reviewer = match request.access {
        Some(Access::Auto) => "auto_review",
        _ => "user",
    };
    let mut params = json!({
        "cwd": request.cwd.to_string_lossy(),
        "sandbox": sandbox,
        "approvalPolicy": policy,
        "approvalsReviewer": reviewer,
    });
    if request.out != request.cwd {
        let _ = std::fs::create_dir_all(&request.out);
        params["config"] = json!({
            "sandbox_workspace_write": { "writable_roots": [request.out.to_string_lossy()] },
        });
    }
    if let Some(model) = &request.model {
        params["model"] = json!(model);
    }
    match &request.resume {
        Some(id) => {
            params["threadId"] = json!(id);
            // The earlier turns are not needed here, and they can be long.
            params["excludeTurns"] = json!(true);
            ("thread/resume", params)
        }
        None => ("thread/start", params),
    }
}

/// The user's input of the turn: the task as it was given, then the images.
fn turn_input(request: &Request) -> Value {
    let mut input = vec![json!({ "type": "text", "text": request.task, "text_elements": [] })];
    for image in &request.images {
        input.push(json!({ "type": "localImage", "path": image }));
    }
    Value::Array(input)
}

/// Starts the turn and follows it to its end.
fn run_turn(live: &Live<'_>, server: &mut Server, session: String) -> Outcome {
    let request = live.request;
    let mut params = json!({ "threadId": session, "input": turn_input(request) });
    if let Some(effort) = &request.effort {
        params["effort"] = json!(effort);
    }
    let start = server.request("turn/start", params);
    let mut turn = Turn {
        session,
        ..Turn::default()
    };
    loop {
        if (live.stopped)() {
            return failure(turn.session, turn.response, STOPPED.into());
        }
        let message = match server.next(POLL) {
            Next::Idle => continue,
            Next::Closed => {
                let error = server.why(Reply::Closed, ENDED);
                return failure(turn.session, turn.response, error);
            }
            Next::Message(message) => message,
        };
        let method = message.get("method").and_then(Value::as_str);
        match (method, message.get("id")) {
            (Some(method), Some(id)) => {
                let answer = turn.answer(live, server, method, &message["params"]);
                let reply = match answer {
                    Ok(result) => json!({ "id": id, "result": result }),
                    Err(message) => {
                        json!({ "id": id, "error": { "code": -32601, "message": message } })
                    }
                };
                server.send(&reply);
            }
            (Some(method), None) => {
                if let Some(outcome) = turn.notice(request, method, &message["params"]) {
                    return outcome;
                }
            }
            // The answer to turn/start: only a refusal matters, the turn's end is reported.
            (None, Some(id)) if id.as_u64() == Some(start) => {
                if let Some(error) = message.get("error") {
                    let error = error_text(error, "Codex did not start the turn.");
                    return failure(turn.session, turn.response, error);
                }
            }
            _ => {}
        }
    }
}

/// What is known of the running turn.
#[derive(Default)]
struct Turn {
    session: String,
    /// The agent's last whole message.
    response: String,
    /// The agent messages whose text has already been reported piece by piece.
    streamed: HashSet<String>,
    /// The files each pending file change touches, by the item's id: the approval request
    /// names only the item.
    changes: HashMap<String, String>,
    /// The commands that have started, by the item's id.
    commands: HashMap<String, String>,
    /// The last error the server reported that it will not retry.
    error: Option<String>,
}

impl Turn {
    /// Takes in one notification. Returns the outcome when it ends the turn.
    fn notice(&mut self, request: &Request, method: &str, params: &Value) -> Option<Outcome> {
        // Agents that Codex starts on the side report under their own thread.
        let thread = params.get("threadId").and_then(Value::as_str);
        let own = thread.is_none_or(|id| id == self.session);
        let progress = |kind: &str, text: &str| {
            if let Some(progress) = request.progress.as_ref().filter(|_| !text.is_empty()) {
                progress(kind, text);
            }
        };
        let item = &params["item"];
        let id = item["id"].as_str().unwrap_or_default();
        match (method, item["type"].as_str().unwrap_or_default()) {
            ("item/started", "commandExecution") => {
                let command = item["command"].as_str().unwrap_or_default();
                self.commands.insert(id.to_string(), command.to_string());
                progress("tool", command);
            }
            ("item/started", "fileChange") => {
                let files: Vec<&str> = item["changes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|change| change["path"].as_str())
                    .collect();
                let files = files.join("\n");
                progress("tool", &format!("Edit {}", files.replace('\n', ", ")));
                self.changes.insert(id.to_string(), files);
            }
            ("item/started", "mcpToolCall") => {
                let (server, tool) = (
                    item["server"].as_str().unwrap_or_default(),
                    item["tool"].as_str().unwrap_or_default(),
                );
                progress("tool", &format!("{server}.{tool}"));
            }
            ("item/agentMessage/delta", _) if own => {
                let delta = params["delta"].as_str().unwrap_or_default();
                let item = params["itemId"].as_str().unwrap_or_default();
                // The first piece opens a new message; the rest add to it.
                let kind = if self.streamed.insert(item.to_string()) {
                    "text"
                } else {
                    "delta"
                };
                progress(kind, delta);
            }
            ("item/completed", "agentMessage") if own => {
                let text = item["text"].as_str().unwrap_or_default();
                if !self.streamed.contains(id) {
                    progress("text", text);
                }
                if !text.trim().is_empty() {
                    self.response = text.trim().to_string();
                }
            }
            ("error", _) if own && params["willRetry"] != true => {
                self.error = Some(error_text(&params["error"], ENDED));
            }
            ("turn/completed", _) if own => return Some(self.finish(&params["turn"])),
            _ => {}
        }
        None
    }

    /// The outcome of a turn the server reported as over.
    fn finish(&mut self, turn: &Value) -> Outcome {
        let session = std::mem::take(&mut self.session);
        let response = std::mem::take(&mut self.response);
        let error = match turn["status"].as_str().unwrap_or_default() {
            "completed" if !response.is_empty() => None,
            "completed" => Some("Codex finished without saying anything.".to_string()),
            "interrupted" => Some("The turn was interrupted.".to_string()),
            _ => Some(match (&turn["error"], self.error.take()) {
                (Value::Null, Some(error)) => error,
                (error, _) => error_text(error, "The turn failed."),
            }),
        };
        Outcome {
            ok: error.is_none(),
            session,
            response,
            error,
            denied: Vec::new(),
        }
    }

    /// Answers one request of the server: an approval goes to the owner, and what nobody is
    /// here to do is declined. `Err` is a request this client does not know.
    fn answer(
        &mut self,
        live: &Live<'_>,
        server: &Server,
        method: &str,
        params: &Value,
    ) -> Result<Value, String> {
        let item = params["itemId"].as_str().unwrap_or_default();
        let reason = params["reason"].as_str().unwrap_or_default();
        let ask = |tool: &str, detail: &str| {
            let detail = match (detail.trim(), reason.trim()) {
                (detail, "") => detail.to_string(),
                ("", reason) => reason.to_string(),
                (detail, reason) => format!("{detail}\n\nCodex says: {reason}"),
            };
            let Some(dir) = &live.request.approval_dir else {
                return false;
            };
            // A server that is gone has nobody waiting for the answer.
            let stopped = || (live.stopped)() || server.closed.load(Ordering::SeqCst);
            approval::ask(dir, tool, &detail, approval::ANSWER_TIMEOUT, &stopped) == Some(true)
        };
        // One request, never "for the session": the next one is asked again.
        let decision =
            |allowed: bool| json!({ "decision": if allowed { "accept" } else { "decline" } });
        match method {
            "item/commandExecution/requestApproval" => {
                let network = &params["networkApprovalContext"];
                if let Some(host) = network["host"].as_str() {
                    let protocol = network["protocol"].as_str().unwrap_or_default();
                    return Ok(decision(ask(
                        "Network",
                        format!("{protocol} {host}").trim(),
                    )));
                }
                let command = params["command"]
                    .as_str()
                    .or_else(|| self.commands.get(item).map(String::as_str))
                    .unwrap_or_default();
                Ok(decision(ask("Shell", command)))
            }
            "item/fileChange/requestApproval" => {
                let files = self.changes.get(item).cloned().unwrap_or_default();
                let files = match params["grantRoot"].as_str() {
                    Some(root) if files.is_empty() => format!("Anywhere under: {root}"),
                    Some(root) => format!("{files}\n\nAnd anywhere under: {root}"),
                    None => files,
                };
                Ok(decision(ask("Edit files", &files)))
            }
            "item/permissions/requestApproval" => {
                let wanted = &params["permissions"];
                Ok(if ask("Permissions", &wanted.to_string()) {
                    json!({ "permissions": wanted, "scope": "turn" })
                } else {
                    json!({ "permissions": {} })
                })
            }
            "mcpServer/elicitation/request" => {
                // A question with nothing to fill in is a yes or no; a form or a page to
                // open has nobody here to fill it in or open it.
                let plain = params["mode"] != "url"
                    && params
                        .pointer("/requestedSchema/properties")
                        .and_then(Value::as_object)
                        .is_none_or(|fields| fields.is_empty());
                let message = params["message"].as_str().unwrap_or_default();
                Ok(if plain && ask("MCP", message) {
                    json!({ "action": "accept", "content": {} })
                } else {
                    json!({ "action": "decline" })
                })
            }
            // Nobody is here to answer Codex's own questions: it goes on without an answer.
            "item/tool/requestUserInput" => Ok(json!({ "answers": {} })),
            _ => Err(format!("{method} is not supported by this client.")),
        }
    }
}

/// The words of a JSON-RPC or turn error.
pub(crate) fn error_text(error: &Value, otherwise: &str) -> String {
    let message = error["message"].as_str().unwrap_or_default().trim();
    let details = error["additionalDetails"]
        .as_str()
        .unwrap_or_default()
        .trim();
    match (message, details) {
        ("", "") => otherwise.to_string(),
        (message, "") => message.to_string(),
        ("", details) => details.to_string(),
        (message, details) => format!("{message} {details}"),
    }
}

/// How a request to the server ended.
enum Reply {
    Result(Value),
    /// The server refused it, with its words.
    Refused(String),
    /// The server is gone.
    Closed,
    /// It did not answer in time.
    Late,
    /// The turn was stopped while waiting.
    Stopped,
}

enum Next {
    Message(Value),
    Idle,
    Closed,
}

/// The running app-server and its three streams.
struct Server {
    child: Child,
    stdin: ChildStdin,
    /// The lines it prints, read on a thread of their own so that waiting can be bounded.
    lines: Receiver<String>,
    /// True once it has closed its output.
    closed: Arc<AtomicBool>,
    /// The end of what it wrote to its error output.
    errors: Arc<Mutex<String>>,
    next_id: u64,
}

impl Server {
    /// Starts the server in `cwd`. `None` when it cannot be started at all.
    fn start(exe: &Path, env: Env, cwd: &Path) -> Option<Server> {
        let args = ["app-server".to_string()];
        let mut child = spawn_piped(exe, &args, cwd, env).ok()?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            end(&mut child);
            return None;
        };
        let (sender, lines) = std::sync::mpsc::channel();
        let closed = Arc::new(AtomicBool::new(false));
        let errors = Arc::new(Mutex::new(String::new()));
        // Neither thread is joined: both end when the pipes close, which `end` sees to.
        {
            let closed = closed.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if sender.send(line).is_err() {
                        break;
                    }
                }
                closed.store(true, Ordering::SeqCst);
            });
        }
        {
            let errors = errors.clone();
            std::thread::spawn(move || {
                let mut stderr = stderr;
                let mut buffer = [0u8; 4096];
                while let Ok(read) = stderr.read(&mut buffer) {
                    if read == 0 {
                        break;
                    }
                    let Ok(mut kept) = errors.lock() else { break };
                    kept.push_str(&String::from_utf8_lossy(&buffer[..read]));
                    if kept.len() > 4 * ERROR_TAIL {
                        *kept = tail(&kept, ERROR_TAIL);
                    }
                }
            });
        }
        Some(Server {
            child,
            stdin,
            lines,
            closed,
            errors,
            next_id: 0,
        })
    }

    /// Writes one message. A server that is gone shows as closed output on the next read.
    fn send(&mut self, message: &Value) {
        let _ = writeln!(self.stdin, "{message}").and_then(|()| self.stdin.flush());
    }

    /// Sends a request and returns its id.
    fn request(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        self.send(&json!({ "id": self.next_id, "method": method, "params": params }));
        self.next_id
    }

    /// The next message, waiting at most `wait` for it. Lines that are not JSON are skipped.
    fn next(&mut self, wait: Duration) -> Next {
        match self.lines.recv_timeout(wait) {
            Ok(line) => match serde_json::from_str::<Value>(&line) {
                Ok(message) if message.is_object() => Next::Message(message),
                _ => Next::Idle,
            },
            Err(RecvTimeoutError::Timeout) => Next::Idle,
            Err(RecvTimeoutError::Disconnected) => Next::Closed,
        }
    }

    /// The handshake every connection starts with: who this client is and, once the server
    /// has answered, that the client is ready. Returns the server's answer.
    fn hello(&mut self, stopped: &dyn Fn() -> bool, limit: Duration) -> Reply {
        let hello = json!({
            "clientInfo": {
                "name": "relay", "title": "Relay", "version": env!("CARGO_PKG_VERSION"),
            },
            "capabilities": { "optOutNotificationMethods": UNREAD },
        });
        let reply = self.call(stopped, "initialize", hello, limit);
        if matches!(reply, Reply::Result(_)) {
            self.send(&json!({ "method": "initialized" }));
        }
        reply
    }

    /// Sends a request and waits for its answer. What else arrives meanwhile is let go: these
    /// are the requests outside a turn, when the server only reports its own start-up.
    fn call(
        &mut self,
        stopped: &dyn Fn() -> bool,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Reply {
        let id = self.request(method, params);
        let deadline = Instant::now() + limit;
        loop {
            if stopped() {
                return Reply::Stopped;
            }
            if Instant::now() >= deadline {
                return Reply::Late;
            }
            match self.next(POLL) {
                Next::Closed => return Reply::Closed,
                Next::Idle => {}
                Next::Message(message) => {
                    let ours = message.get("method").is_none()
                        && message.get("id").and_then(Value::as_u64) == Some(id);
                    if !ours {
                        continue;
                    }
                    return match message.get("error") {
                        Some(error) => Reply::Refused(error_text(error, "")),
                        None => Reply::Result(message["result"].clone()),
                    };
                }
            }
        }
    }

    /// Why a request did not get its result, in words for the caller.
    fn why(&self, reply: Reply, otherwise: &str) -> String {
        match reply {
            Reply::Refused(message) if !message.is_empty() => message,
            Reply::Stopped => STOPPED.to_string(),
            Reply::Closed => {
                // The error output may arrive a moment after the output closes.
                std::thread::sleep(POLL);
                let said = self
                    .errors
                    .lock()
                    .map(|kept| tail(&kept, ERROR_TAIL))
                    .unwrap_or_default();
                if said.is_empty() {
                    otherwise.to_string()
                } else {
                    said
                }
            }
            _ => otherwise.to_string(),
        }
    }
}

/// The last `limit` characters of `text`, trimmed.
fn tail(text: &str, limit: usize) -> String {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(limit);
    text.chars().skip(skip).collect()
}

/// The agent's own conversations on this computer, newest first, for `relay remote` to list.
/// Empty when they cannot be read.
pub fn sessions(exe: &Path, env: Env) -> Vec<Listed> {
    let Some(mut reader) = Reader::open(exe, env) else {
        return Vec::new();
    };
    let listed = list_threads(
        &mut |method, params| reader.ask(method, params),
        None,
        LISTED,
    )
    .unwrap_or_default();
    reader.close();
    listed
}

/// The models the CLI offers, as its own server lists them. Empty when it cannot be asked.
pub fn models(exe: &Path, env: Env) -> Vec<Value> {
    let Some(mut reader) = Reader::open(exe, env) else {
        return Vec::new();
    };
    let found = match reader.call("model/list", json!({})) {
        Reply::Result(result) => {
            let models = result["data"].as_array().into_iter().flatten();
            models.filter_map(listed_model).collect()
        }
        _ => Vec::new(),
    };
    reader.close();
    found
}

/// One model of the listing: its name as the CLI takes it, the words the vendor shows for
/// it, and how hard it can be asked to think.
fn listed_model(model: &Value) -> Option<Value> {
    if model["hidden"] == true {
        return None;
    }
    let id = model["model"].as_str().or(model["id"].as_str())?;
    if !is_model(id) {
        return None;
    }
    let words = |key: &str, most: usize| -> String {
        one_line(model[key].as_str().unwrap_or_default())
            .chars()
            .take(most)
            .collect()
    };
    let efforts: Vec<&str> = model["supportedReasoningEfforts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e["reasoningEffort"].as_str())
        .filter(|e| is_effort(e))
        .collect();
    let name = words("displayName", 80);
    Some(json!({
        "id": id,
        "name": if name.is_empty() { id.to_string() } else { name },
        "note": words("description", 160),
        "efforts": efforts,
        "effort": model["defaultReasoningEffort"].as_str().filter(|e| is_effort(e)),
        "default": model["isDefault"] == true,
    }))
}

/// The last messages of one of them, oldest first: who spoke ("user" or "assistant") and
/// what they said. `None` when it cannot be read.
pub fn transcript(exe: &Path, env: Env, id: &str) -> Option<Vec<(String, String)>> {
    let mut reader = Reader::open(exe, env)?;
    let messages = read_messages(
        &mut |method, params| reader.ask(method, params),
        id,
        MESSAGES,
        MESSAGE,
    );
    reader.close();
    let role = |owner: bool| if owner { "user" } else { "assistant" };
    messages.map(|all| {
        all.into_iter()
            .map(|said| (role(said.owner).to_string(), said.text))
            .collect()
    })
}

/// How one request of the readers below ended.
pub(crate) enum Asked {
    Answer(Value),
    /// The server answered with an error.
    Refused,
    /// No answer: the server is gone, or it took too long.
    Failed,
}

/// One message read back from a thread: the owner's or the agent's words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Said {
    pub owner: bool,
    pub text: String,
    /// When its turn started, in Unix ms, when the server says.
    pub at: Option<i64>,
}

/// How long listing the conversations, or reading one, may take in all.
const BROWSE: Duration = Duration::from_secs(20);
/// How many conversations are listed at most.
const LISTED: usize = 100;
/// How many pages are asked for at most, should the server never say there are no more.
const PAGES: usize = 30;
/// Where the listed conversations were started: a terminal, an editor or the desktop app,
/// `codex exec`, another client of the app-server. Left out are the agents Codex starts on
/// the side, which are not conversations of the owner's.
const SOURCES: &[&str] = &["cli", "vscode", "exec", "appServer"];
/// How long a listed title may be, in characters.
const TITLE: usize = 120;
/// How many messages of a conversation are read back, and how long each may be.
const MESSAGES: usize = 60;
const MESSAGE: usize = 12_000;
/// How many turns are asked for at a time. A turn comes with all its tool output, so a
/// page of them can be megabytes.
const TURNS: usize = 10;

/// A connection that only looks: the handshake is done, and one deadline covers all of it.
struct Reader {
    server: Server,
    deadline: Instant,
}

impl Reader {
    /// `None` when the server does not start or does not answer; it is ended then.
    fn open(exe: &Path, env: Env) -> Option<Reader> {
        let deadline = Instant::now() + BROWSE;
        // Nothing runs in the folder the server is started in: any that exists will do.
        let mut server = Server::start(exe, env, &std::env::temp_dir())?;
        if !matches!(server.hello(&|| false, BROWSE), Reply::Result(_)) {
            end(&mut server.child);
            return None;
        }
        Some(Reader { server, deadline })
    }

    /// One request, with what is left of the deadline to answer it.
    fn call(&mut self, method: &str, params: Value) -> Reply {
        let left = self.deadline.saturating_duration_since(Instant::now());
        self.server.call(&|| false, method, params, left)
    }

    /// The same, as the readers take it.
    fn ask(&mut self, method: &str, params: Value) -> Asked {
        match self.call(method, params) {
            Reply::Result(result) => Asked::Answer(result),
            Reply::Refused(_) => Asked::Refused,
            _ => Asked::Failed,
        }
    }

    fn close(mut self) {
        end(&mut self.server.child);
    }
}

/// Codex's threads, the last changed first, at most `limit`; with `folder`, only the ones whose
/// folder is that one (as canonical paths), kept before any is left out for the limit. `None`
/// when a page of them could not be had.
pub(crate) fn list_threads(
    call: &mut dyn FnMut(&str, Value) -> Asked,
    folder: Option<&Path>,
    limit: usize,
) -> Option<Vec<Listed>> {
    let mut listed = Vec::new();
    let mut cursor = Value::Null;
    for _ in 0..PAGES {
        let mut params = json!({
            "limit": LISTED, "sortKey": "updated_at", "sourceKinds": SOURCES,
        });
        if let Some(folder) = folder {
            // The server keeps the threads whose folder is written exactly so: the folder as the
            // project has it and as the system resolves it. What it answers is checked again.
            let mut names = vec![folder.to_string_lossy().into_owned()];
            if let Ok(real) = relay_core::fs_util::real_path(folder) {
                let real = real.to_string_lossy().into_owned();
                if !names.contains(&real) {
                    names.push(real);
                }
            }
            params["cwd"] = json!(names);
        }
        if !cursor.is_null() {
            params["cursor"] = cursor;
        }
        let Asked::Answer(result) = call("thread/list", params) else {
            return None;
        };
        let threads = result["data"].as_array().into_iter().flatten();
        // A thread kept is one the CLI can be given back on its command line, of the folder.
        listed.extend(threads.filter_map(listed_thread).filter(|thread| {
            folder.is_none_or(|folder| {
                is_session_id(&thread.id) && crate::external::same_folder(&thread.folder, folder)
            })
        }));
        // The cursor is the server's own: it is handed back as it came.
        cursor = result["nextCursor"].clone();
        if listed.len() >= limit || cursor.is_null() {
            break;
        }
    }
    listed.truncate(limit);
    Some(listed)
}

/// The thread `id` as the server keeps it, when its folder is `folder`, with when it was created
/// (Unix ms; 0 when the server does not say). `Some(None)` when the server has no such thread
/// there; `None` when it could not be asked.
pub(crate) fn find_thread(
    call: &mut dyn FnMut(&str, Value) -> Asked,
    id: &str,
    folder: &Path,
) -> Option<Option<(Listed, i64)>> {
    let in_folder =
        |thread: &Listed| thread.id == id && crate::external::same_folder(&thread.folder, folder);
    let params = json!({ "threadId": id, "includeTurns": false });
    match call("thread/read", params) {
        Asked::Answer(result) => {
            let created = crate::external::listed_ms(&when(&result["thread"]["createdAt"]));
            Some(
                listed_thread(&result["thread"])
                    .filter(in_folder)
                    .map(|listed| (listed, created)),
            )
        }
        // A server without the request, or one that does not have the thread: the folder's
        // listing says which (and not when it was created).
        Asked::Refused => {
            let listed = list_threads(call, Some(folder), LISTED * PAGES)?;
            Some(listed.into_iter().find(in_folder).map(|listed| (listed, 0)))
        }
        Asked::Failed => None,
    }
}

/// One thread of the listing. `None` for a thread without a folder: the caller shows a
/// conversation only when its folder is one it allows.
fn listed_thread(thread: &Value) -> Option<Listed> {
    let id = thread["id"].as_str().filter(|id| !id.is_empty())?;
    let folder = thread["cwd"]
        .as_str()
        .filter(|cwd| Path::new(cwd).is_absolute())?;
    // The name the thread was given, or else how its first user message starts.
    let title = [&thread["name"], &thread["preview"]]
        .into_iter()
        .filter_map(Value::as_str)
        .map(one_line)
        .find(|title| !title.is_empty())
        .unwrap_or_default();
    Some(Listed {
        id: id.to_string(),
        folder: folder.to_string(),
        title: title.chars().take(TITLE).collect(),
        updated_at: when(&thread["updatedAt"]),
    })
}

/// `text` on one line, every run of white space a single space.
pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A time of the server's as RFC 3339 in UTC. The server counts seconds since 1970; a count
/// too large for that is taken as milliseconds, and a text is taken as already written out.
fn when(time: &Value) -> String {
    let seconds = match time {
        Value::String(text) => return text.trim().to_string(),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => whole,
            None => number.as_f64().unwrap_or_default() as i64,
        },
        _ => return String::new(),
    };
    // In seconds this is the year 5138: anything beyond it counts milliseconds.
    let seconds = if seconds.abs() >= 100_000_000_000 {
        seconds.div_euclid(1000)
    } else {
        seconds
    };
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // The date of a day count, by the usual arithmetic on 400-year eras that start in March.
    let shifted = days + 719_468;
    let (era, day_of_era) = (shifted.div_euclid(146_097), shifted.rem_euclid(146_097));
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

/// The last `most` messages of the thread `id`, oldest first, each at most `chars` characters
/// long. Its turns are asked for from the newest back, a page at a time, until there are
/// messages enough: reading a turn's items neither loads the thread nor changes it.
pub(crate) fn read_messages(
    call: &mut dyn FnMut(&str, Value) -> Asked,
    id: &str,
    most: usize,
    chars: usize,
) -> Option<Vec<Said>> {
    // Each turn's messages, the newest turn first.
    let mut turns: Vec<Vec<Said>> = Vec::new();
    let mut count = 0;
    let mut cursor = Value::Null;
    for _ in 0..PAGES {
        let mut params = json!({
            "threadId": id, "limit": TURNS, "sortDirection": "desc", "itemsView": "full",
        });
        if !cursor.is_null() {
            params["cursor"] = cursor;
        }
        let result = match call("thread/turns/list", params) {
            Asked::Answer(result) => result,
            // A server from before turns came in pages, or a thread it does not have.
            Asked::Refused if turns.is_empty() => return read_whole(call, id, most, chars),
            _ => return None,
        };
        for turn in result["data"].as_array().into_iter().flatten() {
            let said = messages(turn, chars);
            count += said.len();
            turns.push(said);
        }
        cursor = result["nextCursor"].clone();
        if count >= most || cursor.is_null() {
            break;
        }
    }
    Some(last(turns.into_iter().rev().flatten().collect(), most))
}

/// The same from the request that returns the whole thread at once, oldest turn first.
fn read_whole(
    call: &mut dyn FnMut(&str, Value) -> Asked,
    id: &str,
    most: usize,
    chars: usize,
) -> Option<Vec<Said>> {
    let params = json!({ "threadId": id, "includeTurns": true });
    let Asked::Answer(result) = call("thread/read", params) else {
        return None;
    };
    let turns = result.pointer("/thread/turns")?.as_array()?;
    Some(last(
        turns
            .iter()
            .flat_map(|turn| messages(turn, chars))
            .collect(),
        most,
    ))
}

/// The last `most` of `all`.
fn last(mut all: Vec<Said>, most: usize) -> Vec<Said> {
    let skip = all.len().saturating_sub(most);
    all.drain(..skip);
    all
}

/// What the user and the agent said in one turn, in order, each cut to `chars` characters.
/// The commands, file changes, reasoning and the rest of a turn's items are not messages and
/// are left out. Each is dated by when the turn started (its items name no time of their own),
/// which is earlier than when the agent answered: an import takes the thread's last activity
/// from the record's last change when that is later.
fn messages(turn: &Value, chars: usize) -> Vec<Said> {
    let at = turn["startedAt"]
        .as_i64()
        .filter(|seconds| *seconds > 0)
        .map(|seconds| seconds.saturating_mul(1000));
    let mut said = Vec::new();
    for item in turn["items"].as_array().into_iter().flatten() {
        let (owner, text) = match item["type"].as_str().unwrap_or_default() {
            // The user's words are the text parts of what was sent; images are not shown.
            "userMessage" => {
                let parts: Vec<&str> = item["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|part| part["type"] == "text")
                    .filter_map(|part| part["text"].as_str())
                    .collect();
                (true, parts.join("\n"))
            }
            "agentMessage" => (false, item["text"].as_str().unwrap_or_default().to_string()),
            _ => continue,
        };
        let text = text.trim();
        if !text.is_empty() {
            said.push(Said {
                owner,
                text: text.chars().take(chars).collect(),
                at,
            });
        }
    }
    said
}
