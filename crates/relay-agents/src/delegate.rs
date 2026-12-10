//! Hands one task to another vendor's own CLI (`codex` or Antigravity's `agy`) and reports what
//! came back. The task text goes to that CLI unchanged, on the sign-in the CLI already has:
//! nothing here reads a credential or sends a model request itself.

use std::collections::HashMap;
use std::io::Read;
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

/// Starts `exe` in its own process group with all three pipes, as a protocol client needs.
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
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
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

/// Reads one line of each CLI's event stream into progress.
fn claude_progress(line: &str, progress: &Progress) {
    let Ok(event) = serde_json::from_str::<Value>(line) else {
        return;
    };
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

fn codex_progress(line: &str, progress: &Progress) {
    let Ok(event) = serde_json::from_str::<Value>(line) else {
        return;
    };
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

fn antigravity_progress(line: &str, progress: &Progress) {
    let Ok(event) = serde_json::from_str::<Value>(line) else {
        return;
    };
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

/// The last line of an event stream that is the event named `kind` under `key`.
fn last_event(stdout: &str, key: &str, kind: &str) -> Option<Value> {
    stdout
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event.get(key).and_then(Value::as_str) == Some(kind))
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

/// Copies what the delegate left in its own folder into `out`, unless it is already there.
fn gather(own: &Path, out: &Path, since: SystemTime) -> Vec<PathBuf> {
    let mut gathered = Vec::new();
    let mut left = Vec::new();
    fresh_files_to(own, since, 0, &mut left);
    for file in left {
        let Some(name) = file.file_name() else {
            continue;
        };
        let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
        let already = std::fs::read_dir(out)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                // The delegate's own copy: same kind and size, written during this task.
                p.extension() == file.extension()
                    && changed_since(p, since)
                    && std::fs::metadata(p).is_ok_and(|m| m.len() == size)
            });
        if let Some(existing) = already {
            gathered.push(existing);
            continue;
        }
        let dest = out.join(name);
        if std::fs::create_dir_all(out).is_ok() && std::fs::copy(&file, &dest).is_ok() {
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

/// Finds `name` on `PATH` in `env`, else in `fallback`.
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
        .flat_map(|dir| {
            files
                .iter()
                .map(move |file| dir.join(file))
                .collect::<Vec<_>>()
        })
        .find(|candidate| candidate.is_file())
}

/// Finds `name` on `PATH` in `env`, else in [`fallback_dirs`].
pub fn find_executable(env: &Env, name: &str) -> Option<PathBuf> {
    find_executable_with_fallback(env, &fallback_dirs(env), name)
}

/// Environment for a child agent CLI: keys meant for other agents stay behind.
pub fn child_env(env: &Env) -> Env {
    const DROP: &[&str] = &[
        "ANTHROPIC_",
        "CLAUDE_CODE_",
        "CLAUDECODE",
        "OPENAI_API_KEY",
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
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let spawned = command.spawn();
        let mut child = match spawned {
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
        let drain = |pipe: Option<Box<dyn Read + Send>>| {
            std::thread::spawn(move || {
                let mut text = Vec::new();
                if let Some(mut pipe) = pipe {
                    let _ = pipe.read_to_end(&mut text);
                }
                String::from_utf8_lossy(&text).into_owned()
            })
        };
        let out_pipe = child.stdout.take();
        let stdout = std::thread::spawn(move || {
            use std::io::BufRead;
            let mut text = String::new();
            for line in out_pipe
                .into_iter()
                .flat_map(|pipe| std::io::BufReader::new(pipe).split(b'\n'))
                .flatten()
            {
                let line = String::from_utf8_lossy(&line).into_owned();
                if let Some(on_line) = &on_line {
                    on_line(&line);
                }
                text.push_str(&line);
                text.push('\n');
            }
            text
        });
        let stderr = drain(child.stderr.take().map(|p| Box::new(p) as _));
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

    fn failed(agent: Agent, done: &Finished, timeout: Duration) -> Value {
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
        json!({ "agent": agent.as_str(), "ok": false, "error": error })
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
        let live = Live {
            exe,
            env: self.child_env(),
            request,
            stopped: &stopped,
        };
        match agent {
            Agent::Codex => crate::codex_app::turn(&live),
            Agent::Antigravity => crate::agy_acp::turn(&live),
            Agent::Claude => None,
        }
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
        out.insert("ok".into(), json!(outcome.ok));
        out.insert("session".into(), json!(outcome.session));
        out.insert("response".into(), json!(outcome.response));
        if let Some(error) = outcome.error {
            out.insert("error".into(), json!(error));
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
        let progress = request.progress.clone();
        let done = self.execute(
            &exe,
            &args,
            &request.cwd,
            self.child_env(),
            Watch {
                timeout: request.timeout + Duration::from_secs(30),
                cancel: request.cancel.as_deref(),
                on_line: progress
                    .map(|p| Arc::new(move |l: &str| antigravity_progress(l, &p)) as _),
            },
        );
        // The stream ends with a "result" event; a plain JSON answer is taken as it is.
        let answer = last_event(&done.stdout, "event", "result")
            .map(|event| event["result"].clone())
            .or_else(|| serde_json::from_str::<Value>(done.stdout.trim()).ok());
        let Some(answer) = answer else {
            return Self::failed(Agent::Antigravity, &done, request.timeout);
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
        let last =
            std::env::temp_dir().join(format!("relay-delegate-{}.txt", uuid::Uuid::new_v4()));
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
        args.extend([
            "--skip-git-repo-check".into(),
            "--json".into(),
            "-o".into(),
            last.to_string_lossy().into_owned(),
        ]);
        for image in &request.images {
            args.extend(["-i".into(), image.clone()]);
        }
        args.extend(["--".into(), request.task.clone()]);
        let progress = request.progress.clone();
        let done = self.execute(
            &exe,
            &args,
            &request.cwd,
            self.child_env(),
            Watch {
                timeout: request.timeout,
                cancel: request.cancel.as_deref(),
                on_line: progress.map(|p| Arc::new(move |l: &str| codex_progress(l, &p)) as _),
            },
        );
        let response = std::fs::read_to_string(&last).unwrap_or_default();
        let _ = std::fs::remove_file(&last);
        let mut session = request.resume.clone().unwrap_or_default();
        let mut failures = Vec::new();
        for event in done
            .stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        {
            match event.get("type").and_then(Value::as_str) {
                Some("thread.started") => {
                    if let Some(id) = event.get("thread_id").and_then(Value::as_str) {
                        session = id.to_string();
                    }
                }
                Some("error" | "turn.failed") => failures.push(event),
                _ => {}
            }
        }
        if done.code != Some(0) && response.trim().is_empty() && failures.is_empty() {
            return Self::failed(Agent::Codex, &done, request.timeout);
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
        let progress = request.progress.clone();
        let done = self.execute(
            exe,
            &args,
            &request.cwd,
            env,
            Watch {
                timeout: request.timeout,
                cancel: request.cancel.as_deref(),
                on_line: progress.map(|p| Arc::new(move |l: &str| claude_progress(l, &p)) as _),
            },
        );
        self.running.fetch_sub(1, Ordering::SeqCst);
        let answer = last_event(&done.stdout, "type", "result")
            .or_else(|| serde_json::from_str::<Value>(done.stdout.trim()).ok());
        let Some(answer) = answer else {
            return Self::failed(Agent::Claude, &done, request.timeout);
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
        out.insert(
            "session".into(),
            answer.get("session_id").cloned().unwrap_or(json!("")),
        );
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
