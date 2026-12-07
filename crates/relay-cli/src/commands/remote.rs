//! `relay remote`: agent sessions on this computer from the user's own paired devices.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use relay_core::profile_lock::{ProfileLockKind, acquire_profile_lock};
use relay_core::remote_notify::{FetchRequest, RemoteRequest, default_fetch};
use relay_core::sessions::{read_transcript, scan_sessions};
use relay_core::shared::proxy_url::{gateway_host_allowed, is_loopback_host};
use relay_core::shared::types::AccountProvider;
use relay_core::store::Store;
use relay_i18n::{Args, Locale};
use serde_json::{Value, json};

use super::mcp::RelayTools;
use crate::CommandRun;
use crate::accounts::resolve_account;
use crate::args::parse_command;
use crate::confirm::confirm;
use crate::context::{Needs, open_context};
use crate::delegate::{Agent, Delegates, is_model};
use crate::deps::CliDeps;
use crate::environment::cli_environment;
use crate::errors::CliResult;
use crate::i18n::T;
use crate::io::{CliError, CliIo, exit};
use crate::mcp::Tools;
use crate::output::table;
use crate::remote::{
    AccountChoice, Config, Notify, Remote, RemoteFiles, SignIn, Turn, TurnRunner, real_root,
};
use crate::remote_server::serve;

pub const DEFAULT_PORT: u16 = 8318;
/// The file in Relay's remote folder that holds the address the server last listened on.
const SERVING: &str = "serving";

/// Runs turns with the vendors' own CLIs, Claude Code as the account the session names.
struct CliRunner {
    /// The Claude accounts open to remote sessions.
    accounts: Vec<AccountChoice>,
    /// Relay's data folder.
    data: PathBuf,
    io: CliIo,
    deps: CliDeps,
    store: Arc<Store>,
    locks: PathBuf,
    delegates: Arc<Delegates>,
    t: T,
    lang: Locale,
}

impl CliRunner {
    fn claude(&self, turn: &Turn, account: &AccountChoice) -> Result<Value, String> {
        let executable = self.store.with_state(|s| s.executable.clone());
        let exe = (self.deps.claude)(executable.as_deref())
            .ok_or("The Claude Code CLI was not found on this computer.")?;
        // As `relay run`: the account's own profile, held so nothing renews its sign-in meanwhile.
        let mut guard = acquire_profile_lock(&self.locks, &account.id, ProfileLockKind::Shared)
            .map_err(|_| "This account's Claude Code profile is busy.")?;
        let profile = self.store.profile(&account.id).map_err(|e| e.to_string())?;
        let env = cli_environment(&profile.to_string_lossy(), &self.io.env);
        let result = self.delegates.claude(
            &PathBuf::from(exe),
            env,
            &turn.request,
            Some(&self.deps.self_exe),
        );
        guard.release();
        Ok(result)
    }
}

/// What a turn answers when Claude Code is no longer signed in as the account.
fn signed_out(account: &str) -> String {
    format!(
        "Claude Code is no longer signed in as \"{account}\" on the computer. \
         Sign in again from here, or run relay connect \"{account}\" on the computer."
    )
}

impl CliRunner {
    /// Claude Code's own sign-in for the account, run by `relay connect`, which also checks
    /// that the sign-in is the account's own and records it. The sign-in page opens on the
    /// device, not on this computer: Claude Code finds an `open` command that does nothing.
    fn start_sign_in(&self, account: &AccountChoice, lang: &str) -> Result<CliSignIn, String> {
        let mut env = self.io.env.clone();
        if let Some(folder) = no_browser(&self.data.join("remote")) {
            let path = env.get("PATH").cloned().unwrap_or_default();
            env.insert(
                "PATH".into(),
                format!("{}:{path}", folder.to_string_lossy()),
            );
        }
        let args = [
            "connect".to_string(),
            account.name.clone(),
            "--lang".into(),
            lang.into(),
            "--no-color".into(),
        ];
        CliSignIn::start(&self.deps.self_exe, &args, &self.data, env)
    }

    /// The models Claude Code offers the open accounts, as its `/model` menu does: the newest
    /// of each kind by its short name, then the ones Claude Code was told of for the account
    /// (kept in the profile's `.claude.json`), in the vendor's own words.
    fn claude_models(&self) -> Vec<Value> {
        let configs: Vec<Value> = self
            .accounts
            .iter()
            .filter_map(|account| self.store.profile(&account.id).ok())
            .filter_map(|profile| std::fs::read_to_string(profile.join(".claude.json")).ok())
            .filter_map(|text| serde_json::from_str(&text).ok())
            .collect();
        claude_models(&configs)
    }
}

/// See [`CliRunner::claude_models`]. `configs` are the accounts' `.claude.json`.
fn claude_models(configs: &[Value]) -> Vec<Value> {
    let efforts = json!(["low", "medium", "high", "xhigh", "max"]);
    let words = |value: &Value, most: usize| -> String {
        let text = value.as_str().unwrap_or_default();
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(most)
            .collect()
    };
    let mut offered: Vec<Value> = Vec::new();
    for config in configs {
        for option in config["additionalModelOptionsCache"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let Some(id) = option["value"].as_str().filter(|id| is_model(id)) else {
                continue;
            };
            if offered.iter().any(|m| m["id"] == id) {
                continue;
            }
            let name = words(&option["label"], 60);
            offered.push(json!({
                "id": id,
                "name": if name.is_empty() { id.to_string() } else { name },
                "note": words(&option["description"], 160),
                "efforts": efforts,
            }));
        }
    }
    // The newest version of each kind Claude Code knows, for the short names' labels.
    let known: Vec<&str> = configs
        .iter()
        .filter_map(|c| c["additionalModelCostsCache"].as_object())
        .flat_map(|costs| costs.keys().map(String::as_str))
        .collect();
    let newest = |kind: &str| -> Option<String> {
        let prefix = format!("claude-{kind}-");
        known
            .iter()
            .filter_map(|id| id.strip_prefix(prefix.as_str()))
            .filter_map(|rest| {
                // "5-5", "5", or "4-5-20251001" whose last part is a date.
                let parts: Vec<u32> = rest
                    .split('-')
                    .filter(|p| p.len() < 8)
                    .map(|p| p.parse().ok())
                    .collect::<Option<_>>()?;
                (!parts.is_empty() && parts.len() <= 2).then_some(parts)
            })
            .max()
            .map(|v| v.iter().map(u32::to_string).collect::<Vec<_>>().join("."))
    };
    let mut models = Vec::new();
    for (kind, name) in [
        ("opus", "Opus"),
        ("sonnet", "Sonnet"),
        ("haiku", "Haiku"),
        ("fable", "Fable"),
    ] {
        // A kind the account is offered by its full name is listed so, once.
        if offered.iter().any(|m| {
            m["id"]
                .as_str()
                .is_some_and(|id| id.starts_with(&format!("claude-{kind}")))
        }) {
            continue;
        }
        let name = match newest(kind) {
            Some(version) => format!("{name} {version}"),
            None => name.to_string(),
        };
        let mut model = json!({ "id": kind, "name": name });
        // Haiku takes no effort.
        if kind != "haiku" {
            model["efforts"] = efforts.clone();
        }
        models.push(model);
    }
    models.extend(offered);
    models
}

/// A folder holding an `open` command that opens nothing, made once in `dir`.
fn no_browser(dir: &std::path::Path) -> Option<PathBuf> {
    let folder = dir.join("no-browser");
    let open = folder.join("open");
    if !open.is_file() {
        std::fs::create_dir_all(&folder).ok()?;
        std::fs::write(&open, "#!/bin/sh\nexit 0\n").ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o700)).ok()?;
        }
    }
    Some(folder)
}

/// The sign-in page among what a sign-in printed: the vendor's own https page, nothing else.
fn sign_in_page(lines: &[String]) -> Option<String> {
    lines.iter().map(|l| l.trim()).find_map(|line| {
        let url = reqwest::Url::parse(line).ok()?;
        let host = url.host_str()?;
        let vendor = ["claude.ai", "claude.com", "anthropic.com"]
            .iter()
            .any(|own| host == *own || host.ends_with(&format!(".{own}")));
        (url.scheme() == "https" && vendor).then(|| line.to_string())
    })
}

/// The last thing a sign-in said, without the page, the prompts and the program's name.
fn last_words(lines: &[String]) -> String {
    lines
        .iter()
        .map(|l| l.trim())
        .map(|l| l.strip_prefix("relay: ").unwrap_or(l))
        .rfind(|l| !l.is_empty() && !l.starts_with("https://") && !l.ends_with('>'))
        .unwrap_or("The sign-in did not finish.")
        .chars()
        .take(400)
        .collect()
}

/// A running `relay connect` waiting for the code from the sign-in page.
struct CliSignIn {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    said: Arc<std::sync::Mutex<Vec<String>>>,
    url: String,
}

impl CliSignIn {
    /// How long the sign-in may take to show its page, and to finish once it has the code.
    const SHOWS_PAGE: std::time::Duration = std::time::Duration::from_secs(45);
    const FINISHES: std::time::Duration = std::time::Duration::from_secs(120);

    fn start(
        exe: &std::path::Path,
        args: &[String],
        cwd: &std::path::Path,
        env: crate::io::Env,
    ) -> Result<CliSignIn, String> {
        use std::io::BufRead;
        let mut child = crate::delegate::spawn_piped(exe, args, cwd, env)
            .map_err(|e| format!("The sign-in could not be started: {e}"))?;
        let said = Arc::new(std::sync::Mutex::new(Vec::new()));
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let readers: [Option<Box<dyn std::io::Read + Send>>; 2] = [
            stdout.map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
            stderr.map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
        ];
        for reader in readers.into_iter().flatten() {
            let said = Arc::clone(&said);
            std::thread::spawn(move || {
                let mut reader = std::io::BufReader::new(reader);
                let mut line = Vec::new();
                while matches!(reader.read_until(b'\n', &mut line), Ok(n) if n > 0) {
                    let text = String::from_utf8_lossy(&line).trim_end().to_string();
                    if let Ok(mut said) = said.lock() {
                        said.push(text.chars().take(2000).collect());
                    }
                    line.clear();
                }
            });
        }
        let mut started = CliSignIn {
            stdin: child.stdin.take(),
            child,
            said,
            url: String::new(),
        };
        let deadline = std::time::Instant::now() + Self::SHOWS_PAGE;
        loop {
            let lines = started.lines();
            if let Some(url) = sign_in_page(&lines) {
                started.url = url;
                return Ok(started);
            }
            // It ended, or never showed a page: what it said is why.
            let ended = matches!(started.child.try_wait(), Ok(Some(_)));
            if ended || std::time::Instant::now() >= deadline {
                std::thread::sleep(std::time::Duration::from_millis(100));
                return Err(last_words(&started.lines()));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    fn lines(&self) -> Vec<String> {
        self.said.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

impl SignIn for CliSignIn {
    fn url(&self) -> &str {
        &self.url
    }

    fn finish(mut self: Box<Self>, code: &str) -> Result<String, String> {
        use std::io::Write;
        let before = self.lines().len();
        let sent = self.stdin.as_mut().map(|stdin| {
            stdin
                .write_all(format!("{code}\n").as_bytes())
                .and_then(|_| stdin.flush())
        });
        if !matches!(sent, Some(Ok(()))) {
            return Err(last_words(&self.lines()));
        }
        let deadline = std::time::Instant::now() + Self::FINISHES;
        let status = loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                break Some(status);
            }
            if std::time::Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        // The readers finish what the CLI printed last.
        std::thread::sleep(std::time::Duration::from_millis(150));
        let lines = self.lines();
        let after = &lines[before.min(lines.len())..];
        match status {
            Some(status) if status.success() => Ok(last_words(after)),
            Some(_) => Err(last_words(after)),
            None => Err("The sign-in did not finish in time. Start it again.".into()),
        }
    }
}

impl Drop for CliSignIn {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            crate::delegate::end(&mut self.child);
        }
    }
}

impl TurnRunner for CliRunner {
    fn sign_in(&self, account: &AccountChoice, lang: &str) -> Result<Box<dyn SignIn>, String> {
        self.start_sign_in(account, lang)
            .map(|started| Box::new(started) as Box<dyn SignIn>)
    }

    fn run(&self, turn: &Turn) -> Value {
        match (turn.agent, &turn.account) {
            (Agent::Claude, Some(account)) => {
                let mut result = self.claude(turn, account).unwrap_or_else(
                    |error| json!({ "agent": "claude", "ok": false, "error": error }),
                );
                // Claude Code's own words name commands that sign in the wrong profile.
                let said = result["error"].as_str().unwrap_or_default();
                let signed_out_words = [
                    "Failed to authenticate",
                    "claude auth login",
                    "Not logged in",
                    "/login",
                ];
                if signed_out_words.iter().any(|w| said.contains(w)) {
                    result["error"] = json!(signed_out(&account.name));
                    result["signedOut"] = json!(true);
                }
                result
            }
            (Agent::Claude, None) => {
                json!({ "agent": "claude", "ok": false, "error": "No account was chosen." })
            }
            _ => self.delegates.run(&turn.request),
        }
    }

    fn models(&self) -> Value {
        json!({
            "claude": self.claude_models(),
            "codex": self.delegates.codex_models(),
            "antigravity": self.delegates.antigravity_models(),
        })
    }

    fn agent_sessions(&self) -> Vec<Value> {
        self.delegates.agent_sessions()
    }

    fn agent_transcript(&self, agent: Agent, id: &str) -> Option<Value> {
        self.delegates.agent_transcript(agent, id)
    }

    fn desktop_sessions(&self, account: &AccountChoice) -> Vec<Value> {
        let Ok(profile) = self.store.profile(&account.id) else {
            return Vec::new();
        };
        scan_sessions(&profile, &account.id, &[], &Default::default())
            .sessions
            .iter()
            .map(|s| {
                json!({
                    "id": s.id, "folder": s.project_dir, "title": s.title,
                    "updatedAt": s.updated_at,
                })
            })
            .collect()
    }

    fn desktop_transcript(&self, account: &AccountChoice, id: &str) -> Option<Value> {
        let profile = self.store.profile(&account.id).ok()?;
        let scan = scan_sessions(&profile, &account.id, &[], &Default::default());
        let session = scan.sessions.iter().find(|s| s.id == id)?;
        let messages = read_transcript(session).ok()?;
        Some(json!(
            messages
                .iter()
                .map(|m| json!({ "role": m.role.as_str(), "text": m.text }))
                .collect::<Vec<_>>()
        ))
    }

    fn limits(&self) -> Result<Value, String> {
        let argv = ["mcp".to_string()];
        let parsed = parse_command(&argv).map_err(|e| e.message)?;
        let run = CommandRun {
            io: &self.io,
            deps: &self.deps,
            parsed: &parsed,
            t: self.t,
            lang: self.lang,
            argv: &argv,
        };
        RelayTools::new(&run).call("limits", &json!({}))
    }
}

/// Posts one line to an ntfy topic when a turn ends: which agent, and whether it went well.
/// The URL is https, or http to this computer, as Relay's other notifications require.
fn notifier(url: &str, t: T) -> Result<Notify, CliError> {
    let refused = || CliError::new(t.t("remote.theNotifyAddressMustBeHttps"), exit::USAGE);
    let url = reqwest::Url::parse(url.trim()).map_err(|_| refused())?;
    let local = url.scheme() == "http" && url.host_str().is_some_and(is_loopback_host);
    if url.scheme() != "https" && !local {
        return Err(refused());
    }
    Ok(Arc::new(move |agent: &str, ok: bool| {
        let id = if ok {
            "remote.finishedATurn"
        } else {
            "remote.stoppedWithAProblem"
        };
        let request = RemoteRequest {
            body: t.f(id, Args::new().set("agent", agent)),
            headers: vec![
                ("Content-Type".into(), "text/plain; charset=utf-8".into()),
                ("Title".into(), "Relay".into()),
                ("Tags".into(), "relay".into()),
            ],
        };
        let url = url.clone();
        std::thread::spawn(move || {
            let _ = default_fetch(&FetchRequest {
                url: &url,
                request: &request,
                timeout: std::time::Duration::from_secs(10),
            });
        });
    }))
}

fn usage(t: T) -> CliError {
    CliError::new(t.t("remote.usageRelayRemote"), exit::USAGE)
}

fn files(run: &CommandRun<'_>) -> CliResult<RemoteFiles> {
    let ctx = open_context(run.io, run.deps, &run.parsed.flags, Needs::READ)?;
    Ok(RemoteFiles {
        dir: ctx.paths.data.join("remote"),
    })
}

/// The folder sessions open in. It may not hold Relay's own data, nor lie inside it: an
/// agent working there could answer its own permission questions or pair a device.
fn open_root(run: &CommandRun<'_>, data: &std::path::Path) -> CliResult<PathBuf> {
    let (io, t) = (run.io, run.t);
    let asked = run
        .parsed
        .flags
        .str("root")
        .map_or(io.cwd.clone(), PathBuf::from);
    let root = real_root(&asked).ok_or_else(|| usage(t))?;
    let data = real_root(data).unwrap_or_else(|| data.to_path_buf());
    if root.starts_with(&data) || data.starts_with(&root) {
        return Err(CliError::new(t.t("remote.thatFolderHoldsRelaySOwn"), exit::USAGE).into());
    }
    Ok(root)
}

fn start(run: &CommandRun<'_>) -> CliResult<i32> {
    let (io, t, flags) = (run.io, run.t, &run.parsed.flags);
    let host = flags.str("host").unwrap_or("127.0.0.1").trim().to_string();
    let port = match flags.str("port") {
        None => DEFAULT_PORT,
        Some(raw) => raw
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| CliError::new(t.t("proxy.portMustBeANumberFrom"), exit::USAGE))?,
    };
    if !gateway_host_allowed(&host) {
        return Err(CliError::new(t.t("proxy.use127001Localhost"), exit::USAGE).into());
    }
    let ctx = open_context(io, run.deps, flags, Needs::READ)?;
    let registry = ctx.store.state();
    let mut accounts = Vec::new();
    for name in flags
        .str("accounts")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        let account = resolve_account(&registry.accounts, name, t)?;
        let claude = account.provider.unwrap_or(AccountProvider::Claude) == AccountProvider::Claude;
        if !claude || !account.auth.as_ref().is_some_and(|a| a.logged_in) {
            return Err(CliError::new(
                t.f(
                    "run.sClaudeCodeProfileIsNot",
                    Args::new().set("accountName", account.name.as_str()),
                ),
                exit::FAILED,
            )
            .into());
        }
        accounts.push(AccountChoice {
            id: account.id.clone(),
            name: account.name.clone(),
        });
    }
    let notify = match flags.str("notify") {
        Some(url) => Some(notifier(url, t)?),
        None => None,
    };
    let root = open_root(run, &ctx.paths.data)?;
    confirm(
        io,
        t,
        &[t.t("remote.aPairedDeviceCanStartCoding")],
        flags.truthy("yes"),
    )?;

    let address = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let listener = std::net::TcpListener::bind(&address).map_err(|error| {
        CliError::new(
            t.f(
                "remote.couldNotBeOpened",
                Args::new()
                    .set("address", address.as_str())
                    .set("error", error.to_string()),
            ),
            exit::FAILED,
        )
    })?;
    let files = RemoteFiles {
        dir: ctx.paths.data.join("remote"),
    };
    // A link is printed for someone at a terminal. A server started by the login item writes
    // to a log file, where a pairing code has no business: `relay remote pair` gives one.
    let code = match io.is_tty {
        true => Some(files.new_pairing(io.now())?),
        false => None,
    };
    let delegates = Delegates::new(io.env.clone());
    let runner = Arc::new(CliRunner {
        accounts: accounts.clone(),
        data: ctx.paths.data.clone(),
        io: io.clone(),
        deps: run.deps.clone(),
        store: ctx.store.clone(),
        locks: ctx.paths.locks.clone(),
        delegates: delegates.clone(),
        t,
        lang: run.lang,
    });
    let now = io.now.clone();
    let remote = Remote::new(
        files,
        Config {
            bind: host,
            roots: vec![root],
            accounts,
            notify,
        },
        runner,
        Arc::new(move || now()),
    );
    let url = format!("http://{address}");
    // `relay remote pair` prints its link for the address this server answers on.
    let _ = std::fs::write(
        ctx.paths.data.join("remote").join(SERVING),
        address.as_bytes(),
    );
    io.out(&t.f(
        "remote.remoteSessionsAreServedAt",
        Args::new().set("url", url.as_str()),
    ));
    if let Some(code) = code {
        io.out(&t.f(
            "remote.pairADeviceWithin5Minutes",
            Args::new().set("url", format!("{url}/pair#{code}")),
        ));
    }
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    io.signal(Some(Arc::new(move |_| flag.store(true, Ordering::SeqCst))));
    let served = serve(remote.clone(), listener, stop);
    io.signal(None);
    remote.stop_all();
    delegates.shutdown();
    served?;
    Ok(exit::OK)
}

/// The label of the login item that keeps the server running.
const AGENT: &str = "app.relay.remote";

fn agent_file(io: &CliIo) -> PathBuf {
    PathBuf::from(io.var("HOME").unwrap_or_default())
        .join("Library/LaunchAgents")
        .join(format!("{AGENT}.plist"))
}

/// The launchd job: `relay remote start --yes` with the given options, started at login and
/// started again if it stops.
pub fn agent_plist(exe: &str, options: &[String], log: &str, path: &str) -> String {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let arguments: String = [exe, "remote", "start", "--yes"]
        .into_iter()
        .map(str::to_string)
        .chain(options.iter().cloned())
        .map(|a| format!("    <string>{}</string>\n", escape(&a)))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key>\n  <string>{AGENT}</string>\n  <key>ProgramArguments</key>\n  <array>\n{arguments}  </array>\n  <key>EnvironmentVariables</key>\n  <dict>\n    <key>PATH</key>\n    <string>{}</string>\n  </dict>\n  <key>RunAtLoad</key>\n  <true/>\n  <key>KeepAlive</key>\n  <true/>\n  <key>ThrottleInterval</key>\n  <integer>30</integer>\n  <key>StandardOutPath</key>\n  <string>{log}</string>\n  <key>StandardErrorPath</key>\n  <string>{log}</string>\n</dict>\n</plist>\n",
        escape(path),
        log = escape(log),
    )
}

#[cfg(target_os = "macos")]
fn launchctl(args: &[&str]) -> bool {
    std::process::Command::new("/bin/launchctl")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(target_os = "macos")]
fn domain() -> String {
    // SAFETY: getuid only reads the process's own user id.
    format!("gui/{}", unsafe { libc::getuid() })
}

/// Makes the server start when the owner logs in, with the options given now.
#[cfg(target_os = "macos")]
fn install(run: &CommandRun<'_>) -> CliResult<i32> {
    let (io, t, flags) = (run.io, run.t, &run.parsed.flags);
    let host = flags.str("host").unwrap_or("127.0.0.1").trim().to_string();
    if !gateway_host_allowed(&host) {
        return Err(CliError::new(t.t("proxy.use127001Localhost"), exit::USAGE).into());
    }
    // What `start` would refuse is refused now, not every thirty seconds by launchd.
    if let Some(raw) = flags.str("port")
        && !raw.parse::<u16>().is_ok_and(|p| p > 0)
    {
        return Err(CliError::new(t.t("proxy.portMustBeANumberFrom"), exit::USAGE).into());
    }
    if let Some(url) = flags.str("notify") {
        notifier(url, t)?;
    }
    let ctx = open_context(io, run.deps, flags, Needs::READ)?;
    let registry = ctx.store.state();
    for name in flags
        .str("accounts")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        resolve_account(&registry.accounts, name, t)?;
    }
    let root = open_root(run, &ctx.paths.data)?;
    confirm(
        io,
        t,
        &[t.t("remote.aPairedDeviceCanStartCoding")],
        flags.truthy("yes"),
    )?;
    let mut options = vec![
        "--host".to_string(),
        host,
        "--root".to_string(),
        root.to_string_lossy().into_owned(),
    ];
    for name in ["port", "accounts", "notify"] {
        if let Some(value) = flags.str(name) {
            options.extend([format!("--{name}"), value.to_string()]);
        }
    }
    let dir = files(run)?.dir;
    std::fs::create_dir_all(&dir)?;
    let file = agent_file(io);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let plist = agent_plist(
        &run.deps.self_exe.to_string_lossy(),
        &options,
        &dir.join("server.log").to_string_lossy(),
        // Only absolute folders: the job starts in `/`, where a relative entry means nothing.
        &io.var("PATH")
            .unwrap_or("/usr/bin:/bin")
            .split(':')
            .filter(|dir| dir.starts_with('/'))
            .collect::<Vec<_>>()
            .join(":"),
    );
    std::fs::write(&file, plist)?;
    let target = format!("{}/{AGENT}", domain());
    launchctl(&["bootout", &target]);
    if !launchctl(&["bootstrap", &domain(), &file.to_string_lossy()]) {
        return Err(CliError::new(t.t("remote.theLoginItemCouldNotBe"), exit::FAILED).into());
    }
    io.out(&t.t("remote.remoteSessionsNowStartWhenYou"));
    Ok(exit::OK)
}

#[cfg(target_os = "macos")]
fn uninstall(run: &CommandRun<'_>) -> CliResult<i32> {
    launchctl(&["bootout", &format!("{}/{AGENT}", domain())]);
    let _ = std::fs::remove_file(agent_file(run.io));
    run.io.out(&run.t.t("remote.remoteSessionsNoLongerStartBy"));
    Ok(exit::OK)
}

#[cfg(not(target_os = "macos"))]
fn install(run: &CommandRun<'_>) -> CliResult<i32> {
    let _ = (agent_file(run.io), AGENT);
    Err(CliError::new(run.t.t("remote.startingAtLoginIsForMacos"), exit::USAGE).into())
}

#[cfg(not(target_os = "macos"))]
fn uninstall(run: &CommandRun<'_>) -> CliResult<i32> {
    install(run)
}

pub fn remote(run: &CommandRun<'_>) -> CliResult<i32> {
    let (io, t) = (run.io, run.t);
    let positionals = &run.parsed.positionals;
    match positionals.first().map(String::as_str) {
        Some("start") if positionals.len() == 1 => start(run),
        Some("install") if positionals.len() == 1 => install(run),
        Some("uninstall") if positionals.len() == 1 => uninstall(run),
        Some("pair") if positionals.len() == 1 => {
            let files = files(run)?;
            let code = files.new_pairing(io.now())?;
            // Where the server said it listens, unless the command names the address.
            let served = std::fs::read_to_string(files.dir.join(SERVING)).unwrap_or_default();
            let served = served
                .trim()
                .rsplit_once(':')
                .filter(|(host, port)| !host.is_empty() && port.parse::<u16>().is_ok());
            let flags = &run.parsed.flags;
            let host = flags
                .str("host")
                .or(served.map(|s| s.0))
                .unwrap_or("127.0.0.1");
            let port = flags
                .str("port")
                .or(served.map(|s| s.1))
                .map_or(DEFAULT_PORT.to_string(), str::to_string);
            io.out(&t.f(
                "remote.pairADeviceWithin5Minutes",
                Args::new().set("url", format!("http://{host}:{port}/pair#{code}")),
            ));
            Ok(exit::OK)
        }
        Some("devices") if positionals.len() == 1 => {
            let devices = files(run)?.devices();
            if devices.is_empty() {
                io.out(&t.t("remote.noDeviceIsPaired"));
                return Ok(exit::OK);
            }
            let rows: Vec<Vec<String>> = devices
                .iter()
                .map(|d| vec![d.id.clone(), d.name.clone()])
                .collect();
            io.out(&table(&["ID".to_string(), t.t("list.name")], &rows));
            Ok(exit::OK)
        }
        Some("revoke") if positionals.len() == 2 => {
            let files = files(run)?;
            let mut devices = files.devices();
            let Some(at) = devices.iter().position(|d| d.id == positionals[1]) else {
                return Err(
                    CliError::new(t.t("remote.noPairedDeviceHasThatId"), exit::FAILED).into(),
                );
            };
            let gone = devices.remove(at);
            files.save_devices(&devices)?;
            io.out(&t.f(
                "remote.canNoLongerConnect",
                Args::new().set("name", gone.name.as_str()),
            ));
            Ok(exit::OK)
        }
        _ => Err(usage(t).into()),
    }
}

#[cfg(test)]
mod sign_in_tests {
    use super::{CliSignIn, last_words, sign_in_page};
    use crate::remote::SignIn;

    fn lines(text: &[&str]) -> Vec<String> {
        text.iter().map(|l| l.to_string()).collect()
    }

    #[test]
    fn only_the_vendor_s_own_https_page_is_shown() {
        let said = lines(&[
            "Opening the usage sign-in for Personal…",
            "Opening browser to sign in…",
            "If the browser didn't open, visit:",
            "https://claude.ai/oauth/authorize?abc",
        ]);
        assert_eq!(
            sign_in_page(&said).as_deref(),
            Some("https://claude.ai/oauth/authorize?abc")
        );
        assert_eq!(sign_in_page(&lines(&["http://claude.ai/x"])), None);
        assert_eq!(
            sign_in_page(&lines(&["https://claude.ai.evil.example/x"])),
            None
        );
        assert_eq!(
            sign_in_page(&lines(&["https://platform.claude.com/oauth/x"])).as_deref(),
            Some("https://platform.claude.com/oauth/x")
        );
        assert_eq!(
            last_words(&lines(&[
                "https://claude.ai/x",
                "relay: Signed in as someone else.",
                "Paste code here >"
            ])),
            "Signed in as someone else."
        );
    }

    /// A stand-in for `relay connect`: prints a page, reads a code, and says how it went.
    fn stand_in(dir: &std::path::Path) -> std::path::PathBuf {
        let script = dir.join("connect.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho 'Opening the usage sign-in…'\necho 'https://claude.ai/oauth/authorize?x'\nprintf 'Paste code here if prompted > '\nread code\nif [ \"$code\" = \"good#1\" ]; then echo 'Login successful.'; echo 'Signed in to read usage for Personal.'; exit 0; fi\necho 'relay: The sign-in did not finish.' >&2\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        script
    }

    #[test]
    fn a_sign_in_shows_its_page_takes_the_code_and_says_how_it_went() {
        let dir = std::env::temp_dir().join(format!("relay-sign-in-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = stand_in(&dir);
        let env: crate::io::Env = std::env::vars().collect();

        let started = CliSignIn::start(&exe, &[], &dir, env.clone()).unwrap();
        assert_eq!(started.url(), "https://claude.ai/oauth/authorize?x");
        let done = Box::new(started).finish("good#1");
        assert_eq!(
            done,
            Ok("Signed in to read usage for Personal.".to_string())
        );

        let started = CliSignIn::start(&exe, &[], &dir, env).unwrap();
        let done = Box::new(started).finish("wrong");
        assert_eq!(done, Err("The sign-in did not finish.".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::claude_models;
    use serde_json::json;

    #[test]
    fn claude_s_models_are_its_short_names_with_their_versions_and_what_the_account_was_offered() {
        let config = json!({
            "additionalModelOptionsCache": [
                { "value": "claude-fable-5-2[1m]", "label": "Fable", "description": "Fable 5.2 · Most capable" },
                { "value": "--bad", "label": "Bad" },
            ],
            "additionalModelCostsCache": {
                "claude-opus-4-8": {}, "claude-opus-5-5": {}, "claude-opus-5": {},
                "claude-haiku-4-5-20251001": {}, "claude-haiku-5-5": {}, "claude-sonnet-5-5": {},
            },
        });
        let models = claude_models(&[config.clone(), config]);
        let names: Vec<(&str, &str)> = models
            .iter()
            .map(|m| (m["id"].as_str().unwrap(), m["name"].as_str().unwrap()))
            .collect();
        assert_eq!(
            names,
            [
                ("opus", "Opus 5.5"),
                ("sonnet", "Sonnet 5.5"),
                ("haiku", "Haiku 5.5"),
                ("claude-fable-5-2[1m]", "Fable"),
            ]
        );
        assert_eq!(models[3]["note"], "Fable 5.2 · Most capable");
        assert!(models[2].get("efforts").is_none());
        assert_eq!(models[0]["efforts"][4], "max");
        // Without anything Claude Code kept, the short names are still offered.
        let bare = claude_models(&[]);
        assert_eq!(bare.len(), 4);
        assert_eq!(bare[3]["name"], "Fable");
    }
}
