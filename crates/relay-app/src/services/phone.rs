//! Phone access: the sessions engine served to the owner's paired phones. While the setting is on
//! the app runs the engine's HTTP server ([`relay_agents::http::serve`]) behind
//! [`DeviceGate`], on `127.0.0.1` only and on the port the owner chose (8318 unless changed). A
//! phone reaches it through `tailscale serve`, which ends HTTPS on this Mac's tailnet name and
//! forwards to that loopback port; the gate answers that one name and the loopback names, nothing
//! else. A port in use is reported, never replaced by another port or address. Turning the
//! setting off, and quitting, stop the server and end every stream.
//!
//! The tailnet name is read from Tailscale on this Mac (`tailscale status --json`, the CLI inside
//! the Tailscale app when `tailscale` is not on the path) when the status is asked for and when
//! the server starts; it is never guessed. The gate answers it only when Tailscale runs, gives
//! this Mac HTTPS certificates for it, and Funnel (which would open it to the internet) is off.
//! While the server listens without a name (Relay started before Tailscale connected, say), one
//! background thread reads Tailscale again, after 10 s and then twice as long each time up to every
//! 5 minutes, and starts the server again with the name, on the same socket, as soon as it may be
//! answered.
//!
//! The page a phone opens is the app's own built page, limited to the phone's entry and the files
//! the build listed for it (`phone-assets.json`, [`ListedAssets`]), read through Tauri's asset
//! resolver when the server starts: inside the binary in a built app, from the built page's folder
//! in development.
//!
//! What a device may reach is the engine's [`Policy`]: the projects the owner opened to phones
//! (the engine's own `project.phone`), the Claude accounts opened to phones and the CLIs' limits
//! (settings changed only through this module's calls), and Full access per device
//! (`devices.json`, off for every device until the owner turns it on).

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use relay_agents::assets::{Assets, LIST_FILE, ListedAssets, NoAssets};
use relay_agents::delegate::{fallback_dirs, find_executable_with_fallback};
use relay_agents::devices::{
    Device, DeviceFiles, DeviceGate, PAIR_TTL_MS, PairedDevices, tailnet_name,
};
use relay_agents::engine::{Engine, Policy};
use relay_agents::env::Env;
use relay_agents::http::{Admission, Gate, Head, Paired, Refusal, Stopper};
use relay_agents::model::{AccessMode, Caller};
use relay_agents::providers::cli::cli_output;
use relay_core::process_lock::LockBy;
use relay_core::shared::phone_settings::{PHONE_ADDRESS_FILE, PhoneChoices, phone_settings};
use relay_core::shared::session_settings::{SessionChoices, session_settings};
use relay_core::shared::types::{AccountKind, AccountProvider, PhoneSettings, RelaySettings};
use serde::Serialize;
use serde_json::Value;

use crate::ipc::OrMessage;
use crate::services::old_remote::{self, OldServerNote};
use crate::state::{STATE, lock};

/// How long one `tailscale` command may take before it is ended.
pub const TAILSCALE_WAIT: Duration = Duration::from_secs(5);
/// The most of a `tailscale` command's output that is read.
const TAILSCALE_MAX_BYTES: u64 = 1024 * 1024;
/// The CLI inside the Tailscale app on a Mac, used when `tailscale` is not on the path.
#[cfg(target_os = "macos")]
const TAILSCALE_APP_CLI: &str = "/Applications/Tailscale.app/Contents/MacOS/Tailscale";
/// The HTTPS port `tailscale serve` takes on the tailnet name.
const SERVE_PORT: u16 = 443;

const NOT_PAIRED: &str = "That device is not paired.";
const NOT_LISTENING: &str = "Turn on phone access before pairing a device.";
const NOT_A_CLAUDE_ACCOUNT: &str = "Select an existing Claude account.";

// --- Tailscale -----------------------------------------------------------------------------

/// What Tailscale on this Mac allows, as read from it now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TailscaleState {
    /// No `tailscale` CLI on the path, nor in the Tailscale app.
    Missing,
    /// The CLI is there, but Tailscale is not connected (stopped, signed out, or not answering).
    NotRunning,
    /// Tailscale runs but gives this Mac no `*.ts.net` name.
    NoName,
    /// This Mac has its tailnet name, but the tailnet gives it no HTTPS certificate.
    NoHttps,
    /// Tailscale runs and this Mac's tailnet name has HTTPS certificates.
    Ready,
}

/// What `tailscale serve status --json` says about this Mac's tailnet name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServeReading {
    /// HTTPS on the tailnet name, port 443, path `/`, forwards to Relay's loopback port.
    pub forwarding: bool,
    /// Funnel is on for the tailnet name: it would be reachable from the internet.
    pub funnel: bool,
}

/// Tailscale on this Mac, as read now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailnetReading {
    pub state: TailscaleState,
    /// This Mac's tailnet name (`machine.tailnet.ts.net`), with `NoHttps` and `Ready`.
    pub name: Option<String>,
    /// The CLI that was run, and whether it was found on the path (shown as plain `tailscale`).
    pub cli: Option<(PathBuf, bool)>,
    /// What `tailscale serve` does for the name; `None` when it could not be read.
    pub serve: Option<ServeReading>,
}

impl TailnetReading {
    /// The name the gate may answer: Tailscale runs, the name has certificates, and Funnel is
    /// known to be off for it.
    pub fn usable_name(&self) -> Option<&str> {
        match (self.state, &self.serve) {
            (TailscaleState::Ready, Some(serve)) if !serve.funnel => self.name.as_deref(),
            _ => None,
        }
    }

    /// The one command that makes `tailscale serve` forward HTTPS on the tailnet name to Relay.
    pub fn serve_command(&self, port: u16) -> String {
        let cli = match &self.cli {
            Some((_, true)) | None => "tailscale".to_owned(),
            Some((path, false)) => shell_word(&path.to_string_lossy()),
        };
        format!("{cli} serve --bg --https={SERVE_PORT} http://127.0.0.1:{port}")
    }
}

/// A word as a POSIX shell reads it: as it is when it holds only plain characters, else quoted.
fn shell_word(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'));
    if plain {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// The `tailscale` CLI: on the path (`on_path` true), else in `fallback` folders, else one of
/// `apps` (the CLI inside the Tailscale app).
pub fn find_tailscale(
    env: &Env,
    fallback: &[PathBuf],
    apps: &[PathBuf],
) -> Option<(PathBuf, bool)> {
    if let Some(found) = find_executable_with_fallback(env, &[], "tailscale") {
        return Some((found, true));
    }
    if let Some(found) = find_executable_with_fallback(&Env::new(), fallback, "tailscale") {
        return Some((found, false));
    }
    apps.iter()
        .find(|app| app.is_file())
        .map(|app| (app.clone(), false))
}

/// Where the Tailscale app keeps its CLI on this platform.
fn tailscale_apps() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![PathBuf::from(TAILSCALE_APP_CLI)]
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

/// What `tailscale status --json` says: running or not, this Mac's name (`Self.DNSName`), and
/// whether the tailnet gives it HTTPS certificates (`CertDomains`).
pub fn read_status(json: Option<&str>) -> (TailscaleState, Option<String>) {
    let Some(status) = json.and_then(|text| serde_json::from_str::<Value>(text).ok()) else {
        return (TailscaleState::NotRunning, None);
    };
    if status.get("BackendState").and_then(Value::as_str) != Some("Running") {
        return (TailscaleState::NotRunning, None);
    }
    let Some(name) = status
        .pointer("/Self/DNSName")
        .and_then(Value::as_str)
        .and_then(tailnet_name)
    else {
        return (TailscaleState::NoName, None);
    };
    let certified = status
        .get("CertDomains")
        .and_then(Value::as_array)
        .is_some_and(|domains| {
            domains
                .iter()
                .filter_map(Value::as_str)
                .any(|domain| tailnet_name(domain).as_deref() == Some(name.as_str()))
        });
    let state = if certified {
        TailscaleState::Ready
    } else {
        TailscaleState::NoHttps
    };
    (state, Some(name))
}

/// Whether a `tailscale serve` proxy target is Relay's plain HTTP loopback port.
fn proxies_to(target: &str, port: u16) -> bool {
    let target = target.trim();
    let Some(rest) = target.strip_prefix("http://") else {
        return false;
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let Some((host, at)) = rest.rsplit_once(':') else {
        return false;
    };
    matches!(host, "127.0.0.1" | "localhost") && at == port.to_string()
}

/// What `tailscale serve status --json` (Tailscale's `ServeConfig`) says about `name`: whether
/// HTTPS on port 443 at `/` forwards to `port` on loopback, and whether Funnel is on for it.
/// `None` when it cannot be read.
pub fn read_serve(json: Option<&str>, name: &str, port: u16) -> Option<ServeReading> {
    let config: Value = serde_json::from_str(json?).ok()?;
    if !config.is_object() {
        return None;
    }
    let host_port = format!("{name}:{SERVE_PORT}");
    let https = config
        .pointer(&format!("/TCP/{SERVE_PORT}/HTTPS"))
        .and_then(Value::as_bool)
        == Some(true);
    let proxy = config
        .get("Web")
        .and_then(|web| web.get(&host_port))
        .and_then(|site| site.get("Handlers"))
        .and_then(|handlers| handlers.get("/"))
        .and_then(|root| root.get("Proxy"))
        .and_then(Value::as_str)
        .is_some_and(|target| proxies_to(target, port));
    let funnel = config
        .get("AllowFunnel")
        .and_then(|allow| allow.get(&host_port))
        .and_then(Value::as_bool)
        == Some(true);
    Some(ServeReading {
        forwarding: https && proxy,
        funnel,
    })
}

/// Reads Tailscale on this Mac with the CLI found in `env` (else in `fallback`, else in `apps`):
/// `tailscale status --json` and `tailscale serve status --json`, side by side, each ended after
/// `wait`.
pub fn read_tailnet(
    env: &Env,
    fallback: &[PathBuf],
    apps: &[PathBuf],
    port: u16,
    wait: Duration,
) -> TailnetReading {
    let Some(cli) = find_tailscale(env, fallback, apps) else {
        return TailnetReading {
            state: TailscaleState::Missing,
            name: None,
            cli: None,
            serve: None,
        };
    };
    let run = |args: &[&str]| cli_output(&cli.0, args, None, env, wait, TAILSCALE_MAX_BYTES, None);
    let (status, serve) = std::thread::scope(|scope| {
        let serve = scope.spawn(|| run(&["serve", "status", "--json"]));
        let status = run(&["status", "--json", "--peers=false"]);
        (status, serve.join().ok().flatten())
    });
    let (state, name) = read_status(status.as_deref());
    let serve = name
        .as_deref()
        .and_then(|name| read_serve(serve.as_deref(), name, port));
    TailnetReading {
        state,
        name,
        cli: Some(cli),
        serve,
    }
}

/// Tailscale on this Mac now, from the app's own environment.
fn tailnet_now(port: u16) -> TailnetReading {
    let env: Env = std::env::vars().collect();
    read_tailnet(
        &env,
        &fallback_dirs(&env),
        &tailscale_apps(),
        port,
        TAILSCALE_WAIT,
    )
}

// --- Policy --------------------------------------------------------------------------------

#[derive(Default)]
struct OpenToPhones {
    accounts: HashSet<String>,
    cli_limits: bool,
}

/// The engine's [`Policy`] from what the owner chose: the Claude accounts open to phones and the
/// CLIs' limits (kept here, set from the settings at start and by this module's calls), Full
/// access per device (`devices.json`, read each time it is asked), and the owner's choices for
/// sessions (their default access, and whether agents may give each other work), read each time
/// they are asked.
pub struct AppPolicy {
    files: DeviceFiles,
    open: Mutex<OpenToPhones>,
    /// Held by each change of what is open to phones, from writing the settings to taking them.
    changing: Mutex<()>,
    /// Whether an id is one of Relay's accounts now: an id left open after its account went is
    /// open to no phone.
    exists: Box<dyn Fn(&str) -> bool + Send + Sync>,
    /// The owner's choices for sessions now.
    sessions: Box<dyn Fn() -> SessionChoices + Send + Sync>,
}

impl AppPolicy {
    /// A policy for which every id is an account (see [`AppPolicy::with_accounts`]).
    pub fn new(files: DeviceFiles, choices: &PhoneChoices) -> Self {
        let policy = AppPolicy {
            files,
            open: Mutex::new(OpenToPhones::default()),
            changing: Mutex::new(()),
            exists: Box::new(|_| true),
            sessions: Box::new(|| session_settings(None)),
        };
        policy.set(choices);
        policy
    }

    /// Opens to phones only the ids `exists` says are accounts now.
    pub fn with_accounts(mut self, exists: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        self.exists = Box::new(exists);
        self
    }

    /// Answers the owner's choices for sessions as `read` gives them each time one is asked (else
    /// the defaults a registry without them reads as).
    pub fn with_sessions(
        mut self,
        read: impl Fn() -> SessionChoices + Send + Sync + 'static,
    ) -> Self {
        self.sessions = Box::new(read);
        self
    }

    /// Takes what the owner chose now.
    pub fn set(&self, choices: &PhoneChoices) {
        *lock(&self.open) = OpenToPhones {
            accounts: choices.accounts.iter().cloned().collect(),
            cli_limits: choices.cli_limits,
        };
    }

    /// One change of what is open to phones, as one step: `write` saves the settings, then the
    /// policy takes the choices `read` finds in them, both under one lock. Two changes at once
    /// run one after the other, so the policy is never left older than the settings. The policy
    /// takes the settings also when `write` failed (nothing changed then).
    pub fn change<T>(&self, write: impl FnOnce() -> T, read: impl FnOnce() -> PhoneChoices) -> T {
        let _one = lock(&self.changing);
        let done = write();
        self.set(&read());
        done
    }
}

impl Policy for AppPolicy {
    fn account_on_phone(&self, account_id: &str) -> bool {
        lock(&self.open).accounts.contains(account_id) && (self.exists)(account_id)
    }

    fn full_on_phone(&self, device_id: &str) -> bool {
        self.files.full_access(device_id)
    }

    fn cli_limits_on_phone(&self) -> bool {
        lock(&self.open).cli_limits
    }

    fn default_access(&self) -> Option<AccessMode> {
        AccessMode::parse((self.sessions)().default_access.as_str())
    }

    fn delegation(&self) -> bool {
        (self.sessions)().delegation
    }
}

// --- The server ----------------------------------------------------------------------------

/// When each device was last let in, since Relay started.
pub type LastSeen = Arc<Mutex<HashMap<String, i64>>>;

/// [`DeviceGate`], noting when each device is let in.
struct AppGate {
    inner: DeviceGate,
    seen: LastSeen,
}

impl AppGate {
    fn saw(&self, id: &str) {
        lock(&self.seen).insert(id.to_owned(), relay_core::clock::now_ms());
    }
}

impl Gate for AppGate {
    fn caller(&self, head: &Head<'_>) -> Result<Caller, Refusal> {
        let caller = self.inner.caller(head)?;
        if let Caller::Device { id } = &caller {
            self.saw(id);
        }
        Ok(caller)
    }

    fn admit(&self, head: &Head<'_>) -> Result<Admission, Refusal> {
        let admission = self.inner.admit(head)?;
        if let Admission::Caller(Caller::Device { id }) = &admission {
            self.saw(id);
        }
        Ok(admission)
    }

    fn pair(&self, head: &Head<'_>, code: &str, name: &str) -> Result<Paired, Refusal> {
        let paired = self.inner.pair(head, code, name)?;
        self.saw(&paired.answer.device.id);
        Ok(paired)
    }
}

/// Why the server is not listening while phone access is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PhoneProblem {
    /// Another program listens on the port.
    PortInUse,
    /// The port could not be opened for another reason.
    CannotListen,
    /// The sessions engine is not running in this Relay.
    NoSessions,
}

/// The engine's HTTP server on `127.0.0.1:<port>`, on a thread of its own, until stopped.
pub struct PhoneServer {
    engine: Arc<Engine>,
    gate: Arc<AppGate>,
    addr: SocketAddr,
    tailnet: Option<String>,
    /// The socket the thread serves, held here too, so that a server taking this one's place on the
    /// port can go on with it ([`PhoneServer::hand_over`]).
    listener: Option<TcpListener>,
    stop: Stopper,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl PhoneServer {
    /// Listens on `127.0.0.1:port` (only there) and serves `engine` behind a [`DeviceGate`] over
    /// `devices` (the instance the engine was given when it started, so the gate and the engine
    /// answer each device's right as one) that answers `tailnet` too when given, and the phone
    /// page's files from `assets`. A port in use is [`PhoneProblem::PortInUse`]; port 0 takes a
    /// free one, which [`PhoneServer::port`] answers (Settings never pass 0).
    pub fn start(
        engine: Arc<Engine>,
        devices: Arc<PairedDevices>,
        port: u16,
        tailnet: Option<&str>,
        seen: LastSeen,
        assets: Arc<dyn Assets>,
    ) -> Result<PhoneServer, PhoneProblem> {
        let listener =
            TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)).map_err(|error| {
                match error.kind() {
                    io::ErrorKind::AddrInUse => PhoneProblem::PortInUse,
                    _ => PhoneProblem::CannotListen,
                }
            })?;
        Self::start_on(listener, engine, devices, tailnet, seen, assets)
    }

    /// As [`PhoneServer::start`], on a socket that already listens on `127.0.0.1`.
    fn start_on(
        listener: TcpListener,
        engine: Arc<Engine>,
        devices: Arc<PairedDevices>,
        tailnet: Option<&str>,
        seen: LastSeen,
        assets: Arc<dyn Assets>,
    ) -> Result<PhoneServer, PhoneProblem> {
        let addr = listener
            .local_addr()
            .map_err(|_| PhoneProblem::CannotListen)?;
        // The port actually bound (port 0 picks one, as tests do), which the gate's loopback
        // names carry.
        let port = addr.port();
        let tailnet = tailnet.and_then(tailnet_name);
        // A name the gate refuses is not answered: loopback only.
        let (inner, tailnet) =
            match DeviceGate::with_devices(&engine, Arc::clone(&devices), port, tailnet.as_deref())
            {
                Ok(gate) => (gate, tailnet),
                Err(_) => (
                    DeviceGate::with_devices(&engine, devices, port, None)
                        .map_err(|_| PhoneProblem::CannotListen)?,
                    None,
                ),
            };
        let gate = Arc::new(AppGate { inner, seen });
        let stop = Stopper::new();
        let served = listener
            .try_clone()
            .map_err(|_| PhoneProblem::CannotListen)?;
        let thread = {
            let engine = Arc::clone(&engine);
            let gate: Arc<dyn Gate> = Arc::clone(&gate) as Arc<dyn Gate>;
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("relay-phone".into())
                .spawn(move || relay_agents::http::serve(engine, gate, assets, served, stop))
                .map_err(|_| PhoneProblem::CannotListen)?
        };
        Ok(PhoneServer {
            engine,
            gate,
            addr,
            tailnet,
            listener: Some(listener),
            stop,
            thread: Some(thread),
        })
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// The address it listens on: always `127.0.0.1`.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The paired devices its gate answers for.
    pub fn devices(&self) -> &Arc<PairedDevices> {
        self.gate.inner.devices()
    }

    /// The tailnet name the gate answers besides loopback.
    pub fn tailnet(&self) -> Option<&str> {
        self.tailnet.as_deref()
    }

    /// Whether the server still runs.
    pub fn listening(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Removes a device: its record and its right go, and its open streams end at once.
    pub fn remove_device(&self, id: &str) -> io::Result<Option<Device>> {
        self.gate.inner.remove_device(id)
    }

    /// Ends every open stream of every paired device; they connect again and see the engine anew.
    pub fn end_device_streams(&self) {
        for device in self.gate.inner.devices().files().devices() {
            self.engine.drop_device(&device.id);
        }
    }

    /// Stops listening and ends every connection and stream.
    pub fn stop(mut self) {
        self.halt();
    }

    /// Stops as [`PhoneServer::stop`] does, but gives the socket on, still listening, to the server
    /// that takes this one's place on the port: a connection made meanwhile waits for that one.
    /// Closing it and opening the port again could fail. On macOS a socket is opened first and
    /// kept from child processes in a second step, so a child started in between holds a copy, and
    /// the port with it, until it ends.
    fn hand_over(mut self) -> Option<TcpListener> {
        self.halt();
        self.listener.take()
    }

    fn halt(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        self.stop.stop();
        self.end_device_streams();
        if thread.thread().id() != std::thread::current().id() {
            let _ = thread.join();
        }
    }
}

impl Drop for PhoneServer {
    fn drop(&mut self) {
        self.halt();
    }
}

// --- The phone page's files ------------------------------------------------------------------

/// The phone page's files from the app's built page, through `read` (a path in the built page's
/// folder: `phone-assets.json`, the entry's name, `assets/<name>`): exactly the files the build
/// listed ([`ListedAssets`]). A page that was built without the phone's entry, or whose list or
/// files cannot be read, answers no page file at all (404), and says why once.
pub fn listed_assets(read: impl Fn(&str) -> Option<Vec<u8>>) -> Arc<dyn Assets> {
    let listed = read(LIST_FILE)
        .ok_or_else(|| format!("{LIST_FILE} is not in the built page"))
        .and_then(|list| ListedAssets::from_list(&list, &read).map_err(|err| err.to_string()));
    match listed {
        Ok(assets) => Arc::new(assets),
        Err(why) => {
            eprintln!("Relay serves no phone page: {why}");
            Arc::new(NoAssets)
        }
    }
}

/// A reader of the built page that reads only paths the page holds (`keys`, as Tauri names them:
/// `/<path>`), through `get`. Tauri's resolver answers a missing path with `index.html`; this
/// never asks it for one. With no keys at all (development, where the page is not inside the
/// binary and the resolver reads the built page's folder exactly), every path is asked.
pub fn exact_reader(
    keys: HashSet<String>,
    get: impl Fn(&str) -> Option<Vec<u8>>,
) -> impl Fn(&str) -> Option<Vec<u8>> {
    move |path: &str| {
        if !keys.is_empty() && !keys.contains(&format!("/{path}")) {
            return None;
        }
        get(path)
    }
}

// --- The app's phone access ----------------------------------------------------------------

/// How long after the server started without a tailnet name Tailscale is read again first.
pub const RETRY_FIRST: Duration = Duration::from_secs(10);
/// The longest wait between two readings; each wait doubles up to it.
pub const RETRY_MAX: Duration = Duration::from_secs(5 * 60);

/// The wait after `delay`: twice as long, at most `max`.
pub fn next_delay(delay: Duration, max: Duration) -> Duration {
    delay.saturating_mul(2).min(max)
}

/// What phone access reads from the app around it (tests give stand-ins).
pub trait PhoneHost: Send + Sync {
    /// The phone settings now.
    fn choices(&self) -> PhoneChoices;
    /// The running sessions engine.
    fn engine(&self) -> Option<Arc<Engine>>;
    /// The paired devices, one instance for the app's whole run: the one the sessions engine was
    /// given when it started, which every server's gate shares.
    fn devices(&self) -> Arc<PairedDevices>;
    /// Tailscale on this Mac, read now.
    fn tailnet(&self, port: u16) -> TailnetReading;
    /// The phone page's files, read now.
    fn assets(&self) -> Arc<dyn Assets>;
}

/// The app itself: its settings, its sessions engine and Relay's data folder.
struct AppHost;

impl PhoneHost for AppHost {
    fn choices(&self) -> PhoneChoices {
        phone_settings(STATE.settings().phone.as_ref())
    }

    fn engine(&self) -> Option<Arc<Engine>> {
        crate::services::sessions::engine()
    }

    fn devices(&self) -> Arc<PairedDevices> {
        paired_devices()
    }

    fn tailnet(&self, port: u16) -> TailnetReading {
        tailnet_now(port)
    }

    fn assets(&self) -> Arc<dyn Assets> {
        match crate::state::app() {
            Some(app) => {
                let resolver = app.asset_resolver();
                let keys: HashSet<String> =
                    resolver.iter().map(|(key, _)| key.into_owned()).collect();
                listed_assets(exact_reader(keys, |path| {
                    resolver.get(path.to_owned()).map(|asset| asset.bytes)
                }))
            }
            None => Arc::new(NoAssets),
        }
    }
}

struct Phone {
    server: Option<PhoneServer>,
    problem: Option<PhoneProblem>,
}

#[derive(Default)]
struct WatchFlags {
    /// The watch should go on reading Tailscale.
    wanted: bool,
    /// Its thread runs (at most one does).
    running: bool,
}

/// Reads Tailscale again in the background while the server answers no tailnet name: first after
/// `first`, then each wait twice as long, up to `max`. Between readings its thread only waits.
struct TailnetWatch {
    flags: Mutex<WatchFlags>,
    wake: Condvar,
    thread: Mutex<Option<JoinHandle<()>>>,
    first: Duration,
    max: Duration,
}

impl TailnetWatch {
    fn new(first: Duration, max: Duration) -> Self {
        TailnetWatch {
            flags: Mutex::new(WatchFlags::default()),
            wake: Condvar::new(),
            thread: Mutex::new(None),
            first,
            max,
        }
    }

    /// Ends the watch: its thread wakes and leaves without another reading. Never waits for it.
    fn cancel(&self) {
        lock(&self.flags).wanted = false;
        self.wake.notify_all();
    }

    /// Waits `delay`, or until cancelled: whether to read again. A cancelled watch's thread marks
    /// itself gone here, under the same lock that decides whether a new thread is started.
    fn wait(&self, delay: Duration) -> bool {
        let deadline = Instant::now() + delay;
        let mut flags = lock(&self.flags);
        loop {
            if !flags.wanted {
                flags.running = false;
                return false;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            flags = self
                .wake
                .wait_timeout(flags, left)
                .map(|(flags, _)| flags)
                .unwrap_or_else(|e| e.into_inner().0);
        }
    }

    fn running(&self) -> bool {
        lock(&self.flags).running
    }
}

/// Phone access: the server, why it does not listen, the watch for the tailnet name, and when
/// each device was last let in. Every start, stop or restart holds `ops`, one at a time.
pub struct PhoneAccess {
    host: Box<dyn PhoneHost>,
    phone: Mutex<Phone>,
    ops: Mutex<()>,
    seen: LastSeen,
    watch: TailnetWatch,
    me: Weak<PhoneAccess>,
}

impl PhoneAccess {
    pub fn new(host: Box<dyn PhoneHost>, first: Duration, max: Duration) -> Arc<PhoneAccess> {
        Arc::new_cyclic(|me| PhoneAccess {
            host,
            phone: Mutex::new(Phone {
                server: None,
                problem: None,
            }),
            ops: Mutex::new(()),
            seen: LastSeen::default(),
            watch: TailnetWatch::new(first, max),
            me: me.clone(),
        })
    }

    /// Brings the server to what the settings say, with `reading` (else Tailscale read now):
    /// stopped when phone access is off; left as it is when it already listens on the chosen port
    /// and answers the name that may be answered now; else started again. Then the watch runs
    /// exactly while the server listens without a tailnet name, and the address file says what
    /// the server answers ([`PhoneAccess::note_address`]). The caller holds `ops`.
    fn apply(&self, reading: Option<&TailnetReading>) {
        self.bring(reading);
        self.note_address();
    }

    /// Keeps [`PHONE_ADDRESS_FILE`] in the devices' folder as the server is now: the address a
    /// phone opens (`https://<tailnet name>`) while it answers the tailnet name, no file
    /// otherwise. `relay remote pair` prints its link from it. The caller holds `ops`.
    fn note_address(&self) {
        let dir = self.host.devices().files().dir().to_path_buf();
        let file = dir.join(PHONE_ADDRESS_FILE);
        let written = match self.answered_name() {
            Some(name) => {
                let text = format!("https://{name}\n");
                if std::fs::read_to_string(&file).is_ok_and(|now| now == text) {
                    return;
                }
                relay_core::fs_util::create_private_dir_all(&dir)
                    .and_then(|()| std::fs::write(&file, text))
            }
            None => match std::fs::remove_file(&file) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                done => done,
            },
        };
        if let Err(error) = written {
            crate::services::errors::record_main_error("phone", &error.to_string());
        }
    }

    fn bring(&self, reading: Option<&TailnetReading>) {
        let choices = self.host.choices();
        if !choices.enabled {
            let old = lock(&self.phone).server.take();
            if let Some(server) = old {
                server.stop();
            }
            lock(&self.phone).problem = None;
            self.watch.cancel();
            return;
        }
        let fresh;
        let reading = match reading {
            Some(reading) => reading,
            None => {
                fresh = self.host.tailnet(choices.port);
                &fresh
            }
        };
        let unchanged = lock(&self.phone).server.as_ref().is_some_and(|server| {
            server.listening()
                && server.port() == choices.port
                && server.tailnet() == reading.usable_name()
        });
        if !unchanged {
            self.restart(&choices, reading);
        }
        let without_name = lock(&self.phone)
            .server
            .as_ref()
            .is_some_and(|server| server.listening() && server.tailnet().is_none());
        if without_name {
            self.want_watch();
        } else {
            self.watch.cancel();
        }
    }

    fn restart(&self, choices: &PhoneChoices, reading: &TailnetReading) {
        let old = lock(&self.phone).server.take();
        // On the port it has, the new server goes on with the old one's socket.
        let listener = match old {
            Some(server) if server.listening() && server.port() == choices.port => {
                server.hand_over()
            }
            Some(server) => {
                server.stop();
                None
            }
            None => None,
        };
        let Some(engine) = self.host.engine() else {
            lock(&self.phone).problem = Some(PhoneProblem::NoSessions);
            return;
        };
        let (devices, name) = (self.host.devices(), reading.usable_name());
        let (seen, assets) = (Arc::clone(&self.seen), self.host.assets());
        let started = match listener {
            Some(listener) => PhoneServer::start_on(listener, engine, devices, name, seen, assets),
            None => PhoneServer::start(engine, devices, choices.port, name, seen, assets),
        };
        let mut phone = lock(&self.phone);
        match started {
            Ok(server) => {
                phone.server = Some(server);
                phone.problem = None;
            }
            Err(problem) => phone.problem = Some(problem),
        }
    }

    /// Keeps the watch going, starting its thread unless one runs.
    fn want_watch(&self) {
        let mut flags = lock(&self.watch.flags);
        flags.wanted = true;
        if flags.running {
            return;
        }
        let Some(access) = self.me.upgrade() else {
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("relay-phone-tailnet".into())
            .spawn(move || access.watch_loop());
        if let Ok(handle) = spawned {
            flags.running = true;
            // A thread that ended before is done: it is not waited for.
            *lock(&self.watch.thread) = Some(handle);
        }
    }

    fn watch_loop(&self) {
        let mut delay = self.watch.first;
        while self.watch.wait(delay) {
            self.read_again();
            delay = next_delay(delay, self.watch.max);
        }
    }

    /// One reading of the watch: when the name may be answered now, the server starts again with
    /// it (and the watch ends); when phone access is off, the watch ends.
    fn read_again(&self) {
        let port = self.host.choices().port;
        let reading = self.host.tailnet(port);
        let _one = lock(&self.ops);
        if !self.host.choices().enabled {
            self.watch.cancel();
            return;
        }
        if reading.usable_name().is_some() {
            self.apply(Some(&reading));
        }
    }

    /// Whether the watch's thread runs.
    pub fn watching(&self) -> bool {
        self.watch.running()
    }

    /// Starts phone access when the settings say it is on, off the caller's thread (reading
    /// Tailscale may take a few seconds).
    pub fn start(&self) {
        if !self.host.choices().enabled {
            return;
        }
        let Some(access) = self.me.upgrade() else {
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("relay-phone-start".into())
            .spawn(move || {
                let _one = lock(&access.ops);
                access.apply(None);
            });
        if let Err(error) = spawned {
            crate::services::errors::record_main_error("phone", &error.to_string());
        }
    }

    /// Ends the watch (waiting for its thread), then stops the server and ends every stream.
    /// Safe to call more than once.
    pub fn shutdown(&self) {
        self.watch.cancel();
        let thread = lock(&self.watch.thread).take();
        if let Some(thread) = thread
            && thread.thread().id() != std::thread::current().id()
        {
            let _ = thread.join();
        }
        let _one = lock(&self.ops);
        let server = lock(&self.phone).server.take();
        if let Some(server) = server {
            server.stop();
        }
        self.note_address();
    }

    /// Runs `apply` now, holding `ops`.
    pub fn reconcile(&self, reading: Option<&TailnetReading>) {
        let _one = lock(&self.ops);
        self.apply(reading);
    }

    /// The tailnet name the running server answers, if it listens.
    pub fn answered_name(&self) -> Option<String> {
        lock(&self.phone)
            .server
            .as_ref()
            .filter(|server| server.listening())
            .and_then(|server| server.tailnet().map(str::to_owned))
    }

    /// Ends every open stream of every paired device while the server runs; each phone connects
    /// again at once and reads the agents again (`agents.get`), as its page does whenever its
    /// stream comes back.
    pub fn end_device_streams(&self) {
        let phone = lock(&self.phone);
        if let Some(server) = phone.server.as_ref() {
            server.end_device_streams();
        }
    }

    /// The port the running server listens on.
    pub fn listening_port(&self) -> Option<u16> {
        lock(&self.phone)
            .server
            .as_ref()
            .filter(|server| server.listening())
            .map(PhoneServer::port)
    }
}

static ACCESS: LazyLock<Arc<PhoneAccess>> =
    LazyLock::new(|| PhoneAccess::new(Box::new(AppHost), RETRY_FIRST, RETRY_MAX));
static POLICY: OnceLock<Arc<AppPolicy>> = OnceLock::new();

fn access() -> &'static PhoneAccess {
    &ACCESS
}

fn seen() -> LastSeen {
    Arc::clone(&access().seen)
}

/// The paired devices' files in Relay's data folder, shared with `relay remote`.
fn device_files() -> DeviceFiles {
    DeviceFiles::new(STATE.paths().data_dir().join("remote"), LockBy::App)
}

static DEVICES: LazyLock<Arc<PairedDevices>> = LazyLock::new(|| PairedDevices::new(device_files()));

/// The paired devices of this app, one instance for its whole run: the sessions engine is given
/// it when it starts ([`Engine::set_device_rights`]), so a phone's waiting message is checked
/// also while no phone server runs, and every phone server's gate is built on it.
pub fn paired_devices() -> Arc<PairedDevices> {
    Arc::clone(&DEVICES)
}

fn choices() -> PhoneChoices {
    phone_settings(STATE.settings().phone.as_ref())
}

/// The engine's policy for paired phones, from the settings as they are when first asked.
pub fn policy() -> Arc<AppPolicy> {
    Arc::clone(POLICY.get_or_init(|| {
        Arc::new(
            AppPolicy::new(device_files(), &choices())
                .with_accounts(|id| {
                    STATE
                        .service()
                        .store
                        .with_state(|state| state.accounts.iter().any(|account| account.id == id))
                })
                .with_sessions(|| {
                    STATE
                        .service()
                        .store
                        .with_state(|state| session_settings(state.settings.sessions.as_ref()))
                }),
        )
    }))
}

/// The tailnet name this app's phone server answers now, if it does: what `remote/phone-address`
/// says, read from the server itself.
pub fn answered_name() -> Option<String> {
    access().answered_name()
}

/// The loopback address this app's phone server listens on now, if it does.
pub fn listening_address() -> Option<SocketAddr> {
    access()
        .listening_port()
        .map(|port| SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
}

/// Runs `probe` with [`listening_address`] read now; the server neither starts nor stops until
/// `probe` returns (it holds phone access's `ops`, which every start and stop holds).
pub fn with_listening_address<R>(probe: impl FnOnce(Option<SocketAddr>) -> R) -> R {
    let _one = lock(&access().ops);
    probe(listening_address())
}

/// Starts phone access at boot when the owner left it on.
pub fn start() {
    if !choices().enabled {
        return;
    }
    access().start();
}

/// Stops the watch and the server and ends every stream; at quit and before a data reset. Safe to
/// call more than once.
pub fn shutdown() {
    access().shutdown();
}

/// Where a settings patch reaches phone access: a new port takes effect at once.
pub fn settings_changed(before: &RelaySettings, after: &RelaySettings) {
    let was = phone_settings(before.phone.as_ref());
    let now = phone_settings(after.phone.as_ref());
    if was.port == now.port || !now.enabled {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("relay-phone-port".into())
        .spawn(|| access().reconcile(None));
}

/// The owner's "Default access for new sessions" changed, which `agents.get` answers and no
/// operation carries: every paired phone's stream ends, so each connects again and reads it anew
/// without a reload.
pub fn default_access_changed() {
    access().end_device_streams();
}

/// `settings` with the phone group changed by `change`; a group left empty goes.
fn write_phone(settings: &mut RelaySettings, change: impl FnOnce(&mut PhoneSettings)) {
    let mut phone = settings.phone.take().unwrap_or_default();
    change(&mut phone);
    settings.phone = (phone != PhoneSettings::default()).then_some(phone);
}

/// Phone access as Settings shows it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneStatus {
    /// The owner turned phone access on.
    pub enabled: bool,
    /// The server listens now.
    pub listening: bool,
    /// Why it does not listen while it is on.
    pub problem: Option<PhoneProblem>,
    /// The loopback port it listens on.
    pub port: u16,
    /// The address on this Mac itself.
    pub local_address: String,
    /// The address a phone opens (`https://<tailnet name>/`), when the tailnet name can be
    /// answered.
    pub address: Option<String>,
    pub tailscale: TailscaleStatus,
    /// What `tailscale serve` does for the tailnet name and the command that makes it forward to
    /// Relay.
    pub serve: ServeStatus,
    /// What Relay did about the CLI's old phone server, said once ([`old_remote::note`]).
    pub old_server: Option<OldServerNote>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleStatus {
    pub state: TailscaleState,
    /// This Mac's tailnet name, when Tailscale gives it one.
    pub name: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServeStatus {
    /// `null` when it could not be read (no tailnet name, or `tailscale serve` did not answer).
    pub forwarding: Option<bool>,
    /// Funnel is on for the tailnet name; the name is then not answered.
    pub funnel: Option<bool>,
    pub command: String,
}

fn status_of(choices: &PhoneChoices, reading: &TailnetReading) -> PhoneStatus {
    let phone = lock(&access().phone);
    let server = phone.server.as_ref().filter(|server| server.listening());
    PhoneStatus {
        enabled: choices.enabled,
        listening: server.is_some(),
        problem: if choices.enabled && server.is_none() {
            phone.problem.or(Some(PhoneProblem::CannotListen))
        } else {
            None
        },
        port: choices.port,
        local_address: format!("http://127.0.0.1:{}/", choices.port),
        address: reading.usable_name().map(|name| format!("https://{name}/")),
        tailscale: TailscaleStatus {
            state: reading.state,
            name: reading.name.clone(),
        },
        serve: ServeStatus {
            forwarding: reading.serve.map(|serve| serve.forwarding),
            funnel: reading.serve.map(|serve| serve.funnel),
            command: reading.serve_command(choices.port),
        },
        old_server: old_remote::note(),
    }
}

/// `phone:status`: reads Tailscale now; a running server whose tailnet name no longer matches
/// what Tailscale says starts again with the name read now (or with none).
pub fn status() -> PhoneStatus {
    let reading = tailnet_now(choices().port);
    let _one = lock(&access().ops);
    let stale = {
        let phone = lock(&access().phone);
        phone
            .server
            .as_ref()
            .is_some_and(|server| server.tailnet() != reading.usable_name())
    };
    if stale {
        access().apply(Some(&reading));
    }
    status_of(&choices(), &reading)
}

/// `phone:set-enabled`: turns phone access on (and starts listening, also again after a port in
/// use) or off (and stops, ending every stream).
pub fn set_enabled(on: bool) -> Result<PhoneStatus, String> {
    let port = choices().port;
    let reading = on.then(|| tailnet_now(port));
    let _one = lock(&access().ops);
    STATE
        .service()
        .store
        .update(|state| {
            write_phone(&mut state.settings, |phone| {
                phone.enabled = on.then_some(true);
            })
        })
        .msg()?;
    access().apply(reading.as_ref());
    crate::events::changed();
    let reading = reading.unwrap_or_else(|| tailnet_now(port));
    Ok(status_of(&choices(), &reading))
}

/// A one-time pairing code: the code, the address with the code in its fragment, and when it ends.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhonePairing {
    pub code: String,
    pub address: String,
    pub expires_at: i64,
}

/// `phone:pair`: a new one-time code (it replaces any other), for the address the server answers
/// (the tailnet name, else this Mac's loopback address).
pub fn pair() -> Result<PhonePairing, String> {
    let (port, tailnet) = {
        let phone = lock(&access().phone);
        let server = phone
            .server
            .as_ref()
            .filter(|server| server.listening())
            .ok_or_else(|| NOT_LISTENING.to_owned())?;
        (server.port(), server.tailnet().map(str::to_owned))
    };
    let now = relay_core::clock::now_ms();
    let code = device_files().new_pairing(now).msg()?;
    let base = match tailnet {
        Some(name) => format!("https://{name}"),
        None => format!("http://127.0.0.1:{port}"),
    };
    Ok(PhonePairing {
        address: format!("{base}/pair#{code}"),
        code,
        expires_at: now + PAIR_TTL_MS,
    })
}

/// A paired device as Settings lists it.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PhoneDevice {
    pub id: String,
    pub name: String,
    pub paired_at: i64,
    /// When it was last let in since Relay started; `null` when not since then.
    pub last_seen: Option<i64>,
    pub full_access: bool,
}

fn list_devices(files: &DeviceFiles, seen: &LastSeen) -> Vec<PhoneDevice> {
    let seen = lock(seen);
    files
        .devices()
        .into_iter()
        .map(|device| PhoneDevice {
            last_seen: seen.get(&device.id).copied(),
            full_access: device.may_use_full_access(),
            id: device.id,
            name: device.name,
            paired_at: device.created_at,
        })
        .collect()
}

/// `phone:devices`.
pub fn devices() -> Vec<PhoneDevice> {
    list_devices(&device_files(), &seen())
}

/// `phone:remove-device`: the device's record and right go, and its open streams end at once.
pub fn remove_device(id: &str) -> Result<Vec<PhoneDevice>, String> {
    let removed = {
        let phone = lock(&access().phone);
        match phone.server.as_ref() {
            Some(server) => server.remove_device(id),
            None => {
                let removed = device_files().remove(id);
                // Taken away also when the file could not be written: the owner asked for it.
                paired_devices().revoke(id);
                removed
            }
        }
    }
    .msg()?;
    lock(&seen()).remove(id);
    if removed.is_none() {
        return Err(NOT_PAIRED.into());
    }
    Ok(devices())
}

/// `phone:set-device-full-access`: whether the device may use Full access; it counts from its
/// next message.
pub fn set_device_full_access(id: &str, on: bool) -> Result<Vec<PhoneDevice>, String> {
    if device_files().set_full_access(id, on).msg()?.is_none() {
        return Err(NOT_PAIRED.into());
    }
    Ok(devices())
}

/// Runs `write`, which saves a change of what is open to phones in the settings, and has the
/// engine's policy take the settings it left as one step ([`AppPolicy::change`]); then every
/// device is told at once: a session or limits entry that left a phone's view is removed for it,
/// one that entered arrives. A backup import runs through it too, since it may close accounts.
pub fn change_what_is_open<T>(write: impl FnOnce() -> T) -> T {
    let done = policy().change(write, choices);
    if let Some(engine) = crate::services::sessions::engine() {
        engine.phone_policy_changed();
    }
    crate::events::changed();
    done
}

/// What `phone:set-account` answers: saved, with the settings now, or the code of the refusal
/// (`work-account`: a work account the owner has not confirmed yet).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneAccountAnswer {
    pub saved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<Box<RelaySettings>>,
}

/// `phone:set-account`: opens a Claude account to phones, or closes it. A work account opens only
/// when the call says the owner confirmed it themselves (`confirm_work`), after the page asked
/// them; otherwise the answer is `refused: "work-account"` and nothing changes.
pub fn set_account(
    account_id: &str,
    open: bool,
    confirm_work: bool,
) -> Result<PhoneAccountAnswer, String> {
    let refused = change_what_is_open(|| -> Result<bool, String> {
        let accounts = STATE.accounts();
        let claude = |provider: Option<AccountProvider>| {
            provider.unwrap_or(AccountProvider::Claude) == AccountProvider::Claude
        };
        let account = accounts
            .iter()
            .find(|account| account.id == account_id && claude(account.provider))
            .ok_or_else(|| NOT_A_CLAUDE_ACCOUNT.to_owned())?;
        if open && account.kind == AccountKind::Work && !confirm_work {
            return Ok(true);
        }
        let existing: HashSet<&str> = accounts
            .iter()
            .filter(|account| claude(account.provider))
            .map(|account| account.id.as_str())
            .collect();
        STATE
            .service()
            .store
            .update(|state| {
                write_phone(&mut state.settings, |phone| {
                    let mut ids = phone.accounts.take().unwrap_or_default();
                    ids.retain(|id| id != account_id && existing.contains(id.as_str()));
                    if open {
                        ids.push(account_id.to_owned());
                    }
                    phone.accounts = (!ids.is_empty()).then_some(ids);
                })
            })
            .msg()?;
        Ok(false)
    })?;
    if refused {
        return Ok(PhoneAccountAnswer {
            saved: false,
            refused: Some("work-account"),
            settings: None,
        });
    }
    Ok(PhoneAccountAnswer {
        saved: true,
        refused: None,
        settings: Some(Box::new(STATE.settings())),
    })
}

/// `phone:set-cli-limits`: whether phones see the limits of the accounts the Codex and
/// Antigravity CLIs are signed in with.
pub fn set_cli_limits(on: bool) -> Result<RelaySettings, String> {
    change_what_is_open(|| {
        STATE
            .service()
            .store
            .update(|state| {
                write_phone(&mut state.settings, |phone| {
                    phone.cli_limits = on.then_some(true);
                })
            })
            .msg()
    })?;
    Ok(STATE.settings())
}

/// A device id as `devices.json` keeps them: short, letters and digits only.
pub fn valid_device_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;
    use std::path::Path;
    use std::time::Instant;

    use relay_agents::engine::{DefaultPolicy, DeviceRights};
    use relay_agents::store::Store;
    use relay_core::shared::phone_settings::default_phone_settings;
    use relay_core::shared::types::SessionAccess;

    use super::*;

    const NAME: &str = "mac.example-tailnet.ts.net";

    fn engine(dir: &Path) -> Arc<Engine> {
        let store = Store::open(&dir.join("sessions"), LockBy::App).unwrap();
        Engine::with_policy_and_accounts(
            store,
            relay_agents::providers::fake(Duration::from_millis(5)),
            Arc::new(DefaultPolicy),
            Arc::new(relay_agents::engine::NoAccounts),
        )
        .unwrap()
    }

    fn files(dir: &Path) -> DeviceFiles {
        DeviceFiles::new(dir.join("remote"), LockBy::App)
    }

    fn connect(port: u16) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
    }

    /// Reads an answer's status line and headers; the reader is left at its body.
    fn head(reader: &mut BufReader<TcpStream>) -> (String, Vec<String>) {
        let mut status = String::new();
        reader.read_line(&mut status).unwrap();
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            headers.push(line.trim_end().to_owned());
        }
        (status, headers)
    }

    /// Pairs a device on loopback with a fresh code; its cookie (`relay_device=…`).
    fn pair_device(port: u16, files: &DeviceFiles) -> String {
        let code = files.new_pairing(relay_core::clock::now_ms()).unwrap();
        let body = format!(r#"{{"code":"{code}","name":"Test phone"}}"#);
        let mut stream = connect(port);
        write!(
            stream,
            "POST /api/v2/pair HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nx-relay-sessions: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut reader = BufReader::new(stream);
        let (status, headers) = head(&mut reader);
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        let cookie = headers
            .iter()
            .find_map(|h| h.strip_prefix("set-cookie: "))
            .expect("a cookie");
        cookie.split(';').next().unwrap().to_owned()
    }

    /// The request for the device's event stream.
    fn events_request(host: &str, cookie: &str) -> String {
        format!(
            "GET /api/v2/events HTTP/1.1\r\nHost: {host}\r\nx-relay-sessions: 1\r\nCookie: {cookie}\r\n\r\n"
        )
    }

    /// Asks for the device's event stream; the status line, and the reader at its body.
    fn ask_stream(port: u16, host: &str, cookie: &str) -> (String, BufReader<TcpStream>) {
        let mut stream = connect(port);
        stream
            .write_all(events_request(host, cookie).as_bytes())
            .unwrap();
        let mut reader = BufReader::new(stream);
        let (status, _) = head(&mut reader);
        (status, reader)
    }

    fn open_stream(port: u16, cookie: &str) -> BufReader<TcpStream> {
        let (status, reader) = ask_stream(port, &format!("127.0.0.1:{port}"), cookie);
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        reader
    }

    /// Whether a server on `port` still opens the paired device's stream, as [`open_stream`] saw
    /// it do. A connection alone tells nothing: on macOS a child process that another test starts
    /// while a listener is being made can inherit its socket, and the port then stays open, with
    /// nobody answering, until that child ends.
    fn still_serves(port: u16, cookie: &str) -> bool {
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
            return false;
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut status = String::new();
        stream
            .write_all(events_request(&format!("127.0.0.1:{port}"), cookie).as_bytes())
            .is_ok()
            && BufReader::new(stream).read_line(&mut status).is_ok()
            && status.starts_with("HTTP/1.1 200")
    }

    /// Whether the stream ends (its connection closes or its chunked body ends) within `wait`. One
    /// that only stays silent has not ended.
    fn ends_within(reader: &mut BufReader<TcpStream>, wait: Duration) -> bool {
        let started = Instant::now();
        let mut buf = [0u8; 1024];
        while started.elapsed() < wait {
            match reader.read(&mut buf) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Ok(0) | Err(_) => return true,
                Ok(n) if buf[..n].windows(5).any(|w| w == b"0\r\n\r\n") => return true,
                Ok(_) => {}
            }
        }
        false
    }

    #[test]
    fn the_server_listens_on_loopback_only_and_stopping_ends_every_stream() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let files = files(dir.path());
        let seen = LastSeen::default();
        let server = PhoneServer::start(
            Arc::clone(&engine),
            PairedDevices::new(files.clone()),
            0,
            None,
            Arc::clone(&seen),
            Arc::new(NoAssets),
        )
        .unwrap();
        let port = server.port();
        assert_ne!(port, 0);
        assert_eq!(
            server.local_addr(),
            SocketAddr::from((Ipv4Addr::LOCALHOST, port))
        );
        assert!(server.listening());
        assert_eq!(server.tailnet(), None);

        let cookie = pair_device(port, &files);
        let device = files.devices().pop().unwrap();
        // Paired through the app's gate: Full access stays off until the owner turns it on.
        assert!(!device.may_use_full_access());
        assert!(lock(&seen).contains_key(&device.id));
        let mut first = open_stream(port, &cookie);
        let mut second = open_stream(port, &cookie);

        server.stop();
        assert!(ends_within(&mut first, Duration::from_secs(5)));
        assert!(ends_within(&mut second, Duration::from_secs(5)));
        assert!(!still_serves(port, &cookie));
        engine.shutdown();
    }

    #[test]
    fn a_port_in_use_is_reported_and_no_other_port_or_address_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let taken = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let started = PhoneServer::start(
            Arc::clone(&engine),
            PairedDevices::new(files(dir.path())),
            port,
            None,
            LastSeen::default(),
            Arc::new(NoAssets),
        );
        assert_eq!(started.err(), Some(PhoneProblem::PortInUse));
        drop(taken);
        engine.shutdown();
    }

    #[test]
    fn removing_a_device_ends_its_stream_at_once_and_refuses_it() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let files = files(dir.path());
        let server = PhoneServer::start(
            Arc::clone(&engine),
            PairedDevices::new(files.clone()),
            0,
            None,
            LastSeen::default(),
            Arc::new(NoAssets),
        )
        .unwrap();
        let port = server.port();
        let cookie = pair_device(port, &files);
        let id = files.devices().pop().unwrap().id;
        let mut stream = open_stream(port, &cookie);

        let removed = server.remove_device(&id).unwrap();
        assert_eq!(removed.map(|d| d.id), Some(id));
        assert!(ends_within(&mut stream, Duration::from_secs(5)));
        assert!(files.devices().is_empty());
        // Its cookie opens nothing any more.
        let (status, _) = ask_stream(port, &format!("127.0.0.1:{port}"), &cookie);
        assert!(status.starts_with("HTTP/1.1 401"), "{status}");
        server.stop();
        engine.shutdown();
    }

    #[test]
    fn the_gate_answers_the_tailnet_name_only_when_given_and_never_another() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let server = PhoneServer::start(
            Arc::clone(&engine),
            PairedDevices::new(files(dir.path())),
            0,
            Some("MAC.example-tailnet.ts.net."),
            LastSeen::default(),
            Arc::new(NoAssets),
        )
        .unwrap();
        let port = server.port();
        assert_eq!(server.tailnet(), Some(NAME));
        let status = |host: &str| ask_stream(port, host, "relay_device=none.none").0;
        // Known names reach the device check (not paired); any other name is refused first.
        assert!(status(NAME).starts_with("HTTP/1.1 401"));
        assert!(status(&format!("127.0.0.1:{port}")).starts_with("HTTP/1.1 401"));
        assert!(status("other.example-tailnet.ts.net").starts_with("HTTP/1.1 403"));
        assert!(status("evil.example").starts_with("HTTP/1.1 403"));
        server.stop();

        // A name that is not a tailnet name is not answered: loopback only.
        let server = PhoneServer::start(
            Arc::clone(&engine),
            PairedDevices::new(files(dir.path())),
            0,
            Some("example.com"),
            LastSeen::default(),
            Arc::new(NoAssets),
        )
        .unwrap();
        let port = server.port();
        assert_eq!(server.tailnet(), None);
        let status = |host: &str| ask_stream(port, host, "relay_device=none.none").0;
        assert!(status("example.com").starts_with("HTTP/1.1 403"));
        server.stop();
        engine.shutdown();
    }

    #[test]
    fn the_policy_follows_the_owners_choices_and_each_devices_full_access() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        let policy = AppPolicy::new(files.clone(), &default_phone_settings());
        assert!(!policy.account_on_phone("a"));
        assert!(!policy.cli_limits_on_phone());
        assert!(!policy.full_on_phone("nobody"));

        policy.set(&PhoneChoices {
            accounts: vec!["a".into()],
            cli_limits: true,
            ..default_phone_settings()
        });
        assert!(policy.account_on_phone("a"));
        assert!(!policy.account_on_phone("b"));
        assert!(policy.cli_limits_on_phone());
        policy.set(&default_phone_settings());
        assert!(!policy.account_on_phone("a"));
        assert!(!policy.cli_limits_on_phone());

        let code = files.new_pairing(0).unwrap();
        let device = files
            .pair(&code, "Phone", 1, None, Some(false))
            .unwrap()
            .unwrap()
            .device;
        assert!(!policy.full_on_phone(&device.id));
        files.set_full_access(&device.id, true).unwrap();
        assert!(policy.full_on_phone(&device.id));
        files.remove(&device.id).unwrap();
        assert!(!policy.full_on_phone(&device.id));
    }

    /// The policy answers the owner's choices for sessions as the settings hold them each time one
    /// is asked, the defaults when the owner never chose; `agents.get` carries the default access
    /// to the desktop and to a paired phone alike.
    #[test]
    fn the_policy_answers_the_owners_choices_for_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        let never = AppPolicy::new(files.clone(), &default_phone_settings());
        assert_eq!(never.default_access(), Some(AccessMode::Edit));
        assert!(never.delegation());
        let chosen = Arc::new(Mutex::new(SessionChoices {
            default_access: SessionAccess::Read,
            delegation: false,
            ..session_settings(None)
        }));
        let policy = AppPolicy::new(files.clone(), &default_phone_settings()).with_sessions({
            let chosen = Arc::clone(&chosen);
            move || lock(&chosen).clone()
        });
        assert_eq!(policy.default_access(), Some(AccessMode::Read));
        assert!(!policy.delegation());

        let store = Store::open(&dir.path().join("sessions"), LockBy::App).unwrap();
        let engine = Engine::with_policy_and_accounts(
            store,
            relay_agents::providers::fake(Duration::from_millis(5)),
            Arc::new(policy),
            Arc::new(relay_agents::engine::NoAccounts),
        )
        .unwrap();
        let code = files.new_pairing(0).unwrap();
        let id = files
            .pair(&code, "Phone", 1, None, Some(false))
            .unwrap()
            .unwrap()
            .device
            .id;
        engine.set_device_rights(PairedDevices::new(files.clone()));
        let answered = |caller: &Caller| {
            engine
                .call(caller, "agents.get", serde_json::json!({}))
                .unwrap()["defaultAccess"]
                .clone()
        };
        let phone = Caller::Device { id };
        assert_eq!(answered(&Caller::Desktop), "read");
        assert_eq!(answered(&phone), "read");
        lock(&chosen).default_access = SessionAccess::Auto;
        assert_eq!(answered(&Caller::Desktop), "auto");
        assert_eq!(answered(&phone), "auto");
        engine.shutdown();
    }

    /// When the owner's default access changes, every paired phone's stream ends at once, so the
    /// phone connects again and reads the agents (and that default) anew.
    #[test]
    fn ending_the_device_streams_ends_every_paired_phones_stream() {
        let dir = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let (access, port, _choices) = watched(dir.path(), bin.path(), &engine);
        let cookie = pair_device(port, &files(dir.path()));
        let mut stream = open_stream(port, &cookie);
        access.end_device_streams();
        assert!(ends_within(&mut stream, Duration::from_secs(5)));
        // The server goes on listening: the phone connects again.
        assert_eq!(access.listening_port(), Some(port));
        let mut again = open_stream(port, &cookie);
        access.shutdown();
        assert!(ends_within(&mut again, Duration::from_secs(5)));
        engine.shutdown();
    }

    /// An id still listed as open after its account went (an older registry, or a removal the
    /// settings missed) opens nothing.
    #[test]
    fn an_id_that_is_no_account_is_open_to_no_phone() {
        let dir = tempfile::tempdir().unwrap();
        let accounts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec!["a".into(), "b".into()]));
        let policy = AppPolicy::new(
            files(dir.path()),
            &PhoneChoices {
                accounts: vec!["a".into(), "b".into()],
                ..default_phone_settings()
            },
        )
        .with_accounts({
            let accounts = Arc::clone(&accounts);
            move |id| lock(&accounts).iter().any(|a| a == id)
        });
        assert!(policy.account_on_phone("a"));
        assert!(policy.account_on_phone("b"));
        lock(&accounts).retain(|a| a != "b");
        assert!(policy.account_on_phone("a"));
        assert!(!policy.account_on_phone("b"));
    }

    /// Two changes of what is open to phones at once: the first reads the settings, the second
    /// writes and applies its own before the first applies what it read. The first change holds
    /// the policy's lock until it applied, so the second waits and the policy ends as the settings
    /// do, never older.
    #[test]
    fn two_changes_at_once_never_leave_the_policy_older_than_the_settings() {
        use std::sync::mpsc;
        let dir = tempfile::tempdir().unwrap();
        let policy = Arc::new(AppPolicy::new(files(dir.path()), &default_phone_settings()));
        // The settings: the accounts open to phones.
        let saved: Arc<Mutex<Vec<String>>> = Arc::default();
        let read = {
            let saved = Arc::clone(&saved);
            move || PhoneChoices {
                accounts: lock(&saved).clone(),
                ..default_phone_settings()
            }
        };
        let (first_read, wait_first) = mpsc::channel::<()>();
        let (second_done, wait_second) = mpsc::channel::<()>();
        let first = std::thread::spawn({
            let (policy, saved, read) = (Arc::clone(&policy), Arc::clone(&saved), read.clone());
            move || {
                policy.change(
                    || lock(&saved).push("a".into()),
                    || {
                        let choices = read();
                        first_read.send(()).unwrap();
                        // Gives the second change its chance to run in between.
                        let _ = wait_second.recv_timeout(Duration::from_millis(300));
                        choices
                    },
                )
            }
        });
        wait_first.recv().unwrap();
        let second = std::thread::spawn({
            let (policy, saved) = (Arc::clone(&policy), Arc::clone(&saved));
            move || {
                policy.change(|| lock(&saved).push("b".into()), read);
                let _ = second_done.send(());
            }
        });
        first.join().unwrap();
        second.join().unwrap();
        assert_eq!(*lock(&saved), ["a", "b"]);
        assert!(policy.account_on_phone("a"));
        assert!(
            policy.account_on_phone("b"),
            "the policy is older than the settings"
        );
    }

    #[test]
    fn the_devices_list_carries_no_secret() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        let code = files.new_pairing(0).unwrap();
        let paired = files.pair(&code, "Phone", 1, None, None).unwrap().unwrap();
        let seen = LastSeen::default();
        assert_eq!(
            list_devices(&files, &seen),
            vec![PhoneDevice {
                id: paired.device.id.clone(),
                name: "Phone".into(),
                paired_at: 1,
                last_seen: None,
                // Paired with the old server: off until the owner turns it on.
                full_access: false,
            }]
        );
        lock(&seen).insert(paired.device.id.clone(), 42);
        let listed = serde_json::to_value(list_devices(&files, &seen)).unwrap();
        assert_eq!(
            listed,
            serde_json::json!([{
                "id": paired.device.id,
                "name": "Phone",
                "pairedAt": 1,
                "lastSeen": 42,
                "fullAccess": false,
            }])
        );
        let text = listed.to_string();
        assert!(!text.contains(&paired.device.hash));
        assert!(!text.contains(&paired.cookie));
    }

    // --- Tailscale, through stand-ins only ---

    /// Ends what a stand-in wrote to its pid file if a test fails before Relay ended it.
    #[cfg(unix)]
    struct PidsGuard(PathBuf);

    #[cfg(unix)]
    impl PidsGuard {
        fn pids(&self) -> Vec<i32> {
            std::fs::read_to_string(&self.0)
                .unwrap_or_default()
                .split_whitespace()
                .filter_map(|pid| pid.parse().ok())
                .collect()
        }
    }

    #[cfg(unix)]
    impl Drop for PidsGuard {
        fn drop(&mut self) {
            for pid in self.pids() {
                let _ = std::process::Command::new("/bin/kill")
                    .args(["-9", &pid.to_string()])
                    .stderr(std::process::Stdio::null())
                    .status();
            }
        }
    }

    #[cfg(unix)]
    fn alive(pid: i32) -> bool {
        std::process::Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// A stand-in `tailscale` named `name` in `bin`, written once per test and driven by files
    /// beside it, so a test runs only one freshly written program (macOS checks each new one
    /// before it first runs, which can take seconds while many tests run at once). It prints
    /// `status.json` and `serve.json` for the two commands Relay runs and fails any other; with a
    /// `fail` file it fails as a CLI whose daemon does not answer; with a `hang` file it writes its
    /// pid and its child's to `pids` and never ends.
    #[cfg(unix)]
    fn tailscale_cli(bin: &Path, name: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        const SCRIPT: &str = r#"#!/bin/sh
d=$(dirname "$0")
if [ -f "$d/hang" ]; then echo $$ >> "$d/pids"; sleep 30 & echo $! >> "$d/pids"; wait; fi
if [ -f "$d/fail" ]; then echo 'failed to connect' >&2; exit 1; fi
case "$*" in
  'status --json --peers=false') cat "$d/status.json" ;;
  'serve status --json') cat "$d/serve.json" ;;
  *) exit 2 ;;
esac
"#;
        std::fs::create_dir_all(bin).unwrap();
        let path = bin.join(name);
        if !path.exists() {
            std::fs::write(&path, SCRIPT).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    /// The stand-in in `bin` answers with `status` and `serve`.
    #[cfg(unix)]
    fn tailscale(bin: &Path, status: &str, serve: &str) -> PathBuf {
        let cli = tailscale_cli(bin, "tailscale");
        std::fs::write(bin.join("status.json"), status).unwrap();
        std::fs::write(bin.join("serve.json"), serve).unwrap();
        let _ = std::fs::remove_file(bin.join("fail"));
        cli
    }

    fn path_env(bin: &Path) -> Env {
        // Joined with this system's separator (`;` on Windows).
        let path = std::env::join_paths([bin, Path::new("/bin"), Path::new("/usr/bin")]).unwrap();
        Env::from([("PATH".to_owned(), path.to_string_lossy().into_owned())])
    }

    /// `tailscale status --json` of a running node, with or without HTTPS certificates (made-up
    /// names, the shape of Tailscale's `ipnstate.Status`).
    fn running(certs: bool) -> String {
        let certs = if certs {
            format!(r#""CertDomains": ["{NAME}"],"#)
        } else {
            String::new()
        };
        format!(
            r#"{{"Version": "1.0.0-test", "BackendState": "Running", {certs} "Self": {{"HostName": "mac", "DNSName": "{NAME}.", "Online": true}}, "MagicDNSSuffix": "example-tailnet.ts.net"}}"#
        )
    }

    /// `tailscale serve status --json` forwarding HTTPS on the name to `port` (Tailscale's
    /// `ipn.ServeConfig`), with Funnel on or off.
    #[cfg(unix)]
    fn serving(port: u16, funnel: bool) -> String {
        let funnel = if funnel {
            format!(r#", "AllowFunnel": {{"{NAME}:443": true}}"#)
        } else {
            String::new()
        };
        format!(
            r#"{{"TCP": {{"443": {{"HTTPS": true}}}}, "Web": {{"{NAME}:443": {{"Handlers": {{"/": {{"Proxy": "http://127.0.0.1:{port}"}}}}}}}}{funnel}}}"#
        )
    }

    /// Reads the stand-in; a read that should succeed gets time to spare on a busy machine.
    #[cfg(unix)]
    fn read(env: &Env, apps: &[PathBuf], port: u16) -> TailnetReading {
        read_tailnet(env, &[], apps, port, Duration::from_secs(30))
    }

    #[cfg(unix)]
    #[test]
    fn a_running_tailnet_with_certificates_gives_its_name_and_tells_whether_serve_forwards() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        tailscale(&bin, &running(true), &serving(8318, false));
        let reading = read(&path_env(&bin), &[], 8318);
        assert_eq!(reading.state, TailscaleState::Ready);
        assert_eq!(reading.name.as_deref(), Some(NAME));
        assert_eq!(
            reading.serve,
            Some(ServeReading {
                forwarding: true,
                funnel: false
            })
        );
        assert_eq!(reading.usable_name(), Some(NAME));
        assert_eq!(
            reading.serve_command(8318),
            "tailscale serve --bg --https=443 http://127.0.0.1:8318"
        );

        // Nothing served yet: not forwarding; the name is answered once it is.
        tailscale(&bin, &running(true), "{}\n");
        let reading = read(&path_env(&bin), &[], 8318);
        assert_eq!(reading.serve, Some(ServeReading::default()));
        assert_eq!(reading.usable_name(), Some(NAME));

        // Forwarding to another port is not forwarding to Relay.
        tailscale(&bin, &running(true), &serving(9000, false));
        assert_eq!(
            read(&path_env(&bin), &[], 8318).serve,
            Some(ServeReading::default())
        );
    }

    #[cfg(unix)]
    #[test]
    fn without_certificates_with_funnel_or_without_serve_status_the_name_is_not_answered() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        tailscale(&bin, &running(false), &serving(8318, false));
        let reading = read(&path_env(&bin), &[], 8318);
        assert_eq!(reading.state, TailscaleState::NoHttps);
        assert_eq!(reading.name.as_deref(), Some(NAME));
        assert_eq!(reading.usable_name(), None);

        tailscale(&bin, &running(true), &serving(8318, true));
        let reading = read(&path_env(&bin), &[], 8318);
        assert_eq!(reading.state, TailscaleState::Ready);
        assert_eq!(
            reading.serve,
            Some(ServeReading {
                forwarding: true,
                funnel: true
            })
        );
        assert_eq!(reading.usable_name(), None);

        tailscale(&bin, &running(true), "not json");
        let reading = read(&path_env(&bin), &[], 8318);
        assert_eq!(reading.state, TailscaleState::Ready);
        assert_eq!(reading.serve, None);
        assert_eq!(reading.usable_name(), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_stopped_or_failing_tailscale_is_not_running_and_none_anywhere_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        tailscale(
            &bin,
            &format!(r#"{{"BackendState": "Stopped", "Self": {{"DNSName": "{NAME}."}}}}"#),
            "{}",
        );
        let reading = read(&path_env(&bin), &[], 8318);
        assert_eq!(reading.state, TailscaleState::NotRunning);
        assert_eq!(reading.name, None);
        assert_eq!(reading.serve, None);
        assert_eq!(reading.usable_name(), None);

        // The daemon does not answer: the CLI fails.
        std::fs::write(bin.join("fail"), "").unwrap();
        let reading = read(&path_env(&bin), &[], 8318);
        assert_eq!(reading.state, TailscaleState::NotRunning);
        assert!(reading.cli.is_some());

        // Running, without a ts.net name.
        tailscale(
            &bin,
            r#"{"BackendState": "Running", "Self": {"DNSName": "mac.example.com."}, "CertDomains": ["mac.example.com"]}"#,
            "{}",
        );
        assert_eq!(
            read(&path_env(&bin), &[], 8318).state,
            TailscaleState::NoName
        );

        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let reading = read(&path_env(&empty), &[], 8318);
        assert_eq!(reading.state, TailscaleState::Missing);
        assert_eq!(reading.cli, None);
        assert_eq!(
            reading.serve_command(8318),
            "tailscale serve --bg --https=443 http://127.0.0.1:8318"
        );
        // An app that is not there is not a CLI.
        let gone = dir.path().join("Tailscale.app/Contents/MacOS/Tailscale");
        assert_eq!(
            read(&path_env(&empty), std::slice::from_ref(&gone), 8318).state,
            TailscaleState::Missing
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_cli_inside_the_app_is_used_when_none_is_on_the_path_and_the_command_names_it() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Tailscale app/Contents/MacOS");
        let inside = tailscale_cli(&app, "Tailscale");
        std::fs::write(app.join("status.json"), running(true)).unwrap();
        std::fs::write(app.join("serve.json"), serving(9000, false)).unwrap();
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let reading = read(&path_env(&empty), std::slice::from_ref(&inside), 9000);
        assert_eq!(reading.state, TailscaleState::Ready);
        assert_eq!(reading.cli, Some((inside.clone(), false)));
        assert_eq!(reading.serve.map(|s| s.forwarding), Some(true));
        assert_eq!(
            reading.serve_command(9000),
            format!(
                "'{}' serve --bg --https=443 http://127.0.0.1:9000",
                inside.display()
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_tailscale_that_hangs_is_ended_with_what_it_started_and_reads_as_not_running() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let pids = PidsGuard(bin.join("pids"));
        // Run once first, so the timed read below does not wait for the system's first check of
        // a new program.
        tailscale(&bin, &running(true), "{}");
        assert_eq!(
            read(&path_env(&bin), &[], 8318).state,
            TailscaleState::Ready
        );
        std::fs::write(bin.join("hang"), "").unwrap();
        let started = Instant::now();
        let reading = read_tailnet(&path_env(&bin), &[], &[], 8318, Duration::from_secs(2));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(reading.state, TailscaleState::NotRunning);
        let deadline = Instant::now() + Duration::from_secs(5);
        while pids.pids().into_iter().any(alive) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!pids.pids().is_empty());
        for pid in pids.pids() {
            assert!(!alive(pid), "{pid} still runs");
        }
    }

    #[test]
    fn serve_status_is_read_for_the_name_port_and_root_only() {
        let port = 8318;
        let read = |json: &str| read_serve(Some(json), NAME, port);
        assert_eq!(read("{}"), Some(ServeReading::default()));
        assert_eq!(read("null"), None);
        assert_eq!(read("[]"), None);
        assert_eq!(read_serve(None, NAME, port), None);
        let site = |proxy: &str, mount: &str, https: bool| {
            format!(
                r#"{{"TCP": {{"443": {{"HTTPS": {https}}}}}, "Web": {{"{NAME}:443": {{"Handlers": {{"{mount}": {{"Proxy": "{proxy}"}}}}}}}}}}"#
            )
        };
        for proxy in [
            "http://127.0.0.1:8318",
            "http://127.0.0.1:8318/",
            "http://localhost:8318",
        ] {
            assert!(read(&site(proxy, "/", true)).unwrap().forwarding, "{proxy}");
        }
        for proxy in [
            "https://127.0.0.1:8318",
            "https+insecure://127.0.0.1:8318",
            "http://127.0.0.1:83180",
            "http://0.0.0.0:8318",
            "http://192.168.1.2:8318",
            "127.0.0.1:8318",
            "8318",
        ] {
            assert!(
                !read(&site(proxy, "/", true)).unwrap().forwarding,
                "{proxy}"
            );
        }
        assert!(
            !read(&site("http://127.0.0.1:8318", "/relay", true))
                .unwrap()
                .forwarding
        );
        assert!(
            !read(&site("http://127.0.0.1:8318", "/", false))
                .unwrap()
                .forwarding
        );
        // Another name's site is not this Mac's.
        let other =
            site("http://127.0.0.1:8318", "/", true).replace(NAME, "other.example-tailnet.ts.net");
        assert!(!read(&other).unwrap().forwarding);
    }

    #[test]
    fn a_tailnet_name_is_its_plain_form_and_the_status_needs_running_and_certificates() {
        assert_eq!(
            tailnet_name("Mac.Example-Tailnet.TS.net."),
            Some(NAME.to_owned())
        );
        for bad in [
            "",
            "ts.net",
            "tail.ts.net",
            "mac.example.com",
            "mac..ts.net",
            "-a.b.ts.net",
        ] {
            assert_eq!(tailnet_name(bad), None, "{bad}");
        }
        assert_eq!(read_status(None), (TailscaleState::NotRunning, None));
        assert_eq!(
            read_status(Some("garbage")),
            (TailscaleState::NotRunning, None)
        );
        assert_eq!(
            read_status(Some(r#"{"BackendState": "NeedsLogin"}"#)),
            (TailscaleState::NotRunning, None)
        );
        assert_eq!(
            read_status(Some(r#"{"BackendState": "Running", "Self": {}}"#)),
            (TailscaleState::NoName, None)
        );
        // A certificate for another name does not count.
        assert_eq!(
            read_status(Some(&format!(
                r#"{{"BackendState": "Running", "Self": {{"DNSName": "{NAME}."}}, "CertDomains": ["other.example-tailnet.ts.net"]}}"#
            ))),
            (TailscaleState::NoHttps, Some(NAME.to_owned()))
        );
        assert_eq!(
            read_status(Some(&running(true))),
            (TailscaleState::Ready, Some(NAME.to_owned()))
        );
    }

    #[test]
    fn a_shell_word_is_quoted_when_it_needs_it() {
        assert_eq!(
            shell_word("/usr/local/bin/tailscale"),
            "/usr/local/bin/tailscale"
        );
        assert_eq!(
            shell_word("/Applications/My App/x"),
            "'/Applications/My App/x'"
        );
        assert_eq!(shell_word("/a/it's"), r"'/a/it'\''s'");
        assert_eq!(shell_word(""), "''");
    }

    #[test]
    fn a_phone_group_left_empty_goes() {
        let mut settings = RelaySettings::default();
        write_phone(&mut settings, |phone| phone.enabled = Some(true));
        assert_eq!(settings.phone.as_ref().and_then(|p| p.enabled), Some(true));
        write_phone(&mut settings, |phone| phone.enabled = None);
        assert_eq!(settings.phone, None);
    }

    // --- The watch for the tailnet name ---

    /// Phone access around a stand-in `tailscale` in `bin`, a test engine and test device files.
    struct TestHost {
        choices: Choices,
        engine: Arc<Engine>,
        devices: Arc<PairedDevices>,
        env: Env,
        assets: Arc<dyn Assets>,
    }

    impl PhoneHost for TestHost {
        fn choices(&self) -> PhoneChoices {
            lock(&self.choices).clone()
        }
        fn engine(&self) -> Option<Arc<Engine>> {
            Some(Arc::clone(&self.engine))
        }
        fn devices(&self) -> Arc<PairedDevices> {
            Arc::clone(&self.devices)
        }
        fn tailnet(&self, port: u16) -> TailnetReading {
            read_tailnet(&self.env, &[], &[], port, Duration::from_secs(30))
        }
        fn assets(&self) -> Arc<dyn Assets> {
            Arc::clone(&self.assets)
        }
    }

    /// The test host's settings, which the test changes as the owner would.
    type Choices = Arc<Mutex<PhoneChoices>>;

    fn set_choices(choices: &Choices, change: impl FnOnce(&mut PhoneChoices)) {
        change(&mut lock(choices));
    }

    /// Phone access, on, over the stand-in in `bin`, first reading again after 50 ms (then 100,
    /// 200, 200, …). It starts on port 0; once the server listens, the settings name the port it
    /// took, as an owner's chosen port would be.
    fn watched(dir: &Path, bin: &Path, engine: &Arc<Engine>) -> (Arc<PhoneAccess>, u16, Choices) {
        let choices: Choices = Arc::new(Mutex::new(PhoneChoices {
            enabled: true,
            port: 0,
            ..default_phone_settings()
        }));
        let host = TestHost {
            choices: Arc::clone(&choices),
            engine: Arc::clone(engine),
            devices: PairedDevices::new(files(dir)),
            env: path_env(bin),
            assets: Arc::new(NoAssets),
        };
        let access = PhoneAccess::new(
            Box::new(host),
            Duration::from_millis(50),
            Duration::from_millis(200),
        );
        access.reconcile(None);
        let port = access.listening_port().expect("it listens");
        set_choices(&choices, |choices| choices.port = port);
        (access, port, choices)
    }

    /// A built page as the build leaves it: the phone's entry and its listed files, and the
    /// rest of the build (the desktop's entries, another script, a source map).
    fn built_page() -> HashMap<String, Vec<u8>> {
        [
            (
                LIST_FILE,
                r#"{"version":1,"entry":"phone.html","files":[
                    {"path":"assets/phone-AbCd1234.js","hashed":true},
                    {"path":"assets/manifest-EfGh5678.webmanifest","hashed":true}
                ]}"#,
            ),
            ("phone.html", "<!doctype html><title>phone</title>"),
            ("assets/phone-AbCd1234.js", "console.log('phone')"),
            ("assets/manifest-EfGh5678.webmanifest", "{}"),
            ("index.html", "<!doctype html><title>desktop</title>"),
            ("panel.html", "<!doctype html><title>panel</title>"),
            ("assets/main-XyZw9876.js", "console.log('desktop')"),
            ("assets/phone-AbCd1234.js.map", "{}"),
        ]
        .into_iter()
        .map(|(path, text)| (path.to_owned(), text.as_bytes().to_vec()))
        .collect()
    }

    /// `GET path` on loopback: the status line, the headers and the body.
    fn get(port: u16, path: &str) -> (String, Vec<String>, String) {
        let mut stream = connect(port);
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut reader = BufReader::new(stream);
        let (status, headers) = head(&mut reader);
        let mut body = String::new();
        let _ = reader.read_to_string(&mut body);
        (status, headers, body)
    }

    #[test]
    fn a_server_started_by_the_app_answers_the_phone_page_and_its_listed_files_and_nothing_else_of_the_build()
     {
        let dir = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let page = built_page();
        let choices: Choices = Arc::new(Mutex::new(PhoneChoices {
            enabled: true,
            port: 0,
            ..default_phone_settings()
        }));
        let host = TestHost {
            choices: Arc::clone(&choices),
            engine: Arc::clone(&engine),
            devices: PairedDevices::new(files(dir.path())),
            env: path_env(bin.path()),
            assets: listed_assets(|path| page.get(path).cloned()),
        };
        let access = PhoneAccess::new(
            Box::new(host),
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        access.reconcile(None);
        let port = access.listening_port().expect("it listens");

        for path in ["/", "/pair"] {
            let (status, headers, body) = get(port, path);
            assert!(status.starts_with("HTTP/1.1 200"), "{path}: {status}");
            assert_eq!(body, "<!doctype html><title>phone</title>", "{path}");
            assert!(headers.iter().any(|h| h == "cache-control: no-store"));
            assert!(
                headers
                    .iter()
                    .any(|h| h.starts_with("content-security-policy: default-src 'none'"))
            );
        }
        let (status, headers, body) = get(port, "/assets/phone-AbCd1234.js");
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        assert_eq!(body, "console.log('phone')");
        assert!(
            headers
                .iter()
                .any(|h| h == "content-type: text/javascript; charset=utf-8")
        );
        assert!(
            headers
                .iter()
                .any(|h| h == "cache-control: public, max-age=31536000, immutable")
        );
        let (status, _, _) = get(port, "/assets/manifest-EfGh5678.webmanifest");
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        for path in [
            "/index.html",
            "/panel.html",
            "/phone.html",
            "/phone-assets.json",
            "/assets/main-XyZw9876.js",
            "/assets/phone-AbCd1234.js.map",
            "/assets/../index.html",
        ] {
            // Not a page file: the gate refuses it (403), or the page has no such file (404).
            let (status, _, body) = get(port, path);
            assert!(
                status.starts_with("HTTP/1.1 404") || status.starts_with("HTTP/1.1 403"),
                "{path}: {status}"
            );
            assert!(
                !body.contains("desktop") && !body.contains("phone"),
                "{path}"
            );
        }
        access.shutdown();
        engine.shutdown();
    }

    #[test]
    fn a_built_page_without_the_phone_list_answers_no_page_file() {
        let mut page = built_page();
        page.remove(LIST_FILE);
        let assets = listed_assets(|path| page.get(path).cloned());
        assert!(assets.get("/").is_none());
        // A list naming a file the page does not hold is refused whole.
        let mut page = built_page();
        page.remove("assets/phone-AbCd1234.js");
        let assets = listed_assets(|path| page.get(path).cloned());
        assert!(assets.get("/").is_none());
    }

    /// The engine is given the paired devices when it starts, before any phone server runs; every
    /// server phone access starts, also after a restart, builds its gate on that same instance, so
    /// a device removed through one is refused by the engine at once.
    #[test]
    fn every_phone_server_shares_the_paired_devices_the_engine_was_given() {
        let dir = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let files = files(dir.path());
        let code = files.new_pairing(0).unwrap();
        let paired = files.pair(&code, "Phone", 1, None, Some(false)).unwrap();
        let id = paired.unwrap().device.id;
        let devices = PairedDevices::new(files.clone());
        engine.set_device_rights(Arc::clone(&devices) as Arc<dyn DeviceRights>);
        let device = Caller::Device { id: id.clone() };
        assert!(engine.device_allowed(&device));

        let choices: Choices = Arc::new(Mutex::new(PhoneChoices {
            enabled: true,
            port: 0,
            ..default_phone_settings()
        }));
        let host = TestHost {
            choices: Arc::clone(&choices),
            engine: Arc::clone(&engine),
            devices: Arc::clone(&devices),
            env: path_env(bin.path()),
            assets: Arc::new(NoAssets),
        };
        let access = PhoneAccess::new(
            Box::new(host),
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let served = |access: &PhoneAccess| {
            let phone = lock(&access.phone);
            let server = phone.server.as_ref().expect("it listens");
            (server.port(), Arc::clone(server.devices()))
        };
        access.reconcile(None);
        let (first_port, first) = served(&access);
        assert!(Arc::ptr_eq(&first, &devices));
        // The owner chose another port (here: any other): the server starts again.
        set_choices(&choices, |choices| choices.port = 0);
        access.reconcile(None);
        let (second_port, second) = served(&access);
        assert_ne!(second_port, first_port);
        assert!(Arc::ptr_eq(&second, &devices));

        lock(&access.phone)
            .server
            .as_ref()
            .unwrap()
            .remove_device(&id)
            .unwrap();
        assert!(!devices.may_act(&id));
        assert!(!engine.device_allowed(&device));
        access.shutdown();
        engine.shutdown();
    }

    #[test]
    fn the_app_reads_only_paths_its_built_page_holds() {
        // Tauri's resolver answers any missing path with index.html: it is never asked for one.
        let asked = Mutex::new(Vec::new());
        let keys: HashSet<String> = ["/phone.html".to_owned(), "/assets/a.js".to_owned()]
            .into_iter()
            .collect();
        let read = exact_reader(keys, |path| {
            lock(&asked).push(path.to_owned());
            Some(b"index".to_vec())
        });
        assert!(read("phone.html").is_some());
        assert!(read("assets/a.js").is_some());
        assert!(read("assets/gone.js").is_none());
        assert!(read(LIST_FILE).is_none());
        assert_eq!(*lock(&asked), vec!["phone.html", "assets/a.js"]);
        // Development: the page is not in the binary, the resolver reads its folder exactly.
        let read = exact_reader(HashSet::new(), |path| (path == "phone.html").then(Vec::new));
        assert!(read("phone.html").is_some());
        assert!(read("assets/gone.js").is_none());
    }

    /// Waits up to `wait` for `done`.
    #[cfg(unix)]
    fn eventually(wait: Duration, done: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        done()
    }

    #[test]
    fn the_watch_waits_ten_seconds_then_twice_as_long_each_time_up_to_five_minutes() {
        assert_eq!(RETRY_FIRST, Duration::from_secs(10));
        let mut delay = RETRY_FIRST;
        let mut waits = vec![delay];
        for _ in 0..7 {
            delay = next_delay(delay, RETRY_MAX);
            waits.push(delay);
        }
        let secs: Vec<u64> = waits.iter().map(Duration::as_secs).collect();
        assert_eq!(secs, [10, 20, 40, 80, 160, 300, 300, 300]);
    }

    #[cfg(unix)]
    #[test]
    fn a_tailnet_that_becomes_ready_later_is_answered_without_any_call() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        // At boot Tailscale is not connected yet.
        tailscale(
            &bin,
            &format!(r#"{{"BackendState": "Starting", "Self": {{"DNSName": "{NAME}."}}}}"#),
            "{}",
        );
        let engine = engine(dir.path());
        let (access, port, _choices) = watched(dir.path(), &bin, &engine);
        assert_eq!(access.answered_name(), None);
        assert!(access.watching());

        // It connects; nobody asks.
        tailscale(&bin, &running(true), &serving(port, false));
        assert!(eventually(Duration::from_secs(60), || {
            access.answered_name().as_deref() == Some(NAME)
        }));
        assert_eq!(access.listening_port(), Some(port));
        // Once the name is answered the watch ends.
        assert!(eventually(Duration::from_secs(5), || !access.watching()));
        access.shutdown();
        assert_eq!(access.listening_port(), None);
        engine.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn turning_phone_access_off_ends_the_watch() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        tailscale(
            &bin,
            &format!(r#"{{"BackendState": "Stopped", "Self": {{"DNSName": "{NAME}."}}}}"#),
            "{}",
        );
        let engine = engine(dir.path());
        let (access, _, choices) = watched(dir.path(), &bin, &engine);
        assert!(access.watching());

        set_choices(&choices, |choices| choices.enabled = false);
        access.reconcile(None);
        assert_eq!(access.listening_port(), None);
        assert!(eventually(Duration::from_secs(5), || !access.watching()));
        // Tailscale connecting now changes nothing: nothing reads it any more.
        tailscale(&bin, &running(true), "{}");
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(access.listening_port(), None);
        assert!(!access.watching());
        access.shutdown();
        engine.shutdown();
    }

    /// Tailscale connecting later starts the server again, with the name, on the port it has. A child
    /// process may hold a copy of its socket then ([`PhoneServer::hand_over`]), so the port is not
    /// free to be opened again; phone access must not be lost for that.
    #[test]
    fn a_restart_on_the_same_port_goes_on_while_a_child_process_holds_the_socket() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let choices: Choices = Arc::new(Mutex::new(PhoneChoices {
            enabled: true,
            port: 0,
            ..default_phone_settings()
        }));
        let host = TestHost {
            choices: Arc::clone(&choices),
            engine: Arc::clone(&engine),
            devices: PairedDevices::new(files(dir.path())),
            env: Env::new(),
            assets: Arc::new(NoAssets),
        };
        let access = PhoneAccess::new(
            Box::new(host),
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let reading = |state, name: Option<&str>| TailnetReading {
            state,
            name: name.map(str::to_owned),
            cli: None,
            serve: name.map(|_| ServeReading::default()),
        };
        access.reconcile(Some(&reading(TailscaleState::NotRunning, None)));
        let port = access.listening_port().expect("it listens");
        assert_eq!(access.answered_name(), None);
        set_choices(&choices, |choices| choices.port = port);
        // The copy such a child would hold.
        let held = lock(&access.phone)
            .server
            .as_ref()
            .and_then(|server| server.listener.as_ref()?.try_clone().ok())
            .expect("a copy of the socket");

        access.reconcile(Some(&reading(TailscaleState::Ready, Some(NAME))));
        assert_eq!(lock(&access.phone).problem, None);
        assert_eq!(access.answered_name().as_deref(), Some(NAME));
        assert_eq!(access.listening_port(), Some(port));
        // And it is the new server that answers there.
        let (status, _, _) = get(port, "/");
        assert!(status.starts_with("HTTP/1.1 404"), "{status}");
        drop(held);
        access.shutdown();
        assert_eq!(access.listening_port(), None);
        engine.shutdown();
    }

    /// The address file says what the server answers: `https://<name>` while it answers the
    /// tailnet name, nothing while it answers loopback only, is off or has stopped.
    #[cfg(unix)]
    #[test]
    fn the_address_file_holds_the_tailnet_address_only_while_the_server_answers_it() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let file = dir.path().join("remote").join(PHONE_ADDRESS_FILE);
        tailscale(&bin, &running(true), "{}");
        let engine = engine(dir.path());
        let (access, _, choices) = watched(dir.path(), &bin, &engine);
        assert_eq!(access.answered_name().as_deref(), Some(NAME));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("https://{NAME}\n")
        );
        // Turned off: gone.
        set_choices(&choices, |choices| choices.enabled = false);
        access.reconcile(None);
        assert!(!file.exists());
        // Back on: there again; shutdown takes it away.
        set_choices(&choices, |choices| choices.enabled = true);
        access.reconcile(None);
        assert!(file.exists());
        access.shutdown();
        assert!(!file.exists());

        // Loopback only (Tailscale not connected): no file.
        tailscale(
            &bin,
            &format!(r#"{{"BackendState": "Stopped", "Self": {{"DNSName": "{NAME}."}}}}"#),
            "{}",
        );
        let (access, _, _choices) = watched(dir.path(), &bin, &engine);
        assert!(access.listening_port().is_some());
        assert!(!file.exists());
        access.shutdown();
        engine.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_answers_its_name_starts_no_watch_and_shutdown_ends_one() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        tailscale(&bin, &running(true), "{}");
        let engine = engine(dir.path());
        let (access, _, _choices) = watched(dir.path(), &bin, &engine);
        assert_eq!(access.answered_name().as_deref(), Some(NAME));
        assert!(!access.watching());
        access.shutdown();

        // A watch that runs ends at shutdown, with the server.
        tailscale(
            &bin,
            &format!(r#"{{"BackendState": "NeedsLogin", "Self": {{"DNSName": "{NAME}."}}}}"#),
            "{}",
        );
        let (access, _, _choices) = watched(dir.path(), &bin, &engine);
        assert!(access.watching());
        access.shutdown();
        assert!(!access.watching());
        assert_eq!(access.listening_port(), None);
        engine.shutdown();
    }
}
