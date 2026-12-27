//! The local sessions engine (`relay-agents`): started once from boot, pushed to the main
//! window in batches, and ended cleanly at quit or data reset. It also keeps the Mac awake while
//! an agent works ([`crate::services::keep_awake`]), runs the Codex and Antigravity CLIs the
//! owner chose in Settings, and raises the sessions' notifications from the same stream
//! ([`crate::services::session_notices`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use relay_agents::accounts::AccountUsageView;
use relay_agents::devices::PairedDevices;
use relay_agents::engine::{
    Accounts, Engine, EngineError, Policy, Subscription, SubscriptionEnded,
};
use relay_agents::env::Env;
use relay_agents::model::{Agent, Caller, Envelope, Thread};
use relay_agents::provider::Provider;
use relay_agents::providers::cli::{CliPathRefusal, VERSION_WAIT, check_cli_path, cli_version};
use relay_agents::providers::{
    InstalledOptions, find_agent_executable, installed_agent, provider_env,
};
use relay_agents::store::Store;
use relay_core::host::{AppPaths, FileDialog};
use relay_core::process_lock::LockBy;
use relay_core::relay_cli_path::bundled_relay_cli;
use relay_core::remote_notify::RemoteNotice;
use relay_core::shared::remote_notify::{RemoteSessionChoices, remote_session_choices};
use relay_core::shared::session_settings::session_settings;
use relay_core::shared::types::{
    Account, AccountProvider, AccountUsage, RelaySettings, SessionAccess, SessionCliPaths,
    SessionSettings,
};
use serde_json::{Map, Value, json};

use crate::i18n::say;
use crate::ipc::OrMessage;
use crate::services::desktop_lock::profile_locks;
use crate::services::keep_awake::{self, SystemClock};
use crate::services::session_notices::{NoticeHost, NoticeKind, SessionNotices};
use crate::services::session_summary::{SessionsSummary, SummaryWatch, summarize};
use crate::state::{STATE, lock};

/// Step delay for `FakeProvider` when `RELAY_SESSIONS_FAKE` is enabled.
const FAKE_STEP: Duration = Duration::from_millis(150);
/// Maximum number of live envelopes sent in one `relay:sessions` event batch.
const MAX_BATCH: usize = 256;

struct Running {
    engine: Arc<Engine>,
    forwarder: Option<JoinHandle<()>>,
    /// How a provider is built again when its CLI changes; `None` with `RELAY_SESSIONS_FAKE`,
    /// whose fake providers stay.
    source: Option<ProviderSource>,
}

static SESSIONS: Mutex<Option<Running>> = Mutex::new(None);
/// One provider swap at a time, each from the settings as they are then.
static SWAPS: Mutex<()> = Mutex::new(());

/// The agents whose CLI the owner may choose here; Claude Code's is `executable`.
pub const CLI_AGENTS: [Agent; 2] = [Agent::Codex, Agent::Antigravity];
/// At most one `--version` read per CLI at a time (in [`CLI_AGENTS`] order).
static VERSION_READS: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];

/// The CLIs the owner chose: Claude Code's file (`executable`) and the Codex and Antigravity
/// paths of the Sessions settings. Read from the registry for each build, never kept from start.
#[derive(Debug, Clone, Default, PartialEq)]
struct CliChoices {
    claude: Option<String>,
    paths: SessionCliPaths,
}

impl CliChoices {
    fn of(state: &relay_core::store::State) -> CliChoices {
        CliChoices {
            claude: state.executable.clone(),
            paths: session_settings(state.settings.sessions.as_ref()).cli_paths,
        }
    }

    /// As the registry is now.
    fn now() -> CliChoices {
        STATE.service().store.with_state(CliChoices::of)
    }
}

/// What the engine's providers are built from, besides the CLIs chosen ([`CliChoices`]), and the
/// CLI each provider was built with (shared by every copy).
#[derive(Clone)]
struct ProviderSource {
    env: Env,
    accounts: Arc<dyn Accounts>,
    approver: Option<PathBuf>,
    /// The CLI each agent's provider runs, as found when it was built; `None`: it has none.
    built: Arc<Mutex<HashMap<Agent, Option<FoundCli>>>>,
}

/// An agent's CLI as it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FoundCli {
    file: PathBuf,
    /// When Claude Code's file was written: it is updated in place, and which models it runs is
    /// asked of it once and kept.
    written: Option<std::time::SystemTime>,
}

impl ProviderSource {
    fn new(env: Env, accounts: Arc<dyn Accounts>, approver: Option<PathBuf>) -> ProviderSource {
        ProviderSource {
            env,
            accounts,
            approver,
            built: Arc::default(),
        }
    }

    fn options(&self, choices: &CliChoices) -> InstalledOptions {
        InstalledOptions {
            accounts: Arc::clone(&self.accounts),
            approver: self.approver.clone(),
            claude_executable: choices.claude.clone(),
            codex_executable: choices.paths.codex.clone(),
            antigravity_executable: choices.paths.antigravity.clone(),
        }
    }

    /// `agent`'s CLI as it is found now with `choices` (starts nothing).
    fn found(&self, agent: Agent, choices: &CliChoices) -> Option<FoundCli> {
        let file = find_agent_executable(&self.env, agent, self.options(choices).chosen(agent))?;
        let written = (agent == Agent::Claude)
            .then(|| std::fs::metadata(&file).ok()?.modified().ok())
            .flatten();
        Some(FoundCli { file, written })
    }

    /// Builds `agent`'s provider from `choices`, noting the CLI it runs.
    fn provider(&self, agent: Agent, choices: &CliChoices) -> Option<Arc<dyn Provider>> {
        let found = self.found(agent, choices);
        let provider = installed_agent(&self.env, agent, &self.options(choices));
        lock(&self.built).insert(agent, provider.as_ref().and(found));
        provider
    }

    /// The CLI `agent`'s provider was last built with; `None` when it has none.
    fn runs(&self, agent: Agent) -> Option<FoundCli> {
        lock(&self.built).get(&agent).cloned().flatten()
    }

    /// Whether the CLI found for `agent` now is not the one its provider runs: another file, one
    /// it had none of, none where it had one, or a Claude Code updated since.
    fn changed(&self, agent: Agent, choices: &CliChoices) -> bool {
        self.found(agent, choices) != self.runs(agent)
    }
}

fn fake_enabled() -> bool {
    std::env::var_os("RELAY_SESSIONS_FAKE").is_some_and(|v| !v.is_empty())
}

fn resolve_approver(paths: &dyn AppPaths) -> Option<PathBuf> {
    if let Some(bundled) = bundled_relay_cli(paths) {
        return Some(bundled);
    }
    if paths.is_packaged() {
        return None;
    }
    dev_approver_beside(&paths.exe_path())
}

fn dev_approver_beside(exe_path: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "relay.exe" } else { "relay" };
    let exe_dir = exe_path.parent()?;
    let candidates = [
        Some(exe_dir.join(name)),
        exe_dir
            .file_name()
            .is_some_and(|dir| dir == "deps")
            .then(|| exe_dir.parent().map(|p| p.join(name)))
            .flatten(),
    ];
    let self_canonical = std::fs::canonicalize(exe_path).ok();
    candidates.into_iter().flatten().find(|candidate| {
        candidate.is_file()
            && self_canonical
                .as_ref()
                .is_none_or(|me| std::fs::canonicalize(candidate).ok().as_ref() != Some(me))
    })
}

fn build_providers(
    fake: bool,
    source: &ProviderSource,
    choices: &CliChoices,
) -> HashMap<Agent, Arc<dyn Provider>> {
    if fake {
        return relay_agents::providers::fake(FAKE_STEP);
    }
    [Agent::Claude, Agent::Codex, Agent::Antigravity]
        .into_iter()
        .filter_map(|agent| Some((agent, source.provider(agent, choices)?)))
        .collect()
}

/// Accounts exposed to the sessions engine from Relay's saved account store.
pub use relay_agents::engine::RelayAccounts as AppAccounts;

/// What the app already keeps about its accounts' limits, as the Accounts page shows it: the
/// usage manager's last reading of each account (read on the app's own schedule), and the
/// Antigravity account the app sees signed in to the Antigravity app and `agy` (as the
/// Accounts page's Antigravity card shows it). Nothing here asks a server or reads a sign-in.
struct AppUsage;

impl AccountUsageView for AppUsage {
    fn usage(&self, account_id: &str) -> Option<AccountUsage> {
        STATE.usage.get()?.snapshot().shift_remove(account_id)
    }

    fn cli_account(&self, agent: Agent) -> Option<String> {
        match agent {
            Agent::Antigravity => crate::services::antigravity::antigravity_app()?.account_id,
            // The app knows which Codex account the CLI uses only when the owner asks it to look
            // (it reads the CLI's sign-in file then): the engine keeps Codex's own figures.
            Agent::Codex | Agent::Claude => None,
        }
    }

    fn app_account(&self, agent: Agent) -> Option<String> {
        match agent {
            Agent::Claude => STATE.observed_desktop()?.active_profile_id,
            Agent::Codex | Agent::Antigravity => None,
        }
    }
}

/// Whether an engine runs that can be told about the app's accounts.
static ENGINE_UP: AtomicBool = AtomicBool::new(false);

/// What the app told about its accounts and the engine has not read yet, read on one thread of its
/// own: the engine then reads [`AppUsage`], which must never wait for a lock the caller holds.
struct Pokes {
    pending: Vec<(Agent, Option<String>)>,
    running: bool,
}

static POKES: Mutex<Pokes> = Mutex::new(Pokes {
    pending: Vec::new(),
    running: false,
});

/// The app's figures or sign-in state of `agent`'s accounts changed (of `account_id`, or of any
/// of them): the sessions engine reads them again and tells the page what changed.
pub fn accounts_changed(agent: Agent, account_id: Option<&str>) {
    if !ENGINE_UP.load(Ordering::Acquire) {
        return;
    }
    {
        let mut pokes = lock(&POKES);
        let poke = (agent, account_id.map(str::to_owned));
        let covered = pokes
            .pending
            .iter()
            .any(|(known, id)| *known == agent && (id.is_none() || *id == poke.1));
        if !covered {
            pokes.pending.push(poke);
        }
        if pokes.running {
            return;
        }
        pokes.running = true;
    }
    let spawned = std::thread::Builder::new()
        .name("relay-sessions-limits".into())
        .spawn(|| {
            loop {
                let next: Vec<(Agent, Option<String>)> = {
                    let mut pokes = lock(&POKES);
                    if pokes.pending.is_empty() {
                        pokes.running = false;
                        return;
                    }
                    std::mem::take(&mut pokes.pending)
                };
                let Some(engine) = engine() else {
                    continue;
                };
                // The limits are read every few minutes: often enough for a session that continues
                // by itself, which no call starts.
                find_claude_again();
                for (agent, account_id) in next {
                    engine.accounts_changed(agent, account_id.as_deref());
                }
            }
        });
    if spawned.is_err() {
        lock(&POKES).running = false;
    }
}

/// A reading of `account`'s limits changed in the app (read, or failed).
pub fn account_usage_changed(account: &Account) {
    match account.provider.unwrap_or(AccountProvider::Claude) {
        AccountProvider::Claude => accounts_changed(Agent::Claude, Some(&account.id)),
        AccountProvider::Antigravity => accounts_changed(Agent::Antigravity, None),
        AccountProvider::Codex | AccountProvider::Gemini => {}
    }
}

/// The app told its pages that something changed (an account added, removed, signed in or out,
/// the Antigravity app switched): the sessions' Limits row reads the accounts again.
pub fn app_changed() {
    accounts_changed(Agent::Claude, None);
    accounts_changed(Agent::Antigravity, None);
}

#[cfg(test)]
fn open_engine(
    dir: &Path,
    fake: bool,
    accounts: Arc<dyn Accounts>,
    approver: Option<PathBuf>,
    claude_executable: Option<String>,
) -> Result<Arc<Engine>, String> {
    let env: Env = std::env::vars().collect();
    open_engine_with_env(dir, fake, &env, accounts, approver, claude_executable)
}

#[cfg(test)]
fn open_engine_with_env(
    dir: &Path,
    fake: bool,
    env: &Env,
    accounts: Arc<dyn Accounts>,
    approver: Option<PathBuf>,
    claude_executable: Option<String>,
) -> Result<Arc<Engine>, String> {
    let source = ProviderSource::new(env.clone(), accounts, approver);
    open_engine_from(
        dir,
        fake,
        &source,
        &CliChoices {
            claude: claude_executable,
            paths: SessionCliPaths::default(),
        },
        Arc::new(relay_agents::engine::DefaultPolicy),
        PairedDevices::new(relay_agents::devices::DeviceFiles::new(
            dir.join("remote"),
            LockBy::App,
        )),
    )
}

/// Opens the engine; `policy` decides what a paired phone may do (phone access's, in the app),
/// and `devices` answers each paired device's right from the start, also while no phone server
/// runs: a message a phone queued is then checked, not held until a server starts.
fn open_engine_from(
    dir: &Path,
    fake: bool,
    source: &ProviderSource,
    choices: &CliChoices,
    policy: Arc<dyn Policy>,
    devices: Arc<PairedDevices>,
) -> Result<Arc<Engine>, String> {
    let store = Store::open(dir, LockBy::App).map_err(|error| error.to_string())?;
    let providers = build_providers(fake, source, choices);
    let engine =
        Engine::with_policy_and_accounts(store, providers, policy, Arc::clone(&source.accounts))
            .map_err(|error| error.to_string())?;
    engine.set_device_rights(devices);
    // The bundled CLI also carries the work agents give each other.
    engine.set_agents_command(source.approver.clone());
    Ok(engine)
}

/// The subscription the forwarder reads, which the main window's page is: its `thread.focus`
/// tells what that subscription has in view. 0 while there is none.
static FORWARDER_SUBSCRIPTION: AtomicU64 = AtomicU64::new(0);

/// The subscription the page's calls come from ([`Engine::call_from`]), while one is read.
pub fn forwarder_subscription() -> Option<u64> {
    match FORWARDER_SUBSCRIPTION.load(Ordering::Acquire) {
        0 => None,
        id => Some(id),
    }
}

/// What the forwarder tells besides the page: the subscription it reads from now on, each batch
/// it forwards, and that it had to start again from a snapshot (it fell behind).
trait ForwardWatch {
    fn subscribed(&mut self, _sub: &Subscription) {}
    fn batch(&mut self, _engine: &Engine, _batch: &[Envelope]) {}
    fn resynced(&mut self, _engine: &Engine) {}
}

impl ForwardWatch for () {}

fn forward_loop(
    engine: &Engine,
    mut sub: Subscription,
    mut emit: impl FnMut(Value),
    watch: &mut impl ForwardWatch,
) {
    watch.subscribed(&sub);
    loop {
        let first = match sub.recv() {
            Ok(env) => env,
            Err(SubscriptionEnded::Lagged) => {
                sub = engine.subscribe(Caller::Desktop);
                watch.subscribed(&sub);
                emit(json!({ "resync": true }));
                watch.resynced(engine);
                continue;
            }
            Err(SubscriptionEnded::Closed) => break,
        };
        let mut batch = Vec::with_capacity(1);
        batch.push(first);
        while batch.len() < MAX_BATCH {
            match sub.try_recv() {
                Ok(env) => batch.push(env),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        if let Ok(value) = serde_json::to_value(&batch) {
            emit(value);
        }
        watch.batch(engine, &batch);
    }
}

/// Every thread as the desktop sees it now, archived ones included.
fn snapshot(engine: &Engine) -> Option<Vec<Thread>> {
    let answer = engine
        .call(&Caller::Desktop, "state.get", json!({ "archived": true }))
        .ok()?;
    serde_json::from_value(answer.get("threads")?.clone()).ok()
}

/// The app's side of the sessions' notifications: the switches as saved now, the main window in
/// front with the thread in view, the app's notification service, and the remote notifications'
/// sender (the owner's ntfy topic or webhook).
struct AppNoticeHost<'a> {
    engine: &'a Engine,
}

impl NoticeHost for AppNoticeHost<'_> {
    fn choices(&self) -> relay_core::shared::session_settings::SessionNotifyChoices {
        session_settings(STATE.settings().sessions.as_ref()).notify
    }

    fn notification_titles(&self) -> bool {
        session_settings(STATE.settings().sessions.as_ref()).notification_titles
    }

    fn agent_name(&self, agent: relay_agents::model::Agent) -> String {
        say(crate::services::session_notices::agent_message_id(agent))
    }

    fn phone_name(&self) -> Option<String> {
        crate::services::phone::answered_name()
    }

    fn in_view(&self, thread_id: &str) -> bool {
        crate::windows::main::is_front() && self.engine.in_focus(thread_id)
    }

    fn kind_text(&self, kind: NoticeKind) -> String {
        say(kind.message_id())
    }

    fn untitled(&self) -> String {
        say("sessions.untitled")
    }

    fn post(&self, title: String, body: String, action: String) {
        crate::services::notifications::show(title, body, Some(&action));
    }

    fn remote(&self) -> RemoteSessionChoices {
        remote_session_choices(STATE.settings().remote_notify.as_ref())
    }

    fn remote_text(&self, kind: NoticeKind) -> String {
        say(kind.remote_message_id())
    }

    fn kept_from_phones(&self, thread_id: &str) -> bool {
        kept_from_phones(self.engine, thread_id)
    }

    fn post_remote(&self, notice: RemoteNotice, thread_id: &str) {
        let thread_id = thread_id.to_owned();
        // Asked again on the post's own thread, each time its request is built.
        let title_allowed =
            Arc::new(move || engine().is_some_and(|engine| !kept_from_phones(&engine, &thread_id)));
        crate::services::notifications::remote_session(notice, title_allowed);
    }
}

/// Whether the engine keeps thread `thread_id` from phones now; a thread it does not have (or
/// cannot read) counts as kept.
fn kept_from_phones(engine: &Engine, thread_id: &str) -> bool {
    engine
        .with_store(|store| store.thread(thread_id))
        .ok()
        .flatten()
        .is_none_or(|thread| thread.not_for_phones)
}

/// The forwarder of the running app: it tells which subscription the page is, raises the
/// notifications, and tells the menu bar panel when its sessions summary may have changed.
struct AppWatch {
    notices: SessionNotices<SystemClock>,
    summary: SummaryWatch,
}

impl ForwardWatch for AppWatch {
    fn subscribed(&mut self, sub: &Subscription) {
        FORWARDER_SUBSCRIPTION.store(sub.id(), Ordering::Release);
    }

    fn batch(&mut self, engine: &Engine, batch: &[Envelope]) {
        self.notices.observe(&AppNoticeHost { engine }, batch);
        if self.summary.observe(batch) {
            crate::events::sessions_summary_changed();
        }
    }

    fn resynced(&mut self, engine: &Engine) {
        let threads = snapshot(engine);
        if let Some(threads) = &threads {
            self.notices.resync(&AppNoticeHost { engine }, threads);
        }
        if self.summary.resync(threads.as_deref().unwrap_or_default()) {
            crate::events::sessions_summary_changed();
        }
    }
}

/// The sessions summary of the menu bar panel, read now from the engine as the desktop reads it
/// (archived threads left out); `None` while no engine runs or it cannot be read.
pub fn summary() -> Option<SessionsSummary> {
    let engine = engine()?;
    let answer = engine
        .call(&Caller::Desktop, "state.get", json!({ "archived": false }))
        .ok()?;
    summary_of(&answer)
}

/// What a sessions call hears while no engine runs (the page's `relay:sessions-call` too).
pub const NO_ENGINE_MESSAGE: &str = "Sessions are not available in this Relay process.";
/// The project `id` is no longer in the engine.
const PROJECT_GONE: &str = "This project is no longer in Relay.";
/// The engine could not check the project's folder (its store could not be read).
const FOLDER_NOT_CHECKED: &str = "Relay could not check the project folder.";

/// The folder of the engine's project `id`, for the command palette to show or open: the path is
/// only ever the engine's, never one a window sends, checked as the start of a turn checks it
/// (resolved now, and still leading where it led when the project was added), and given as
/// resolved, never as stored. Each refusal is one plain sentence; a folder that moved or is gone
/// is refused with the engine's own.
pub fn project_folder(id: &str) -> Result<PathBuf, String> {
    let engine = engine().ok_or_else(|| NO_ENGINE_MESSAGE.to_owned())?;
    folder_of(&engine, id)
}

/// The folder of the engine's project `id`, as [`project_folder`] answers it.
fn folder_of(engine: &Engine, id: &str) -> Result<PathBuf, String> {
    match engine.checked_project_folder(id) {
        Ok(folder) => Ok(folder),
        Err(EngineError::NotFound) => Err(PROJECT_GONE.to_owned()),
        Err(EngineError::Invalid(why)) => Err(why),
        Err(_) => Err(FOLDER_NOT_CHECKED.to_owned()),
    }
}

/// The folder the command palette opens for project `project_id` from session `thread_id`: the
/// session's working copy, when it is a session of that project with a copy that was not
/// deleted, checked as the start of its turn checks it; otherwise the project's folder, as
/// [`project_folder`] answers it. A session that cannot be read is refused, never taken for one
/// without a copy. Every path is the engine's, never one a window sends.
pub fn session_folder(project_id: &str, thread_id: Option<&str>) -> Result<PathBuf, String> {
    let engine = engine().ok_or_else(|| NO_ENGINE_MESSAGE.to_owned())?;
    session_folder_of(&engine, project_id, thread_id)
}

/// [`session_folder`] with `engine`.
fn session_folder_of(
    engine: &Engine,
    project_id: &str,
    thread_id: Option<&str>,
) -> Result<PathBuf, String> {
    let copy = match thread_id {
        Some(thread_id) => {
            let thread = engine
                .with_store(|store| {
                    let thread = store.thread(thread_id)?;
                    // A sub-session works where the one it belongs to does.
                    match thread
                        .as_ref()
                        .and_then(|thread| thread.parent_id.as_deref())
                    {
                        Some(parent) => store.thread(parent),
                        None => Ok(thread),
                    }
                })
                .map_err(|_| FOLDER_NOT_CHECKED.to_owned())?;
            thread
                .is_some_and(|thread| {
                    thread.project_id == project_id
                        && thread.worktree.as_ref().is_some_and(|copy| !copy.removed)
                })
                .then_some(thread_id)
        }
        None => None,
    };
    let Some(thread_id) = copy else {
        return folder_of(engine, project_id);
    };
    match engine.checked_thread_folder(thread_id) {
        Ok(folder) => Ok(folder),
        Err(EngineError::NotFound) => Err(PROJECT_GONE.to_owned()),
        Err(EngineError::Invalid(why)) => Err(why),
        Err(_) => Err(FOLDER_NOT_CHECKED.to_owned()),
    }
}

/// The name of the folder working copies go in, in the owner's home, when they chose none.
const DEFAULT_WORKTREE_FOLDER: &str = "Relay Worktrees";

/// The working copies folder in use, and whether the owner chose it: the chosen one, else
/// `<home>/Relay Worktrees`.
fn worktree_folder_in_use(chosen: Option<&str>, home: &Path) -> (PathBuf, bool) {
    match chosen.filter(|path| !path.is_empty()) {
        Some(path) => (PathBuf::from(path), true),
        None => (home.join(DEFAULT_WORKTREE_FOLDER), false),
    }
}

/// The working copies folder the settings keep now, and whether the owner chose it.
fn worktree_folder_now() -> (PathBuf, bool) {
    let chosen = session_settings(STATE.settings().sessions.as_ref()).worktree_folder;
    worktree_folder_in_use(chosen.as_deref(), &relay_core::relay_paths::home_dir())
}

/// `relay:sessions-worktree-folder`: `{ path, chosen }`.
pub fn worktree_folder() -> Value {
    let (path, chosen) = worktree_folder_now();
    json!({ "path": path.to_string_lossy(), "chosen": chosen })
}

/// Why a folder is not kept as the working copies folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorktreeFolderRefusal {
    /// Not an absolute path.
    NotAbsolute,
    /// It is, holds or lies inside Relay's data folder.
    DataFolder,
    /// Something other than a folder is at that path.
    NotAFolder,
}

impl WorktreeFolderRefusal {
    fn code(self) -> &'static str {
        match self {
            WorktreeFolderRefusal::NotAbsolute => "not-absolute",
            WorktreeFolderRefusal::DataFolder => "data-folder",
            WorktreeFolderRefusal::NotAFolder => "not-a-folder",
        }
    }
}

/// Whether `path` may be the working copies folder: absolute, clear of Relay's data folder
/// `data` (neither is inside the other, both resolved now), and a folder or nothing yet (it is
/// made at first use).
fn check_worktree_folder(path: &Path, data: &Path) -> Result<(), WorktreeFolderRefusal> {
    if !path.is_absolute() {
        return Err(WorktreeFolderRefusal::NotAbsolute);
    }
    let folder = relay_agents::engine::resolved_folder(path);
    let data = relay_agents::engine::resolved_folder(data);
    if folder.starts_with(&data) || data.starts_with(&folder) {
        return Err(WorktreeFolderRefusal::DataFolder);
    }
    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_dir() => Err(WorktreeFolderRefusal::NotAFolder),
        _ => Ok(()),
    }
}

/// What the set and pick channels answer: saved, or the code of the refusal.
fn worktree_folder_answer(refused: Option<WorktreeFolderRefusal>) -> Value {
    match refused {
        None => json!({ "saved": true }),
        Some(refusal) => json!({ "saved": false, "refused": refusal.code() }),
    }
}

/// `settings` with the working copies folder set to `path`, or gone (`None`); a group left
/// empty goes.
fn write_worktree_folder(settings: &mut RelaySettings, path: Option<String>) {
    let sessions = settings
        .sessions
        .get_or_insert_with(SessionSettings::default);
    sessions.worktree_folder = path;
    if *sessions == SessionSettings::default() {
        settings.sessions = None;
    }
}

/// Checks `path` ([`check_worktree_folder`] against `data`), keeps it in `store` as the working
/// copies folder (`None`: back to the default) and tells `engine` the folder in use now.
fn set_worktree_folder_in(
    store: &relay_core::store::Store,
    engine: Option<&Engine>,
    data: &Path,
    home: &Path,
    path: Option<String>,
) -> Result<Value, String> {
    if let Some(path) = &path
        && let Err(refusal) = check_worktree_folder(Path::new(path), data)
    {
        return Ok(worktree_folder_answer(Some(refusal)));
    }
    store
        .update(|state| write_worktree_folder(&mut state.settings, path))
        .msg()?;
    if let Some(engine) = engine {
        let chosen = store
            .with_state(|state| session_settings(state.settings.sessions.as_ref()).worktree_folder);
        tell_worktree_folder(engine, chosen.as_deref(), home);
    }
    Ok(worktree_folder_answer(None))
}

/// Tells `engine` the working copies folder in use: `chosen`, else `<home>/Relay Worktrees`.
fn tell_worktree_folder(engine: &Engine, chosen: Option<&str>, home: &Path) {
    engine.set_worktree_folder(worktree_folder_in_use(chosen, home).0);
}

/// `relay:sessions-set-worktree-folder`: checks `path` (absolute, clear of Relay's data folder,
/// a folder or nothing yet), keeps it as the working copies folder and tells the engine; `None`
/// goes back to `<home>/Relay Worktrees`.
pub fn set_worktree_folder(path: Option<String>) -> Result<Value, String> {
    set_worktree_folder_in(
        &STATE.service().store,
        engine().as_deref(),
        &STATE.paths().data_dir(),
        &relay_core::relay_paths::home_dir(),
        path,
    )
}

/// `relay:sessions-pick-worktree-folder`: the folder dialog, opening at the folder in use when it
/// exists, else at home; a choice is kept as [`set_worktree_folder`] keeps it. `null` when
/// nothing was chosen.
pub fn pick_worktree_folder() -> Result<Value, String> {
    let app = crate::state::app().ok_or("Relay has no window.")?;
    let (now, _) = worktree_folder_now();
    let start = if now.is_dir() {
        now
    } else {
        relay_core::relay_paths::home_dir()
    };
    let Some(path) = crate::host::pick_folder_in(
        app,
        &say("electronMain.selectTheWorktreeFolder"),
        Some(&start),
    ) else {
        return Ok(Value::Null);
    };
    set_worktree_folder(Some(path.to_string_lossy().into_owned()))
}

/// The summary of a `state.get` answer.
fn summary_of(answer: &Value) -> Option<SessionsSummary> {
    let projects: Vec<relay_agents::model::Project> =
        serde_json::from_value(answer.get("projects")?.clone()).ok()?;
    let threads: Vec<Thread> = serde_json::from_value(answer.get("threads")?.clone()).ok()?;
    Some(summarize(&projects, &threads))
}

/// Starts the local sessions engine once after the core is up. If the store is busy or cannot
/// be opened, Relay still starts with no engine and logs the reason.
pub fn start() {
    let mut slot = lock(&SESSIONS);
    if slot.is_some() {
        return;
    }
    let dir = STATE.paths().data_dir().join("sessions");
    let accounts: Arc<dyn Accounts> = Arc::new(
        AppAccounts::new(Arc::clone(&STATE.service().store), profile_locks())
            .with_usage(Arc::new(AppUsage)),
    );
    let approver = resolve_approver(STATE.paths().as_ref());
    let (clis, choices) = STATE.service().store.with_state(|state| {
        (
            CliChoices::of(state),
            session_settings(state.settings.sessions.as_ref()),
        )
    });
    let source = ProviderSource::new(std::env::vars().collect(), accounts, approver);
    let fake = fake_enabled();
    let policy: Arc<dyn Policy> = crate::services::phone::policy();
    // The one instance every phone server's gate is built on later.
    let devices = crate::services::phone::paired_devices();
    let engine = match open_engine_from(&dir, fake, &source, &clis, policy, devices) {
        Ok(engine) => engine,
        Err(error) => {
            crate::services::errors::record_main_error("sessions", &error);
            return;
        }
    };
    // No project may be, hold or lie inside Relay's own data folder.
    engine.set_data_folder(&STATE.paths().data_dir());
    // Working copies are made in the folder the owner chose, else `<home>/Relay Worktrees`.
    tell_worktree_folder(
        &engine,
        choices.worktree_folder.as_deref(),
        &relay_core::relay_paths::home_dir(),
    );
    // The engine tells running and waiting turns directly, not through the stream below.
    keep_awake::set_enabled(choices.keep_awake);
    engine.set_activity_listener(Arc::new(keep_awake::activity));
    engine.set_look_for_agents(Arc::new(find_claude_again));
    let sub = engine.subscribe(Caller::Desktop);
    // The threads as they are once the stream is read: nothing is raised for them.
    let seen = snapshot(&engine).unwrap_or_default();
    let mut notices = SessionNotices::new(SystemClock);
    notices.seed(&seen);
    let mut summary = SummaryWatch::new();
    summary.seed(&seen);
    let mut watch = AppWatch { notices, summary };
    let thread_engine = Arc::clone(&engine);
    let forwarder = match std::thread::Builder::new()
        .name("relay-sessions".into())
        .spawn(move || {
            forward_loop(&thread_engine, sub, crate::events::sessions, &mut watch);
            FORWARDER_SUBSCRIPTION.store(0, Ordering::Release);
        }) {
        Ok(handle) => Some(handle),
        Err(error) => {
            crate::services::errors::record_main_error("sessions", &error.to_string());
            None
        }
    };
    *slot = Some(Running {
        engine,
        forwarder,
        source: (!fake).then_some(source),
    });
    ENGINE_UP.store(true, Ordering::Release);
    // The panel may have read "not available" before the engine was up.
    crate::events::sessions_summary_changed();
}

/// The running sessions engine, or `None` if it was not opened or has shut down.
pub fn engine() -> Option<Arc<Engine>> {
    lock(&SESSIONS).as_ref().map(|r| Arc::clone(&r.engine))
}

/// Ends the sessions engine and joins its forwarder thread; safe to call more than once.
pub fn shutdown() {
    ENGINE_UP.store(false, Ordering::Release);
    let Some(running) = lock(&SESSIONS).take() else {
        return;
    };
    running.engine.shutdown();
    keep_awake::release();
    if let Some(handle) = running.forwarder
        && handle.thread().id() != std::thread::current().id()
    {
        let _ = handle.join();
    }
}

/// Where a settings patch reaches the sessions: "Keep this Mac awake while an agent works" takes
/// effect at once. (A patch never changes a CLI path: only [`set_cli_path`] does, and it swaps the
/// provider itself.)
pub fn settings_changed(before: &RelaySettings, after: &RelaySettings) {
    if let Some(on) = keep_awake_after(before, after) {
        keep_awake::set_enabled(on);
    }
    // The engine answers the new default at once (the policy reads the settings); paired phones
    // read it again when their streams come back.
    if default_access_after(before, after).is_some() {
        crate::services::phone::default_access_changed();
    }
}

/// "Default access for new sessions" as `after` has it, when it is not as `before` had it.
pub fn default_access_after(
    before: &RelaySettings,
    after: &RelaySettings,
) -> Option<SessionAccess> {
    let was = session_settings(before.sessions.as_ref()).default_access;
    let now = session_settings(after.sessions.as_ref()).default_access;
    (was != now).then_some(now)
}

/// "Keep this Mac awake while an agent works" as `after` has it, when it is not as `before` had it.
pub fn keep_awake_after(before: &RelaySettings, after: &RelaySettings) -> Option<bool> {
    let was = session_settings(before.sessions.as_ref()).keep_awake;
    let now = session_settings(after.sessions.as_ref()).keep_awake;
    (was != now).then_some(now)
}

fn chosen_path(paths: &SessionCliPaths, agent: Agent) -> Option<&str> {
    match agent {
        Agent::Codex => paths.codex.as_deref(),
        Agent::Antigravity => paths.antigravity.as_deref(),
        Agent::Claude => None,
    }
    .filter(|path| !path.is_empty())
}

/// Gives `agent` the provider `choices` choose for it, for its future turns (a running turn ends
/// on the one it started with). Without a source (the fake providers of `RELAY_SESSIONS_FAKE`)
/// nothing is touched.
fn swap_provider(
    engine: &Engine,
    source: Option<&ProviderSource>,
    agent: Agent,
    choices: &CliChoices,
) {
    if let Some(source) = source {
        engine.set_provider(agent, source.provider(agent, choices));
    }
}

/// Builds `agent`'s provider again when the CLI found for it now is not the one it runs; true
/// when it did. Without a source nothing is touched.
fn refresh_provider(
    engine: &Engine,
    source: Option<&ProviderSource>,
    agent: Agent,
    choices: &CliChoices,
) -> bool {
    let Some(source) = source.filter(|source| source.changed(agent, choices)) else {
        return false;
    };
    swap_provider(engine, Some(source), agent, choices);
    true
}

/// The running engine and how its providers are built, while it runs.
fn running_source() -> Option<(Arc<Engine>, Option<ProviderSource>)> {
    lock(&SESSIONS)
        .as_ref()
        .map(|running| (Arc::clone(&running.engine), running.source.clone()))
}

/// Swaps the running engine's provider for `agent` to the CLI saved now (a later choice may
/// have been saved before this one got here), one swap at a time.
fn swap_running(agent: Agent) {
    let Some((engine, source)) = running_source() else {
        return;
    };
    let _one_at_a_time = lock(&SWAPS);
    swap_provider(&engine, source.as_ref(), agent, &CliChoices::now());
}

/// Builds the running engine's provider again for each of `agents` whose CLI found now is not
/// the one it runs (installed, moved or removed since), one swap at a time.
fn refresh_running(agents: &[Agent]) {
    let Some((engine, source)) = running_source() else {
        return;
    };
    let _one_at_a_time = lock(&SWAPS);
    let choices = CliChoices::now();
    for agent in agents {
        refresh_provider(&engine, source.as_ref(), *agent, &choices);
    }
}

/// Looks for Claude Code again: it was updated, or the copy the Claude app keeps was replaced by a
/// later one, which removes the old one. A few file checks when nothing changed.
fn find_claude_again() {
    refresh_running(&[Agent::Claude]);
}

/// Claude Code's chosen file changed (Settings, "Choose…"): its provider is built again from
/// it, for the turns that start from now.
pub fn claude_path_changed() {
    swap_running(Agent::Claude);
}

fn wire_name(agent: Agent) -> String {
    serde_json::to_value(agent)
        .ok()
        .and_then(|name| name.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// One CLI as the Settings page shows it: the path in use (the chosen one, even when it is not
/// there, else the one found), whether the owner chose it, whether it is there, and what its
/// `--version` says (read now, with the provider's child environment, at most `wait`).
fn cli_entry(env: &Env, agent: Agent, paths: &SessionCliPaths, wait: Duration) -> Value {
    let chosen = chosen_path(paths, agent);
    let found = find_agent_executable(env, agent, chosen);
    let mut entry = Map::new();
    if let Some(path) = chosen
        .map(str::to_owned)
        .or_else(|| found.as_ref().map(|exe| exe.to_string_lossy().into_owned()))
    {
        entry.insert("path".into(), json!(path));
    }
    entry.insert("chosen".into(), json!(chosen.is_some()));
    entry.insert("found".into(), json!(found.is_some()));
    let slot = CLI_AGENTS.iter().position(|a| *a == agent).unwrap_or(0);
    if let Some(exe) = found {
        let _one_read = lock(&VERSION_READS[slot]);
        if let Some(version) = cli_version(&exe, &provider_env(env, &exe), wait) {
            entry.insert("version".into(), json!(version));
        }
    }
    Value::Object(entry)
}

/// `sessions:cli-info` for `paths`: both CLIs, their versions read side by side.
fn cli_info_for(env: &Env, paths: &SessionCliPaths, wait: Duration) -> Value {
    let entries: Vec<(Agent, Value)> = std::thread::scope(|scope| {
        let reads: Vec<_> = CLI_AGENTS
            .into_iter()
            .map(|agent| scope.spawn(move || (agent, cli_entry(env, agent, paths, wait))))
            .collect();
        reads
            .into_iter()
            .filter_map(|read| read.join().ok())
            .collect()
    });
    let mut answer = Map::new();
    for (agent, entry) in entries {
        answer.insert(wire_name(agent), entry);
    }
    Value::Object(answer)
}

/// `sessions:cli-info` ("Check again"): Codex and Antigravity as they are now. Their versions
/// are read only here, never when Relay starts. A CLI found now that is not the one the engine
/// runs (or one it had none of) has its provider built again first.
pub fn cli_info() -> Value {
    refresh_running(&CLI_AGENTS);
    let env: Env = std::env::vars().collect();
    let paths = session_settings(STATE.settings().sessions.as_ref()).cli_paths;
    cli_info_for(&env, &paths, VERSION_WAIT)
}

/// `settings` with `agent`'s chosen CLI set to `path`, or gone (`None`); a group left empty goes.
fn write_cli_path(settings: &mut RelaySettings, agent: Agent, path: Option<String>) {
    let sessions = settings
        .sessions
        .get_or_insert_with(SessionSettings::default);
    let paths = sessions
        .cli_paths
        .get_or_insert_with(SessionCliPaths::default);
    match agent {
        Agent::Codex => paths.codex = path,
        Agent::Antigravity => paths.antigravity = path,
        Agent::Claude => {}
    }
    if *paths == SessionCliPaths::default() {
        sessions.cli_paths = None;
    }
    if *sessions == SessionSettings::default() {
        settings.sessions = None;
    }
}

/// What `sessions:set-cli-path` and `sessions:pick-cli` answer: saved, or the code of the refusal.
fn cli_path_answer(refused: Option<CliPathRefusal>) -> Value {
    match refused {
        None => json!({ "saved": true }),
        Some(refusal) => json!({ "saved": false, "refused": refusal.code() }),
    }
}

/// `sessions:set-cli-path`: checks `path` (absolute, there, a regular file, runnable), keeps it
/// as `agent`'s CLI and swaps the agent's provider; `None` goes back to the CLI Relay finds.
/// With `RELAY_SESSIONS_FAKE` the fake providers stay.
pub fn set_cli_path(agent: Agent, path: Option<String>) -> Result<Value, String> {
    if let Some(path) = &path
        && let Err(refusal) = check_cli_path(Path::new(path))
    {
        return Ok(cli_path_answer(Some(refusal)));
    }
    let chosen = |settings: &RelaySettings| {
        chosen_path(
            &session_settings(settings.sessions.as_ref()).cli_paths,
            agent,
        )
        .map(str::to_owned)
    };
    let before = chosen(&STATE.settings());
    STATE
        .service()
        .store
        .update(|state| write_cli_path(&mut state.settings, agent, path))
        .msg()?;
    if chosen(&STATE.settings()) != before {
        swap_running(agent);
    }
    Ok(cli_path_answer(None))
}

/// `sessions:pick-cli`: the app's file dialog, opening where the CLI is found (else
/// `~/.local/bin`); a choice goes on as [`set_cli_path`]. `null` when nothing was chosen.
pub fn pick_cli(agent: Agent) -> Result<Value, String> {
    let env: Env = std::env::vars().collect();
    let found = find_agent_executable(&env, agent, None)
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let local_bin = relay_core::relay_paths::home_dir()
        .join(".local")
        .join("bin");
    let folder = found.or_else(|| local_bin.is_dir().then_some(local_bin));
    let title = match agent {
        Agent::Antigravity => "electronMain.selectTheAntigravityCliFile",
        _ => "electronMain.selectTheCodexCliFile",
    };
    let Some(path) = STATE.shell().open_dialog(&FileDialog {
        title: say(title),
        default_path: folder,
        ..FileDialog::default()
    }) else {
        return Ok(Value::Null);
    };
    set_cli_path(agent, Some(path.to_string_lossy().into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use relay_agents::devices::DeviceFiles;
    use relay_agents::engine::{AccountInfo, NoAccounts, SUBSCRIPTION_QUEUE};
    use relay_core::process_lock::ProcessLock;
    use relay_core::profile_lock::{ProfileLockError, ProfileLockKind, acquire_profile_lock};
    use relay_core::shared::types::{AccountKind, AccountProvider, CreateAccount};
    use relay_core::store::{Store as AccountStore, StoreOptions};

    fn no_accounts() -> Arc<dyn Accounts> {
        Arc::new(NoAccounts)
    }

    #[cfg(unix)]
    fn no_devices(dir: &Path) -> Arc<PairedDevices> {
        PairedDevices::new(DeviceFiles::new(dir.join("remote"), LockBy::App))
    }

    /// A patch or an import that changes "Default access for new sessions" is seen (paired
    /// phones are then told); one that leaves it as it was is not.
    #[test]
    fn a_new_default_access_is_seen_and_an_unchanged_one_is_not() {
        let access = |access: Option<SessionAccess>| RelaySettings {
            sessions: Some(SessionSettings {
                default_access: access,
                ..SessionSettings::default()
            }),
            ..RelaySettings::default()
        };
        let never = RelaySettings::default();
        assert_eq!(default_access_after(&never, &never), None);
        // Never chosen reads as "edit": choosing "edit" changes nothing.
        assert_eq!(
            default_access_after(&never, &access(Some(SessionAccess::Edit))),
            None
        );
        assert_eq!(
            default_access_after(&never, &access(Some(SessionAccess::Auto))),
            Some(SessionAccess::Auto)
        );
        assert_eq!(
            default_access_after(&access(Some(SessionAccess::Read)), &never),
            Some(SessionAccess::Edit)
        );
    }

    /// The engine the app opens answers a paired device's right from the paired devices at once,
    /// with no phone server running: a phone's waiting message is checked, not held for that.
    #[test]
    fn the_engine_answers_paired_devices_from_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let files = DeviceFiles::new(dir.path().join("remote"), LockBy::App);
        let code = files.new_pairing(0).unwrap();
        let id = files
            .pair(&code, "Phone", 1, None, Some(false))
            .unwrap()
            .unwrap()
            .device
            .id;
        let source = ProviderSource::new(Env::new(), no_accounts(), None);
        let engine = open_engine_from(
            &dir.path().join("sessions"),
            true,
            &source,
            &CliChoices::default(),
            Arc::new(relay_agents::engine::DefaultPolicy),
            PairedDevices::new(files.clone()),
        )
        .unwrap();
        let device = Caller::Device { id: id.clone() };
        assert!(engine.device_allowed(&device));
        assert!(!engine.device_allowed(&Caller::Device {
            id: "never-paired".into()
        }));
        // A device removed from the files (by `relay remote revoke`, say) loses its right.
        files.remove(&id).unwrap();
        assert!(!engine.device_allowed(&device));
        engine.shutdown();
    }

    /// The panel's summary is read from the engine's own `state.get` answer, archived threads
    /// left out.
    #[test]
    fn the_summary_reads_the_engines_state_answer() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("project");
        std::fs::create_dir_all(&folder).unwrap();
        let source = ProviderSource::new(Env::new(), no_accounts(), None);
        let engine = open_engine_from(
            &dir.path().join("sessions"),
            true,
            &source,
            &CliChoices::default(),
            Arc::new(relay_agents::engine::DefaultPolicy),
            PairedDevices::new(relay_agents::devices::DeviceFiles::new(
                dir.path().join("remote"),
                LockBy::App,
            )),
        )
        .unwrap();
        let project = engine
            .call(
                &Caller::Desktop,
                "project.add",
                json!({ "path": folder.to_string_lossy() }),
            )
            .unwrap();
        let project_id = project["project"]["id"].as_str().unwrap().to_owned();
        engine
            .call(
                &Caller::Desktop,
                "thread.create",
                json!({ "projectId": project_id, "agent": "codex", "access": "ask", "title": "A" }),
            )
            .unwrap();
        let answer = engine
            .call(&Caller::Desktop, "state.get", json!({ "archived": false }))
            .unwrap();
        assert_eq!(answer["threads"].as_array().map(Vec::len), Some(1));
        // An idle, read session is in no count and on no row.
        assert_eq!(summary_of(&answer), Some(SessionsSummary::default()));
        assert_eq!(summary_of(&json!({})), None);
        engine.shutdown();
    }

    /// The palette's folder is found by the project's id in the engine, as it resolves now, and
    /// only while it still leads where it led when the project was added.
    #[test]
    fn a_project_folder_is_found_by_its_id_in_the_engine_and_must_be_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(&folder).unwrap();
        let source = ProviderSource::new(Env::new(), no_accounts(), None);
        let engine = open_engine_from(
            &dir.path().join("sessions"),
            true,
            &source,
            &CliChoices::default(),
            Arc::new(relay_agents::engine::DefaultPolicy),
            PairedDevices::new(relay_agents::devices::DeviceFiles::new(
                dir.path().join("remote"),
                LockBy::App,
            )),
        )
        .unwrap();
        let added = engine.add_project(&folder).unwrap();
        assert_eq!(
            folder_of(&engine, &added.id),
            Ok(folder.canonicalize().unwrap())
        );
        // A path is never an id, and an id the engine does not have names nothing.
        assert_eq!(
            folder_of(&engine, &folder.to_string_lossy()),
            Err(PROJECT_GONE.to_owned())
        );
        assert_eq!(
            folder_of(&engine, &"0".repeat(32)),
            Err(PROJECT_GONE.to_owned())
        );
        // The folder went away after the project was added: the engine's own sentence.
        std::fs::remove_dir(&folder).unwrap();
        assert_eq!(
            folder_of(&engine, &added.id),
            Err(relay_agents::engine::FOLDER_MOVED_TEXT.to_owned())
        );
        engine.shutdown();
    }

    /// A project added through a link that now leads elsewhere is refused with the engine's own
    /// sentence, although its stored path is still an existing folder.
    #[cfg(unix)]
    #[test]
    fn a_project_folder_that_moved_is_refused_with_the_engines_sentence() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let link = dir.path().join("docs");
        std::os::unix::fs::symlink(&first, &link).unwrap();
        let source = ProviderSource::new(Env::new(), no_accounts(), None);
        let engine = open_engine_from(
            &dir.path().join("sessions"),
            true,
            &source,
            &CliChoices::default(),
            Arc::new(relay_agents::engine::DefaultPolicy),
            no_devices(dir.path()),
        )
        .unwrap();
        let added = engine.add_project(&link).unwrap();
        assert_eq!(
            folder_of(&engine, &added.id),
            Ok(first.canonicalize().unwrap())
        );

        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&second, &link).unwrap();
        assert!(link.is_dir());
        assert_eq!(
            folder_of(&engine, &added.id),
            Err(relay_agents::engine::FOLDER_MOVED_TEXT.to_owned())
        );
        engine.shutdown();
    }

    #[test]
    fn busy_store_fails_gracefully_without_panicking() {
        let dir = tempfile::tempdir().unwrap();
        let store_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&store_dir).unwrap();
        let holder = ProcessLock::new(store_dir.join("owner.lock"), LockBy::Cli);
        holder.try_acquire("sessions").unwrap();

        let err = open_engine(&store_dir, false, no_accounts(), None, None)
            .err()
            .expect("busy store must refuse second owner");
        assert!(err.contains("Another Relay process owns the sessions store"));
        holder.release();
    }

    #[test]
    fn fake_providers_register_all_three_agents_with_matching_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let engine = open_engine(dir.path(), true, no_accounts(), None, None).unwrap();
        let answer = engine
            .call(&Caller::Desktop, "agents.get", json!({}))
            .unwrap();
        let agents = answer["agents"].as_array().unwrap();
        assert_eq!(agents.len(), 3);
        for expected in ["claude", "codex", "antigravity"] {
            let entry = agents
                .iter()
                .find(|a| a["agent"] == expected)
                .unwrap_or_else(|| panic!("missing agent {expected}"));
            assert_eq!(entry["available"], true);
            assert_eq!(entry["capabilities"]["agent"], expected);
        }
        engine.shutdown();
    }

    #[test]
    fn default_providers_register_installed_clis_without_starting_them() {
        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let marker = dir.path().join("codex-started");
        let fake_codex = bin_dir.join(if cfg!(windows) { "codex.cmd" } else { "codex" });
        std::fs::write(
            &fake_codex,
            format!("#!/bin/sh\ntouch \"{}\"\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let env = Env::from([("PATH".to_owned(), bin_dir.to_string_lossy().into_owned())]);
        let engine =
            open_engine_with_env(dir.path(), false, &env, no_accounts(), None, None).unwrap();
        let answer = engine
            .call(&Caller::Desktop, "agents.get", json!({}))
            .unwrap();
        let agents = answer["agents"].as_array().unwrap();
        let codex = agents.iter().find(|a| a["agent"] == "codex").unwrap();
        assert_eq!(codex["available"], true);
        assert_eq!(codex["capabilities"]["images"], true);
        assert_eq!(codex["capabilities"]["questions"], true);
        assert_eq!(codex["capabilities"]["interrupt"], true);
        assert_eq!(codex["capabilities"]["steer"], false);
        assert_eq!(codex["capabilities"]["resume"], true);
        assert_eq!(codex["capabilities"]["import"], true);
        assert_eq!(codex["capabilities"]["accounts"], false);

        for other in ["claude", "antigravity"] {
            let entry = agents.iter().find(|a| a["agent"] == other).unwrap();
            assert_eq!(entry["available"], false);
        }
        assert!(
            !marker.exists(),
            "installed() must not start codex app-server at boot"
        );
        engine.shutdown();
    }

    #[test]
    fn forward_loop_batches_up_to_256_and_exits_on_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let engine = open_engine(dir.path(), false, no_accounts(), None, None).unwrap();
        let sub = engine.subscribe(Caller::Desktop);

        // Emit 300 distinct operations before starting the forwarder so they are all ready.
        let projects_root = tempfile::tempdir().unwrap();
        for i in 0..300 {
            let p = projects_root.path().join(format!("p-{i}"));
            std::fs::create_dir(&p).unwrap();
            engine.add_project(&p).unwrap();
        }
        engine.shutdown();

        let mut batches = Vec::new();
        forward_loop(&engine, sub, |batch| batches.push(batch), &mut ());

        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].as_array().unwrap().len(), MAX_BATCH);
        assert_eq!(batches[1].as_array().unwrap().len(), 300 - MAX_BATCH);
    }

    #[test]
    fn forward_loop_resubscribes_and_sends_resync_when_lagged() {
        let dir = tempfile::tempdir().unwrap();
        let engine = open_engine(dir.path(), true, no_accounts(), None, None).unwrap();
        let sub = engine.subscribe(Caller::Desktop);

        let project_dir = tempfile::tempdir().unwrap();
        let project = engine.add_project(project_dir.path()).unwrap();
        let thread = engine
            .call(
                &Caller::Desktop,
                "thread.create",
                json!({
                    "projectId": project.id,
                    "agent": "codex",
                    "access": "ask"
                }),
            )
            .unwrap()["thread"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Push more than SUBSCRIPTION_QUEUE operations so `sub` ends with Lagged.
        for i in 0..=SUBSCRIPTION_QUEUE {
            engine
                .call(
                    &Caller::Desktop,
                    "thread.update",
                    json!({ "id": thread, "title": format!("t-{i}") }),
                )
                .unwrap();
        }

        let batches = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&batches);
        let thread_engine = Arc::clone(&engine);
        let first_id = sub.id();
        let watched = Arc::new(Mutex::new(Vec::new()));
        let mut watch = Watched(Arc::clone(&watched));
        let handle = std::thread::spawn(move || {
            forward_loop(
                &thread_engine,
                sub,
                move |batch| {
                    sink.lock().unwrap().push(batch);
                },
                &mut watch,
            );
        });

        // Wait until the resync marker has been sent (after re-subscribing).
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if batches
                .lock()
                .unwrap()
                .iter()
                .any(|b| *b == json!({ "resync": true }))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        // A new operation after lag is delivered on the new subscription.
        engine
            .call(
                &Caller::Desktop,
                "thread.update",
                json!({ "id": thread, "title": "after-resync" }),
            )
            .unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if batches.lock().unwrap().len() >= 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        engine.shutdown();
        handle.join().unwrap();

        let seen = batches.lock().unwrap();
        assert_eq!(seen[0], json!({ "resync": true }));
        let delivered = seen[1..]
            .iter()
            .filter_map(Value::as_array)
            .flatten()
            .any(|env| env["thread"]["title"] == "after-resync");
        assert!(delivered, "expected post-resync update in {seen:?}");

        // The watch learns the subscription the page is now, then the resync, then the batches.
        let watched = watched.lock().unwrap();
        let subscribed: Vec<u64> = watched
            .iter()
            .filter_map(|event| event.strip_prefix("subscribed "))
            .map(|id| id.parse().unwrap())
            .collect();
        assert_eq!(subscribed.len(), 2, "{watched:?}");
        assert_eq!(subscribed[0], first_id);
        assert_ne!(subscribed[1], first_id);
        assert_eq!(
            watched[1],
            "subscribed ".to_owned() + &subscribed[1].to_string()
        );
        assert_eq!(watched[2], "resynced");
        assert!(
            watched[3..].iter().all(|event| event == "batch"),
            "{watched:?}"
        );
        assert!(watched.len() > 3, "{watched:?}");
    }

    /// A forwarder watch that writes down what it is told.
    struct Watched(Arc<Mutex<Vec<String>>>);

    impl ForwardWatch for Watched {
        fn subscribed(&mut self, sub: &Subscription) {
            self.0
                .lock()
                .unwrap()
                .push(format!("subscribed {}", sub.id()));
        }

        fn batch(&mut self, _engine: &Engine, _batch: &[Envelope]) {
            self.0.lock().unwrap().push("batch".to_owned());
        }

        fn resynced(&mut self, _engine: &Engine) {
            self.0.lock().unwrap().push("resynced".to_owned());
        }
    }

    #[test]
    fn shutdown_is_safe_to_call_twice() {
        shutdown();
        shutdown();
        assert!(engine().is_none());
    }

    #[test]
    fn app_accounts_lists_only_claude_accounts_and_exposes_them_via_engine() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(AccountStore::open(home.path(), StoreOptions::default()).unwrap());
        let claude = store
            .create(&CreateAccount {
                name: "Claude Primary".to_owned(),
                kind: AccountKind::Personal,
                group: None,
                provider: Some(AccountProvider::Claude),
            })
            .unwrap();
        let legacy_claude = store
            .create(&CreateAccount {
                name: "Claude Legacy".to_owned(),
                kind: AccountKind::Work,
                group: None,
                provider: None,
            })
            .unwrap();
        // Simulate a legacy saved record whose `provider` field was omitted (`None`).
        store
            .update(|state| {
                if let Some(account) = state.accounts.iter_mut().find(|a| a.id == legacy_claude.id)
                {
                    account.provider = None;
                }
            })
            .unwrap();
        let _codex = store
            .create(&CreateAccount {
                name: "Codex Account".to_owned(),
                kind: AccountKind::Personal,
                group: None,
                provider: Some(AccountProvider::Codex),
            })
            .unwrap();
        let _agy = store
            .create(&CreateAccount {
                name: "Antigravity Account".to_owned(),
                kind: AccountKind::Personal,
                group: None,
                provider: Some(AccountProvider::Antigravity),
            })
            .unwrap();

        let locks = home.path().join("profiles").join(".locks");
        let accounts = Arc::new(AppAccounts::new(Arc::clone(&store), locks));

        let expected = vec![
            AccountInfo {
                id: claude.id.clone(),
                name: "Claude Primary".to_owned(),
                signed_in: None,
            },
            AccountInfo {
                id: legacy_claude.id.clone(),
                name: "Claude Legacy".to_owned(),
                signed_in: None,
            },
        ];
        assert_eq!(accounts.list(Agent::Claude), expected);
        assert!(accounts.list(Agent::Codex).is_empty());
        assert!(accounts.list(Agent::Antigravity).is_empty());

        let sessions_dir = home.path().join("sessions");
        let engine = open_engine(&sessions_dir, false, accounts, None, None).unwrap();
        let claude_res = engine
            .call(
                &Caller::Desktop,
                "accounts.get",
                json!({ "agent": "claude" }),
            )
            .unwrap();
        let got: Vec<AccountInfo> = serde_json::from_value(claude_res["accounts"].clone()).unwrap();
        assert_eq!(got, expected);

        let codex_res = engine
            .call(
                &Caller::Desktop,
                "accounts.get",
                json!({ "agent": "codex" }),
            )
            .unwrap();
        assert_eq!(codex_res["accounts"], json!([]));
        engine.shutdown();
    }

    /// Figures as the app's usage manager keeps them, made up.
    struct KeptUsage {
        usage: HashMap<String, AccountUsage>,
        antigravity_cli: Option<String>,
    }

    impl AccountUsageView for KeptUsage {
        fn usage(&self, account_id: &str) -> Option<AccountUsage> {
            self.usage.get(account_id).cloned()
        }

        fn cli_account(&self, agent: Agent) -> Option<String> {
            if agent == Agent::Antigravity {
                self.antigravity_cli.clone()
            } else {
                None
            }
        }
    }

    #[test]
    fn app_accounts_pass_the_figures_the_app_keeps_through_unchanged() {
        use relay_agents::model::{LimitSource, LimitWindow, Limits};
        use relay_core::shared::types::{
            AccountAuth, ModelWindow, ModelWindowPeriod, UsageStatus, UsageWindow,
        };

        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(AccountStore::open(home.path(), StoreOptions::default()).unwrap());
        let create = |name: &str, provider| {
            store
                .create(&CreateAccount {
                    name: name.to_owned(),
                    kind: AccountKind::Personal,
                    group: None,
                    provider: Some(provider),
                })
                .unwrap()
        };
        let primary = create("Claude Primary", AccountProvider::Claude);
        let spare = create("Claude Spare", AccountProvider::Claude);
        let google = create("Google Work", AccountProvider::Antigravity);
        let codex = create("Codex Account", AccountProvider::Codex);
        store
            .update(|state| {
                for account in state.accounts.iter_mut() {
                    if account.id == primary.id || account.id == google.id {
                        account.auth = Some(AccountAuth {
                            logged_in: true,
                            ..AccountAuth::default()
                        });
                    }
                }
            })
            .unwrap();

        let mut kept = AccountUsage::new(&primary.id, UsageStatus::Ready);
        kept.five_hour = Some(UsageWindow::new(86.0, Some("2026-12-09T14:00:00.000Z")));
        kept.seven_day = Some(UsageWindow::new(41.5, None));
        kept.model_windows = Some(vec![
            ModelWindow {
                key: "seven_day_opus".to_owned(),
                label: "Opus".to_owned(),
                model: Some("opus".to_owned()),
                used_percent: 12.0,
                ..ModelWindow::default()
            },
            // A kind of client's, not a model's.
            ModelWindow {
                key: "seven_day_oauth_apps".to_owned(),
                label: "Oauth Apps".to_owned(),
                used_percent: 3.0,
                ..ModelWindow::default()
            },
        ]);
        kept.checked_at = Some("2026-12-09T12:00:00.000Z".to_owned());
        let mut pools = AccountUsage::new(&google.id, UsageStatus::Ready);
        // The roomiest pool's window, which the Accounts page does not list for Antigravity.
        pools.five_hour = Some(UsageWindow::new(21.0, None));
        pools.model_windows = Some(vec![
            ModelWindow {
                key: "antigravity_gemini_5h".to_owned(),
                label: "Gemini".to_owned(),
                used_percent: 21.0,
                resets_at: Some("2026-12-09T14:00:00.000Z".to_owned()),
                period: Some(ModelWindowPeriod::FiveHour),
                ..ModelWindow::default()
            },
            ModelWindow {
                key: "antigravity_gemini_weekly".to_owned(),
                label: "Gemini".to_owned(),
                used_percent: 70.0,
                period: Some(ModelWindowPeriod::SevenDay),
                ..ModelWindow::default()
            },
        ]);
        pools.checked_at = Some("2026-12-09T12:00:00.000Z".to_owned());
        pools.stale = true;
        let view = Arc::new(KeptUsage {
            usage: HashMap::from([(primary.id.clone(), kept), (google.id.clone(), pools)]),
            antigravity_cli: Some(google.id.clone()),
        });
        let locks = home.path().join("profiles").join(".locks");
        let accounts = AppAccounts::new(Arc::clone(&store), locks.clone()).with_usage(view);

        // The sign-in state the app keeps comes with the list.
        let listed = accounts.list(Agent::Claude);
        assert_eq!(
            listed
                .iter()
                .map(|a| (a.name.as_str(), a.signed_in))
                .collect::<Vec<_>>(),
            vec![("Claude Primary", Some(true)), ("Claude Spare", None)]
        );

        let window = |id: &str, label: &str, used: f64, resets_at: Option<i64>| LimitWindow {
            id: id.to_owned(),
            label: label.to_owned(),
            used_percent: used,
            resets_at,
            model: None,
        };
        let mut expected = Limits::empty(
            Agent::Claude,
            LimitSource::Account,
            Some(primary.id.clone()),
        );
        expected.name = Some("Claude Primary".to_owned());
        expected.signed_in = Some(true);
        expected.windows = vec![
            window("five-hour", "five_hour", 86.0, Some(1_796_824_800_000)),
            window("weekly", "seven_day", 41.5, None),
            LimitWindow {
                model: Some("opus".to_owned()),
                ..window("seven_day_opus", "Opus (weekly)", 12.0, None)
            },
            window("seven_day_oauth_apps", "Oauth Apps (weekly)", 3.0, None),
        ];
        expected.as_of = Some(1_796_817_600_000);
        assert_eq!(
            accounts.limits(Agent::Claude, Some(&primary.id)),
            Some(expected.clone())
        );
        // An account the app has no figures for: no windows, nothing read.
        let mut none_read =
            Limits::empty(Agent::Claude, LimitSource::Account, Some(spare.id.clone()));
        none_read.name = Some("Claude Spare".to_owned());
        assert_eq!(
            accounts.limits(Agent::Claude, Some(&spare.id)),
            Some(none_read)
        );
        // Not a Claude account, or not an account at all.
        assert_eq!(accounts.limits(Agent::Claude, Some(&codex.id)), None);
        assert_eq!(accounts.limits(Agent::Claude, Some("missing")), None);

        // The account the Antigravity CLI is signed in with: its pools, as the CLI's entry.
        let mut cli = Limits::empty(Agent::Antigravity, LimitSource::Cli, None);
        cli.name = Some("Google Work".to_owned());
        cli.signed_in = Some(true);
        cli.windows = vec![
            window(
                "antigravity_gemini_5h",
                "Gemini (5h)",
                21.0,
                Some(1_796_824_800_000),
            ),
            window("antigravity_gemini_weekly", "Gemini (weekly)", 70.0, None),
        ];
        cli.as_of = Some(1_796_817_600_000);
        cli.stale = true;
        assert_eq!(accounts.limits(Agent::Antigravity, None), Some(cli.clone()));
        // The app does not know which Codex account the CLI uses.
        assert_eq!(accounts.limits(Agent::Codex, None), None);
        // Without the app's figures (`relay __sessions-dev`) the host keeps none.
        let bare = AppAccounts::new(Arc::clone(&store), locks);
        assert_eq!(bare.limits(Agent::Claude, Some(&primary.id)), None);
        assert_eq!(bare.limits(Agent::Antigravity, None), None);

        // Through the engine, as the page reads it.
        let dir = home.path().join("sessions");
        let engine = open_engine(&dir, true, Arc::new(accounts), None, None).unwrap();
        let answer = engine
            .call(&Caller::Desktop, "limits.get", json!({}))
            .unwrap();
        let got: Vec<Limits> = serde_json::from_value(answer["limits"].clone()).unwrap();
        assert_eq!(got.len(), 4);
        // The engine marks figures read more than fifteen minutes ago as stale; the rest is the
        // app's.
        assert_eq!(
            Limits {
                stale: false,
                ..got[0].clone()
            },
            expected
        );
        assert_eq!(got[1].account_id.as_deref(), Some(spare.id.as_str()));
        assert!(got[1].windows.is_empty());
        assert_eq!(got[2].agent, Agent::Codex);
        assert!(got[2].windows.is_empty());
        assert_eq!(got[3], cli);
        engine.shutdown();
    }

    #[test]
    fn app_accounts_open_returns_profile_holds_shared_lock_until_drop_and_reports_busy() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(AccountStore::open(home.path(), StoreOptions::default()).unwrap());
        let claude = store
            .create(&CreateAccount {
                name: "Claude Work".to_owned(),
                kind: AccountKind::Work,
                group: None,
                provider: Some(AccountProvider::Claude),
            })
            .unwrap();
        let codex = store
            .create(&CreateAccount {
                name: "Codex Account".to_owned(),
                kind: AccountKind::Personal,
                group: None,
                provider: Some(AccountProvider::Codex),
            })
            .unwrap();

        let locks = home.path().join("profiles").join(".locks");
        let accounts = AppAccounts::new(Arc::clone(&store), locks.clone());

        // Non-Claude agents and non-Claude or missing accounts are refused.
        assert!(accounts.open(Agent::Codex, &claude.id).is_err());
        assert!(accounts.open(Agent::Antigravity, &claude.id).is_err());
        assert!(accounts.open(Agent::Claude, &codex.id).is_err());
        assert!(
            accounts
                .open(Agent::Claude, &uuid::Uuid::new_v4().to_string())
                .is_err()
        );

        // Opening a Claude account returns its profile folder and holds a shared profile lock.
        let opened = accounts.open(Agent::Claude, &claude.id).unwrap();
        assert_eq!(opened.name, "Claude Work");
        assert_eq!(opened.profile, store.profile(&claude.id).unwrap());

        // While the guard is held, another shared open succeeds, but an exclusive lock is refused.
        let second = accounts.open(Agent::Claude, &claude.id).unwrap();
        assert!(matches!(
            acquire_profile_lock(&locks, &claude.id, ProfileLockKind::Exclusive),
            Err(ProfileLockError::Busy(_))
        ));

        // Dropping the first guard keeps the lock held via the second; dropping both releases it.
        drop(opened);
        assert!(matches!(
            acquire_profile_lock(&locks, &claude.id, ProfileLockKind::Exclusive),
            Err(ProfileLockError::Busy(_))
        ));
        drop(second);

        let exclusive = acquire_profile_lock(&locks, &claude.id, ProfileLockKind::Exclusive)
            .expect("exclusive lock must succeed once all guards drop");

        // While an exclusive lock is held, `open` fails with the plain busy sentence.
        let err = accounts
            .open(Agent::Claude, &claude.id)
            .expect_err("open must fail while profile is exclusively locked");
        assert_eq!(err, "This account's Claude Code profile is busy.");

        drop(exclusive);
    }

    struct TestAppPaths {
        exe: PathBuf,
        resources: PathBuf,
        packaged: bool,
    }

    impl AppPaths for TestAppPaths {
        fn data_dir(&self) -> PathBuf {
            self.resources.clone()
        }
        fn app_data_dir(&self) -> PathBuf {
            self.resources.clone()
        }
        fn logs_dir(&self) -> PathBuf {
            self.resources.clone()
        }
        fn temp_dir(&self) -> PathBuf {
            std::env::temp_dir()
        }
        fn documents_dir(&self) -> PathBuf {
            self.resources.clone()
        }
        fn exe_path(&self) -> PathBuf {
            self.exe.clone()
        }
        fn resources_dir(&self) -> PathBuf {
            self.resources.clone()
        }
        fn is_packaged(&self) -> bool {
            self.packaged
        }
        fn app_version(&self) -> String {
            "0.0.0-test".to_owned()
        }
    }

    #[test]
    fn resolve_approver_uses_bundled_when_packaged_and_beside_exe_in_dev() {
        let dir = tempfile::tempdir().unwrap();
        let exe_dir = dir.path().join("bin-app");
        let res_dir = dir.path().join("Resources");
        let bundled_dir = res_dir.join("bin");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(&bundled_dir).unwrap();

        let app_exe = exe_dir.join(if cfg!(windows) {
            "relay-app.exe"
        } else {
            "relay-app"
        });
        std::fs::write(&app_exe, b"app").unwrap();
        let dev_relay = exe_dir.join(if cfg!(windows) { "relay.exe" } else { "relay" });
        let bundled_relay = bundled_dir.join(if cfg!(windows) { "relay.exe" } else { "relay" });

        // Packaged app with no bundled relay returns None even if a sibling `relay` exists.
        std::fs::write(&dev_relay, b"dev").unwrap();
        let packaged_missing = TestAppPaths {
            exe: app_exe.clone(),
            resources: res_dir.clone(),
            packaged: true,
        };
        assert_eq!(resolve_approver(&packaged_missing), None);

        // Packaged app with bundled relay returns Resources/bin/relay.
        std::fs::write(&bundled_relay, b"bundled").unwrap();
        assert_eq!(
            resolve_approver(&packaged_missing),
            Some(bundled_relay.clone())
        );

        // Development build uses the relay binary built next to the app executable.
        let dev_paths = TestAppPaths {
            exe: app_exe.clone(),
            resources: res_dir.clone(),
            packaged: false,
        };
        assert_eq!(resolve_approver(&dev_paths), Some(dev_relay.clone()));

        // Development build with no relay beside it returns None.
        std::fs::remove_file(&dev_relay).unwrap();
        assert_eq!(resolve_approver(&dev_paths), None);
    }

    #[test]
    fn installed_claude_without_approver_registers_but_fails_turns_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        let project_dir = dir.path().join("project");
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();

        let marker = dir.path().join("claude-ran");
        let fake_claude = bin_dir.join(if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        });
        std::fs::write(
            &fake_claude,
            format!("#!/bin/sh\ntouch \"{}\"\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let store = Arc::new(AccountStore::open(dir.path(), StoreOptions::default()).unwrap());
        let account = store
            .create(&CreateAccount {
                name: "Primary".to_owned(),
                kind: AccountKind::Personal,
                group: None,
                provider: Some(AccountProvider::Claude),
            })
            .unwrap();
        let locks = dir.path().join("profiles").join(".locks");
        let accounts: Arc<dyn Accounts> = Arc::new(AppAccounts::new(Arc::clone(&store), locks));

        let env = Env::from([("PATH".to_owned(), bin_dir.to_string_lossy().into_owned())]);
        let engine = open_engine_with_env(
            &sessions_dir,
            false,
            &env,
            accounts,
            None,
            Some(fake_claude.to_string_lossy().into_owned()),
        )
        .unwrap();

        let agents = engine
            .call(&Caller::Desktop, "agents.get", json!({}))
            .unwrap();
        let claude = agents["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent"] == "claude")
            .unwrap();
        assert_eq!(claude["available"], true);
        assert_eq!(claude["capabilities"]["accounts"], true);
        assert!(!marker.exists(), "installed() must not start claude");

        let sub = engine.subscribe(Caller::Desktop);
        let project_id = engine
            .call(
                &Caller::Desktop,
                "project.add",
                json!({ "path": project_dir.to_string_lossy() }),
            )
            .unwrap()["project"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let thread_id = engine
            .call(
                &Caller::Desktop,
                "thread.create",
                json!({
                    "projectId": project_id,
                    "agent": "claude",
                    "accountId": account.id,
                    "access": "ask",
                }),
            )
            .unwrap()["thread"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        engine
            .call(
                &Caller::Desktop,
                "thread.send",
                json!({
                    "id": thread_id,
                    "clientMsgId": "m-no-approver",
                    "text": "hello",
                }),
            )
            .unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let failed_thread = loop {
            let remaining = deadline
                .checked_duration_since(std::time::Instant::now())
                .expect("timed out waiting for Claude thread failure");
            let env = sub.recv_timeout(remaining).unwrap();
            if let relay_agents::model::Op::ThreadUpsert { thread } = env.op
                && thread.id == thread_id
                && thread.state == relay_agents::model::ThreadState::Failed
            {
                break thread;
            }
        };
        let err_text = failed_thread.error.expect("thread error").text;
        assert!(
            err_text.to_ascii_lowercase().contains("approver"),
            "expected approver missing message, got: {err_text}"
        );
        assert!(
            !marker.exists(),
            "claude must never run silently without an approver"
        );
        engine.shutdown();
    }

    /// A stand-in CLI: a shell script that writes each run's arguments to `runs`, then `script`.
    #[cfg(unix)]
    fn stand_in(dir: &Path, name: &str, runs: &Path, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(
            &path,
            format!("#!/bin/sh\necho \"$*\" >> '{}'\n{script}\n", runs.display()),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    fn runs(file: &Path) -> Vec<String> {
        std::fs::read_to_string(file)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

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

    #[cfg(unix)]
    fn source(env: Env) -> ProviderSource {
        ProviderSource::new(env, no_accounts(), None)
    }

    fn paths_only(paths: SessionCliPaths) -> CliChoices {
        CliChoices {
            claude: None,
            paths,
        }
    }

    fn available(engine: &Engine, agent: &str) -> bool {
        engine
            .call(&Caller::Desktop, "agents.get", json!({}))
            .unwrap()["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent"] == agent)
            .unwrap()["available"]
            == true
    }

    #[cfg(unix)]
    #[test]
    fn cli_info_tells_found_chosen_and_missing_clis_with_their_versions_read_per_call() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let chosen_bin = dir.path().join("chosen");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&chosen_bin).unwrap();
        let log = dir.path().join("runs");
        let codex = stand_in(&bin, "codex", &log, "echo 'codex-cli 0.63.0'");
        let env = Env::from([
            ("HOME".to_owned(), dir.path().to_string_lossy().into_owned()),
            (
                "PATH".to_owned(),
                format!("{}:/bin:/usr/bin", bin.display()),
            ),
        ]);

        // Starting the engine runs nothing: no version, no app-server.
        let engine = open_engine_with_env(
            &dir.path().join("sessions"),
            false,
            &env,
            no_accounts(),
            None,
            None,
        )
        .unwrap();
        assert!(available(&engine, "codex"));
        assert!(runs(&log).is_empty(), "{:?}", runs(&log));

        let none = SessionCliPaths::default();
        let info = cli_info_for(&env, &none, VERSION_WAIT);
        assert_eq!(
            info,
            json!({
                "codex": {
                    "path": codex.to_string_lossy(),
                    "chosen": false,
                    "found": true,
                    "version": "codex-cli 0.63.0",
                },
                "antigravity": { "chosen": false, "found": false },
            })
        );
        assert_eq!(runs(&log), vec!["--version".to_owned()]);
        // Read again on every call, once each.
        cli_info_for(&env, &none, VERSION_WAIT);
        assert_eq!(runs(&log).len(), 2);

        // A chosen CLI is the one read; a chosen one that is not there is shown, not run.
        let agy = stand_in(&chosen_bin, "agy", &log, "echo 'agy 1.5.26'");
        let missing = chosen_bin.join("codex-gone").to_string_lossy().into_owned();
        let paths = SessionCliPaths {
            codex: Some(missing.clone()),
            antigravity: Some(agy.to_string_lossy().into_owned()),
        };
        let info = cli_info_for(&env, &paths, VERSION_WAIT);
        assert_eq!(
            info["codex"],
            json!({ "path": missing, "chosen": true, "found": false })
        );
        assert_eq!(
            info["antigravity"],
            json!({
                "path": agy.to_string_lossy(),
                "chosen": true,
                "found": true,
                "version": "agy 1.5.26",
            })
        );
        assert_eq!(runs(&log).len(), 3);
        engine.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn a_version_read_that_hangs_ends_at_five_seconds_and_one_read_per_cli_runs_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = dir.path().join("runs");
        let pids = PidsGuard(dir.path().join("pids"));
        // Each stand-in is written once and told what to do by files beside it: macOS checks a
        // newly written program before its first run, which can take seconds while many tests
        // run, so both are run once before anything below is timed.
        let hang = dir.path().join("hang");
        stand_in(
            &bin,
            "agy",
            &log,
            &format!(
                "if [ -f '{hang}' ]; then\n  sleep 60 &\n  echo $$ $! > '{pids}'\n  wait\nfi\necho 'agy 1'",
                hang = hang.display(),
                pids = pids.0.display()
            ),
        );
        let codex_log = dir.path().join("codex-runs");
        stand_in(
            &bin,
            "codex",
            &log,
            &format!(
                "if [ -f '{0}' ]; then echo start >> '{0}'; fi\nsleep 0.3\nif [ -f '{0}' ]; then echo end >> '{0}'; fi\necho 'codex-cli 1'",
                codex_log.display()
            ),
        );
        let env = Env::from([(
            "PATH".to_owned(),
            format!("{}:/bin:/usr/bin", bin.display()),
        )]);
        let none = SessionCliPaths::default();
        let _ = cli_info_for(&env, &none, Duration::from_secs(60));
        std::fs::write(&hang, "").unwrap();

        let started = std::time::Instant::now();
        let info = cli_info_for(&env, &none, VERSION_WAIT);
        let took = started.elapsed();
        assert_eq!(VERSION_WAIT, Duration::from_secs(5));
        assert!(took >= VERSION_WAIT, "{took:?}");
        assert!(took < VERSION_WAIT + Duration::from_secs(4), "{took:?}");
        assert_eq!(info["antigravity"]["found"], true);
        assert_eq!(info["antigravity"].get("version"), None);
        // Codex was read meanwhile, not after.
        assert_eq!(info["codex"]["version"], "codex-cli 1");
        let started_pids = pids.pids();
        assert_eq!(started_pids.len(), 2, "{started_pids:?}");
        for pid in started_pids {
            assert!(!alive(pid), "process {pid} outlived the version read");
        }

        // Two calls at once: their reads of the same CLI run one after the other.
        let codex_only = Env::from([(
            "PATH".to_owned(),
            format!("{}:/bin:/usr/bin", bin.display()),
        )]);
        // The same codex stand-in, now noting when each read starts and ends.
        std::fs::write(&codex_log, "").unwrap();
        std::fs::remove_file(bin.join("agy")).unwrap();
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| cli_info_for(&codex_only, &none, VERSION_WAIT));
            }
        });
        let order: Vec<String> = runs(&codex_log)
            .into_iter()
            .filter(|line| line == "start" || line == "end")
            .collect();
        assert_eq!(order, vec!["start", "end", "start", "end"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_chosen_path_is_checked_kept_and_swaps_the_provider_and_null_goes_back() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let chosen_bin = dir.path().join("chosen");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&chosen_bin).unwrap();
        let log = dir.path().join("runs");
        stand_in(&bin, "codex", &log, "exit 0");
        let chosen = stand_in(&chosen_bin, "codex", &log, "exit 0");
        let env = Env::from([(
            "PATH".to_owned(),
            format!("{}:/bin:/usr/bin", bin.display()),
        )]);
        let source = source(env);
        let engine = open_engine_from(
            &dir.path().join("sessions"),
            false,
            &source,
            &CliChoices::default(),
            Arc::new(relay_agents::engine::DefaultPolicy),
            no_devices(dir.path()),
        )
        .unwrap();
        let sub = engine.subscribe(Caller::Desktop);
        assert!(available(&engine, "codex"));

        // Each refusal has its code, never a sentence.
        let refused = |path: &Path| cli_path_answer(check_cli_path(path).err());
        assert_eq!(
            refused(&chosen_bin.join("gone")),
            json!({ "saved": false, "refused": "not-found" })
        );
        assert_eq!(
            refused(Path::new("codex")),
            json!({ "saved": false, "refused": "not-found" })
        );
        assert_eq!(
            refused(&chosen_bin),
            json!({ "saved": false, "refused": "not-a-file" })
        );
        let plain = chosen_bin.join("notes");
        std::fs::write(&plain, "text").unwrap();
        assert_eq!(
            refused(&plain),
            json!({ "saved": false, "refused": "not-runnable" })
        );
        assert_eq!(refused(&chosen), json!({ "saved": true }));

        // Kept in the settings, and the agent's provider is built again from it.
        let before = relay_core::shared::types::default_settings();
        let mut after = before.clone();
        write_cli_path(
            &mut after,
            Agent::Codex,
            Some(chosen.to_string_lossy().into_owned()),
        );
        assert_eq!(
            after.sessions.as_ref().and_then(|s| s.cli_paths.clone()),
            Some(SessionCliPaths {
                codex: Some(chosen.to_string_lossy().into_owned()),
                antigravity: None,
            })
        );
        // As `set_cli_path` swaps once it has saved.
        let swap = |settings: &RelaySettings| {
            let paths = session_settings(settings.sessions.as_ref()).cli_paths;
            swap_provider(&engine, Some(&source), Agent::Codex, &paths_only(paths));
        };
        swap(&after);
        assert!(available(&engine, "codex"));
        let agents_changed = |sub: &Subscription| {
            std::iter::from_fn(|| sub.try_recv().ok())
                .any(|env| env.op == relay_agents::model::Op::AgentsChanged)
        };
        assert!(agents_changed(&sub));

        // A chosen file that is no longer there when the provider is built (deleted after it was
        // checked): the agent has no provider, and no other copy is tried.
        std::fs::rename(&chosen, chosen_bin.join("moved")).unwrap();
        swap(&after);
        assert!(!available(&engine, "codex"));

        // `null` goes back to the one Relay finds, and leaves no empty group behind.
        let mut back = after.clone();
        write_cli_path(&mut back, Agent::Codex, None);
        assert_eq!(back.sessions, None);
        swap(&back);
        assert!(available(&engine, "codex"));
        assert!(runs(&log).is_empty(), "nothing was run: {:?}", runs(&log));
        // A patch of the group from the panel or the page keeps the stored path.
        let mut patched = after.clone();
        patched.sessions = Some(SessionSettings {
            keep_awake: Some(false),
            ..SessionSettings::default()
        });
        relay_core::shared::session_settings::keep_cli_paths(&after, &mut patched);
        assert_eq!(
            patched.sessions.and_then(|s| s.cli_paths),
            after.sessions.and_then(|s| s.cli_paths)
        );
        engine.shutdown();
    }

    /// "Check again" builds a provider again only when the CLI found now is not the one it runs;
    /// Claude Code's chosen file is read at each build, never kept from start. (Chosen paths: a
    /// CLI found on this Mac's own folders would make the test depend on what is installed.)
    #[cfg(unix)]
    #[test]
    fn a_cli_installed_moved_or_removed_since_start_is_built_again_and_claudes_file_is_read_now() {
        let dir = tempfile::tempdir().unwrap();
        let chosen = dir.path().join("chosen");
        std::fs::create_dir_all(&chosen).unwrap();
        let log = dir.path().join("runs");
        let env = Env::from([
            (
                "HOME".to_owned(),
                dir.path().join("home").to_string_lossy().into_owned(),
            ),
            ("PATH".to_owned(), "/bin:/usr/bin".to_owned()),
        ]);
        let source = source(env);
        let codex_at = |name: &str| CliChoices {
            paths: SessionCliPaths {
                codex: Some(chosen.join(name).to_string_lossy().into_owned()),
                antigravity: None,
            },
            ..CliChoices::default()
        };
        let choices = codex_at("codex");
        let engine = open_engine_from(
            &dir.path().join("sessions"),
            false,
            &source,
            &choices,
            Arc::new(relay_agents::engine::DefaultPolicy),
            no_devices(dir.path()),
        )
        .unwrap();
        let sub = engine.subscribe(Caller::Desktop);
        let agents_changed = || {
            std::iter::from_fn(|| sub.try_recv().ok())
                .any(|env| env.op == relay_agents::model::Op::AgentsChanged)
        };
        assert!(!available(&engine, "codex"));
        assert_eq!(source.runs(Agent::Codex), None);
        // Still not there: nothing is built.
        assert!(!refresh_provider(
            &engine,
            Some(&source),
            Agent::Codex,
            &choices
        ));

        // Installed after Relay started: built on "Check again".
        stand_in(&chosen, "codex", &log, "exit 0");
        assert!(refresh_provider(
            &engine,
            Some(&source),
            Agent::Codex,
            &choices
        ));
        assert!(available(&engine, "codex"));
        let file_of = |agent| source.runs(agent).map(|cli| cli.file);
        assert!(file_of(Agent::Codex).unwrap().ends_with("chosen/codex"));
        assert!(agents_changed());
        // The same CLI again: left as it is.
        assert!(!refresh_provider(
            &engine,
            Some(&source),
            Agent::Codex,
            &choices
        ));
        assert!(!agents_changed());

        // Another file than the one it runs: built from it.
        stand_in(&chosen, "codex-two", &log, "exit 0");
        let two = codex_at("codex-two");
        assert!(refresh_provider(&engine, Some(&source), Agent::Codex, &two));
        assert!(file_of(Agent::Codex).unwrap().ends_with("chosen/codex-two"));

        // Gone: the agent has none.
        std::fs::remove_file(chosen.join("codex-two")).unwrap();
        assert!(refresh_provider(&engine, Some(&source), Agent::Codex, &two));
        assert!(!available(&engine, "codex"));
        assert_eq!(source.runs(Agent::Codex), None);

        // Claude Code: each build takes the file chosen then.
        let one = stand_in(&chosen, "claude", &log, "exit 0");
        let other = stand_in(&chosen, "claude-two", &log, "exit 0");
        for file in [&one, &other] {
            let choices = CliChoices {
                claude: Some(file.to_string_lossy().into_owned()),
                ..CliChoices::default()
            };
            assert!(source.changed(Agent::Claude, &choices));
            swap_provider(&engine, Some(&source), Agent::Claude, &choices);
            assert_eq!(file_of(Agent::Claude).as_ref(), Some(file));
            assert!(available(&engine, "claude"));
            assert!(!source.changed(Agent::Claude, &choices));
            // Updated in place: the same file is a later Claude Code, which may run more models.
            let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
            relay_core::fs_util::set_times(file, later).unwrap();
            assert!(source.changed(Agent::Claude, &choices));
        }
        assert!(runs(&log).is_empty(), "nothing was run: {:?}", runs(&log));
        engine.shutdown();
    }

    #[test]
    fn with_the_fake_providers_a_path_change_leaves_them_alone() {
        let dir = tempfile::tempdir().unwrap();
        let engine = open_engine(dir.path(), true, no_accounts(), None, None).unwrap();
        let sub = engine.subscribe(Caller::Desktop);
        let paths = SessionCliPaths {
            codex: Some("/nowhere/codex".to_owned()),
            antigravity: Some("/nowhere/agy".to_owned()),
        };
        for agent in CLI_AGENTS {
            swap_provider(&engine, None, agent, &paths_only(paths.clone()));
            assert!(!refresh_provider(
                &engine,
                None,
                agent,
                &paths_only(paths.clone())
            ));
        }
        assert!(available(&engine, "codex"));
        assert!(available(&engine, "antigravity"));
        assert!(sub.try_recv().is_err(), "no agents-changed");
        // The answers still come: the path is checked and the CLIs are looked at.
        assert_eq!(
            cli_path_answer(check_cli_path(Path::new("/nowhere/codex")).err()),
            json!({ "saved": false, "refused": "not-found" })
        );
        let info = cli_info_for(
            &Env::from([("PATH".to_owned(), "/nowhere".to_owned())]),
            &paths,
            VERSION_WAIT,
        );
        assert_eq!(info["codex"]["found"], false);
        engine.shutdown();
    }

    /// A repository at `folder` with one commit, made with the real git and no configuration of
    /// the owner's; its `HEAD`.
    #[cfg(unix)]
    fn repository(folder: &Path) -> String {
        let empty = folder.with_extension("gitconfig");
        std::fs::write(&empty, "").unwrap();
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("a.txt"), "one\n").unwrap();
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git")
                .arg("-C")
                .arg(folder)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .env("GIT_CONFIG_GLOBAL", &empty)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}");
            String::from_utf8_lossy(&done.stdout).trim().to_owned()
        };
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "First"]);
        git(&["rev-parse", "HEAD"])
    }

    /// The engine of a test, with the fake providers.
    #[cfg(unix)]
    fn test_engine(dir: &Path) -> Arc<Engine> {
        let source = ProviderSource::new(Env::new(), no_accounts(), None);
        open_engine_from(
            &dir.join("sessions"),
            true,
            &source,
            &CliChoices::default(),
            Arc::new(relay_agents::engine::DefaultPolicy),
            no_devices(dir),
        )
        .unwrap()
    }

    #[test]
    fn a_working_copies_folder_is_refused_when_relative_over_relay_s_data_or_not_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("sessions")).unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "x").unwrap();
        let check = |path: &Path| check_worktree_folder(path, &data);
        assert_eq!(
            check(Path::new("Relay Worktrees")),
            Err(WorktreeFolderRefusal::NotAbsolute)
        );
        for over in [
            data.clone(),
            data.join("sessions"),
            data.join("later"),
            dir.path().to_path_buf(),
        ] {
            assert_eq!(
                check(&over),
                Err(WorktreeFolderRefusal::DataFolder),
                "{}",
                over.display()
            );
        }
        assert_eq!(check(&file), Err(WorktreeFolderRefusal::NotAFolder));
        // A folder, or one not made yet.
        assert_eq!(check(&dir.path().join("copies")), Ok(()));
        std::fs::create_dir_all(dir.path().join("made")).unwrap();
        assert_eq!(check(&dir.path().join("made")), Ok(()));
        // Each refusal has its code, never a sentence.
        for (refusal, code) in [
            (WorktreeFolderRefusal::NotAbsolute, "not-absolute"),
            (WorktreeFolderRefusal::DataFolder, "data-folder"),
            (WorktreeFolderRefusal::NotAFolder, "not-a-folder"),
        ] {
            assert_eq!(
                worktree_folder_answer(Some(refusal)),
                json!({ "saved": false, "refused": code })
            );
        }
        assert_eq!(worktree_folder_answer(None), json!({ "saved": true }));
        assert_eq!(
            worktree_folder_in_use(None, Path::new("/Users/me")),
            (PathBuf::from("/Users/me/Relay Worktrees"), false)
        );
        assert_eq!(
            worktree_folder_in_use(Some("/Volumes/Work/Copies"), Path::new("/Users/me")),
            (PathBuf::from("/Volumes/Work/Copies"), true)
        );
    }

    /// The engine hears the folder in use when it starts and whenever it changes; a refused one
    /// changes nothing, and `null` goes back to the default.
    #[cfg(unix)]
    #[test]
    fn the_engine_hears_the_working_copies_folder_at_start_and_on_each_change() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(dir.path().join("relay")).unwrap();
        let settings =
            AccountStore::open(dir.path().join("relay"), StoreOptions::default()).unwrap();
        let engine = test_engine(dir.path());
        let project_folder = dir.path().join("app");
        repository(&project_folder);
        let project = engine.add_project(&project_folder).unwrap().id;
        let folder = |engine: &Engine| {
            engine
                .call(
                    &Caller::Desktop,
                    "worktree.base",
                    json!({ "projectId": project }),
                )
                .map(|answer| answer["base"]["folder"].as_str().unwrap().to_owned())
                .map_err(|err| err.message)
        };
        // Before the host says, none is set.
        assert_eq!(
            folder(&engine),
            Err(relay_agents::worktrees::NOT_MADE_TEXT.to_owned())
        );
        // At start: the default.
        tell_worktree_folder(&engine, None, &home);
        assert_eq!(
            folder(&engine),
            Ok(home
                .join("Relay Worktrees")
                .join("app")
                .display()
                .to_string())
        );
        // A chosen one is kept and heard.
        let chosen = dir.path().join("copies");
        let answer = set_worktree_folder_in(
            &settings,
            Some(&engine),
            &data,
            &home,
            Some(chosen.display().to_string()),
        )
        .unwrap();
        assert_eq!(answer, json!({ "saved": true }));
        assert_eq!(
            settings.with_state(|state| state
                .settings
                .sessions
                .clone()
                .and_then(|s| s.worktree_folder)),
            Some(chosen.display().to_string())
        );
        assert_eq!(
            folder(&engine),
            Ok(chosen.join("app").display().to_string())
        );
        // A refused one changes nothing.
        let refused = set_worktree_folder_in(
            &settings,
            Some(&engine),
            &data,
            &home,
            Some(data.join("copies").display().to_string()),
        )
        .unwrap();
        assert_eq!(refused, json!({ "saved": false, "refused": "data-folder" }));
        assert_eq!(
            folder(&engine),
            Ok(chosen.join("app").display().to_string())
        );
        // `null`: the default again, and the group left empty goes.
        set_worktree_folder_in(&settings, Some(&engine), &data, &home, None).unwrap();
        assert_eq!(
            settings.with_state(|state| state.settings.sessions.clone()),
            None
        );
        assert_eq!(
            folder(&engine),
            Ok(home
                .join("Relay Worktrees")
                .join("app")
                .display()
                .to_string())
        );
        engine.shutdown();
    }

    /// From a session with a working copy, the palette opens the copy; otherwise the project.
    #[cfg(unix)]
    #[test]
    fn the_open_folder_call_opens_a_session_s_working_copy() {
        let dir = tempfile::tempdir().unwrap();
        let engine = test_engine(dir.path());
        engine.set_worktree_folder(dir.path().join("copies"));
        let app = dir.path().join("app");
        let base = repository(&app);
        let project = engine.add_project(&app).unwrap().id;
        let other = dir.path().join("other");
        repository(&other);
        let other_project = engine.add_project(&other).unwrap().id;
        let create = |worktree: Option<Value>| {
            let mut params = json!({ "projectId": project, "agent": "codex", "access": "edit" });
            if let Some(worktree) = worktree {
                params["worktree"] = worktree;
            }
            engine
                .call(&Caller::Desktop, "thread.create", params)
                .unwrap()["thread"]
                .clone()
        };
        let with_copy = create(Some(json!({ "base": base, "name": "work" })));
        let id = with_copy["id"].as_str().unwrap();
        let copy = PathBuf::from(with_copy["worktree"]["path"].as_str().unwrap());
        let plain = create(None);
        let app_real = app.canonicalize().unwrap();

        assert_eq!(
            session_folder_of(&engine, &project, Some(id)),
            Ok(copy.canonicalize().unwrap())
        );
        assert_eq!(
            session_folder_of(&engine, &project, None),
            Ok(app_real.clone())
        );
        assert_eq!(
            session_folder_of(&engine, &project, plain["id"].as_str()),
            Ok(app_real.clone())
        );
        // A session of another project, or one the engine does not have: that project's folder.
        assert_eq!(
            session_folder_of(&engine, &other_project, Some(id)),
            Ok(other.canonicalize().unwrap())
        );
        assert_eq!(
            session_folder_of(&engine, &project, Some(&"0".repeat(32))),
            Ok(app_real.clone())
        );
        // A copy that moved is refused with the engine's sentence.
        std::fs::rename(&copy, copy.with_file_name("moved")).unwrap();
        assert_eq!(
            session_folder_of(&engine, &project, Some(id)),
            Err(relay_agents::worktrees::COPY_MOVED_TEXT.to_owned())
        );
        std::fs::rename(copy.with_file_name("moved"), &copy).unwrap();
        // Once deleted, the project's folder.
        let found = engine
            .call(
                &Caller::Desktop,
                "worktree.inspect",
                json!({ "threadId": id }),
            )
            .unwrap();
        engine
            .call(
                &Caller::Desktop,
                "worktree.remove",
                json!({ "threadId": id, "fingerprint": found["worktree"]["fingerprint"] }),
            )
            .unwrap();
        assert_eq!(session_folder_of(&engine, &project, Some(id)), Ok(app_real));
        engine.shutdown();
    }
}
