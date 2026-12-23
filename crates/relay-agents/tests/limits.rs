//! Tests for the limits beside the sessions: `limits.get` (order, what a phone sees, `stale`),
//! `limits-changed` (sent on change, held to once per entry per interval, not to a phone that
//! may not see the entry), what failed turns mark, a replaced CLI, and the Antigravity provider's
//! `agy usage` reads with a stand-in CLI. Every figure is made up.
#[path = "support/rights.rs"]
mod rights;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use relay_agents::api::ApiCode;
use relay_agents::engine::{
    AccountInfo, Accounts, Engine, LIMITS_STALE_AFTER_MS, OpenAccount, Policy, Subscription,
};
use relay_agents::model::{
    AccessMode, AccessOffer, Agent, Caller, Capabilities, Enforcer, Failure, FailureClass,
    LimitSource, LimitWindow, Limits, Model, Op, ThreadState,
};
use relay_agents::provider::{LimitsChanged, Provider, Sink, Stop, TurnEnd, TurnRequest};
use relay_agents::store::Store;
use relay_core::clock::now_ms;
use relay_core::process_lock::LockBy;
use serde_json::json;
use tempfile::tempdir;

const WAIT: Duration = Duration::from_secs(10);

/// One clock offset per test, so each moves only its own engine's time.
static OFFSETS: [AtomicI64; 8] = [const { AtomicI64::new(0) }; 8];

fn clock<const N: usize>() -> i64 {
    now_ms() + OFFSETS[N].load(Ordering::SeqCst)
}

fn device(id: &str) -> Caller {
    Caller::Device { id: id.to_owned() }
}

fn window(id: &str, used: f64) -> LimitWindow {
    LimitWindow {
        id: id.to_owned(),
        label: id.to_owned(),
        used_percent: used,
        resets_at: None,
        model: None,
    }
}

/// What a host keeps: its accounts, their figures, and the figures of the accounts the CLIs are
/// signed in with.
#[derive(Default)]
struct HostAccounts {
    list: Mutex<Vec<AccountInfo>>,
    figures: Mutex<HashMap<String, Limits>>,
    cli: Mutex<HashMap<Agent, Limits>>,
}

impl HostAccounts {
    fn new(accounts: &[(&str, &str, Option<bool>)]) -> Arc<Self> {
        let host = Self::default();
        *host.list.lock().unwrap() = accounts
            .iter()
            .map(|(id, name, signed_in)| AccountInfo {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
                signed_in: *signed_in,
            })
            .collect();
        Arc::new(host)
    }

    fn set(&self, account_id: &str, windows: Vec<LimitWindow>, as_of: i64) {
        let mut limits = Limits::empty(
            Agent::Claude,
            LimitSource::Account,
            Some(account_id.to_owned()),
        );
        limits.windows = windows;
        limits.as_of = Some(as_of);
        self.figures
            .lock()
            .unwrap()
            .insert(account_id.to_owned(), limits);
    }
}

impl Accounts for HostAccounts {
    fn list(&self, agent: Agent) -> Vec<AccountInfo> {
        if agent == Agent::Claude {
            self.list.lock().unwrap().clone()
        } else {
            Vec::new()
        }
    }

    fn open(&self, _agent: Agent, account_id: &str) -> Result<OpenAccount, String> {
        Ok(OpenAccount {
            name: account_id.to_owned(),
            profile: std::env::temp_dir(),
            guard: Box::new(()),
        })
    }

    fn limits(&self, agent: Agent, account_id: Option<&str>) -> Option<Limits> {
        match account_id {
            Some(id) => self.figures.lock().unwrap().get(id).cloned(),
            None => self.cli.lock().unwrap().get(&agent).cloned(),
        }
    }
}

/// A provider whose CLI reports the limits a test gives it, and whose turns end as the message
/// says: `fail usage-limit`, `fail usage-limit-past`, `fail signed-out`, else completed.
struct CliProvider {
    agent: Agent,
    figures: Mutex<Option<Limits>>,
    refreshes: AtomicUsize,
    notify: Mutex<Option<LimitsChanged>>,
}

impl CliProvider {
    fn new(agent: Agent, figures: Option<Limits>) -> Arc<Self> {
        Arc::new(Self {
            agent,
            figures: Mutex::new(figures),
            refreshes: AtomicUsize::new(0),
            notify: Mutex::new(None),
        })
    }

    /// The CLI reported new figures.
    fn tell(&self, figures: Limits) {
        *self.figures.lock().unwrap() = Some(figures);
        let notify = self.notify.lock().unwrap().clone();
        if let Some(notify) = notify {
            notify();
        }
    }

    fn refreshes(&self) -> usize {
        self.refreshes.load(Ordering::SeqCst)
    }
}

impl Provider for CliProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            agent: self.agent,
            access: vec![AccessOffer {
                mode: AccessMode::Read,
                by: Enforcer::None,
            }],
            images: false,
            image_max_bytes: 0,
            questions: false,
            interrupt: true,
            steer: false,
            resume: false,
            import: false,
            accounts: self.agent == Agent::Claude,
        }
    }

    fn models(&self, _account_id: Option<&str>) -> Vec<Model> {
        Vec::new()
    }

    fn limits(&self) -> Option<Limits> {
        if self.agent == Agent::Claude {
            return None;
        }
        self.figures.lock().unwrap().clone()
    }

    fn refresh_limits(&self) {
        self.refreshes.fetch_add(1, Ordering::SeqCst);
    }

    fn on_limits_changed(&self, notify: LimitsChanged) {
        *self.notify.lock().unwrap() = Some(notify);
    }

    fn run_turn(&self, request: &TurnRequest, _sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        let failure = |class, resets_at| {
            TurnEnd::Failed(Failure {
                class,
                text: "Made-up failure.".to_owned(),
                resets_at,
            })
        };
        match request.text.trim() {
            "fail usage-limit" => failure(FailureClass::UsageLimit, Some(now_ms() + 3_600_000)),
            "fail usage-limit-past" => failure(FailureClass::UsageLimit, Some(now_ms() - 1_000)),
            "fail signed-out" => failure(FailureClass::SignedOut, None),
            _ => TurnEnd::Completed,
        }
    }
}

#[derive(Default)]
struct TestPolicy {
    accounts: Mutex<HashSet<String>>,
    cli: AtomicBool,
}

impl Policy for TestPolicy {
    fn account_on_phone(&self, account_id: &str) -> bool {
        self.accounts.lock().unwrap().contains(account_id)
    }

    fn cli_limits_on_phone(&self) -> bool {
        self.cli.load(Ordering::SeqCst)
    }
}

fn limits_get(engine: &Engine, caller: &Caller, refresh: bool) -> Vec<Limits> {
    let params = if refresh {
        json!({ "refresh": true })
    } else {
        json!({})
    };
    let answer = engine.call(caller, "limits.get", params).unwrap();
    serde_json::from_value(answer["limits"].clone()).unwrap()
}

/// `(agent, account)` of each entry, in order.
fn keys(list: &[Limits]) -> Vec<(Agent, Option<String>)> {
    list.iter()
        .map(|entry| (entry.agent, entry.account_id.clone()))
        .collect()
}

fn find<'a>(list: &'a [Limits], agent: Agent, account_id: Option<&str>) -> &'a Limits {
    list.iter()
        .find(|entry| entry.agent == agent && entry.account_id.as_deref() == account_id)
        .unwrap_or_else(|| panic!("no entry for {agent:?} {account_id:?} in {list:#?}"))
}

/// The `limits-changed` operations `sub` receives within `wait`, with when each arrived.
fn changes(sub: &Subscription, wait: Duration) -> Vec<(Instant, Limits)> {
    let deadline = Instant::now() + wait;
    let mut out = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match sub.recv_timeout(left) {
            Ok(env) => {
                if let Op::LimitsChanged {
                    limits,
                    removed: false,
                } = env.op
                {
                    out.push((Instant::now(), limits));
                }
            }
            Err(RecvTimeoutError::Timeout) => return out,
            Err(RecvTimeoutError::Disconnected) => panic!("subscription ended"),
        }
    }
}

/// The next `limits-changed` about `(agent, account)`, with when it arrived.
fn next_change(sub: &Subscription, agent: Agent, account_id: Option<&str>) -> (Instant, Limits) {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .expect("no limits-changed arrived");
        let env = sub.recv_timeout(left).expect("no limits-changed arrived");
        if let Op::LimitsChanged {
            limits,
            removed: false,
        } = env.op
            && limits.agent == agent
            && limits.account_id.as_deref() == account_id
        {
            return (Instant::now(), limits);
        }
    }
}

struct Setup {
    engine: Arc<Engine>,
    host: Arc<HostAccounts>,
    policy: Arc<TestPolicy>,
    claude: Arc<CliProvider>,
    codex: Arc<CliProvider>,
    agy: Arc<CliProvider>,
    _dir: tempfile::TempDir,
}

fn setup(clock: fn() -> i64) -> Setup {
    let dir = tempdir().unwrap();
    let store = Store::open_with(dir.path(), LockBy::Cli, clock).unwrap();
    let host = HostAccounts::new(&[("acct-1", "Personal", Some(true)), ("acct-2", "Work", None)]);
    let policy = Arc::new(TestPolicy::default());
    let claude = CliProvider::new(Agent::Claude, None);
    let codex = CliProvider::new(Agent::Codex, None);
    let mut agy_figures = Limits::empty(Agent::Antigravity, LimitSource::Cli, None);
    agy_figures.windows = vec![window("gemini-pro", 100.0)];
    agy_figures.as_of = Some(clock());
    let agy = CliProvider::new(Agent::Antigravity, Some(agy_figures));
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, claude.clone());
    providers.insert(Agent::Codex, codex.clone());
    providers.insert(Agent::Antigravity, agy.clone());
    let engine = rights::allowing(
        Engine::with_policy_and_accounts(
            store,
            providers,
            policy.clone(),
            host.clone() as Arc<dyn Accounts>,
        )
        .unwrap(),
    );
    Setup {
        engine,
        host,
        policy,
        claude,
        codex,
        agy,
        _dir: dir,
    }
}

#[test]
fn limits_get_answers_accounts_then_clis_and_a_phone_sees_what_the_policy_opens() {
    let s = setup(clock::<0>);
    let now = clock::<0>();
    s.host.set(
        "acct-1",
        vec![window("five-hour", 62.5), window("weekly", 0.0)],
        now,
    );

    let all = limits_get(&s.engine, &Caller::Desktop, false);
    assert_eq!(
        keys(&all),
        vec![
            (Agent::Claude, Some("acct-1".to_owned())),
            (Agent::Claude, Some("acct-2".to_owned())),
            (Agent::Codex, None),
            (Agent::Antigravity, None),
        ]
    );
    let personal = find(&all, Agent::Claude, Some("acct-1"));
    assert_eq!(personal.source, LimitSource::Account);
    assert_eq!(personal.name.as_deref(), Some("Personal"));
    assert_eq!(personal.signed_in, Some(true));
    assert_eq!(personal.windows.len(), 2);
    assert_eq!(personal.as_of, Some(now));
    assert!(!personal.stale);
    // An account the host has no figures for: its name, no figures, nothing read.
    let work = find(&all, Agent::Claude, Some("acct-2"));
    assert_eq!(work.name.as_deref(), Some("Work"));
    assert!(work.windows.is_empty());
    assert_eq!(
        (work.as_of, work.signed_in, work.stale),
        (None, None, false)
    );
    // Codex before any turn: an entry with nothing in it.
    let codex = find(&all, Agent::Codex, None);
    assert_eq!(codex.source, LimitSource::Cli);
    assert!(codex.windows.is_empty() && codex.as_of.is_none());
    let agy = find(&all, Agent::Antigravity, None);
    assert_eq!(agy.windows, vec![window("gemini-pro", 100.0)]);
    // Without `refresh` nothing is asked to read again.
    assert_eq!((s.codex.refreshes(), s.agy.refreshes()), (0, 0));

    // A phone sees no account until the policy opens it, and no CLI entry until it says so.
    let phone = device("phone-1");
    assert!(limits_get(&s.engine, &phone, false).is_empty());
    s.policy
        .accounts
        .lock()
        .unwrap()
        .insert("acct-2".to_owned());
    assert_eq!(
        keys(&limits_get(&s.engine, &phone, true)),
        vec![(Agent::Claude, Some("acct-2".to_owned()))]
    );
    // Its refresh does not reach the CLIs it may not see.
    assert_eq!((s.codex.refreshes(), s.agy.refreshes()), (0, 0));
    s.policy.cli.store(true, Ordering::SeqCst);
    assert_eq!(
        keys(&limits_get(&s.engine, &phone, false)),
        vec![
            (Agent::Claude, Some("acct-2".to_owned())),
            (Agent::Codex, None),
            (Agent::Antigravity, None),
        ]
    );

    // `refresh` lets the CLIs whose figures are their own read again.
    limits_get(&s.engine, &Caller::Desktop, true);
    assert_eq!((s.codex.refreshes(), s.agy.refreshes()), (1, 1));
    assert_eq!(s.claude.refreshes(), 0);

    // Where the host has the figures of the account a CLI is signed in with, they are shown (as
    // the CLI's, with no account id) and the CLI is not asked to read.
    let mut kept = Limits::empty(
        Agent::Antigravity,
        LimitSource::Account,
        Some("agy-account".to_owned()),
    );
    kept.name = Some("Google work".to_owned());
    kept.signed_in = Some(true);
    kept.windows = vec![window("agy-gemini-five-hour", 12.0)];
    kept.as_of = Some(now);
    s.host
        .cli
        .lock()
        .unwrap()
        .insert(Agent::Antigravity, kept.clone());
    let all = limits_get(&s.engine, &Caller::Desktop, true);
    let agy = find(&all, Agent::Antigravity, None);
    assert_eq!(agy.source, LimitSource::Cli);
    assert_eq!(agy.name.as_deref(), Some("Google work"));
    assert_eq!(agy.windows, kept.windows);
    assert_eq!((s.codex.refreshes(), s.agy.refreshes()), (2, 1));

    // The parameters are checked.
    for bad in [json!({ "refresh": "yes" }), json!({ "other": 1 })] {
        assert_eq!(
            s.engine
                .call(&Caller::Desktop, "limits.get", bad)
                .unwrap_err()
                .code,
            ApiCode::Invalid
        );
    }
    s.engine.shutdown();
}

#[test]
fn figures_read_more_than_fifteen_minutes_ago_or_by_a_failed_read_are_stale() {
    let s = setup(clock::<1>);
    let read_at = clock::<1>();
    s.host
        .set("acct-1", vec![window("five-hour", 20.0)], read_at);
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    assert!(!find(&all, Agent::Claude, Some("acct-1")).stale);

    OFFSETS[1].fetch_add(LIMITS_STALE_AFTER_MS + 1_000, Ordering::SeqCst);
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    let personal = find(&all, Agent::Claude, Some("acct-1"));
    assert!(personal.stale);
    // The figures stay as read.
    assert_eq!(personal.windows, vec![window("five-hour", 20.0)]);
    assert_eq!(personal.as_of, Some(read_at));

    // Read again just now, but the host says its last read failed.
    let mut failed = Limits::empty(Agent::Claude, LimitSource::Account, Some("acct-1".into()));
    failed.windows = vec![window("five-hour", 20.0)];
    failed.as_of = Some(clock::<1>());
    failed.stale = true;
    s.host
        .figures
        .lock()
        .unwrap()
        .insert("acct-1".to_owned(), failed);
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    assert!(find(&all, Agent::Claude, Some("acct-1")).stale);
    s.host
        .set("acct-1", vec![window("five-hour", 20.0)], clock::<1>());
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    assert!(!find(&all, Agent::Claude, Some("acct-1")).stale);
    s.engine.shutdown();
}

#[test]
fn limits_changed_is_sent_on_change_only_at_most_once_per_interval_and_only_to_who_may_see_it() {
    let s = setup(clock::<2>);
    let every = Duration::from_millis(1_500);
    s.engine.set_limits_every(every);
    s.policy
        .accounts
        .lock()
        .unwrap()
        .insert("acct-2".to_owned());
    s.host
        .set("acct-1", vec![window("five-hour", 10.0)], clock::<2>());
    let desk = s.engine.subscribe(Caller::Desktop);
    let phone = s.engine.subscribe(device("phone-1"));

    // The first answer tells everyone about every entry once.
    let first_at = Instant::now();
    limits_get(&s.engine, &Caller::Desktop, false);
    let told = changes(&desk, Duration::from_millis(200));
    assert_eq!(told.len(), 4, "{told:#?}");
    let to_phone = changes(&phone, Duration::from_millis(50));
    assert_eq!(
        to_phone
            .iter()
            .map(|(_, l)| (l.agent, l.account_id.clone()))
            .collect::<Vec<_>>(),
        vec![(Agent::Claude, Some("acct-2".to_owned()))]
    );

    // Asked again with nothing changed: nothing is sent.
    limits_get(&s.engine, &Caller::Desktop, false);
    s.engine.accounts_changed(Agent::Claude, Some("acct-1"));
    s.engine.accounts_changed(Agent::Codex, None);
    assert!(changes(&desk, Duration::from_millis(200)).is_empty());

    // A change within the interval goes out at its end, with what the entry says by then.
    s.host
        .set("acct-1", vec![window("five-hour", 30.0)], clock::<2>());
    s.engine.accounts_changed(Agent::Claude, Some("acct-1"));
    s.host
        .set("acct-1", vec![window("five-hour", 40.0)], clock::<2>());
    s.engine.accounts_changed(Agent::Claude, Some("acct-1"));
    let (second_at, second) = next_change(&desk, Agent::Claude, Some("acct-1"));
    assert!(second_at >= first_at + every, "sent too early");
    assert_eq!(second.windows, vec![window("five-hour", 40.0)]);
    s.host
        .set("acct-1", vec![window("five-hour", 50.0)], clock::<2>());
    s.engine.accounts_changed(Agent::Claude, Some("acct-1"));
    let (third_at, third) = next_change(&desk, Agent::Claude, Some("acct-1"));
    assert!(third_at >= first_at + every * 2, "sent too early");
    assert_eq!(third.windows, vec![window("five-hour", 50.0)]);
    // Exactly one each time.
    assert!(changes(&desk, every + Duration::from_millis(200)).is_empty());

    // The phone heard nothing of the account it may not see; it hears the one it may.
    assert!(changes(&phone, Duration::from_millis(50)).is_empty());
    s.engine.accounts_changed(Agent::Claude, None);
    s.host
        .set("acct-2", vec![window("weekly", 5.0)], clock::<2>());
    s.engine.accounts_changed(Agent::Claude, Some("acct-2"));
    let (_, work) = next_change(&phone, Agent::Claude, Some("acct-2"));
    assert_eq!(work.windows, vec![window("weekly", 5.0)]);

    // A CLI that tells new figures: the desktop learns them (the phone may not see CLIs).
    let mut told = Limits::empty(Agent::Codex, LimitSource::Cli, None);
    told.name = Some("plus".to_owned());
    told.windows = vec![window("five-hour", 42.0)];
    told.as_of = Some(clock::<2>());
    s.codex.tell(told);
    let (_, codex) = next_change(&desk, Agent::Codex, None);
    assert_eq!(codex.name.as_deref(), Some("plus"));
    assert_eq!(codex.windows, vec![window("five-hour", 42.0)]);
    assert!(
        changes(&phone, Duration::from_millis(200))
            .iter()
            .all(|(_, l)| l.agent != Agent::Codex)
    );

    // A new Codex CLI keeps nothing of the old one's figures.
    let fresh = CliProvider::new(Agent::Codex, None);
    s.engine.set_provider(Agent::Codex, Some(fresh.clone()));
    let (_, codex) = next_change(&desk, Agent::Codex, None);
    assert!(codex.windows.is_empty());
    assert_eq!((codex.name, codex.as_of), (None, None));
    assert_eq!(s.agy.refreshes(), 0);
    s.engine.shutdown();
}

/// Sends `text` on a new thread of `agent` (on `account`) and waits for its turn to fail.
fn fail_turn(engine: &Engine, project: &str, agent: Agent, account: Option<&str>, text: &str) {
    let sub = engine.subscribe(Caller::Desktop);
    let mut params = json!({ "projectId": project, "agent": agent, "access": "read" });
    if let Some(account) = account {
        params["accountId"] = json!(account);
    }
    let thread = engine
        .call(&Caller::Desktop, "thread.create", params)
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    engine
        .call(
            &Caller::Desktop,
            "thread.send",
            json!({ "id": thread, "clientMsgId": relay_agents::model::new_id(), "text": text }),
        )
        .unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .expect("the turn did not fail");
        if let Op::ThreadUpsert { thread: t } = sub.recv_timeout(left).unwrap().op
            && t.id == thread
            && t.state == ThreadState::Failed
        {
            return;
        }
    }
}

#[test]
fn a_turn_that_hits_a_limit_or_finds_its_account_signed_out_marks_its_entry() {
    let s = setup(clock::<3>);
    s.engine.set_limits_every(Duration::ZERO);
    let dir = tempdir().unwrap();
    let project = s
        .engine
        .call(
            &Caller::Desktop,
            "project.add",
            json!({ "path": dir.path().to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    s.host
        .set("acct-1", vec![window("five-hour", 40.0)], clock::<3>());
    limits_get(&s.engine, &Caller::Desktop, false);
    let desk = s.engine.subscribe(Caller::Desktop);

    // A usage limit: the entry says the last turn hit it, with the renewal the failure named; the
    // figures stay as read.
    let before = clock::<3>();
    fail_turn(
        &s.engine,
        &project,
        Agent::Claude,
        Some("acct-1"),
        "fail usage-limit",
    );
    let (_, told) = next_change(&desk, Agent::Claude, Some("acct-1"));
    let hit = told.hit.clone().expect("the entry says it was hit");
    assert!(hit.at >= before);
    assert!(hit.resets_at.is_some_and(|at| at > hit.at));
    assert_eq!(told.windows, vec![window("five-hour", 40.0)]);
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    assert_eq!(
        find(&all, Agent::Claude, Some("acct-1")).hit,
        Some(hit.clone())
    );

    // Figures read after it that are full keep the mark; figures that are not take it away.
    s.host
        .set("acct-1", vec![window("five-hour", 100.0)], hit.at + 1);
    s.engine.accounts_changed(Agent::Claude, Some("acct-1"));
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    assert!(find(&all, Agent::Claude, Some("acct-1")).hit.is_some());
    s.host
        .set("acct-1", vec![window("five-hour", 45.0)], hit.at + 2);
    s.engine.accounts_changed(Agent::Claude, Some("acct-1"));
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    assert_eq!(find(&all, Agent::Claude, Some("acct-1")).hit, None);

    // A failure whose renewal has already passed leaves no mark.
    fail_turn(
        &s.engine,
        &project,
        Agent::Claude,
        Some("acct-1"),
        "fail usage-limit-past",
    );
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    assert_eq!(find(&all, Agent::Claude, Some("acct-1")).hit, None);

    // Signed out: the CLI's entry says so, with no figures.
    let mut figures = Limits::empty(Agent::Codex, LimitSource::Cli, None);
    figures.signed_in = Some(true);
    figures.windows = vec![window("five-hour", 5.0)];
    figures.as_of = Some(clock::<3>() - 1_000);
    s.codex.tell(figures.clone());
    let at = clock::<3>();
    fail_turn(&s.engine, &project, Agent::Codex, None, "fail signed-out");
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    let codex = find(&all, Agent::Codex, None);
    assert_eq!(codex.signed_in, Some(false));
    assert!(codex.windows.is_empty());
    // Figures the CLI read after it say it is signed in again.
    figures.as_of = Some(at + 60_000);
    s.codex.tell(figures);
    let deadline = Instant::now() + WAIT;
    loop {
        let all = limits_get(&s.engine, &Caller::Desktop, false);
        let codex = find(&all, Agent::Codex, None);
        if codex.signed_in == Some(true) {
            assert_eq!(codex.windows, vec![window("five-hour", 5.0)]);
            break;
        }
        assert!(Instant::now() < deadline, "the entry stayed signed out");
        std::thread::sleep(Duration::from_millis(20));
    }

    // A signed-out Claude account.
    fail_turn(
        &s.engine,
        &project,
        Agent::Claude,
        Some("acct-2"),
        "fail signed-out",
    );
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    let work = find(&all, Agent::Claude, Some("acct-2"));
    assert_eq!((work.signed_in, work.windows.len()), (Some(false), 0));
    s.engine.shutdown();
}

/// The next `limits-changed` that says the entry `(agent, account)` is gone.
fn next_removal(sub: &Subscription, agent: Agent, account_id: Option<&str>) -> Limits {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .expect("no removal arrived");
        let env = sub.recv_timeout(left).expect("no removal arrived");
        if let Op::LimitsChanged {
            limits,
            removed: true,
        } = env.op
            && limits.agent == agent
            && limits.account_id.as_deref() == account_id
        {
            return limits;
        }
    }
}

/// A provider whose turns wait for a word on `release` before they end as `inner`'s do.
struct HeldProvider {
    inner: Arc<CliProvider>,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl Provider for HeldProvider {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        self.inner.models(account_id)
    }

    fn limits(&self) -> Option<Limits> {
        self.inner.limits()
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        let _ = self.release.lock().unwrap().recv_timeout(WAIT);
        self.inner.run_turn(request, sink, stop)
    }
}

#[test]
fn an_entry_that_is_gone_is_said_to_be_gone_and_a_replaced_clis_late_failure_marks_nothing() {
    let s = setup(clock::<4>);
    s.engine.set_limits_every(Duration::ZERO);
    let desk = s.engine.subscribe(Caller::Desktop);
    s.policy
        .accounts
        .lock()
        .unwrap()
        .insert("acct-2".to_owned());
    let phone = s.engine.subscribe(device("phone-1"));
    // Every entry is sent once.
    limits_get(&s.engine, &Caller::Desktop, false);

    // An account that is removed: whoever may see it learns that its entry is gone, named only.
    s.host
        .list
        .lock()
        .unwrap()
        .retain(|account| account.id != "acct-2");
    s.engine.accounts_changed(Agent::Claude, None);
    let gone = next_removal(&desk, Agent::Claude, Some("acct-2"));
    assert_eq!(
        gone,
        Limits::empty(
            Agent::Claude,
            LimitSource::Account,
            Some("acct-2".to_owned())
        )
    );
    next_removal(&phone, Agent::Claude, Some("acct-2"));
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    assert!(
        !keys(&all).contains(&(Agent::Claude, Some("acct-2".to_owned()))),
        "{all:#?}"
    );

    // A CLI that is no longer there: its entry is gone too.
    s.engine.set_provider(Agent::Antigravity, None);
    next_removal(&desk, Agent::Antigravity, None);
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    assert!(!keys(&all).contains(&(Agent::Antigravity, None)));

    // A turn of a Codex CLI that was replaced while it ran fails as signed out: the new CLI's
    // entry stays as the new CLI says.
    let dir = tempdir().unwrap();
    let project = s
        .engine
        .call(
            &Caller::Desktop,
            "project.add",
            json!({ "path": dir.path().to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (release, held) = std::sync::mpsc::channel();
    let old = Arc::new(HeldProvider {
        inner: CliProvider::new(Agent::Codex, None),
        release: Mutex::new(held),
    });
    s.engine.set_provider(Agent::Codex, Some(old));
    let thread = s
        .engine
        .call(
            &Caller::Desktop,
            "thread.create",
            json!({ "projectId": project, "agent": "codex", "access": "read" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    s.engine
        .call(
            &Caller::Desktop,
            "thread.send",
            json!({ "id": thread, "clientMsgId": relay_agents::model::new_id(), "text": "fail signed-out" }),
        )
        .unwrap();
    let mut figures = Limits::empty(Agent::Codex, LimitSource::Cli, None);
    figures.signed_in = Some(true);
    figures.windows = vec![window("five-hour", 7.0)];
    figures.as_of = Some(clock::<4>() - 1_000);
    s.engine.set_provider(
        Agent::Codex,
        Some(CliProvider::new(Agent::Codex, Some(figures))),
    );
    let _ = release.send(());
    let deadline = Instant::now() + WAIT;
    loop {
        let state = s
            .engine
            .with_store(|store| store.thread(&thread))
            .unwrap()
            .unwrap()
            .state;
        if state == ThreadState::Failed {
            break;
        }
        assert!(Instant::now() < deadline, "the turn did not fail");
        std::thread::sleep(Duration::from_millis(10));
    }
    let all = limits_get(&s.engine, &Caller::Desktop, false);
    let codex = find(&all, Agent::Codex, None);
    assert_eq!(codex.signed_in, Some(true));
    assert_eq!(codex.windows, vec![window("five-hour", 7.0)]);
    s.engine.shutdown();
}

#[cfg(unix)]
mod agy_usage {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::mpsc;

    use relay_agents::env::Env;
    use relay_agents::providers::antigravity::{AntigravityProvider, USAGE_EVERY, USAGE_WAIT};

    use super::*;

    /// A stand-in `agy` whose `usage` prints what its folder's `left` file says is left of the
    /// Gemini weekly window, after what its `mode` file says: `fail`, `hang` or `slow`.
    const STAND_IN: &str = r#"#!/bin/sh
test "$1" = usage || exit 3
dir=$(dirname "$0")
echo run >> "$dir/runs"
mode=$(cat "$dir/mode" 2>/dev/null)
case "$mode" in
  fail) echo "Not signed in" >&2; exit 1 ;;
  hang) sleep 60 & echo $$ $! > "$dir/pids"; wait ;;
  slow) sleep 1 ;;
esac
left=$(cat "$dir/left" 2>/dev/null || echo 30)
printf 'Gemini Models\tWeekly Limit Remaining\t%s%%\t2026-12-12T23:31:42Z\n' "$left"
printf 'Gemini Models\tFive Hour Limit Remaining\t79%%\t2026-12-09T07:32:42Z\n'
printf 'Claude and GPT models\tFive Hour Limit Remaining\tdisabled\t\n'
"#;

    struct StandIn {
        dir: tempfile::TempDir,
        exe: PathBuf,
    }

    impl StandIn {
        fn new() -> Self {
            let dir = tempdir().unwrap();
            let exe = dir.path().join("agy");
            std::fs::write(&exe, STAND_IN).unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            // A process another test starts at the moment the file is written may hold it open
            // for writing until it runs its own program, and the file cannot be run meanwhile
            // ("text file busy"): wait until it can, so the runs under test never meet that.
            for _ in 0..100 {
                match std::process::Command::new(&exe).arg("ready").status() {
                    Err(error) if error.raw_os_error() == Some(libc::ETXTBSY) => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    _ => break,
                }
            }
            Self { dir, exe }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn set(&self, name: &str, value: &str) {
            std::fs::write(self.path(name), value).unwrap();
        }

        fn runs(&self) -> usize {
            std::fs::read_to_string(self.path("runs"))
                .unwrap_or_default()
                .lines()
                .count()
        }

        fn provider(&self, every: Duration, wait: Duration) -> AntigravityProvider {
            let env = Env::from([("PATH".to_owned(), "/bin:/usr/bin".to_owned())]);
            AntigravityProvider::new(self.exe.clone(), env).with_usage_timing(every, wait)
        }
    }

    /// Ends what a hanging stand-in started, should the provider not have.
    struct PidsGuard(PathBuf);

    impl PidsGuard {
        fn pids(&self) -> Vec<libc::pid_t> {
            std::fs::read_to_string(&self.0)
                .unwrap_or_default()
                .split_whitespace()
                .filter_map(|pid| pid.parse().ok())
                .collect()
        }
    }

    impl Drop for PidsGuard {
        fn drop(&mut self) {
            for pid in self.pids() {
                // SAFETY: only sends a signal to a process this test started.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
    }

    fn alive(pid: libc::pid_t) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// A notifier that sends on a channel each time it is called.
    fn notifier(provider: &AntigravityProvider) -> mpsc::Receiver<()> {
        let (sent, told) = mpsc::channel();
        let sent = Mutex::new(sent);
        provider.on_limits_changed(Arc::new(move || {
            let _ = sent.lock().unwrap().send(());
        }));
        told
    }

    fn weekly(entry: &Limits) -> f64 {
        entry
            .windows
            .iter()
            .find(|w| w.id == "agy-gemini-models-weekly")
            .map(|w| w.used_percent)
            .unwrap()
    }

    #[test]
    fn the_defaults_are_five_minutes_and_twenty_seconds() {
        assert_eq!(USAGE_EVERY, Duration::from_secs(5 * 60));
        assert_eq!(USAGE_WAIT, Duration::from_secs(20));
    }

    #[test]
    fn agy_usage_runs_only_when_refresh_asks_and_not_again_within_its_interval() {
        let agy = StandIn::new();
        let provider = Arc::new(agy.provider(Duration::from_secs(300), Duration::from_secs(5)));
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path(), LockBy::Cli).unwrap();
        let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
        providers.insert(Agent::Antigravity, provider.clone());
        let engine = rights::allowing(Engine::new(store, providers).unwrap());
        engine.set_limits_every(Duration::ZERO);
        let desk = engine.subscribe(Caller::Desktop);

        // Asked without `refresh`: what is known (nothing), and the CLI is not run.
        let all = limits_get(&engine, &Caller::Desktop, false);
        let entry = find(&all, Agent::Antigravity, None);
        assert!(entry.windows.is_empty() && entry.as_of.is_none());
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(agy.runs(), 0);

        // With it: answered at once, and the figures arrive as an operation.
        limits_get(&engine, &Caller::Desktop, true);
        let deadline = Instant::now() + WAIT;
        let told = loop {
            let (_, told) = next_change(&desk, Agent::Antigravity, None);
            if !told.windows.is_empty() {
                break told;
            }
            assert!(Instant::now() < deadline);
        };
        assert_eq!(agy.runs(), 1);
        assert_eq!(told.signed_in, Some(true));
        assert!(!told.stale && told.as_of.is_some());
        assert_eq!(
            told.windows
                .iter()
                .map(|w| (w.id.as_str(), w.used_percent))
                .collect::<Vec<_>>(),
            vec![
                ("agy-gemini-models-weekly", 70.0),
                ("agy-gemini-models-five-hour", 21.0),
            ]
        );

        // Not again within five minutes.
        limits_get(&engine, &Caller::Desktop, true);
        limits_get(&engine, &Caller::Desktop, true);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(agy.runs(), 1);
        engine.shutdown();
    }

    #[test]
    fn one_run_at_a_time_and_a_failing_run_keeps_the_figures_and_marks_them_stale() {
        let agy = StandIn::new();
        let provider = agy.provider(Duration::ZERO, Duration::from_secs(5));
        let told = notifier(&provider);

        // Two requests while one runs: one run.
        agy.set("mode", "slow");
        provider.refresh_limits();
        provider.refresh_limits();
        told.recv_timeout(WAIT).unwrap();
        assert_eq!(agy.runs(), 1);
        assert_eq!(weekly(&provider.limits().unwrap()), 70.0);

        agy.set("mode", "");
        agy.set("left", "40");
        provider.refresh_limits();
        told.recv_timeout(WAIT).unwrap();
        assert_eq!(weekly(&provider.limits().unwrap()), 60.0);

        agy.set("mode", "fail");
        provider.refresh_limits();
        told.recv_timeout(WAIT).unwrap();
        let entry = provider.limits().unwrap();
        assert!(entry.stale);
        assert_eq!(weekly(&entry), 60.0);
        assert_eq!(agy.runs(), 3);
        provider.shutdown();
    }

    #[test]
    fn a_hanging_run_is_ended_with_what_it_started_at_its_limit() {
        let agy = StandIn::new();
        let pids = PidsGuard(agy.path("pids"));
        let wait = Duration::from_millis(700);
        let provider = agy.provider(Duration::ZERO, wait);
        let told = notifier(&provider);
        provider.refresh_limits();
        told.recv_timeout(WAIT).unwrap();
        assert!(!provider.limits().unwrap().stale);

        agy.set("mode", "hang");
        let started = Instant::now();
        provider.refresh_limits();
        told.recv_timeout(WAIT).unwrap();
        let took = started.elapsed();
        assert!(took >= wait, "{took:?}");
        assert!(took < wait + Duration::from_secs(4), "{took:?}");
        let entry = provider.limits().unwrap();
        assert!(entry.stale);
        assert_eq!(weekly(&entry), 70.0);
        let started_pids = pids.pids();
        assert_eq!(started_pids.len(), 2, "{started_pids:?}");
        for pid in started_pids {
            assert!(!alive(pid), "process {pid} outlived the usage read");
        }
        provider.shutdown();
    }
}
