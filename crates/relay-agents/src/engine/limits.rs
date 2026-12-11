//! The limits and sign-in state beside the sessions: for each Relay account a session may run as
//! (what the host keeps, [`Accounts::limits`]) and for the account the Codex and Antigravity CLIs
//! are signed in with (the host's figures when it has them, else the provider's,
//! [`Provider::limits`]). The engine adds what failed turns tell, keeps what it last sent about
//! each entry, and sends `limits-changed` when an entry says something else, at most once every
//! [`LIMITS_EVERY`] per entry. It never signs in, never reads a token and asks no server itself.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::model::{
    Agent, Caller, Failure, FailureClass, LimitHit, LimitSource, Limits, Op, Thread,
};
use crate::provider::{Accounts, LimitsChanged, Provider};

use super::subscriptions::Audience;
use super::{Core, Engine, EngineError, Policy, wake};

/// At most one `limits-changed` per entry this often; a change within it is sent at its end.
pub const LIMITS_EVERY: Duration = Duration::from_secs(10);
/// Figures read longer ago than this are stale.
pub const LIMITS_STALE_AFTER_MS: i64 = 15 * 60_000;

/// The CLIs whose own sign-in has an entry, in the order `limits.get` answers them.
const CLI_AGENTS: [Agent; 2] = [Agent::Codex, Agent::Antigravity];

/// One entry: a Relay account of `agent` (`account_id`), or `agent`'s CLI (`None`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct LimitsKey {
    agent: Agent,
    account_id: Option<String>,
}

impl LimitsKey {
    fn account(agent: Agent, account_id: &str) -> Self {
        Self {
            agent,
            account_id: Some(account_id.to_owned()),
        }
    }

    fn cli(agent: Agent) -> Self {
        Self {
            agent,
            account_id: None,
        }
    }

    /// The entry a turn of `thread` counts against: its account, or its agent's CLI.
    fn of_thread(thread: &Thread) -> Self {
        match thread.account_id.as_deref() {
            Some(account_id) => Self::account(thread.agent, account_id),
            None => Self::cli(thread.agent),
        }
    }

    fn source(&self) -> LimitSource {
        if self.account_id.is_some() {
            LimitSource::Account
        } else {
            LimitSource::Cli
        }
    }

    fn empty(&self) -> Limits {
        Limits::empty(self.agent, self.source(), self.account_id.clone())
    }
}

#[derive(Default)]
struct BookEntry {
    /// What the source last said, as it said it.
    reading: Option<Limits>,
    /// The last turn on the entry hit a limit.
    hit: Option<LimitHit>,
    /// A turn on the entry failed as signed out at this time (Unix ms).
    signed_out_at: Option<i64>,
    /// What was last sent (or answered) about the entry.
    sent: Option<Limits>,
    last_emit: Option<Instant>,
    /// A change held back by [`LIMITS_EVERY`] goes out then.
    due: Option<Instant>,
    /// Devices were last sent the entry (the policy showed it to them then).
    phone_shown: bool,
}

impl BookEntry {
    /// Takes `next` as what the source says now. A hit goes once the source reads figures newer
    /// than it that are not full; a signed-out turn goes once it reads newer figures. A CLI that
    /// now names another account keeps nothing of the old one.
    fn take_reading(&mut self, next: Limits) {
        let renamed = next.source == LimitSource::Cli
            && self
                .reading
                .as_ref()
                .and_then(|known| known.name.as_ref())
                .is_some_and(|known| next.name.as_ref().is_some_and(|name| name != known));
        if renamed {
            self.hit = None;
            self.signed_out_at = None;
        }
        let newer = |at: i64| next.as_of.is_some_and(|read| read > at);
        if self.signed_out_at.is_some_and(newer) {
            self.signed_out_at = None;
        }
        if self.hit.as_ref().is_some_and(|hit| {
            newer(hit.at)
                && !next.windows.is_empty()
                && next
                    .windows
                    .iter()
                    .all(|window| window.used_percent < 100.0)
        }) {
            self.hit = None;
        }
        self.reading = Some(next);
    }

    /// What the entry says at `now` (Unix ms).
    fn output(&self, now: i64) -> Option<Limits> {
        let mut out = self.reading.clone()?;
        out.hit = self
            .hit
            .clone()
            .filter(|hit| hit.resets_at.is_none_or(|at| at > now));
        if self.signed_out_at.is_some() {
            out.signed_in = Some(false);
        }
        if out.signed_in == Some(false) {
            out.windows.clear();
        }
        if out
            .as_of
            .is_some_and(|read| now.saturating_sub(read) > LIMITS_STALE_AFTER_MS)
        {
            out.stale = true;
        }
        Some(out)
    }

    /// The next time (Unix ms) time alone changes what the entry says: its figures turn stale,
    /// or its hit renews.
    fn changes_at(&self, now: i64) -> Option<i64> {
        let stale_at = self
            .reading
            .as_ref()
            .filter(|reading| !reading.stale)
            .and_then(|reading| reading.as_of)
            .map(|read| read.saturating_add(LIMITS_STALE_AFTER_MS + 1))
            .filter(|at| *at > now);
        let renews_at = self
            .hit
            .as_ref()
            .and_then(|hit| hit.resets_at)
            .filter(|at| *at > now);
        [stale_at, renews_at].into_iter().flatten().min()
    }
}

/// Whether `a` and `b` tell the page the same: everything but when the figures were read.
fn says_same(a: &Limits, b: &Limits) -> bool {
    let mut a = a.clone();
    let mut b = b.clone();
    a.as_of = None;
    b.as_of = None;
    a == b
}

/// What is known of each limits entry, and what was last sent about it.
pub(super) struct LimitsBook {
    entries: HashMap<LimitsKey, BookEntry>,
    every: Duration,
    /// When time alone next changes an entry.
    next_check: Option<Instant>,
    /// The engine's timer, woken when a held-back change or a time-based check is due.
    timer: Arc<(Mutex<u64>, Condvar)>,
}

impl LimitsBook {
    pub(super) fn new(timer: Arc<(Mutex<u64>, Condvar)>) -> Self {
        Self {
            entries: HashMap::new(),
            every: LIMITS_EVERY,
            next_check: None,
            timer,
        }
    }

    /// The earliest time the timer must look at the book again.
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.entries
            .values()
            .filter_map(|entry| entry.due)
            .chain(self.next_check)
            .min()
    }

    fn plan_check(&mut self, now: i64, instant: Instant) {
        let next = self
            .entries
            .values()
            .filter_map(|entry| entry.changes_at(now))
            .min()
            .map(|at| instant + Duration::from_millis(at.saturating_sub(now).max(0) as u64));
        let earlier = next.is_some_and(|next| self.next_check.is_none_or(|known| next < known));
        self.next_check = next;
        if earlier {
            wake(&self.timer);
        }
    }
}

/// What a read of the sources needs, taken from the engine under its lock.
struct Inputs {
    accounts: Arc<dyn Accounts>,
    providers: HashMap<Agent, Arc<dyn Provider>>,
    policy: Arc<dyn Policy>,
}

/// What one source said about one entry.
struct Reading {
    key: LimitsKey,
    limits: Limits,
    /// The provider it came from, when the host had nothing for the CLI.
    provider: Option<Arc<dyn Provider>>,
}

/// Which sources one read asks.
#[derive(Clone, Debug)]
enum Sources {
    /// Every Claude account, then each installed CLI.
    All,
    /// Every Claude account, or one.
    Claude(Option<String>),
    /// One agent's CLI.
    Cli(Agent),
    /// What a paired device may see, decided before anything is read: these Claude accounts,
    /// and the installed CLIs when `cli`.
    Phone { accounts: Vec<String>, cli: bool },
}

impl Sources {
    /// Whether this read asks the entry `key`: one it asked and did not find is gone.
    fn asks(&self, key: &LimitsKey) -> bool {
        match self {
            Sources::All => true,
            Sources::Claude(None) => key.agent == Agent::Claude && key.account_id.is_some(),
            Sources::Claude(Some(id)) => {
                key.agent == Agent::Claude && key.account_id.as_deref() == Some(id)
            }
            Sources::Cli(agent) => key.agent == *agent && key.account_id.is_none(),
            Sources::Phone { accounts, cli } => match key.account_id.as_deref() {
                Some(id) => key.agent == Agent::Claude && accounts.iter().any(|a| a == id),
                None => *cli,
            },
        }
    }
}

fn read_sources(
    accounts: &Arc<dyn Accounts>,
    providers: &HashMap<Agent, Arc<dyn Provider>>,
    sources: &Sources,
) -> Vec<Reading> {
    let mut out = Vec::new();
    if let Sources::All | Sources::Claude(_) | Sources::Phone { .. } = sources {
        for info in accounts.list(Agent::Claude) {
            if !sources.asks(&LimitsKey::account(Agent::Claude, &info.id)) {
                continue;
            }
            let key = LimitsKey::account(Agent::Claude, &info.id);
            let mut limits = accounts
                .limits(Agent::Claude, Some(&info.id))
                .unwrap_or_else(|| key.empty());
            limits.agent = Agent::Claude;
            limits.source = LimitSource::Account;
            limits.account_id = Some(info.id.clone());
            limits.hit = None;
            if limits.name.is_none() {
                limits.name = Some(info.name.clone());
            }
            if limits.signed_in.is_none() {
                limits.signed_in = info.signed_in;
            }
            out.push(Reading {
                key,
                limits,
                provider: None,
            });
        }
    }
    let cli: Vec<Agent> = match sources {
        Sources::All | Sources::Phone { cli: true, .. } => CLI_AGENTS.to_vec(),
        Sources::Cli(agent) if CLI_AGENTS.contains(agent) => vec![*agent],
        _ => Vec::new(),
    };
    for agent in cli {
        let Some(provider) = providers.get(&agent) else {
            continue;
        };
        let key = LimitsKey::cli(agent);
        let (limits, from) = match accounts.limits(agent, None) {
            Some(limits) => (limits, None),
            None => (
                provider.limits().unwrap_or_else(|| key.empty()),
                Some(Arc::clone(provider)),
            ),
        };
        let mut limits = limits;
        limits.agent = agent;
        limits.source = LimitSource::Cli;
        limits.account_id = None;
        limits.hit = None;
        out.push(Reading {
            key,
            limits,
            provider: from,
        });
    }
    out
}

/// Whether `caller` may see the entry `key`.
fn visible(policy: &dyn Policy, caller: &Caller, key: &LimitsKey) -> bool {
    match caller {
        Caller::Desktop => true,
        Caller::Device { .. } => match key.account_id.as_deref() {
            Some(account_id) => policy.account_on_phone(account_id),
            None => policy.cli_limits_on_phone(),
        },
    }
}

impl Core {
    /// The policy may have changed: each entry devices were sent that the policy no longer shows
    /// them is removed for them, and each it shows them now that they were not sent arrives.
    pub(super) fn refresh_phone_limits(&mut self) {
        let changed: Vec<(LimitsKey, Option<Limits>, bool)> = self
            .limits
            .entries
            .iter()
            .filter_map(|(key, entry)| {
                let sent = entry.sent.clone()?;
                let now = self.limits_on_phone(key.account_id.as_deref());
                (now != entry.phone_shown).then(|| (key.clone(), Some(sent), now))
            })
            .collect();
        for (key, sent, now) in changed {
            if let Some(entry) = self.limits.entries.get_mut(&key) {
                entry.phone_shown = now;
            }
            let (limits, removed, audience) = if now {
                (
                    sent.unwrap_or_else(|| key.empty()),
                    false,
                    Audience::devices_limits(key.account_id.as_deref()),
                )
            } else {
                (key.empty(), true, Audience::devices_only())
            };
            self.emit_op(Op::LimitsChanged { limits, removed }, audience);
        }
    }

    /// Sends the entry `key` when it says something else than was last sent: at once, or at the
    /// end of [`LIMITS_EVERY`] after the last time it was sent (then with what it says by then).
    fn publish_limits(&mut self, key: &LimitsKey, now: i64, instant: Instant) {
        let Some(entry) = self.limits.entries.get(key) else {
            return;
        };
        let Some(output) = entry.output(now) else {
            return;
        };
        if entry
            .sent
            .as_ref()
            .is_some_and(|sent| says_same(sent, &output))
        {
            if let Some(entry) = self.limits.entries.get_mut(key) {
                entry.due = None;
            }
            return;
        }
        let every = self.limits.every;
        if let Some(last) = entry.last_emit
            && instant < last + every
        {
            let due = last + every;
            let newly = entry.due.is_none_or(|known| due < known);
            if let Some(entry) = self.limits.entries.get_mut(key) {
                entry.due = Some(due);
            }
            if newly {
                wake(&self.limits.timer);
            }
            return;
        }
        let phone_shown = self.limits_on_phone(key.account_id.as_deref());
        self.emit_op(
            Op::LimitsChanged {
                limits: output.clone(),
                removed: false,
            },
            Audience::limits(key.account_id.as_deref()),
        );
        if let Some(entry) = self.limits.entries.get_mut(key) {
            entry.sent = Some(output);
            entry.last_emit = Some(instant);
            entry.due = None;
            entry.phone_shown = phone_shown;
        }
    }

    /// Puts what was read in the book (and drops the entries the read found gone, telling whoever
    /// was sent one that it is gone), then sends what changed. Returns what each read entry says
    /// now, in the order read.
    fn take_readings(
        &mut self,
        sources: &Sources,
        readings: &[Reading],
    ) -> Vec<(LimitsKey, Limits)> {
        let Ok(now) = self.store().map(|store| store.now()) else {
            return Vec::new();
        };
        let instant = Instant::now();
        let read: HashSet<&LimitsKey> = readings.iter().map(|reading| &reading.key).collect();
        let gone: Vec<(LimitsKey, bool, bool)> = self
            .limits
            .entries
            .iter()
            .filter(|(key, _)| sources.asks(key) && !read.contains(key))
            .map(|(key, entry)| (key.clone(), entry.sent.is_some(), entry.phone_shown))
            .collect();
        for (key, was_sent, phone_shown) in gone {
            self.limits.entries.remove(&key);
            if was_sent {
                // Devices learn it is gone when they were sent it.
                let audience = if phone_shown {
                    Audience::all()
                } else {
                    Audience::desktop_only()
                };
                self.emit_op(
                    Op::LimitsChanged {
                        limits: key.empty(),
                        removed: true,
                    },
                    audience,
                );
            }
        }
        let mut out = Vec::with_capacity(readings.len());
        for reading in readings {
            self.limits
                .entries
                .entry(reading.key.clone())
                .or_default()
                .take_reading(reading.limits.clone());
            self.publish_limits(&reading.key, now, instant);
            if let Some(output) = self
                .limits
                .entries
                .get(&reading.key)
                .and_then(|entry| entry.output(now))
            {
                out.push((reading.key.clone(), output));
            }
        }
        self.limits.plan_check(now, instant);
        out
    }

    /// A turn of `thread` failed as `failure`: a usage limit marks its entry as hit (with the
    /// renewal the failure names), a sign-out marks it signed out. The figures stay as read.
    /// `current`: the turn ran on the provider that runs the agent's turns now; one that ran on a
    /// provider replaced since marks no CLI entry (that is the new CLI's). A turn of a thread
    /// devices may not see marks no entry devices see.
    pub(super) fn limits_turn_failed(&mut self, thread: &Thread, failure: &Failure, current: bool) {
        if !matches!(
            failure.class,
            FailureClass::UsageLimit | FailureClass::SignedOut
        ) {
            return;
        }
        let key = LimitsKey::of_thread(thread);
        if !current && key.account_id.is_none() {
            return;
        }
        // A turn of a thread devices may not see leaves an entry they see as it was: its hit's
        // time would tell them when that turn ran. The next reading says what the source says.
        if self.limits_on_phone(key.account_id.as_deref()) && !self.thread_on_phone(&thread.id) {
            return;
        }
        let Ok(now) = self.store().map(|store| store.now()) else {
            return;
        };
        if !self.limits.entries.contains_key(&key) {
            // Nothing read yet: the entry starts from what the engine knows without asking.
            let mut first = key.empty();
            match key.account_id.as_deref() {
                Some(account_id) => {
                    let Some(info) = self
                        .accounts
                        .list(key.agent)
                        .into_iter()
                        .find(|info| info.id == account_id)
                    else {
                        return;
                    };
                    first.name = Some(info.name);
                    first.signed_in = info.signed_in;
                }
                None => {
                    if !CLI_AGENTS.contains(&key.agent) || !self.providers.contains_key(&key.agent)
                    {
                        return;
                    }
                }
            }
            self.limits.entries.entry(key.clone()).or_default().reading = Some(first);
        }
        if let Some(entry) = self.limits.entries.get_mut(&key) {
            match failure.class {
                FailureClass::UsageLimit => {
                    entry.hit = Some(LimitHit {
                        at: now,
                        resets_at: failure.resets_at,
                    });
                }
                _ => entry.signed_out_at = Some(now),
            }
        }
        let instant = Instant::now();
        self.publish_limits(&key, now, instant);
        self.limits.plan_check(now, instant);
    }

    /// The timer's pass over the book: sends the changes held back until now, and what time alone
    /// changed. Returns when it is due again.
    pub(super) fn tick_limits(&mut self, instant: Instant) -> Option<Instant> {
        let Ok(now) = self.store().map(|store| store.now()) else {
            return None;
        };
        let checking = self.limits.next_check.is_some_and(|at| at <= instant);
        let keys: Vec<LimitsKey> = self
            .limits
            .entries
            .iter()
            .filter(|(_, entry)| checking || entry.due.is_some_and(|due| due <= instant))
            .map(|(key, _)| key.clone())
            .collect();
        if keys.is_empty() {
            if checking {
                self.limits.next_check = None;
            }
            return self.limits.deadline();
        }
        for entry in self.limits.entries.values_mut() {
            // A hit whose renewal has passed is gone.
            if entry
                .hit
                .as_ref()
                .is_some_and(|hit| hit.resets_at.is_some_and(|at| at <= now))
            {
                entry.hit = None;
            }
        }
        for key in &keys {
            if let Some(entry) = self.limits.entries.get_mut(key)
                && entry.due.is_some_and(|due| due <= instant)
            {
                entry.due = None;
            }
            self.publish_limits(key, now, instant);
        }
        if checking {
            self.limits.next_check = None;
        }
        self.limits.plan_check(now, instant);
        self.limits.deadline()
    }

    /// A new provider runs `agent`'s turns: nothing the old CLI said about its sign-in stays.
    fn forget_cli_limits(&mut self, agent: Agent) {
        if let Some(entry) = self.limits.entries.get_mut(&LimitsKey::cli(agent)) {
            entry.reading = None;
            entry.hit = None;
            entry.signed_out_at = None;
        }
    }
}

/// The agents whose providers told that their limits changed, read on one thread of their own so
/// a provider's thread never waits for the host.
#[derive(Default)]
pub(super) struct LimitsWake {
    pending: HashSet<Agent>,
    running: bool,
}

impl Engine {
    /// `limits.get`: every Claude account `caller` may use, then the Codex and Antigravity CLIs
    /// when installed (a phone sees them only when the policy says so). Starts nothing unless
    /// `refresh`: then a provider whose figures are its own may read them again; they arrive as
    /// `limits-changed`.
    pub(crate) fn limits_get(
        &self,
        caller: &Caller,
        refresh: bool,
    ) -> Result<Vec<Limits>, EngineError> {
        if !self.device_allowed(caller) {
            return Err(EngineError::Forbidden(super::DEVICE_GONE_TEXT.to_owned()));
        }
        let (answer, policy, refresh_by) = {
            let _one = self.limits_reads.lock().unwrap_or_else(|e| e.into_inner());
            let inputs = self.limits_inputs()?;
            // A device's policy is asked before any source is read: only what it may see is read.
            let sources = match caller {
                Caller::Desktop => Sources::All,
                Caller::Device { .. } => Sources::Phone {
                    accounts: inputs
                        .accounts
                        .list(Agent::Claude)
                        .into_iter()
                        .filter(|info| inputs.policy.account_on_phone(&info.id))
                        .map(|info| info.id)
                        .collect(),
                    cli: inputs.policy.cli_limits_on_phone(),
                },
            };
            let readings = read_sources(&inputs.accounts, &inputs.providers, &sources);
            let refresh_by: Vec<(LimitsKey, Arc<dyn Provider>)> = readings
                .iter()
                .filter_map(|reading| {
                    let provider = reading.provider.as_ref()?;
                    Some((reading.key.clone(), Arc::clone(provider)))
                })
                .collect();
            let answer = {
                let mut core = self.lock_core();
                let _ = core.store()?;
                core.take_readings(&sources, &readings)
            };
            (answer, inputs.policy, refresh_by)
        };
        if refresh {
            for (key, provider) in refresh_by {
                if visible(policy.as_ref(), caller, &key) {
                    provider.refresh_limits();
                }
            }
        }
        Ok(answer
            .into_iter()
            .filter(|(key, _)| visible(policy.as_ref(), caller, key))
            .map(|(_, limits)| limits)
            .collect())
    }

    /// Tells the engine that the host's figures or sign-in state of `agent`'s accounts changed:
    /// of `account_id`, or of all of them (and, for Codex and Antigravity, of the account their
    /// CLI is signed in with). The engine reads them again ([`Accounts::limits`]) and sends what
    /// changed. Call it from a thread that holds nothing [`Accounts::limits`] needs.
    pub fn accounts_changed(&self, agent: Agent, account_id: Option<&str>) {
        let sources = match agent {
            Agent::Claude => Sources::Claude(account_id.map(str::to_owned)),
            other => Sources::Cli(other),
        };
        self.read_limits(&sources);
    }

    /// Overrides how often one entry may be sent (defaults to [`LIMITS_EVERY`]). Intended for
    /// tests.
    pub fn set_limits_every(&self, every: Duration) {
        self.lock_core().limits.every = every;
        self.wake_timer();
    }

    fn limits_inputs(&self) -> Result<Inputs, EngineError> {
        let core = self.lock_core();
        let _ = core.store()?;
        Ok(Inputs {
            accounts: Arc::clone(&core.accounts),
            providers: core
                .providers
                .iter()
                .map(|(agent, provider)| (*agent, Arc::clone(provider)))
                .collect(),
            policy: Arc::clone(&core.policy),
        })
    }

    fn read_limits(&self, sources: &Sources) {
        let _one = self.limits_reads.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(inputs) = self.limits_inputs() else {
            return;
        };
        let readings = read_sources(&inputs.accounts, &inputs.providers, sources);
        let mut core = self.lock_core();
        if core.store().is_ok() {
            core.take_readings(sources, &readings);
        }
    }

    /// What a provider of `agent` calls when what its CLI says about limits changed.
    pub(super) fn limits_notifier(&self, agent: Agent) -> LimitsChanged {
        let engine = self.self_weak.clone();
        Arc::new(move || {
            if let Some(engine) = engine.upgrade() {
                engine.cli_limits_changed(agent);
            }
        })
    }

    fn cli_limits_changed(&self, agent: Agent) {
        {
            let mut wake = self.limits_wake.lock().unwrap_or_else(|e| e.into_inner());
            wake.pending.insert(agent);
            if wake.running {
                return;
            }
            wake.running = true;
        }
        let engine = self.self_weak.clone();
        let spawned = thread::Builder::new()
            .name("relay-limits".to_owned())
            .spawn(move || {
                loop {
                    let Some(engine) = engine.upgrade() else {
                        return;
                    };
                    let agents: Vec<Agent> = {
                        let mut wake = engine.limits_wake.lock().unwrap_or_else(|e| e.into_inner());
                        if wake.pending.is_empty() {
                            wake.running = false;
                            return;
                        }
                        wake.pending.drain().collect()
                    };
                    for agent in agents {
                        engine.read_limits(&Sources::Cli(agent));
                    }
                }
            });
        if spawned.is_err() {
            let mut wake = self.limits_wake.lock().unwrap_or_else(|e| e.into_inner());
            wake.running = false;
        }
    }

    /// `agent`'s CLI was replaced: its entry keeps nothing of the old one and is read again.
    pub(super) fn limits_provider_replaced(&self, agent: Agent) {
        if !CLI_AGENTS.contains(&agent) {
            return;
        }
        {
            let _one = self.limits_reads.lock().unwrap_or_else(|e| e.into_inner());
            let mut core = self.lock_core();
            if core.store().is_err() {
                return;
            }
            core.forget_cli_limits(agent);
        }
        self.read_limits(&Sources::Cli(agent));
    }
}
