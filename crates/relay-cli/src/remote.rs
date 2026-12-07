//! `relay remote`: the user's own paired devices see and steer coding-agent sessions on this
//! computer. Each message is one turn of the vendor's own CLI (`claude -p`, `codex exec`,
//! `agy -p`), continued by its session id, so nothing here holds a credential or a model
//! connection. This module is the state and the answers; `remote_server` puts it on a socket.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use relay_core::shared::proxy_url::{is_loopback_host, is_tailscale_ipv4};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use base64::Engine;

use crate::delegate::{Access, Agent, Progress, Request, is_effort, is_model, is_session_id};

pub const COOKIE: &str = "relay_device";
/// The header a browser cannot add across sites without a preflight this server never answers.
pub const MARKER_HEADER: &str = "x-relay-remote";
pub const PAIR_TTL_MS: i64 = 5 * 60_000;
const PAIR_ATTEMPTS: u32 = 5;
const MAX_PROMPT: usize = 20_000;
const MAX_SESSIONS: usize = 100;
/// Turns that may run at once, over all sessions.
const MAX_RUNNING: usize = 4;
/// The messages one session keeps; older ones are dropped.
const MAX_MESSAGES: usize = 400;
/// One pairing attempt at a time, so the attempt count and the device list are not raced.
static PAIRING: Mutex<()> = Mutex::new(());
const MAX_FOLDERS: usize = 300;
const TURN_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const INDEX: &str = include_str!("remote.html");
/// What a phone needs to put the page on its home screen as an app.
const MANIFEST: &str = r##"{"name":"Relay","short_name":"Relay","start_url":"/","display":"standalone","background_color":"#161513","theme_color":"#161513","icons":[{"src":"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 512 512'%3E%3Crect width='512' height='512' rx='112' fill='%23b4532a'/%3E%3Cpath d='M176 144h104a72 72 0 0 1 22 140l50 84h-56l-44-78h-28v78h-48zm48 44v58h52a29 29 0 0 0 0-58z' fill='%23fff'/%3E%3C/svg%3E","sizes":"any","type":"image/svg+xml","purpose":"any"}]}"##;
/// How much of a folder's changes one answer carries.
const MAX_DIFF: usize = 300 * 1024;

/// How much of the status one answer carries, and how long git may take.
const MAX_STATUS: usize = 64 * 1024;
const GIT_TIME: Duration = Duration::from_secs(10);

/// Runs git on the repository that is this very folder, reads at most `cap` bytes of what it
/// prints and ends it. `None` when it failed, printed nothing readable, or took too long.
fn git(folder: &Path, args: &[&str], cap: usize) -> Option<(String, bool)> {
    use std::io::Read;
    let mut child = std::process::Command::new("git")
        .arg(format!("--git-dir={}", folder.join(".git").display()))
        .arg(format!("--work-tree={}", folder.display()))
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(folder)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let pipe = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.take(cap as u64 + 1).read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });
    let read = rx.recv_timeout(GIT_TIME).ok();
    let cut = read.as_ref().is_some_and(|bytes| bytes.len() > cap);
    // Whatever it still wanted to print is not wanted.
    if cut || read.is_none() {
        let _ = child.kill();
    }
    let done = child.wait().ok()?;
    let mut bytes = read?;
    if !cut && !done.success() {
        return None;
    }
    bytes.truncate(cap);
    Some((String::from_utf8_lossy(&bytes).into_owned(), cut))
}

/// What changed in a session's folder since its last commit, as git tells it. Only a folder
/// that is itself a repository is read, with its own `.git` named outright, so that nothing
/// above it, no other work tree and no submodule is looked at. A repository whose own
/// configuration names filters is not read at all: git would run them.
fn changes(folder: &Path) -> Value {
    if !folder.join(".git").is_dir() {
        return json!({ "repository": false });
    }
    let filters = git(
        folder,
        &[
            "config",
            "--local",
            "--includes",
            "--name-only",
            "--get-regexp",
            r"^filter\.",
        ],
        4096,
    );
    if filters.is_some_and(|(names, _)| !names.trim().is_empty()) {
        return json!({ "repository": true, "hidden": true });
    }
    let status = git(
        folder,
        &[
            "status",
            "--short",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ],
        MAX_STATUS,
    );
    let Some((status, status_cut)) = status else {
        return json!({ "repository": false });
    };
    let shape = [
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=all",
    ];
    let against_head: Vec<&str> = ["diff", "HEAD"].into_iter().chain(shape).collect();
    let unstaged: Vec<&str> = ["diff"].into_iter().chain(shape).collect();
    let (diff, diff_cut) = git(folder, &against_head, MAX_DIFF)
        .or_else(|| git(folder, &unstaged, MAX_DIFF))
        .unwrap_or_default();
    json!({ "repository": true, "status": status, "diff": diff, "truncated": status_cut || diff_cut })
}

pub fn sha(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn secret() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// A paired device. Only the hash of its secret is kept.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub hash: String,
    pub created_at: i64,
    /// The tailnet name the device paired through; it is answered on that name only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Pairing {
    hash: String,
    expires_at: i64,
    attempts: u32,
}

/// What `relay remote` keeps in Relay's data folder, readable by this user only. The server
/// reads devices and the pairing code again on every use, so `relay remote pair` and `relay
/// remote revoke` take effect while it runs.
#[derive(Clone)]
pub struct RemoteFiles {
    pub dir: PathBuf,
}

impl RemoteFiles {
    fn read<T: for<'de> Deserialize<'de>>(&self, name: &str) -> Option<T> {
        serde_json::from_str(&std::fs::read_to_string(self.dir.join(name)).ok()?).ok()
    }

    fn write<T: Serialize>(&self, name: &str, value: &T) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let (file, temp) = (
            self.dir.join(name),
            self.dir
                .join(format!(".{name}.{}", uuid::Uuid::new_v4().simple())),
        );
        std::fs::write(
            &temp,
            serde_json::to_string_pretty(value).unwrap_or_default(),
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
            std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(temp, file)
    }

    pub fn devices(&self) -> Vec<Device> {
        self.read("devices.json").unwrap_or_default()
    }

    pub fn save_devices(&self, devices: &[Device]) -> std::io::Result<()> {
        self.write("devices.json", &devices)
    }

    /// A new one-time code that pairs one device within five minutes; it replaces any other.
    pub fn new_pairing(&self, now: i64) -> std::io::Result<String> {
        let code = secret()[..20].to_string();
        self.write(
            "pairing.json",
            &Pairing {
                hash: sha(&code),
                expires_at: now + PAIR_TTL_MS,
                attempts: 0,
            },
        )?;
        Ok(code)
    }

    fn pair(&self, code: &str, name: &str, now: i64, host: Option<String>) -> Option<String> {
        let _one = lock(&PAIRING);
        let mut pairing: Pairing = self.read("pairing.json")?;
        let file = self.dir.join("pairing.json");
        if now > pairing.expires_at || pairing.attempts >= PAIR_ATTEMPTS {
            let _ = std::fs::remove_file(file);
            return None;
        }
        if sha(code) != pairing.hash {
            pairing.attempts += 1;
            let _ = self.write("pairing.json", &pairing);
            return None;
        }
        let _ = std::fs::remove_file(file);
        let (id, secret) = (secret()[..8].to_string(), secret());
        let mut devices = self.devices();
        devices.push(Device {
            id: id.clone(),
            name: name.chars().take(60).collect(),
            hash: sha(&secret),
            created_at: now,
            host,
        });
        self.save_devices(&devices).ok()?;
        Some(format!("{id}.{secret}"))
    }

    fn device(&self, cookies: Option<&str>) -> Option<Device> {
        let token = cookies?.split(';').find_map(|part| {
            part.trim()
                .strip_prefix(COOKIE)
                .and_then(|rest| rest.strip_prefix('='))
        })?;
        let (id, secret) = token.split_once('.')?;
        self.devices()
            .into_iter()
            .find(|d| d.id == id && d.hash == sha(secret))
    }
}

/// A Claude account the remote may run Claude Code as.
#[derive(Clone, Debug)]
pub struct AccountChoice {
    pub id: String,
    pub name: String,
}

pub struct Config {
    /// The address the server listens on.
    pub bind: String,
    /// Sessions work in these folders or one level below them.
    pub roots: Vec<PathBuf>,
    /// Claude accounts allowed here; none means no Claude Code sessions.
    pub accounts: Vec<AccountChoice>,
    /// Told when a turn ends by itself: the agent's name and whether it went well. Never any
    /// text of the conversation.
    pub notify: Option<Notify>,
}

pub type Notify = Arc<dyn Fn(&str, bool) + Send + Sync>;
/// How long limits read for one device's screen are shown again without reading.
const LIMITS_TTL_MS: i64 = 60_000;

/// One turn for the vendor CLI: the remote's only way to make an agent do anything.
pub struct Turn {
    pub agent: Agent,
    pub account: Option<AccountChoice>,
    pub request: Request,
}

pub trait TurnRunner: Send + Sync {
    /// The result as `delegate` gives it: `ok`, `session`, `response`, `denied`, `files`, `error`.
    fn run(&self, turn: &Turn) -> Value;
    /// Every account's limits, as `relay usage --json` and `agy usage` report them.
    fn limits(&self) -> Result<Value, String>;
    /// The models to offer for each agent: `id`, `name`, and where known a `note`, the
    /// `efforts` it takes and whether it is the `default`.
    fn models(&self) -> Value {
        json!({})
    }
    /// The account's Claude Code sessions on this computer: `id`, `folder`, `title`,
    /// `updatedAt`.
    fn desktop_sessions(&self, _account: &AccountChoice) -> Vec<Value> {
        Vec::new()
    }
    /// The last messages of one of those sessions: `role` and `text` each.
    fn desktop_transcript(&self, _account: &AccountChoice, _id: &str) -> Option<Value> {
        None
    }
    /// Codex's and Antigravity's own conversations on this computer: `agent`, `id`, `folder`,
    /// `title`, `updatedAt`.
    fn agent_sessions(&self) -> Vec<Value> {
        Vec::new()
    }
    /// The last messages of one of those.
    fn agent_transcript(&self, _agent: Agent, _id: &str) -> Option<Value> {
        None
    }
    /// Starts signing the account in to Claude Code again, for the owner to finish on the
    /// device. `lang` is the device's language, for the words that come back.
    fn sign_in(&self, _account: &AccountChoice, _lang: &str) -> Result<Box<dyn SignIn>, String> {
        Err("Signing in again is not offered here.".into())
    }
}

/// A Claude Code sign-in the owner finishes on the device: the page they open there, and
/// the code that page shows them, handed back. Dropping one ends it.
pub trait SignIn: Send {
    /// The vendor's sign-in page.
    fn url(&self) -> &str;
    /// Hands over the code and waits for the sign-in to end: what it said, either way.
    fn finish(self: Box<Self>, code: &str) -> Result<String, String>;
}

/// A sign-in waiting for its code, with when it started.
type Started = (i64, Box<dyn SignIn>);

/// How long a sign-in waits for its code, in milliseconds.
const SIGN_IN_FOR: i64 = 10 * 60 * 1000;

/// An attached image: at most this many, each at most this large.
const MAX_IMAGES: usize = 4;
const MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024;
/// What the agent is doing now, kept while a turn runs.
const MAX_LIVE: usize = 200;
/// How much of what an agent did is kept with its answer.
const MAX_STEPS: usize = 60;
const MAX_STEP_TEXT: usize = 600;
/// The most one of those entries holds.
const MAX_LIVE_TEXT: usize = 8000;
/// How long the list of this computer's own sessions is shown again without reading.
const DESKTOP_TTL_MS: i64 = 20_000;
/// Codex's and Antigravity's lists start their CLI to be read, so they are read far less often.
const AGENT_LIST_TTL_MS: i64 = 5 * 60_000;

/// The extension an image's first bytes say it has.
fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("jpg"),
        [b'G', b'I', b'F', b'8', ..] => Some("gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("webp"),
        _ => None,
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Message {
    role: String,
    text: String,
    at: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    files: Vec<String>,
    /// What the agent did on the way to this answer: `kind` ("tool" or "text") and `text`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    steps: Vec<Value>,
    /// The turn failed because Claude Code is no longer signed in as the account.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    sign_in: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Session {
    id: String,
    agent: String,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    account: Option<String>,
    folder: String,
    read_only: bool,
    title: String,
    #[serde(default)]
    native: Option<String>,
    #[serde(default)]
    running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    /// How freely the agent may act when it may change files: an [`Access`] name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    access: Option<String>,
    updated_at: i64,
    messages: Vec<Message>,
}

impl Session {
    /// What the agent may do: "read", or one of [`Access`]'s names.
    fn access_name(&self) -> &str {
        match (self.read_only, &self.access) {
            (true, _) => "read",
            (_, Some(name)) => name,
            _ => "edit",
        }
    }

    fn summary(&self) -> Value {
        json!({
            "id": self.id, "agent": self.agent, "account": self.account, "folder": self.folder,
            "readOnly": self.read_only, "title": self.title, "running": self.running,
            "updatedAt": self.updated_at, "model": self.model, "effort": self.effort,
            "access": self.access_name(),
            "failed": self.messages.last().is_some_and(|m| m.role == "error"),
        })
    }
}

/// The model and the effort a request names; an empty name is the CLI's own default.
fn chosen(body: &Value) -> Result<(Option<String>, Option<String>), Reply> {
    let named = |key: &str, fits: fn(&str) -> bool, refusal: &str| match body
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
    {
        "" => Ok(None),
        name if fits(name) => Ok(Some(name.to_string())),
        _ => Err(refuse(400, refusal)),
    };
    Ok((
        named("model", is_model, "That is not a model name.")?,
        named("effort", is_effort, "That is not an effort level.")?,
    ))
}

/// What a request says the agent may do: whether it may change files, and how freely.
/// `None` when it says nothing, so a session goes on as it was. `access` is "read" or one
/// of [`Access`]'s names the agent offers; an older page sends only `readOnly`.
fn access_of(body: &Value, agent: &str) -> Result<Option<(bool, Option<String>)>, Reply> {
    let agent = match agent {
        "claude" => Agent::Claude,
        "antigravity" => Agent::Antigravity,
        _ => Agent::Codex,
    };
    match body.get("access").and_then(Value::as_str) {
        Some("read") => Ok(Some((true, None))),
        Some(name) => match Access::parse(name).filter(|a| a.offered_by(agent)) {
            Some(access) => Ok(Some((false, Some(access.as_str().to_string())))),
            None => Err(refuse(400, "That is not a way this agent can work.")),
        },
        None => Ok(body
            .get("readOnly")
            .and_then(Value::as_bool)
            .map(|read_only| (read_only, None))),
    }
}

pub struct Incoming<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub host: Option<&'a str>,
    pub origin: Option<&'a str>,
    pub cookie: Option<&'a str>,
    /// Whether the request carries [`MARKER_HEADER`].
    pub marker: bool,
    pub body: &'a str,
}

#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
    pub cookie: Option<String>,
}

fn reply(status: u16, body: Value) -> Reply {
    Reply {
        status,
        content_type: "application/json",
        body: body.to_string(),
        cookie: None,
    }
}

fn refuse(status: u16, message: &str) -> Reply {
    reply(status, json!({ "error": message }))
}

fn host_name(host: &str) -> String {
    let host = host.trim();
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map_or(host, |(name, port)| {
            if port.bytes().all(|b| b.is_ascii_digit()) {
                name
            } else {
                host
            }
        }),
    };
    name.to_ascii_lowercase()
}

/// Only the names the server is reached by are answered, as the gateway does: loopback, the
/// address it listens on, and on a Tailscale address the tailnet's own names.
pub fn host_allowed(host: Option<&str>, bind: &str) -> bool {
    let Some(name) = host.map(host_name).filter(|n| !n.is_empty()) else {
        return false;
    };
    is_loopback_host(&name)
        || name == bind
        || (is_tailscale_ipv4(bind) && name.ends_with(".ts.net"))
}

pub struct Remote {
    files: RemoteFiles,
    config: Config,
    runner: Arc<dyn TurnRunner>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    sessions: Mutex<Vec<Session>>,
    cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    limits: Mutex<Option<(i64, Value)>>,
    live: Mutex<HashMap<String, Vec<Value>>>,
    desktop: Mutex<Option<(i64, Vec<Value>)>>,
    agent_list: Mutex<Option<(i64, Vec<Value>)>>,
    reading: Mutex<()>,
    models: std::sync::OnceLock<Value>,
    /// Sign-ins started from a device, by account id, with when each started.
    sign_ins: Mutex<HashMap<String, Started>>,
}

impl Remote {
    pub fn new(
        files: RemoteFiles,
        config: Config,
        runner: Arc<dyn TurnRunner>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Remote> {
        // A turn that was running when the server stopped did not finish.
        let mut sessions: Vec<Session> = files.read("sessions.json").unwrap_or_default();
        for session in &mut sessions {
            session.running = false;
        }
        Arc::new(Remote {
            files,
            config,
            runner,
            now,
            sessions: Mutex::new(sessions),
            cancels: Mutex::new(HashMap::new()),
            limits: Mutex::new(None),
            live: Mutex::new(HashMap::new()),
            desktop: Mutex::new(None),
            agent_list: Mutex::new(None),
            reading: Mutex::new(()),
            models: std::sync::OnceLock::new(),
            sign_ins: Mutex::new(HashMap::new()),
        })
    }

    /// The account a sign-in request names, if it is one open to remote sessions.
    fn signing_in(&self, body: &Value) -> Result<AccountChoice, Reply> {
        let name = body
            .get("account")
            .and_then(Value::as_str)
            .unwrap_or_default();
        self.config
            .accounts
            .iter()
            .find(|a| a.name == name)
            .cloned()
            .ok_or_else(|| refuse(403, "This account is not open to remote sessions."))
    }

    /// Starts Claude Code's sign-in for an account, or gives the page of the one already
    /// waiting for its code.
    fn sign_in_start(&self, body: &Value) -> Reply {
        let account = match self.signing_in(body) {
            Ok(account) => account,
            Err(refused) => return refused,
        };
        let lang = body
            .get("lang")
            .and_then(Value::as_str)
            .filter(|l| (1..=16).contains(&l.len()))
            .filter(|l| l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or("en");
        let now = (self.now)();
        {
            let mut open = lock(&self.sign_ins);
            // One nobody finished in time is ended: dropping it ends the CLI.
            open.retain(|_, (at, _)| now - *at < SIGN_IN_FOR);
            if let Some((_, started)) = open.get(&account.id) {
                return reply(200, json!({ "url": started.url() }));
            }
        }
        match self.runner.sign_in(&account, lang) {
            Ok(started) => {
                let url = started.url().to_string();
                lock(&self.sign_ins).insert(account.id.clone(), (now, started));
                reply(200, json!({ "url": url }))
            }
            Err(error) => refuse(502, &error),
        }
    }

    /// Hands the code the sign-in page showed to the sign-in waiting for it.
    fn sign_in_finish(&self, body: &Value) -> Reply {
        let account = match self.signing_in(body) {
            Ok(account) => account,
            Err(refused) => return refused,
        };
        let code = body
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        // A code is one word of printable characters: nothing else reaches the CLI.
        if code.is_empty() || code.len() > 2000 || !code.chars().all(|c| c.is_ascii_graphic()) {
            return refuse(400, "That is not a sign-in code.");
        }
        let started = lock(&self.sign_ins).remove(&account.id);
        let Some((at, started)) = started else {
            return refuse(409, "This sign-in has ended. Start it again.");
        };
        if (self.now)() - at >= SIGN_IN_FOR {
            return refuse(409, "This sign-in has ended. Start it again.");
        }
        match started.finish(code) {
            Ok(said) => {
                // The account's limits can be read again.
                *lock(&self.limits) = None;
                reply(200, json!({ "ok": true, "message": said }))
            }
            Err(error) => refuse(400, &error),
        }
    }

    fn save(&self, sessions: &[Session]) {
        let _ = self.files.write("sessions.json", &sessions);
    }

    /// The folders a session may work in: each root and the folders directly inside it.
    fn folders(&self) -> Vec<String> {
        let mut out = Vec::new();
        for root in &self.config.roots {
            out.push(root.to_string_lossy().into_owned());
            let mut children: Vec<PathBuf> = std::fs::read_dir(root)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_dir()
                        && p.file_name()
                            .is_some_and(|n| !n.to_string_lossy().starts_with('.'))
                })
                .collect();
            children.sort();
            out.extend(children.iter().map(|p| p.to_string_lossy().into_owned()));
        }
        out.truncate(MAX_FOLDERS);
        out
    }

    fn folder(&self, asked: &str) -> Option<PathBuf> {
        let folder = real_root(Path::new(asked))?;
        self.config
            .roots
            .iter()
            .any(|root| {
                // A hidden folder (.git, .ssh) is never one to work in.
                let hidden = folder
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'));
                folder == *root || (folder.parent() == Some(root.as_path()) && !hidden)
            })
            .then_some(folder)
    }

    fn state(&self) -> Value {
        let mut sessions: Vec<Value> = lock(&self.sessions).iter().map(Session::summary).collect();
        for session in &mut sessions {
            let asks = session["running"] == true
                && self
                    .pending_approval(session["id"].as_str().unwrap_or_default())
                    .is_some();
            session["waiting"] = json!(asks);
        }
        // Each agent's ways to run, most careful first.
        let offered = |agent: Agent| {
            let mut names = vec!["read"];
            let all = [
                Access::Ask,
                Access::Edit,
                Access::Auto,
                Access::Full,
                Access::Refuse,
            ];
            names.extend(
                all.iter()
                    .filter(|a| a.offered_by(agent))
                    .map(|a| a.as_str()),
            );
            names
        };
        json!({
            "access": {
                "claude": offered(Agent::Claude),
                "codex": offered(Agent::Codex),
                "antigravity": offered(Agent::Antigravity),
            },
            "agents": ["claude", "codex", "antigravity"],
            "accounts": self.config.accounts.iter().map(|a| a.name.clone()).collect::<Vec<_>>(),
            "folders": self.folders(),
            "sessions": sessions,
        })
    }

    fn approvals(&self, id: &str) -> PathBuf {
        self.files.dir.join("approvals").join(id)
    }

    /// The permission question a running turn is waiting on, if any.
    fn pending_approval(&self, id: &str) -> Option<Value> {
        let dir = self.approvals(id);
        let mut asked: Vec<PathBuf> = std::fs::read_dir(&dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().ends_with(".request.json"))
            .collect();
        // The oldest question first, and it stays first until it is answered.
        asked.sort_by_key(|file| {
            let made = std::fs::metadata(file).and_then(|m| m.modified()).ok();
            (made, file.clone())
        });
        asked.into_iter().find_map(|file| {
            let name = file.file_name()?.to_string_lossy().into_owned();
            let ask = name.strip_suffix(".request.json")?.to_string();
            if dir.join(format!("{ask}.decision")).exists() {
                return None;
            }
            let mut question: Value =
                serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?;
            question["id"] = json!(ask);
            Some(question)
        })
    }

    fn approve(&self, id: &str, body: &Value) -> Reply {
        let ask = body.get("id").and_then(Value::as_str).unwrap_or_default();
        let dir = self.approvals(id);
        if !is_session_id(ask) || !dir.join(format!("{ask}.request.json")).is_file() {
            return refuse(404, "That question is not waiting any more.");
        }
        let allow = body.get("allow").and_then(Value::as_bool) == Some(true);
        let decision = if allow { "allow" } else { "deny" };
        // Written whole or not at all: the one who asked reads it as soon as it is there.
        let temp = dir.join(format!(".{ask}.answer"));
        let written = std::fs::write(&temp, decision)
            .and_then(|()| std::fs::rename(&temp, dir.join(format!("{ask}.decision"))));
        match written {
            Ok(()) => reply(200, json!({ "ok": true })),
            Err(_) => refuse(500, "The answer could not be saved."),
        }
    }

    /// Saves the images a message carries and returns where they are.
    fn save_images(&self, id: &str, body: &Value) -> Result<Vec<PathBuf>, Reply> {
        let Some(list) = body.get("images").and_then(Value::as_array) else {
            return Ok(Vec::new());
        };
        if list.len() > MAX_IMAGES {
            return Err(refuse(400, "Too many images."));
        }
        let dir = self.files.dir.join("uploads").join(id);
        let mut saved = Vec::new();
        for image in list {
            let data = image
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .ok()
                .filter(|b| b.len() <= MAX_IMAGE_BYTES);
            let Some((bytes, kind)) = bytes.and_then(|b| image_kind(&b).map(|k| (b, k))) else {
                return Err(refuse(
                    400,
                    "An image is too large or not a PNG, JPEG, GIF or WebP.",
                ));
            };
            let file = dir.join(format!("{}.{kind}", &secret()[..12]));
            let written = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&file, bytes));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
            }
            if written.is_err() {
                return Err(refuse(500, "An image could not be saved."));
            }
            saved.push(file);
        }
        Ok(saved)
    }

    fn agent_list(&self, now: i64) -> Vec<Value> {
        let mut cached = lock(&self.agent_list);
        if let Some((at, list)) = cached.as_ref()
            && now - at < AGENT_LIST_TTL_MS
        {
            return list.clone();
        }
        let list = self.runner.agent_sessions();
        *cached = Some((now, list.clone()));
        list
    }

    /// This computer's own sessions in the open folders, newest first.
    fn desktop(&self) -> Vec<Value> {
        let now = (self.now)();
        let mut cached = lock(&self.desktop);
        if let Some((at, list)) = cached.as_ref()
            && now - at < DESKTOP_TTL_MS
        {
            return list.clone();
        }
        let mut list = Vec::new();
        for account in &self.config.accounts {
            for mut session in self.runner.desktop_sessions(account) {
                let folder = session
                    .get("folder")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let Some(folder) = self.folder(folder) else {
                    continue;
                };
                session["folder"] = json!(folder.to_string_lossy());
                session["account"] = json!(account.name);
                session["agent"] = json!("claude");
                list.push(session);
            }
        }
        // The other agents' conversations have no account here: their CLI is signed in as one.
        for mut session in self.agent_list(now) {
            let folder = session
                .get("folder")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(folder) = self.folder(folder) else {
                continue;
            };
            session["folder"] = json!(folder.to_string_lossy());
            list.push(session);
        }
        list.sort_by(|a, b| b["updatedAt"].as_str().cmp(&a["updatedAt"].as_str()));
        list.truncate(60);
        *cached = Some((now, list.clone()));
        list
    }

    /// Those sessions without the ones a device already continued or started itself.
    fn desktop_new(&self) -> Vec<Value> {
        let taken: Vec<String> = lock(&self.sessions)
            .iter()
            .filter_map(|s| s.native.clone())
            .collect();
        self.desktop()
            .into_iter()
            .filter(|s| !taken.iter().any(|id| s["id"] == id.as_str()))
            .collect()
    }

    fn start_turn(
        self: &Arc<Self>,
        id: &str,
        prompt: String,
        images: Vec<PathBuf>,
    ) -> Result<Value, Reply> {
        let prompt = prompt.trim().to_string();
        if prompt.is_empty() || prompt.chars().count() > MAX_PROMPT {
            return Err(refuse(400, "The message is empty or too long."));
        }
        let now = (self.now)();
        let cancel = Arc::new(AtomicBool::new(false));
        let turn = {
            let mut sessions = lock(&self.sessions);
            if sessions.iter().filter(|s| s.running).count() >= MAX_RUNNING {
                return Err(refuse(
                    429,
                    "Too many sessions are working. Wait for one to finish.",
                ));
            }
            let Some(session) = sessions.iter_mut().find(|s| s.id == id) else {
                return Err(refuse(404, "No such session."));
            };
            if session.running {
                return Err(refuse(409, "This session is still working."));
            }
            // The folder is checked again: the server may have been started for another one.
            let Some(folder) = self.folder(&session.folder) else {
                return Err(refuse(403, "That folder is not open to remote sessions."));
            };
            let Some(agent) = (match session.agent.as_str() {
                "claude" => Some(Agent::Claude),
                other => Agent::parse(other),
            }) else {
                return Err(refuse(400, "Unknown agent."));
            };
            let account = match agent {
                Agent::Claude => {
                    let allowed = self
                        .config
                        .accounts
                        .iter()
                        .find(|a| Some(&a.id) == session.account_id.as_ref());
                    let Some(account) = allowed else {
                        return Err(refuse(403, "This account is not open to remote sessions."));
                    };
                    Some(account.clone())
                }
                _ => None,
            };
            session.running = true;
            session.updated_at = now;
            let image_paths: Vec<String> = images
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            session.messages.push(Message {
                role: "user".into(),
                text: prompt.clone(),
                at: now,
                files: image_paths.clone(),
                steps: Vec::new(),
                sign_in: false,
            });
            // Codex and Antigravity are handed an image as an image; Claude Code has no such
            // way in, so it is told where the image is.
            let mut task = prompt;
            if agent == Agent::Claude && !image_paths.is_empty() {
                task.push_str("\n\nAttached images:");
                for path in &image_paths {
                    task.push_str(&format!("\n{path}"));
                }
            }
            let this = self.clone();
            let live_id = id.to_string();
            let progress: Progress = Arc::new(move |kind: &str, text: &str| {
                let mut live = lock(&this.live);
                let entries = live.entry(live_id.clone()).or_default();
                match entries.last_mut() {
                    Some(last) if kind == "delta" && last["kind"] == "text" => {
                        let so_far = last["text"].as_str().unwrap_or_default();
                        // The end of a long answer is what is being written now.
                        let joined = format!("{so_far}{text}");
                        let skip = joined.chars().count().saturating_sub(MAX_LIVE_TEXT);
                        last["text"] = json!(joined.chars().skip(skip).collect::<String>());
                    }
                    _ if text.trim().is_empty() => {}
                    _ => {
                        let kind = if kind == "tool" { "tool" } else { "text" };
                        let text: String = text.chars().take(MAX_LIVE_TEXT).collect();
                        entries.push(json!({ "kind": kind, "text": text }));
                        let extra = entries.len().saturating_sub(MAX_LIVE);
                        entries.drain(..extra);
                    }
                }
            });
            let approval_dir = (!session.read_only).then(|| {
                let dir = self.approvals(id);
                let _ = std::fs::remove_dir_all(&dir);
                let _ = std::fs::create_dir_all(&dir);
                dir
            });
            let turn = Turn {
                agent,
                account,
                request: Request {
                    to: agent,
                    task,
                    cwd: folder.clone(),
                    out: folder,
                    resume: session.native.clone(),
                    read_only: session.read_only,
                    access: session.access.as_deref().and_then(Access::parse),
                    timeout: TURN_TIMEOUT,
                    images: if agent == Agent::Claude {
                        Vec::new()
                    } else {
                        image_paths
                    },
                    cancel: Some(cancel.clone()),
                    model: session.model.clone(),
                    effort: session.effort.clone(),
                    progress: Some(progress),
                    extra_dirs: images
                        .first()
                        .and_then(|p| p.parent())
                        .filter(|_| agent == Agent::Claude)
                        .map(|dir| vec![dir.to_path_buf()])
                        .unwrap_or_default(),
                    approval_dir,
                },
            };
            let summary = session.summary();
            self.save(&sessions);
            (turn, summary)
        };
        lock(&self.cancels).insert(id.to_string(), cancel.clone());
        let (this, id, (turn, summary)) = (self.clone(), id.to_string(), turn);
        std::thread::spawn(move || {
            // Whatever happens to the turn, the session stops being "working".
            let run = std::panic::AssertUnwindSafe(|| this.runner.run(&turn));
            let result = std::panic::catch_unwind(run).unwrap_or_else(
                |_| json!({ "ok": false, "error": "The turn failed unexpectedly." }),
            );
            this.finish(&id, &result, cancel.load(Ordering::SeqCst));
        });
        Ok(summary)
    }

    fn finish(&self, id: &str, result: &Value, stopped: bool) {
        lock(&self.cancels).remove(id);
        // What the agent did stays with its answer, shortened: the answer itself is the
        // last thing it wrote, so that is not kept twice.
        let mut steps = lock(&self.live).remove(id).unwrap_or_default();
        if steps.last().is_some_and(|last| last["kind"] == "text") {
            steps.pop();
        }
        let skip = steps.len().saturating_sub(MAX_STEPS);
        let steps: Vec<Value> = steps
            .into_iter()
            .skip(skip)
            .map(|step| {
                let text = step["text"].as_str().unwrap_or_default();
                let short: String = text.chars().take(MAX_STEP_TEXT).collect();
                json!({ "kind": step["kind"], "text": short })
            })
            .collect();
        let _ = std::fs::remove_dir_all(self.approvals(id));
        // The images were for this turn; the agent has read them.
        let _ = std::fs::remove_dir_all(self.files.dir.join("uploads").join(id));
        let text = |key: &str| result.get(key).and_then(Value::as_str).unwrap_or_default();
        let ok = result.get("ok").and_then(Value::as_bool) == Some(true);
        let mut body = text("response").trim().to_string();
        if stopped && !ok {
            body = "Stopped.".into();
        } else if !text("error").is_empty() {
            body = text("error").to_string();
        } else if result.get("denied").is_some() {
            body.push_str(
                "\n\nA step needed a permission that a remote turn cannot give, so it was skipped.",
            );
        }
        let files = result
            .get("files")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let mut agent = None;
        let mut sessions = lock(&self.sessions);
        if let Some(session) = sessions.iter_mut().find(|s| s.id == id) {
            agent = Some(session.agent.clone());
            if is_session_id(text("session")) {
                session.native = Some(text("session").to_string());
            }
            session.running = false;
            session.updated_at = (self.now)();
            session.messages.push(Message {
                role: if ok { "agent" } else { "error" }.into(),
                text: body.trim().to_string(),
                at: session.updated_at,
                steps,
                sign_in: !ok && result.get("signedOut") == Some(&Value::Bool(true)),
                files,
            });
            let extra = session.messages.len().saturating_sub(MAX_MESSAGES);
            session.messages.drain(..extra);
        }
        self.save(&sessions);
        drop(sessions);
        // Someone who pressed Stop is looking at the page already.
        if let (Some(notify), Some(agent), false) = (&self.config.notify, agent, stopped) {
            notify(&agent, ok);
        }
    }

    fn create(self: &Arc<Self>, body: &Value) -> Result<Value, Reply> {
        let text = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or_default();
        let agent = text("agent");
        if !["claude", "codex", "antigravity"].contains(&agent) {
            return Err(refuse(400, "Unknown agent."));
        }
        let account = if agent == "claude" {
            let found = self
                .config
                .accounts
                .iter()
                .find(|a| a.name == text("account"));
            Some(found.ok_or_else(|| refuse(403, "This account is not open to remote sessions."))?)
        } else {
            None
        };
        let (model, effort) = chosen(body)?;
        let (read_only, access) = access_of(body, agent)?.unwrap_or((false, None));
        // Continuing one of this computer's own sessions: it must be one the list shows.
        let resumed = match text("resume") {
            "" => None,
            // One a device already continues is not continued a second time.
            id => Some(
                self.desktop_new()
                    .into_iter()
                    .find(|s| {
                        s["id"] == id
                            && s["agent"] == agent
                            && account.is_none_or(|a| s["account"] == a.name.as_str())
                    })
                    .ok_or_else(|| refuse(404, "That session is not open to remote sessions."))?,
            ),
        };
        let asked = match &resumed {
            Some(session) => session["folder"].as_str().unwrap_or_default().to_string(),
            None => text("folder").to_string(),
        };
        let folder = self
            .folder(&asked)
            .ok_or_else(|| refuse(400, "That folder is not open to remote sessions."))?;
        let prompt = text("prompt").trim().to_string();
        if prompt.is_empty() || prompt.chars().count() > MAX_PROMPT {
            return Err(refuse(400, "The message is empty or too long."));
        }
        let now = (self.now)();
        let session = Session {
            id: secret()[..12].to_string(),
            agent: agent.to_string(),
            account_id: account.map(|a| a.id.clone()),
            account: account.map(|a| a.name.clone()),
            folder: folder.to_string_lossy().into_owned(),
            read_only,
            title: match &resumed {
                Some(session) => session["title"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(80)
                    .collect(),
                None => prompt.chars().take(80).collect(),
            },
            native: resumed
                .as_ref()
                .and_then(|s| s["id"].as_str().map(str::to_string)),
            running: false,
            model,
            effort,
            access,
            updated_at: now,
            messages: Vec::new(),
        };
        let id = session.id.clone();
        lock(&self.sessions).insert(0, session);
        let images = match self.save_images(&id, body) {
            Ok(images) => images,
            Err(refused) => {
                lock(&self.sessions).retain(|s| s.id != id);
                return Err(refused);
            }
        };
        match self.start_turn(&id, prompt, images) {
            Ok(summary) => {
                // The idle sessions untouched for longest make room, never the new one.
                let mut sessions = lock(&self.sessions);
                while sessions.len() > MAX_SESSIONS {
                    let oldest = sessions
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| !s.running && s.id != id)
                        .min_by_key(|(_, s)| s.updated_at)
                        .map(|(at, _)| at);
                    match oldest {
                        Some(at) => sessions.remove(at),
                        None => break,
                    };
                }
                Ok(summary)
            }
            Err(reply) => {
                lock(&self.sessions).retain(|s| s.id != id);
                Err(reply)
            }
        }
    }

    fn session_route(self: &Arc<Self>, request: &Incoming<'_>, rest: &str) -> Reply {
        let (id, action) = rest.split_once('/').unwrap_or((rest, ""));
        match (request.method, action) {
            ("GET", "") => {
                let found = lock(&self.sessions).iter().find(|s| s.id == id).cloned();
                let Some(session) = found else {
                    return refuse(404, "No such session.");
                };
                let mut shown = json!(session);
                if session.running {
                    shown["live"] = json!(lock(&self.live).get(id).cloned().unwrap_or_default());
                    shown["approval"] = json!(self.pending_approval(id));
                }
                reply(200, shown)
            }
            ("GET", "changes") => {
                let folder = lock(&self.sessions)
                    .iter()
                    .find(|s| s.id == id)
                    .and_then(|s| self.folder(&s.folder));
                match folder {
                    Some(folder) => reply(200, changes(&folder)),
                    None => refuse(404, "No such session."),
                }
            }
            ("POST", "approve") => {
                let body: Value = serde_json::from_str(request.body).unwrap_or(Value::Null);
                self.approve(id, &body)
            }
            ("POST", "messages") => {
                let body: Value = serde_json::from_str(request.body).unwrap_or(Value::Null);
                let prompt = body
                    .get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                // Nothing is saved for a session that is not there or is still working.
                match lock(&self.sessions).iter().find(|s| s.id == id) {
                    None => return refuse(404, "No such session."),
                    Some(session) if session.running => {
                        return refuse(409, "This session is still working.");
                    }
                    Some(_) => {}
                }
                let images = match self.save_images(id, &body) {
                    Ok(images) => images,
                    Err(refused) => return refused,
                };
                // A message may change how the session goes on: its model, how hard the
                // model thinks and whether files may change. What it does not name stays.
                let (model, effort) = match chosen(&body) {
                    Ok(chosen) => chosen,
                    Err(refused) => return refused,
                };
                let agent = lock(&self.sessions)
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| s.agent.clone())
                    .unwrap_or_default();
                let access = match access_of(&body, &agent) {
                    Ok(access) => access,
                    Err(refused) => return refused,
                };
                if let Some(session) = lock(&self.sessions).iter_mut().find(|s| s.id == id) {
                    if body.get("model").is_some() {
                        session.model = model;
                    }
                    if body.get("effort").is_some() {
                        session.effort = effort;
                    }
                    if let Some((read_only, access)) = access {
                        session.read_only = read_only;
                        session.access = access;
                    }
                }
                match self.start_turn(id, prompt.to_string(), images) {
                    Ok(summary) => reply(200, summary),
                    Err(refused) => refused,
                }
            }
            ("POST", "stop") => match lock(&self.cancels).get(id) {
                Some(cancel) => {
                    cancel.store(true, Ordering::SeqCst);
                    reply(200, json!({ "ok": true }))
                }
                None => refuse(409, "This session is not working."),
            },
            // Only Relay's own record of the session goes: the agent's conversation stays
            // where its CLI keeps it.
            ("POST", "remove") => {
                let mut sessions = lock(&self.sessions);
                match sessions.iter().find(|s| s.id == id).map(|s| s.running) {
                    None => refuse(404, "No such session."),
                    Some(true) => refuse(409, "This session is still working."),
                    Some(false) => {
                        sessions.retain(|s| s.id != id);
                        self.save(&sessions);
                        reply(200, json!({ "ok": true }))
                    }
                }
            }
            _ => refuse(404, "Not found."),
        }
    }

    /// The answer to one request.
    pub fn handle(self: &Arc<Self>, request: &Incoming<'_>) -> Reply {
        if !host_allowed(request.host, &self.config.bind) {
            return refuse(403, "This name is not served.");
        }
        let path = request.path.split('?').next().unwrap_or("");
        if request.method == "GET" && (path == "/" || path == "/pair") {
            return Reply {
                status: 200,
                content_type: "text/html; charset=utf-8",
                body: INDEX.to_string(),
                cookie: None,
            };
        }
        if let Some(locale) = path
            .strip_prefix("/strings/")
            .filter(|_| request.method == "GET")
        {
            return Reply {
                status: 200,
                content_type: "application/json",
                body: crate::remote_strings::strings(locale),
                cookie: None,
            };
        }
        if request.method == "GET" && path == "/manifest.webmanifest" {
            return Reply {
                status: 200,
                content_type: "application/manifest+json",
                body: MANIFEST.to_string(),
                cookie: None,
            };
        }
        let Some(api) = path.strip_prefix("/api/") else {
            return refuse(404, "Not found.");
        };
        if request.method == "POST" {
            // The page is served over plain HTTP on this very name and port.
            let same_site = request.origin.is_none_or(|origin| {
                request.host.is_some_and(|host| {
                    origin.eq_ignore_ascii_case(&format!("http://{}", host.trim()))
                })
            });
            if !request.marker || !same_site {
                return refuse(403, "This request did not come from Relay's page.");
            }
        }
        if (request.method, api) == ("POST", "pair") {
            let body: Value = serde_json::from_str(request.body).unwrap_or(Value::Null);
            let text = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or_default();
            let tailnet = request
                .host
                .map(host_name)
                .filter(|name| name.ends_with(".ts.net"));
            return match self
                .files
                .pair(text("code"), text("name"), (self.now)(), tailnet)
            {
                Some(token) => Reply {
                    cookie: Some(format!(
                        "{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=31536000"
                    )),
                    ..reply(200, json!({ "ok": true }))
                },
                None => refuse(401, "That pairing code is not valid any more."),
            };
        }
        let Some(device) = self.files.device(request.cookie) else {
            return refuse(401, "This device is not paired.");
        };
        // A tailnet name is answered only for the device that paired through it.
        let name = request.host.map(host_name).unwrap_or_default();
        if name.ends_with(".ts.net") && device.host.as_deref() != Some(name.as_str()) {
            return refuse(401, "This device is not paired.");
        }
        match (request.method, api) {
            ("GET", "state") => reply(200, self.state()),
            ("POST", "sign-in") => {
                let body: Value = serde_json::from_str(request.body).unwrap_or(Value::Null);
                self.sign_in_start(&body)
            }
            ("POST", "sign-in/code") => {
                let body: Value = serde_json::from_str(request.body).unwrap_or(Value::Null);
                self.sign_in_finish(&body)
            }
            // Asked for apart from the state: two CLIs are started to answer it once.
            ("GET", "models") => reply(
                200,
                self.models.get_or_init(|| self.runner.models()).clone(),
            ),
            ("GET", "desktop") => reply(200, json!({ "sessions": self.desktop_new() })),
            ("POST", "desktop/transcript") => {
                let body: Value = serde_json::from_str(request.body).unwrap_or(Value::Null);
                let text = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or_default();
                let agent = match text("agent") {
                    "" => "claude",
                    agent => agent,
                };
                let listed = self.desktop().into_iter().any(|s| {
                    s["id"] == text("id")
                        && s["agent"] == agent
                        && (agent != "claude" || s["account"] == text("account"))
                });
                let messages = match (listed, agent) {
                    (false, _) => None,
                    (true, "claude") => self
                        .config
                        .accounts
                        .iter()
                        .find(|a| a.name == text("account"))
                        .and_then(|a| self.runner.desktop_transcript(a, text("id"))),
                    (true, other) => {
                        // Reading one starts the agent's CLI: one at a time.
                        let _one = lock(&self.reading);
                        Agent::parse(other)
                            .and_then(|agent| self.runner.agent_transcript(agent, text("id")))
                    }
                };
                match messages {
                    Some(messages) => reply(200, json!({ "messages": messages })),
                    None => refuse(404, "That session is not open to remote sessions."),
                }
            }
            ("GET", "limits") => {
                let mut cached = lock(&self.limits);
                let now = (self.now)();
                if let Some((at, limits)) = cached.as_ref()
                    && now - at < LIMITS_TTL_MS
                {
                    return reply(200, limits.clone());
                }
                match self.runner.limits() {
                    Ok(limits) => {
                        *cached = Some((now, limits.clone()));
                        reply(200, limits)
                    }
                    Err(message) => refuse(502, &message),
                }
            }
            ("POST", "sessions") => {
                let body: Value = serde_json::from_str(request.body).unwrap_or(Value::Null);
                match self.create(&body) {
                    Ok(summary) => reply(200, summary),
                    Err(refused) => refused,
                }
            }
            (_, other) => match other.strip_prefix("sessions/") {
                Some(rest) => self.session_route(request, rest),
                None => refuse(404, "Not found."),
            },
        }
    }

    /// How large a body this request may send and how long it may take: the few routes that
    /// carry images are roomy for a paired device only.
    pub fn body_limit(&self, method: &str, path: &str, cookie: Option<&str>) -> (usize, Duration) {
        let images = method == "POST"
            && (path == "/api/sessions" || path.ends_with("/messages"))
            && self.files.device(cookie).is_some();
        if images {
            (20 * 1024 * 1024, Duration::from_secs(90))
        } else {
            (128 * 1024, Duration::from_secs(10))
        }
    }

    /// Stops every turn still running.
    pub fn stop_all(&self) {
        for cancel in lock(&self.cancels).values() {
            cancel.store(true, Ordering::SeqCst);
        }
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.config.roots
    }
}

/// The folder the server may open sessions in, as a real path.
pub fn real_root(path: &Path) -> Option<PathBuf> {
    relay_core::fs_util::real_path(path)
        .ok()
        .filter(|p| p.is_dir())
}
