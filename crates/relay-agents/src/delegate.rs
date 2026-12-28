//! Hands one task to another vendor's own CLI (`codex` or Antigravity's `agy`) and reports what
//! came back. The task text goes to that CLI unchanged, on the sign-in the CLI already has:
//! nothing here reads a credential or sends a model request itself.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::env::{Env, env_get};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(900);
/// The MCP server and tool a Claude Code turn asks for permission through.
pub const APPROVAL_SERVER: &str = "relay_approval";
pub const APPROVAL_TOOL: &str = "approve";
pub const APPROVAL_DIR_ENV: &str = "RELAY_APPROVAL_DIR";
pub const APPROVAL_WAIT_ENV: &str = "RELAY_APPROVAL_WAIT_SECS";
/// The id of the process that shows the approver's questions (host mode). The approver gives up
/// once that process no longer exists.
pub const APPROVAL_HOST_PID_ENV: &str = "RELAY_APPROVAL_HOST_PID";
const MAX_TIMEOUT: Duration = Duration::from_secs(3600);
/// How much of a CLI's error output goes back to the caller.
const ERROR_TAIL: usize = 800;
/// How much of a CLI's output is kept, from its end. What the answer is read from is taken line
/// by line as it is printed, so a run that prints without end holds no more than this.
const OUTPUT_TAIL: usize = 4 * 1024 * 1024;
/// How much of a CLI's error output is kept, from its end.
const ERROR_OUTPUT_TAIL: usize = 64 * 1024;
/// How many of a run's error events are kept: the last ones.
const MAX_FAILURES: usize = 20;
/// How long the CLIs get to end by themselves when a signal ends the server, before they are
/// killed: the client that sent it kills the server itself soon after.
const SIGNAL_GRACE: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Codex,
    Antigravity,
    /// Claude Code, which only Relay's remote sessions run: it is never a delegate.
    Claude,
}

impl Agent {
    pub fn parse(name: &str) -> Option<Agent> {
        match name {
            "codex" => Some(Agent::Codex),
            "antigravity" | "agy" => Some(Agent::Antigravity),
            _ => None,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Agent::Codex => "codex",
            Agent::Antigravity => "antigravity",
            Agent::Claude => "claude",
        }
    }
    pub const fn binary(self) -> &'static str {
        match self {
            Agent::Codex => "codex",
            Agent::Antigravity => "agy",
            Agent::Claude => "claude",
        }
    }
}

/// One task for one delegate.
/// Told what the agent is doing while a task runs: a kind ("text", "delta" for more of the
/// last text, "tool") and its words.
pub type Progress = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// How freely an agent may act, as the owner chose it; each CLI has its own words for it.
/// A turn that may change nothing is `read_only` instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Asks before every edit and command.
    Ask,
    /// Edits files in its folder without asking and asks for anything else.
    Edit,
    /// Approves what it judges safe and asks before the rest.
    Auto,
    /// Runs anything without asking, outside any sandbox.
    Full,
    /// Asks nothing and refuses what is not already allowed. Claude Code only.
    Refuse,
}

impl Access {
    pub fn parse(name: &str) -> Option<Access> {
        Some(match name {
            "ask" => Access::Ask,
            "edit" => Access::Edit,
            "auto" => Access::Auto,
            "full" => Access::Full,
            "refuse" => Access::Refuse,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Access::Ask => "ask",
            Access::Edit => "edit",
            Access::Auto => "auto",
            Access::Full => "full",
            Access::Refuse => "refuse",
        }
    }

    /// Whether the agent has a way to work so.
    pub fn offered_by(self, agent: Agent) -> bool {
        self != Access::Refuse || agent == Agent::Claude
    }
}

/// How hard a model is asked to think, as the CLIs name it ("low", "xhigh"): never a flag.
pub fn is_effort(name: &str) -> bool {
    (2..=12).contains(&name.len()) && name.chars().all(|c| c.is_ascii_lowercase())
}

/// A model name as the CLIs take it: never a flag.
pub fn is_model(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || "-_.:[]".contains(c))
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("to", &self.to)
            .field("cwd", &self.cwd)
            .field("resume", &self.resume)
            .field("read_only", &self.read_only)
            .field("access", &self.access)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct Request {
    pub to: Agent,
    pub task: String,
    /// Where the delegate works.
    pub cwd: PathBuf,
    /// Where the files it produced are gathered; the cwd when not given.
    pub out: PathBuf,
    /// The delegate's own conversation to continue.
    pub resume: Option<String>,
    pub read_only: bool,
    pub timeout: Duration,
    /// Images attached to the prompt (Codex).
    pub images: Vec<String>,
    /// Set to stop this one task.
    pub cancel: Option<Arc<AtomicBool>>,
    /// The model to ask for; the CLI's own default when not given.
    pub model: Option<String>,
    /// How hard the model is asked to think; the CLI's own default when not given.
    /// Antigravity names it in the model instead.
    pub effort: Option<String>,
    /// How freely the agent may act when it may change files; the way each CLI usually
    /// runs a delegate when not given.
    pub access: Option<Access>,
    pub progress: Option<Progress>,
    /// More folders the agent may read, such as the one attached images are in.
    pub extra_dirs: Vec<PathBuf>,
    /// Where a Claude Code turn leaves its permission questions and finds the answers.
    pub approval_dir: Option<PathBuf>,
}

impl Request {
    /// Reads a tool call's arguments.
    pub fn from_arguments(arguments: &Value) -> Result<Request, String> {
        let text = |key: &str| {
            arguments
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let to = text("to")
            .and_then(Agent::parse)
            .ok_or("`to` must be \"codex\" or \"antigravity\".")?;
        let task = text("task").ok_or("`task` is required.")?.to_string();
        let cwd = PathBuf::from(text("cwd").ok_or("`cwd` is required.")?);
        if !cwd.is_absolute() || !cwd.is_dir() {
            return Err(format!(
                "`cwd` must be an existing absolute folder: {}",
                cwd.display()
            ));
        }
        let out = match text("out_dir") {
            Some(out) if Path::new(out).is_absolute() => PathBuf::from(out),
            Some(_) => return Err("`out_dir` must be an absolute path.".into()),
            None => cwd.clone(),
        };
        let timeout = arguments
            .get("timeout_seconds")
            .and_then(Value::as_u64)
            .map_or(DEFAULT_TIMEOUT, Duration::from_secs)
            .clamp(Duration::from_secs(5), MAX_TIMEOUT);
        let images: Vec<String> = arguments
            .get("images")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if images.iter().any(|image| !Path::new(image).is_absolute()) {
            return Err("`images` must be absolute paths.".into());
        }
        let model = match text("model") {
            Some(name) if is_model(name) => Some(name.to_string()),
            Some(_) => return Err("`model` is not a model name.".into()),
            None => None,
        };
        let resume = match text("resume") {
            Some(id) if is_session_id(id) => Some(id.to_string()),
            Some(_) => return Err("`resume` is not a session id.".into()),
            None => None,
        };
        Ok(Request {
            to,
            task,
            cwd,
            out,
            resume,
            read_only: arguments.get("read_only").and_then(Value::as_bool) == Some(true),
            timeout,
            images,
            cancel: None,
            model,
            effort: None,
            access: None,
            progress: None,
            extra_dirs: Vec::new(),
            approval_dir: None,
        })
    }
}

/// A session id as the CLIs print them: never a flag, never a path.
pub fn is_session_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && id.len() <= 128
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

struct Finished {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
    /// Ended because the task was cancelled or the server is going away.
    stopped: bool,
}

type OnLine = Arc<dyn Fn(&str) + Send + Sync>;

/// What a turn run over an agent's own protocol is given.
pub struct Live<'a> {
    /// The agent's CLI.
    pub exe: &'a Path,
    /// The environment to start it with: the caller's keys are already left out.
    pub env: Env,
    pub request: &'a Request,
    /// True once the turn must end: it was cancelled, ran out of time, or the server is
    /// going away. The child and what it started must then be ended with [`end`].
    pub stopped: &'a (dyn Fn() -> bool + Sync),
    /// Told the id of the agent's process as soon as it is started (its own process group), so
    /// that a server that must end at once can end it too.
    pub started: Option<&'a (dyn Fn(u32) + Sync)>,
}

/// One of an agent's own conversations on this computer.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Listed {
    /// The id the agent continues it by.
    pub id: String,
    /// The folder it works in, as an absolute path; empty when the agent does not say.
    pub folder: String,
    pub title: String,
    /// When it last changed, as an RFC 3339 time; empty when unknown.
    pub updated_at: String,
}

/// How such a turn ended.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The agent finished the turn and said something.
    pub ok: bool,
    /// The agent's own id of the conversation, to continue it later.
    pub session: String,
    /// The agent's last message.
    pub response: String,
    /// Why it did not finish, when it did not.
    pub error: Option<String>,
    /// The permissions the agent asked for and was refused, each as `tool` and `detail`.
    pub denied: Vec<Value>,
}

/// One line of what `agy usage` prints (agy 1.5.27, tab-separated): a group of models, one of
/// its windows, what is left of it ("30%", or "disabled") and when it renews (an ISO time, or
/// nothing).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgyUsageRow {
    pub group: String,
    pub window: String,
    pub remaining: String,
    pub resets_at: Option<String>,
}

/// The rows of what `agy usage` printed; a line without three cells is not one.
pub fn agy_usage_rows(stdout: &str) -> Vec<AgyUsageRow> {
    stdout
        .lines()
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .filter(|cells| cells.len() >= 3)
        .map(|cells| AgyUsageRow {
            group: cells[0].to_owned(),
            window: cells[1].to_owned(),
            remaining: cells[2].to_owned(),
            resets_at: cells
                .get(3)
                .filter(|at| !at.is_empty())
                .map(|at| (*at).to_owned()),
        })
        .collect()
}

/// How long a program that is "text file busy" is tried again: it is being written (an update of
/// the CLI), or another process started at that moment still holds it open for writing until it
/// runs its own program.
#[cfg(unix)]
const BUSY_RETRY: Duration = Duration::from_secs(1);

/// Starts `exe` in its own process group with all three pipes, as a protocol client needs
/// ([`spawn_in_group`]).
pub fn spawn_piped(
    exe: &Path,
    args: &[String],
    cwd: &Path,
    env: Env,
) -> std::io::Result<std::process::Child> {
    let mut command = Command::new(exe);
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    spawn_in_group(&mut command)
}

/// Starts an agent's CLI in a process group of its own, so that all it starts ends with it. A
/// program that is "text file busy" is tried again for up to [`BUSY_RETRY`].
pub(crate) fn spawn_in_group(command: &mut Command) -> std::io::Result<std::process::Child> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
        let deadline = Instant::now() + BUSY_RETRY;
        loop {
            match command.spawn() {
                Err(error)
                    if error.raw_os_error() == Some(libc::ETXTBSY) && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                spawned => return spawned,
            }
        }
    }
    #[cfg(not(unix))]
    command.spawn()
}

/// How a running CLI is watched.
struct Watch<'a> {
    timeout: Duration,
    cancel: Option<&'a AtomicBool>,
    /// Given each line of its output as it is printed.
    on_line: Option<OnLine>,
}

/// The first telling value of a tool's input, cut short: the command, the file, the pattern.
fn brief(input: &Value) -> String {
    const KEYS: &[&str] = &[
        "command",
        "file_path",
        "path",
        "Path",
        "pattern",
        "url",
        "query",
        "description",
    ];
    let text = KEYS
        .iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
        .unwrap_or_default();
    text.chars().take(160).collect()
}

fn tool_line(name: &str, input: &Value) -> String {
    format!("{name} {}", brief(input)).trim().to_string()
}

/// Reads one event of each CLI's stream into progress.
fn claude_progress(event: &Value, progress: &Progress) {
    if event.get("type").and_then(Value::as_str) != Some("assistant") {
        return;
    }
    let blocks = event.pointer("/message/content").and_then(Value::as_array);
    for block in blocks.into_iter().flatten() {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => progress("text", block["text"].as_str().unwrap_or_default()),
            Some("tool_use") => progress(
                "tool",
                &tool_line(block["name"].as_str().unwrap_or_default(), &block["input"]),
            ),
            _ => {}
        }
    }
}

fn codex_progress(event: &Value, progress: &Progress) {
    let kind = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let item = &event["item"];
    match (kind, item["type"].as_str().unwrap_or_default()) {
        ("item.started", "command_execution") => {
            progress("tool", &tool_line("", item));
        }
        ("item.completed", "agent_message") => {
            progress("text", item["text"].as_str().unwrap_or_default());
        }
        _ => {}
    }
}

fn antigravity_progress(event: &Value, progress: &Progress) {
    let step = &event["step_update"];
    match step["step_type"].as_str().unwrap_or_default() {
        "tool" if step["state"] == "ACTIVE" => progress(
            "tool",
            &tool_line(
                step["tool_name"].as_str().unwrap_or_default(),
                &step["tool_info"]["parameters"],
            ),
        ),
        "agent_response" => {
            if let Some(delta) = step["text_delta"].as_str().filter(|d| !d.is_empty()) {
                progress("delta", delta);
            }
        }
        _ => {}
    }
}

/// What a headless run's event stream said, taken line by line as it was printed.
#[derive(Default)]
struct Heard {
    /// The conversation's id, from the first event that carries it.
    session: Option<String>,
    /// The last event that is the run's result.
    result: Option<Value>,
    /// The text of the last message the agent wrote.
    message: Option<String>,
    /// The last [`MAX_FAILURES`] error events.
    failures: Vec<Value>,
}

impl Heard {
    /// Takes one event of Claude Code's stream: any line may carry the session id (the
    /// `system` `init` line is the first), and the turn ends with a `result`.
    fn claude(&mut self, event: &Value) {
        if self.session.is_none()
            && let Some(id) = event.get("session_id").and_then(Value::as_str)
        {
            self.session = Some(id.to_string());
        }
        if event.get("type").and_then(Value::as_str) == Some("result") {
            self.result = Some(event.clone());
        }
    }

    /// Takes one event of `codex exec --json`: `thread.started` names the conversation, and
    /// each finished `agent_message` is the last message so far.
    fn codex(&mut self, event: &Value) {
        match event.get("type").and_then(Value::as_str) {
            Some("thread.started") => {
                if self.session.is_none()
                    && let Some(id) = event.get("thread_id").and_then(Value::as_str)
                {
                    self.session = Some(id.to_string());
                }
            }
            Some("item.completed") if event["item"]["type"] == "agent_message" => {
                if let Some(text) = event["item"]["text"].as_str() {
                    self.message = Some(text.to_string());
                }
            }
            Some("error" | "turn.failed") => {
                if self.failures.len() == MAX_FAILURES {
                    self.failures.remove(0);
                }
                self.failures.push(event.clone());
            }
            _ => {}
        }
    }

    /// Takes one event of `agy -p --output-format stream-json`, which ends with a `result`.
    fn antigravity(&mut self, event: &Value) {
        if event.get("event").and_then(Value::as_str) == Some("result") {
            self.result = Some(event.clone());
        }
    }
}

/// Watches a headless run's output: each line that is an event goes to `take`, with what was
/// heard so far, and to `show` with the request's progress when it has one.
fn listen(
    heard: &Arc<Mutex<Heard>>,
    progress: Option<Progress>,
    take: fn(&mut Heard, &Value),
    show: fn(&Value, &Progress),
) -> OnLine {
    let heard = Arc::clone(heard);
    Arc::new(move |line: &str| {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if let Some(progress) = &progress {
            show(&event, progress);
        }
        take(&mut lock(&heard), &event);
    })
}

/// Cuts `text` to its last `max` bytes, at a character. While `now` is false it is cut only
/// once it holds twice that, so that a long run is not copied on every line.
fn keep_tail(text: &mut String, max: usize, now: bool) {
    if text.len() <= if now { max } else { max * 2 } {
        return;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text.drain(..start);
}

/// Gives each line of `pipe` to `each`, without its end. A line longer than `max` is read to
/// its end and not given: no event the code reads is that long.
fn each_line(pipe: impl Read, max: usize, mut each: impl FnMut(&[u8])) {
    let mut reader = std::io::BufReader::new(pipe);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut reader)
            .take(max as u64 + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.len() > max && line.last() != Some(&b'\n') {
            loop {
                line.clear();
                match (&mut reader).take(64 * 1024).read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => return,
                    Ok(_) if line.last() == Some(&b'\n') => break,
                    Ok(_) => {}
                }
            }
            continue;
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        each(&line);
    }
}

/// Ends the CLI and everything it started. The vendor CLIs are often a wrapper around the real
/// binary, which would outlive a kill of the wrapper alone and keep the output pipes open.
pub fn end(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let group = child.id() as libc::pid_t;
        // SAFETY: killpg only sends a signal; the group is the one this child was started in.
        unsafe { libc::killpg(group, libc::SIGTERM) };
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !matches!(child.try_wait(), Ok(Some(_))) {
            std::thread::sleep(Duration::from_millis(50));
        }
        // SAFETY: as above.
        unsafe { libc::killpg(group, libc::SIGKILL) };
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// Sends `signal` to the process group `group`. Nothing on a system without process groups.
fn signal_group(group: u32, signal: i32) {
    #[cfg(unix)]
    // SAFETY: killpg only sends a signal, to a group a delegate was started in.
    unsafe {
        libc::killpg(group as libc::pid_t, signal);
    }
    #[cfg(not(unix))]
    let _ = (group, signal);
}

/// Whether any process of the group `group` still exists.
fn group_alive(group: u32) -> bool {
    #[cfg(unix)]
    // SAFETY: signal 0 only checks that the group exists.
    unsafe {
        libc::killpg(group as libc::pid_t, 0) == 0
    }
    #[cfg(not(unix))]
    {
        let _ = group;
        false
    }
}

#[cfg(unix)]
const SIGNAL_TERM: i32 = libc::SIGTERM;
#[cfg(unix)]
const SIGNAL_KILL: i32 = libc::SIGKILL;
#[cfg(not(unix))]
const SIGNAL_TERM: i32 = 15;
#[cfg(not(unix))]
const SIGNAL_KILL: i32 = 9;

/// The process groups of the CLIs running now, so that all of them can be ended at once.
#[derive(Default)]
struct Groups {
    /// Everything is being ended: a CLI started from now on is ended as soon as it is known.
    ending: bool,
    ids: HashSet<u32>,
}

enum Job {
    Running,
    Done(Value),
}

/// Runs delegates for one server and remembers the ones started in the background.
pub struct Delegates {
    env: Env,
    home: PathBuf,
    /// Where a CLI is looked for when PATH does not have it.
    fallback: Vec<PathBuf>,
    stopping: AtomicBool,
    running: AtomicUsize,
    jobs: Mutex<HashMap<String, Job>>,
    groups: Mutex<Groups>,
}

fn home_of(env: &Env) -> PathBuf {
    env_get(env, "HOME")
        .or_else(|| env_get(env, "USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn tail(text: &str, max: usize) -> String {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(max);
    text.chars().skip(skip).collect()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// How far below the folder changed files are looked for, and how many are reported.
const FILE_DEPTH: usize = 4;
const MAX_FILES: usize = 200;

fn changed_since(path: &Path, since: SystemTime) -> bool {
    std::fs::metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .and_then(|m| m.modified().ok())
        .is_some_and(|at| at >= since)
}

/// Files in `dir` and up to `depth` folders below it changed at or after `since`. Hidden
/// entries, links and the folders tools fill by themselves are left out.
fn fresh_files_to(dir: &Path, since: SystemTime, depth: usize, found: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.starts_with('.') || found.len() >= MAX_FILES {
            continue;
        }
        let Ok(kind) = std::fs::symlink_metadata(&path).map(|m| m.file_type()) else {
            continue;
        };
        if kind.is_dir() {
            if depth > 0 && !["node_modules", "target", "__pycache__"].contains(&name.as_str()) {
                fresh_files_to(&path, since, depth - 1, found);
            }
        } else if kind.is_file() && changed_since(&path, since) {
            found.push(path);
        }
    }
}

fn fresh_files(dir: &Path, since: SystemTime) -> Vec<PathBuf> {
    let mut found = Vec::new();
    fresh_files_to(dir, since, FILE_DEPTH, &mut found);
    found
}

/// The kinds of file copied from an agent's own folder into the work folder, by extension:
/// images (png, jpg, jpeg, gif, webp, bmp, tif, tiff, heic, heif, avif, svg), audio (mp3, wav,
/// m4a, aac, ogg, oga, opus, flac, aif, aiff), video (mp4, m4v, mov, webm, mkv, avi) and PDF.
/// Everything else the agent keeps there (its notes, plans and logs) stays where it is.
const MEDIA: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "svg",
    "mp3", "wav", "m4a", "aac", "ogg", "oga", "opus", "flac", "aif", "aiff", "mp4", "m4v", "mov",
    "webm", "mkv", "avi", "pdf",
];

/// How many names a copy tries before it gives up: `name.png`, `name (2).png`, and so on.
const COPY_NAMES: usize = 100;

fn is_media(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| MEDIA.contains(&e.to_ascii_lowercase().as_str()))
}

/// Copies `file` into `out` as a new file: under its own name, or the first of `name (2).ext`,
/// `name (3).ext`… that nothing has. An entry already there, a link included, is never written
/// through or replaced.
fn copy_new(file: &Path, out: &Path) -> Option<PathBuf> {
    let stem = file.file_stem()?.to_string_lossy().into_owned();
    let ext = file
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut source = std::fs::OpenOptions::new();
    source.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        source.custom_flags(libc::O_NOFOLLOW);
    }
    let mut source = source.open(file).ok()?;
    for n in 1..=COPY_NAMES {
        let name = if n == 1 {
            format!("{stem}{ext}")
        } else {
            format!("{stem} ({n}){ext}")
        };
        let dest = out.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
        {
            Ok(mut written) => {
                if std::io::copy(&mut source, &mut written).is_ok() {
                    return Some(dest);
                }
                drop(written);
                let _ = std::fs::remove_file(&dest);
                return None;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
    }
    None
}

/// Copies the media the delegate left in its own folder into `out`, unless it is already there.
fn gather(own: &Path, out: &Path, since: SystemTime) -> Vec<PathBuf> {
    let mut gathered = Vec::new();
    let mut left = Vec::new();
    fresh_files_to(own, since, 0, &mut left);
    for file in left.into_iter().filter(|file| is_media(file)) {
        let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
        let already = std::fs::read_dir(out)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                // The delegate's own copy: a file (not a link) of the same kind and size,
                // written during this task.
                p.extension() == file.extension()
                    && std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len() == size)
                    && changed_since(p, since)
            });
        if let Some(existing) = already {
            gathered.push(existing);
            continue;
        }
        if std::fs::create_dir_all(out).is_ok()
            && let Some(dest) = copy_new(&file, out)
        {
            gathered.push(dest);
        }
    }
    gathered
}

fn paths(mut files: Vec<PathBuf>) -> Value {
    files.sort();
    files.dedup();
    json!(
        files
            .iter()
            .map(|f| f.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    )
}

/// The usual folders checked when a CLI is not on `PATH` (an app started from the Dock often has
/// a short `PATH`).
pub fn fallback_dirs(env: &Env) -> Vec<PathBuf> {
    let home = home_of(env);
    let mut fallback = vec![
        home.join(".local/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    // Where npm puts a global install's launchers on Windows.
    if let Some(roaming) = env_get(env, "APPDATA").filter(|v| !v.is_empty()) {
        fallback.push(PathBuf::from(roaming).join("npm"));
    }
    fallback
}

/// Whether `candidate` can be run as a found CLI: what [`relay_core::environment::usable_file`]
/// asks (an absolute path to an executable file). On Windows an npm launcher (`.cmd`, `.bat`)
/// is taken as well, as long as it is an absolute path to a file.
fn runnable(candidate: &Path) -> bool {
    let text = candidate.to_string_lossy();
    let launcher = cfg!(windows)
        && candidate
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if launcher {
        return candidate.is_absolute() && candidate.is_file();
    }
    relay_core::environment::usable_file(&text)
}

/// Finds `name` on `PATH` in `env`, else in `fallback`. A relative folder on `PATH` is not
/// looked in: it would be found from this process's folder and run from the delegate's.
pub fn find_executable_with_fallback(
    env: &Env,
    fallback: &[PathBuf],
    name: &str,
) -> Option<PathBuf> {
    // On Windows an npm install is a .cmd launcher, a native one an .exe.
    let files: Vec<String> = if cfg!(windows) {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|ext| format!("{name}.{ext}"))
            .collect()
    } else {
        vec![name.to_string()]
    };
    let on_path = env_get(env, "PATH")
        .map(|path| std::env::split_paths(path).collect::<Vec<_>>())
        .unwrap_or_default();
    on_path
        .into_iter()
        .chain(fallback.iter().cloned())
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| {
            files
                .iter()
                .map(move |file| dir.join(file))
                .collect::<Vec<_>>()
        })
        .find(|candidate| runnable(candidate))
}

/// Finds `name` on `PATH` in `env`, else in [`fallback_dirs`].
pub fn find_executable(env: &Env, name: &str) -> Option<PathBuf> {
    find_executable_with_fallback(env, &fallback_dirs(env), name)
}

/// Environment for a child agent CLI: keys meant for other agents stay behind, and so does
/// every variable `relay proxy env` writes to route a client through Relay's gateway
/// (`ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_PROMPT_CACHE_TTL`,
/// `OPENAI_BASE_URL`, `OPENAI_API_KEY`): the child signs in as itself, straight to its vendor.
pub fn child_env(env: &Env) -> Env {
    const DROP: &[&str] = &[
        "ANTHROPIC_",
        "CLAUDE_CODE_",
        "CLAUDECODE",
        "OPENAI_API_KEY",
        "OPENAI_BASE_URL",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
    ];
    env.iter()
        .filter(|(key, _)| !DROP.iter().any(|prefix| key.starts_with(prefix)))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

impl Delegates {
    pub fn new(env: Env) -> Arc<Delegates> {
        let fallback = fallback_dirs(&env);
        Delegates::with_fallback(env, fallback)
    }

    /// As [`Delegates::new`], looking for a CLI in `fallback` after PATH.
    pub fn with_fallback(env: Env, fallback: Vec<PathBuf>) -> Arc<Delegates> {
        Arc::new(Delegates {
            home: home_of(&env),
            env,
            fallback,
            stopping: AtomicBool::new(false),
            running: AtomicUsize::new(0),
            jobs: Mutex::new(HashMap::new()),
            groups: Mutex::new(Groups::default()),
        })
    }

    /// The CLI on PATH, else where its installer puts it (an app's PATH is often short).
    fn executable(&self, name: &str) -> Option<PathBuf> {
        find_executable_with_fallback(&self.env, &self.fallback, name)
    }

    /// The delegate signs in as itself: keys meant for the caller stay behind.
    fn child_env(&self) -> Env {
        child_env(&self.env)
    }

    /// Remembers a CLI started in its own process group `group`. When everything is already
    /// being ended ([`Delegates::end_now`]), it is killed at once instead.
    fn track(&self, group: u32) {
        let mut groups = lock(&self.groups);
        if groups.ending {
            signal_group(group, SIGNAL_KILL);
        } else {
            groups.ids.insert(group);
        }
    }

    /// The CLI of `group` has ended.
    fn forget(&self, group: u32) {
        lock(&self.groups).ids.remove(&group);
    }

    /// Ends every delegate now, for a server that is about to exit: each CLI's process group is
    /// asked to end, given [`SIGNAL_GRACE`] to do so, then killed. A delegate started from now on
    /// is killed as soon as it starts, and the ones waiting see that they were stopped.
    pub fn end_now(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let ids: Vec<u32> = {
            let mut groups = lock(&self.groups);
            groups.ending = true;
            groups.ids.drain().collect()
        };
        for id in &ids {
            signal_group(*id, SIGNAL_TERM);
        }
        let deadline = Instant::now() + SIGNAL_GRACE;
        while Instant::now() < deadline && ids.iter().any(|id| group_alive(*id)) {
            std::thread::sleep(Duration::from_millis(10));
        }
        for id in &ids {
            signal_group(*id, SIGNAL_KILL);
        }
    }

    fn execute(
        &self,
        exe: &Path,
        args: &[String],
        cwd: &Path,
        env: Env,
        watch: Watch<'_>,
    ) -> Finished {
        let Watch {
            timeout,
            cancel,
            on_line,
        } = watch;
        let mut command = Command::new(exe);
        command
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match spawn_in_group(&mut command) {
            Ok(child) => child,
            Err(error) => {
                return Finished {
                    code: None,
                    stdout: String::new(),
                    stderr: error.to_string(),
                    timed_out: false,
                    stopped: false,
                };
            }
        };
        let group = child.id();
        self.track(group);
        let out_pipe = child.stdout.take();
        let stdout = std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(pipe) = out_pipe {
                each_line(pipe, OUTPUT_TAIL, |line| {
                    let line = String::from_utf8_lossy(line);
                    if let Some(on_line) = &on_line {
                        on_line(&line);
                    }
                    text.push_str(&line);
                    text.push('\n');
                    keep_tail(&mut text, OUTPUT_TAIL, false);
                });
            }
            keep_tail(&mut text, OUTPUT_TAIL, true);
            text
        });
        let err_pipe = child.stderr.take();
        let stderr = std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = err_pipe {
                let mut buffer = [0u8; 8192];
                while let Ok(read) = pipe.read(&mut buffer) {
                    if read == 0 {
                        break;
                    }
                    text.push_str(&String::from_utf8_lossy(&buffer[..read]));
                    keep_tail(&mut text, ERROR_OUTPUT_TAIL, false);
                }
            }
            keep_tail(&mut text, ERROR_OUTPUT_TAIL, true);
            text
        });
        let deadline = Instant::now() + timeout;
        let (mut timed_out, mut stopped) = (false, false);
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {}
                Err(_) => break None,
            }
            stopped = self.stopping.load(Ordering::SeqCst)
                || cancel.is_some_and(|c| c.load(Ordering::SeqCst));
            timed_out = !stopped && Instant::now() >= deadline;
            if stopped || timed_out {
                end(&mut child);
                break None;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        self.forget(group);
        Finished {
            code,
            stdout: stdout.join().unwrap_or_default(),
            stderr: stderr.join().unwrap_or_default(),
            timed_out,
            stopped,
        }
    }

    fn missing(agent: Agent) -> Value {
        json!({
            "agent": agent.as_str(),
            "ok": false,
            "error": format!("The {} command was not found on this computer.", agent.binary()),
        })
    }

    /// A run that gave no answer. `session` is the conversation it was in, when that is known,
    /// so that the caller can continue it.
    fn failed(agent: Agent, done: &Finished, timeout: Duration, session: &str) -> Value {
        let error = if done.stopped {
            "Stopped before it finished.".into()
        } else if done.timed_out {
            format!(
                "Stopped after {} seconds without finishing.",
                timeout.as_secs()
            )
        } else {
            let text = if done.stderr.trim().is_empty() {
                &done.stdout
            } else {
                &done.stderr
            };
            let text = tail(text, ERROR_TAIL);
            if text.is_empty() {
                "The command printed nothing.".into()
            } else {
                text
            }
        };
        let mut out = Map::new();
        out.insert("agent".into(), json!(agent.as_str()));
        out.insert("ok".into(), json!(false));
        if !session.is_empty() {
            out.insert("session".into(), json!(session));
        }
        out.insert("error".into(), json!(error));
        Value::Object(out)
    }

    /// A turn over the agent's own protocol, when the turn has someone to ask for permission.
    fn live_turn(&self, agent: Agent, exe: &Path, request: &Request) -> Option<Outcome> {
        // Antigravity takes an image only over its protocol, so a turn with one goes there
        // even when it may change nothing and has nobody to ask.
        let pictured = agent == Agent::Antigravity && !request.images.is_empty();
        if !pictured && (request.read_only || request.approval_dir.is_none()) {
            return None;
        }
        let deadline = Instant::now() + request.timeout;
        let stopped = || {
            self.stopping.load(Ordering::SeqCst)
                || request
                    .cancel
                    .as_ref()
                    .is_some_and(|c| c.load(Ordering::SeqCst))
                || Instant::now() >= deadline
        };
        let mine = Mutex::new(Vec::new());
        let started = |group: u32| {
            lock(&mine).push(group);
            self.track(group);
        };
        let live = Live {
            exe,
            env: self.child_env(),
            request,
            stopped: &stopped,
            started: Some(&started),
        };
        let outcome = match agent {
            Agent::Codex => crate::codex_app::turn(&live),
            Agent::Antigravity => crate::agy_acp::turn(&live),
            Agent::Claude => None,
        };
        // The turn ends its agent before it returns.
        for group in lock(&mine).drain(..) {
            self.forget(group);
        }
        outcome
    }

    fn outcome(
        &self,
        agent: Agent,
        outcome: Outcome,
        request: &Request,
        since: SystemTime,
    ) -> Value {
        let mut files = fresh_files(&request.out, since);
        if !outcome.session.is_empty() && is_session_id(&outcome.session) {
            let own = match agent {
                Agent::Codex => self.home.join(".codex/generated_images"),
                _ => self.home.join(".gemini/antigravity-cli/brain"),
            };
            files.extend(gather(&own.join(&outcome.session), &request.out, since));
        }
        let mut out = Map::new();
        out.insert("agent".into(), json!(agent.as_str()));
        // A refused permission means the task was not done as asked, whatever the agent says.
        out.insert("ok".into(), json!(outcome.ok && outcome.denied.is_empty()));
        out.insert("session".into(), json!(outcome.session));
        out.insert("response".into(), json!(outcome.response));
        if let Some(error) = outcome.error {
            out.insert("error".into(), json!(error));
        }
        if !outcome.denied.is_empty() {
            out.insert("denied".into(), Value::Array(outcome.denied));
        }
        out.insert("files".into(), paths(files));
        Value::Object(out)
    }

    fn antigravity(&self, request: &Request, since: SystemTime) -> Value {
        let Some(exe) = self.executable(Agent::Antigravity.binary()) else {
            return Self::missing(Agent::Antigravity);
        };
        if let Some(outcome) = self.live_turn(Agent::Antigravity, &exe, request) {
            return self.outcome(Agent::Antigravity, outcome, request, since);
        }
        // Headless mode has no way to hand over an image: the agent is told where it is.
        let mut task = request.task.clone();
        for (at, image) in request.images.iter().enumerate() {
            task.push_str(if at == 0 { "\n\nAttached images:" } else { "" });
            task.push_str(&format!("\n{image}"));
        }
        // With --sandbox the default mode lets a headless run use the shell and write files;
        // without it, or in accept-edits mode, those are refused and the turn ends early.
        let mut args: Vec<String> = vec![
            "-p".into(),
            task,
            "--output-format".into(),
            "stream-json".into(),
            if request.access == Some(Access::Full) {
                "--dangerously-skip-permissions".into()
            } else {
                "--sandbox".into()
            },
            "--print-timeout".into(),
            format!("{}s", request.timeout.as_secs()),
        ];
        if request.read_only {
            args.extend(["--mode".into(), "plan".into()]);
        }
        if let Some(id) = &request.resume {
            args.extend(["--conversation".into(), id.clone()]);
        }
        if let Some(model) = &request.model {
            args.extend(["--model".into(), model.clone()]);
        }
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
        if let Some(folder) = request.images.first().and_then(|i| Path::new(i).parent()) {
            args.extend(["--add-dir".into(), folder.to_string_lossy().into_owned()]);
        }
        let heard = Arc::new(Mutex::new(Heard::default()));
        let done = self.execute(
            &exe,
            &args,
            &request.cwd,
            self.child_env(),
            Watch {
                timeout: request.timeout + Duration::from_secs(30),
                cancel: request.cancel.as_deref(),
                on_line: Some(listen(
                    &heard,
                    request.progress.clone(),
                    Heard::antigravity,
                    antigravity_progress,
                )),
            },
        );
        // The stream ends with a "result" event; a plain JSON answer is taken as it is. A run
        // that was stopped has neither, whatever its last line was.
        let result = lock(&heard).result.take();
        let answer = result
            .map(|event| event["result"].clone())
            .or_else(|| serde_json::from_str::<Value>(done.stdout.trim()).ok())
            .filter(|_| !done.stopped && !done.timed_out);
        let Some(answer) = answer else {
            let session = request.resume.clone().unwrap_or_default();
            return Self::failed(Agent::Antigravity, &done, request.timeout, &session);
        };
        let session = answer
            .get("conversation_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let response = answer
            .get("response")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let denied = answer
            .get("denied_actions")
            .cloned()
            .filter(|d| d.as_array().is_some_and(|a| !a.is_empty()));
        let mut files = fresh_files(&request.out, since);
        if !session.is_empty() {
            let own = self
                .home
                .join(".gemini/antigravity-cli/brain")
                .join(session);
            files.extend(gather(&own, &request.out, since));
        }
        let succeeded = answer.get("status").and_then(Value::as_str) == Some("SUCCESS");
        let mut out = Map::new();
        out.insert("agent".into(), json!(Agent::Antigravity.as_str()));
        out.insert(
            "ok".into(),
            json!(succeeded && denied.is_none() && !response.trim().is_empty()),
        );
        out.insert("session".into(), json!(session));
        out.insert("response".into(), json!(response));
        if let Some(denied) = denied {
            // A headless run cannot ask for a permission: it refuses and still exits with 0.
            out.insert("denied".into(), denied);
        }
        out.insert("files".into(), paths(files));
        Value::Object(out)
    }

    fn codex(&self, request: &Request, since: SystemTime) -> Value {
        let Some(exe) = self.executable(Agent::Codex.binary()) else {
            return Self::missing(Agent::Codex);
        };
        if let Some(outcome) = self.live_turn(Agent::Codex, &exe, request) {
            return self.outcome(Agent::Codex, outcome, request, since);
        }
        let mut args: Vec<String> = vec!["exec".into()];
        let sandbox = match (request.read_only, request.access) {
            (true, _) => "read-only",
            (_, Some(Access::Full)) => "danger-full-access",
            _ => "workspace-write",
        };
        if let Some(id) = &request.resume {
            // `exec resume` has no -s: the sandbox goes in as a config value.
            args.extend([
                "resume".into(),
                id.clone(),
                "-c".into(),
                format!("sandbox_mode=\"{sandbox}\""),
            ]);
            // Nor --add-dir: the folder for the files goes in as the sandbox's writable root,
            // as the live turn gives it (`sandbox_workspace_write.writable_roots`).
            if request.out != request.cwd {
                let _ = std::fs::create_dir_all(&request.out);
                // A JSON array of strings is a TOML one too.
                let roots = json!([request.out.to_string_lossy()]);
                args.extend([
                    "-c".into(),
                    format!("sandbox_workspace_write.writable_roots={roots}"),
                ]);
            }
        }
        if let Some(model) = &request.model {
            args.extend(["-c".into(), format!("model=\"{model}\"")]);
        }
        if let Some(effort) = &request.effort {
            args.extend(["-c".into(), format!("model_reasoning_effort=\"{effort}\"")]);
        }
        match &request.resume {
            Some(_) => {}
            None => {
                args.extend([
                    "-s".into(),
                    sandbox.into(),
                    "-C".into(),
                    request.cwd.to_string_lossy().into_owned(),
                ]);
                if request.out != request.cwd {
                    let _ = std::fs::create_dir_all(&request.out);
                    args.extend([
                        "--add-dir".into(),
                        request.out.to_string_lossy().into_owned(),
                    ]);
                }
            }
        }
        // The last message is read from the event stream: no file is written for it in a
        // folder the sandbox may write to.
        args.extend(["--skip-git-repo-check".into(), "--json".into()]);
        for image in &request.images {
            args.extend(["-i".into(), image.clone()]);
        }
        args.extend(["--".into(), request.task.clone()]);
        let heard = Arc::new(Mutex::new(Heard::default()));
        let done = self.execute(
            &exe,
            &args,
            &request.cwd,
            self.child_env(),
            Watch {
                timeout: request.timeout,
                cancel: request.cancel.as_deref(),
                on_line: Some(listen(
                    &heard,
                    request.progress.clone(),
                    Heard::codex,
                    codex_progress,
                )),
            },
        );
        let heard = std::mem::take(&mut *lock(&heard));
        let response = heard.message.unwrap_or_default();
        let session = heard
            .session
            .or_else(|| request.resume.clone())
            .unwrap_or_default();
        let failures = heard.failures;
        if done.stopped
            || done.timed_out
            || (done.code != Some(0) && response.trim().is_empty() && failures.is_empty())
        {
            return Self::failed(Agent::Codex, &done, request.timeout, &session);
        }
        let mut files = fresh_files(&request.out, since);
        if !session.is_empty() {
            let own = self.home.join(".codex/generated_images").join(&session);
            files.extend(gather(&own, &request.out, since));
        }
        let mut out = Map::new();
        out.insert("agent".into(), json!(Agent::Codex.as_str()));
        out.insert(
            "ok".into(),
            json!(done.code == Some(0) && !response.trim().is_empty() && failures.is_empty()),
        );
        out.insert("session".into(), json!(session));
        out.insert("response".into(), json!(response.trim()));
        if !failures.is_empty() {
            out.insert("errors".into(), Value::Array(failures));
        }
        out.insert("files".into(), paths(files));
        Value::Object(out)
    }

    /// One Claude Code turn as an account: the official CLI in print mode with the environment
    /// `relay run` gives it (`env`), so it works on that account's own profile.
    ///
    /// With `approver` (this program) and the request's approval folder, what Claude Code would
    /// ask at a terminal goes to that folder for the owner's device to answer.
    pub fn claude(
        &self,
        exe: &Path,
        env: Env,
        request: &Request,
        approver: Option<&Path>,
    ) -> Value {
        let since = SystemTime::now() - Duration::from_secs(1);
        let mode = match (request.read_only, request.access) {
            (true, _) => "plan",
            (_, Some(Access::Ask)) => "manual",
            (_, Some(Access::Auto)) => "auto",
            (_, Some(Access::Full)) => "bypassPermissions",
            (_, Some(Access::Refuse)) => "dontAsk",
            (_, Some(Access::Edit) | None) => "acceptEdits",
        };
        let mut args: Vec<String> = vec![
            "-p".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
        ];
        if let Some(model) = &request.model {
            args.extend(["--model".into(), model.clone()]);
        }
        if let Some(effort) = &request.effort {
            args.extend(["--effort".into(), effort.clone()]);
        }
        if let Some(id) = &request.resume {
            args.extend(["--resume".into(), id.clone()]);
        }
        for dir in &request.extra_dirs {
            args.extend(["--add-dir".into(), dir.to_string_lossy().into_owned()]);
        }
        if let (Some(approver), Some(dir), false) =
            (approver, &request.approval_dir, request.read_only)
        {
            let server = json!({ "mcpServers": { APPROVAL_SERVER: {
                "command": approver.to_string_lossy(),
                "args": ["__approver"],
                "env": { APPROVAL_DIR_ENV: dir.to_string_lossy() },
            } } });
            args.extend([
                "--mcp-config".into(),
                server.to_string(),
                "--permission-prompt-tool".into(),
                format!("mcp__{APPROVAL_SERVER}__{APPROVAL_TOOL}"),
            ]);
        }
        // The mode comes last of the options: the ones before it take several values.
        args.extend(["--permission-mode".into(), mode.into()]);
        // A message that starts with a dash must not be read as an option.
        args.extend(["--".into(), request.task.clone()]);
        self.running.fetch_add(1, Ordering::SeqCst);
        let heard = Arc::new(Mutex::new(Heard::default()));
        let done = self.execute(
            exe,
            &args,
            &request.cwd,
            env,
            Watch {
                timeout: request.timeout,
                cancel: request.cancel.as_deref(),
                on_line: Some(listen(
                    &heard,
                    request.progress.clone(),
                    Heard::claude,
                    claude_progress,
                )),
            },
        );
        self.running.fetch_sub(1, Ordering::SeqCst);
        let heard = std::mem::take(&mut *lock(&heard));
        // The session is known from the stream's first line, so a turn that was stopped or
        // failed can still be continued.
        let first_session = heard
            .session
            .or_else(|| request.resume.clone())
            .unwrap_or_default();
        // A run that was stopped has no answer, whatever its last line was (its `init` line).
        let answer = heard
            .result
            .or_else(|| serde_json::from_str::<Value>(done.stdout.trim()).ok())
            .filter(|_| !done.stopped && !done.timed_out);
        let Some(answer) = answer else {
            return Self::failed(Agent::Claude, &done, request.timeout, &first_session);
        };
        let response = answer
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let denied = answer
            .get("permission_denials")
            .cloned()
            .filter(|d| d.as_array().is_some_and(|a| !a.is_empty()));
        let failed = answer.get("is_error").and_then(Value::as_bool) == Some(true);
        let mut out = Map::new();
        out.insert("agent".into(), json!("claude"));
        out.insert(
            "ok".into(),
            json!(!failed && denied.is_none() && !response.trim().is_empty()),
        );
        let session = answer
            .get("session_id")
            .and_then(Value::as_str)
            .map_or(first_session, str::to_string);
        out.insert("session".into(), json!(session));
        out.insert("response".into(), json!(response));
        // Claude Code reports a failure, such as an ended sign-in, as its result.
        if failed && !response.trim().is_empty() {
            out.insert("error".into(), json!(response.trim()));
        }
        if let Some(denied) = denied {
            out.insert("denied".into(), denied);
        }
        out.insert("files".into(), paths(fresh_files(&request.out, since)));
        Value::Object(out)
    }

    /// Runs the task and waits for it.
    pub fn run(&self, request: &Request) -> Value {
        // A file written in the same second as the start still counts.
        let since = SystemTime::now() - Duration::from_secs(1);
        self.running.fetch_add(1, Ordering::SeqCst);
        let result = match request.to {
            Agent::Antigravity => self.antigravity(request, since),
            Agent::Codex => self.codex(request, since),
            Agent::Claude => json!({
                "agent": "claude",
                "ok": false,
                "error": "Claude Code is not a delegate.",
            }),
        };
        self.running.fetch_sub(1, Ordering::SeqCst);
        result
    }

    /// Starts the task and returns the job to ask about later.
    pub fn start(self: &Arc<Self>, request: Request) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        lock(&self.jobs).insert(id.clone(), Job::Running);
        let (this, job) = (self.clone(), id.clone());
        std::thread::spawn(move || {
            let run = std::panic::AssertUnwindSafe(|| this.run(&request));
            let result = relay_core::panic_containment::contain(run).unwrap_or_else(
                |_| json!({ "ok": false, "error": "The task failed unexpectedly." }),
            );
            lock(&this.jobs).insert(job, Job::Done(result));
        });
        id
    }

    /// A background job's result, waiting up to `wait` for it to finish.
    pub fn result(&self, job: &str, wait: Duration) -> Result<Value, String> {
        let deadline = Instant::now() + wait;
        loop {
            match lock(&self.jobs).get(job) {
                None => return Err(format!("No job called {job} was started by this server.")),
                Some(Job::Done(result)) => {
                    return Ok(json!({ "job": job, "status": "done", "result": result }));
                }
                Some(Job::Running) => {}
            }
            if Instant::now() >= deadline || self.stopping.load(Ordering::SeqCst) {
                return Ok(json!({ "job": job, "status": "running" }));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// What `agy usage` reports for the account signed in to the Antigravity CLI.
    pub fn antigravity_usage(&self) -> Option<Value> {
        let exe = self.executable(Agent::Antigravity.binary())?;
        let done = self.execute(
            &exe,
            &["usage".into()],
            &self.home,
            self.child_env(),
            Watch {
                timeout: Duration::from_secs(30),
                cancel: None,
                on_line: None,
            },
        );
        let rows: Vec<Value> = agy_usage_rows(&done.stdout)
            .into_iter()
            .map(|usage| {
                let mut row = Map::new();
                row.insert("group".into(), json!(usage.group));
                row.insert("window".into(), json!(usage.window));
                row.insert("remaining".into(), json!(usage.remaining));
                if let Some(at) = usage.resets_at {
                    row.insert("resetsAt".into(), json!(at));
                }
                Value::Object(row)
            })
            .collect();
        (!rows.is_empty()).then(|| Value::Array(rows))
    }

    /// Codex's and Antigravity's own conversations on this computer: `agent`, `id`, `folder`,
    /// `title`, `updatedAt` each.
    pub fn agent_sessions(&self) -> Vec<Value> {
        let mut all = Vec::new();
        for agent in [Agent::Codex, Agent::Antigravity] {
            let Some(exe) = self.executable(agent.binary()) else {
                continue;
            };
            let listed = match agent {
                Agent::Codex => crate::codex_app::sessions(&exe, self.child_env()),
                _ => crate::agy_acp::sessions(&exe, self.child_env()),
            };
            all.extend(listed.into_iter().filter(|s| is_session_id(&s.id)).map(|s| {
                json!({
                    "agent": agent.as_str(), "id": s.id, "folder": s.folder, "title": s.title,
                    "updatedAt": s.updated_at,
                })
            }));
        }
        all
    }

    /// The last messages of one of those conversations: `role` and `text` each.
    pub fn agent_transcript(&self, agent: Agent, id: &str) -> Option<Value> {
        let exe = self.executable(agent.binary())?;
        let messages = match agent {
            Agent::Codex => crate::codex_app::transcript(&exe, self.child_env(), id),
            Agent::Antigravity => crate::agy_acp::transcript(&exe, self.child_env(), id),
            Agent::Claude => None,
        }?;
        Some(json!(
            messages
                .iter()
                .map(|(role, text)| json!({ "role": role, "text": text }))
                .collect::<Vec<_>>()
        ))
    }

    /// The models Codex offers: `id`, `name`, `note`, the `efforts` each takes and which is
    /// the `default`. Read from the CLI's own server.
    pub fn codex_models(&self) -> Vec<Value> {
        match self.executable(Agent::Codex.binary()) {
            Some(exe) => crate::codex_app::models(&exe, self.child_env()),
            None => Vec::new(),
        }
    }

    /// The models `agy models` lists: `id` and `name` each.
    pub fn antigravity_models(&self) -> Vec<Value> {
        let Some(exe) = self.executable(Agent::Antigravity.binary()) else {
            return Vec::new();
        };
        let done = self.execute(
            &exe,
            &["models".into()],
            &self.home,
            self.child_env(),
            Watch {
                timeout: Duration::from_secs(30),
                cancel: None,
                on_line: None,
            },
        );
        done.stdout
            .lines()
            .filter_map(|line| {
                let (id, name) = line.split_once('\t').unwrap_or((line, ""));
                let (id, name) = (id.trim(), name.trim());
                let name: String = if name.is_empty() { id } else { name }
                    .chars()
                    .take(80)
                    .collect();
                is_model(id).then(|| json!({ "id": id, "name": name }))
            })
            .collect()
    }

    /// Stops every delegate still running and waits a little for them to end.
    pub fn shutdown(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.running.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Linux runs no file that is open for writing, as a CLI is while it is updated.
    #[cfg(unix)]
    #[test]
    fn a_program_that_is_still_written_is_started_as_soon_as_it_can_be() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("cli");
        std::fs::write(&exe, "#!/bin/sh\nexit 7\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let writer = std::fs::OpenOptions::new().append(true).open(&exe).unwrap();
        let written = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(writer);
        });
        let mut child = spawn_in_group(&mut Command::new(&exe)).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(7));
        written.join().unwrap();
    }

    #[test]
    fn a_run_that_prints_without_end_keeps_a_bounded_tail_and_still_gives_its_answer() {
        let delegates = Delegates::with_fallback(
            Env::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
            Vec::new(),
        );
        // 24 MB of short lines, one line far longer than any event, then the events.
        let script = "yes 'a line of noise' | head -c 24000000\nhead -c 9000000 /dev/zero | tr '\\0' x\necho\necho '{\"type\":\"thread.started\",\"thread_id\":\"t-big\"}'\necho '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"Done.\"}}'\nhead -c 3000000 /dev/zero | tr '\\0' e >&2";
        let heard = Arc::new(Mutex::new(Heard::default()));
        let done = delegates.execute(
            Path::new("/bin/sh"),
            &["-c".to_owned(), script.to_owned()],
            Path::new("/"),
            Env::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
            Watch {
                timeout: Duration::from_secs(60),
                cancel: None,
                on_line: Some(listen(&heard, None, Heard::codex, codex_progress)),
            },
        );
        assert_eq!(done.code, Some(0));
        assert!(done.stdout.len() <= OUTPUT_TAIL, "{}", done.stdout.len());
        assert!(
            done.stderr.len() <= ERROR_OUTPUT_TAIL,
            "{}",
            done.stderr.len()
        );
        // The tail is the end of what was printed.
        assert!(done.stdout.ends_with("\"text\":\"Done.\"}}\n"));
        let heard = lock(&heard);
        assert_eq!(heard.session.as_deref(), Some("t-big"));
        assert_eq!(heard.message.as_deref(), Some("Done."));
    }

    #[test]
    fn a_tail_is_cut_at_a_character() {
        let mut text = "é".repeat(10);
        keep_tail(&mut text, 5, true);
        assert_eq!(text, "éé");
        let mut short = "abc".to_owned();
        keep_tail(&mut short, 2, false);
        assert_eq!(short, "abc");
    }
}
