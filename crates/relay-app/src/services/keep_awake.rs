//! Keeps the Mac from idle sleep while an agent works (Settings → Sessions, "Keep this Mac awake
//! while an agent works"). Only system sleep is held off, never display sleep, and only on macOS;
//! elsewhere nothing is held and the setting does nothing.
//!
//! The sessions engine tells its [`Activity`] directly ([`Engine::set_activity_listener`]). One
//! power assertion is held while the setting is on and a turn works (`running > waiting`). Turns
//! that only wait for the owner (an approval, a question) hold it for [`WAITING_HOLD`] from the
//! moment nothing else was working, so a forgotten approval does not keep the Mac awake for a day;
//! once the owner answers and work goes on, it is held again. It is let go when the last working
//! turn ends, when the setting is turned off and when Relay quits; it belongs to Relay's own
//! process, so the system drops it if Relay dies.
//!
//! [`Engine::set_activity_listener`]: relay_agents::engine::Engine::set_activity_listener

use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use relay_agents::engine::Activity;

/// How long turns that only wait for the owner keep the Mac awake.
pub const WAITING_HOLD: Duration = Duration::from_secs(30 * 60);

/// The system's power assertion that prevents idle system sleep (not display sleep).
pub trait PowerAssertion: Send {
    /// Takes the assertion; `false` when the system refused it.
    fn take(&mut self) -> bool;
    /// Lets it go.
    fn release(&mut self);
}

/// Where the time comes from: [`SystemClock`], or a test's own.
pub trait Clock: Send {
    fn now(&self) -> Instant;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Whether the assertion is held: the setting is on, this system can hold one, and a turn works,
/// or turns wait for the owner and nothing worked for less than [`WAITING_HOLD`]
/// (`waiting_since`: when the last working turn stopped working while turns still ran).
pub fn should_hold(
    supported: bool,
    enabled: bool,
    activity: Activity,
    waiting_since: Option<Instant>,
    now: Instant,
) -> bool {
    if !supported || !enabled || activity.running == 0 {
        return false;
    }
    if activity.running > activity.waiting {
        return true;
    }
    waiting_since.is_none_or(|since| now.saturating_duration_since(since) < WAITING_HOLD)
}

/// The setting, the last [`Activity`] and the assertion, kept in step.
pub struct KeepAwake<A: PowerAssertion, C: Clock> {
    assertion: A,
    clock: C,
    supported: bool,
    enabled: bool,
    activity: Activity,
    waiting_since: Option<Instant>,
    held: bool,
}

impl<A: PowerAssertion, C: Clock> KeepAwake<A, C> {
    /// `supported`: whether this system holds the assertion at all (macOS only).
    pub fn new(assertion: A, clock: C, supported: bool, enabled: bool) -> Self {
        Self {
            assertion,
            clock,
            supported,
            enabled,
            activity: Activity::default(),
            waiting_since: None,
            held: false,
        }
    }

    pub fn held(&self) -> bool {
        self.held
    }

    /// What the engine told last.
    pub fn set_activity(&mut self, activity: Activity) {
        let now = self.clock.now();
        let working = activity.running > activity.waiting;
        if working || activity.running == 0 {
            self.waiting_since = None;
        } else if self.waiting_since.is_none() {
            self.waiting_since = Some(now);
        }
        self.activity = activity;
        self.apply(now);
    }

    /// The setting was changed.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        let now = self.clock.now();
        self.apply(now);
    }

    /// Looks again at the time: turns that only wait let go after [`WAITING_HOLD`].
    pub fn tick(&mut self) {
        let now = self.clock.now();
        self.apply(now);
    }

    /// When [`KeepAwake::tick`] must run next to let go in time; `None` when nothing is due.
    pub fn next_check(&self) -> Option<Instant> {
        self.held
            .then_some(self.waiting_since)
            .flatten()
            .map(|since| since + WAITING_HOLD)
    }

    /// Lets go for good: Relay quits.
    pub fn release_now(&mut self) {
        self.enabled = false;
        if self.held {
            self.assertion.release();
            self.held = false;
        }
    }

    fn apply(&mut self, now: Instant) {
        let hold = should_hold(
            self.supported,
            self.enabled,
            self.activity,
            self.waiting_since,
            now,
        );
        if hold && !self.held {
            self.held = self.assertion.take();
        } else if !hold && self.held {
            self.assertion.release();
            self.held = false;
        }
    }
}

/// The assertion macOS holds for Relay's own process (IOKit `IOPMAssertionCreateWithName`,
/// `PreventUserIdleSystemSleep`); the system drops it when the process ends.
#[cfg(target_os = "macos")]
pub struct SystemAssertion(Option<u32>);

#[cfg(target_os = "macos")]
impl PowerAssertion for SystemAssertion {
    fn take(&mut self) -> bool {
        if self.0.is_none() {
            self.0 = crate::macos::prevent_idle_system_sleep("Relay: an agent is working");
        }
        self.0.is_some()
    }

    fn release(&mut self) {
        if let Some(id) = self.0.take() {
            crate::macos::allow_idle_system_sleep(id);
        }
    }
}

/// Nothing is held on other systems.
#[cfg(not(target_os = "macos"))]
pub struct SystemAssertion;

#[cfg(not(target_os = "macos"))]
impl PowerAssertion for SystemAssertion {
    fn take(&mut self) -> bool {
        false
    }

    fn release(&mut self) {}
}

fn system_assertion() -> SystemAssertion {
    #[cfg(target_os = "macos")]
    {
        SystemAssertion(None)
    }
    #[cfg(not(target_os = "macos"))]
    {
        SystemAssertion
    }
}

type AppKeepAwake = KeepAwake<SystemAssertion, SystemClock>;

/// Relay's one [`KeepAwake`], with the thread that lets go after [`WAITING_HOLD`].
struct Service {
    state: Mutex<AppKeepAwake>,
    /// Woken when the state changed, so the timer thread looks at `next_check` again.
    changed: Condvar,
}

static SERVICE: OnceLock<Arc<Service>> = OnceLock::new();

fn service() -> &'static Arc<Service> {
    SERVICE.get_or_init(|| {
        let service = Arc::new(Service {
            state: Mutex::new(KeepAwake::new(
                system_assertion(),
                SystemClock,
                cfg!(target_os = "macos"),
                false,
            )),
            changed: Condvar::new(),
        });
        let timer = Arc::clone(&service);
        if let Err(error) = std::thread::Builder::new()
            .name("relay-keep-awake".into())
            .spawn(move || timer.run())
        {
            crate::services::errors::record_main_error("keep-awake", &error.to_string());
        }
        service
    })
}

impl Service {
    fn lock(&self) -> MutexGuard<'_, AppKeepAwake> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self, change: impl FnOnce(&mut AppKeepAwake)) {
        change(&mut self.lock());
        self.changed.notify_all();
    }

    /// Waits for the next check that is due, then looks at the time again.
    fn run(&self) {
        let mut state = self.lock();
        loop {
            state = match state.next_check() {
                Some(due) => {
                    let wait = due.saturating_duration_since(Instant::now());
                    self.changed
                        .wait_timeout(state, wait)
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
                None => self.changed.wait(state).unwrap_or_else(|e| e.into_inner()),
            };
            state.tick();
        }
    }
}

/// What the sessions engine tells: the turns that run and those that only wait.
pub fn activity(activity: Activity) {
    service().change(|state| state.set_activity(activity));
}

/// The "Keep this Mac awake while an agent works" setting.
pub fn set_enabled(enabled: bool) {
    service().change(|state| state.set_enabled(enabled));
}

/// Lets go of the assertion: Relay quits or the engine ended.
pub fn release() {
    if let Some(service) = SERVICE.get() {
        service.change(AppKeepAwake::release_now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What was done to the assertion, in order.
    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<&'static str>>>);

    impl Recorder {
        fn calls(&self) -> Vec<&'static str> {
            self.0.lock().unwrap().clone()
        }
    }

    impl PowerAssertion for Recorder {
        fn take(&mut self) -> bool {
            self.0.lock().unwrap().push("take");
            true
        }

        fn release(&mut self) {
            self.0.lock().unwrap().push("release");
        }
    }

    #[derive(Clone)]
    struct TestClock(Arc<Mutex<Instant>>);

    impl TestClock {
        fn new() -> Self {
            Self(Arc::new(Mutex::new(Instant::now())))
        }

        fn advance(&self, by: Duration) {
            *self.0.lock().unwrap() += by;
        }
    }

    impl Clock for TestClock {
        fn now(&self) -> Instant {
            *self.0.lock().unwrap()
        }
    }

    fn act(running: u32, waiting: u32) -> Activity {
        Activity { running, waiting }
    }

    fn keep_awake(enabled: bool) -> (KeepAwake<Recorder, TestClock>, Recorder, TestClock) {
        let recorder = Recorder::default();
        let clock = TestClock::new();
        let state = KeepAwake::new(recorder.clone(), clock.clone(), true, enabled);
        (state, recorder, clock)
    }

    #[test]
    fn held_from_the_first_working_turn_to_the_end_of_the_last() {
        let (mut state, recorder, _) = keep_awake(true);
        state.set_activity(act(0, 0));
        assert!(!state.held());
        state.set_activity(act(1, 0));
        assert!(state.held());
        state.set_activity(act(2, 0));
        state.set_activity(act(1, 0));
        assert!(state.held());
        state.set_activity(act(0, 0));
        assert!(!state.held());
        // One assertion for the whole stretch.
        assert_eq!(recorder.calls(), vec!["take", "release"]);
    }

    #[test]
    fn the_setting_lets_go_and_takes_it_again() {
        let (mut state, recorder, _) = keep_awake(true);
        state.set_activity(act(1, 0));
        state.set_enabled(false);
        assert!(!state.held());
        state.set_activity(act(2, 0));
        assert!(!state.held());
        state.set_enabled(true);
        assert!(state.held());
        state.release_now();
        assert!(!state.held());
        state.set_activity(act(1, 0));
        assert!(!state.held(), "nothing is held once Relay quits");
        assert_eq!(recorder.calls(), vec!["take", "release", "take", "release"]);

        // Off from the start: never taken.
        let (mut off, recorder, _) = keep_awake(false);
        off.set_activity(act(3, 0));
        assert!(!off.held());
        assert!(recorder.calls().is_empty());
    }

    #[test]
    fn turns_that_only_wait_hold_for_thirty_minutes_then_hold_again_once_answered() {
        let (mut state, recorder, clock) = keep_awake(true);
        state.set_activity(act(2, 0));
        clock.advance(Duration::from_secs(60));
        // One waits, the other still works: held, no limit.
        state.set_activity(act(2, 1));
        assert_eq!(state.next_check(), None);
        clock.advance(Duration::from_secs(3 * 60 * 60));
        state.tick();
        assert!(state.held());

        // Nothing works any more: thirty minutes from now.
        state.set_activity(act(1, 1));
        let since = clock.now();
        assert_eq!(state.next_check(), Some(since + WAITING_HOLD));
        clock.advance(WAITING_HOLD - Duration::from_secs(1));
        state.tick();
        assert!(state.held());
        // A second turn that only waits does not start the thirty minutes again.
        state.set_activity(act(2, 2));
        assert_eq!(state.next_check(), Some(since + WAITING_HOLD));
        clock.advance(Duration::from_secs(1));
        state.tick();
        assert!(!state.held());
        assert_eq!(state.next_check(), None);
        clock.advance(Duration::from_secs(60 * 60));
        state.tick();
        assert!(!state.held());

        // The owner answers and work goes on: held again; when it waits again, thirty more.
        state.set_activity(act(2, 1));
        assert!(state.held());
        clock.advance(Duration::from_secs(5));
        state.set_activity(act(2, 2));
        assert_eq!(state.next_check(), Some(clock.now() + WAITING_HOLD));
        state.set_activity(act(0, 0));
        assert!(!state.held());
        assert_eq!(recorder.calls(), vec!["take", "release", "take", "release"]);
    }

    #[test]
    fn nothing_is_held_on_other_systems() {
        let recorder = Recorder::default();
        let mut state = KeepAwake::new(recorder.clone(), TestClock::new(), false, true);
        state.set_activity(act(4, 0));
        state.tick();
        assert!(!state.held());
        assert!(recorder.calls().is_empty());
        assert!(!should_hold(false, true, act(1, 0), None, Instant::now()));
    }

    #[test]
    fn the_decision_is_the_setting_the_activity_and_the_time() {
        let now = Instant::now();
        assert!(should_hold(true, true, act(1, 0), None, now));
        assert!(!should_hold(true, false, act(1, 0), None, now));
        assert!(!should_hold(true, true, act(0, 0), None, now));
        assert!(should_hold(true, true, act(1, 1), Some(now), now));
        assert!(should_hold(
            true,
            true,
            act(1, 1),
            Some(now),
            now + WAITING_HOLD - Duration::from_millis(1)
        ));
        assert!(!should_hold(
            true,
            true,
            act(1, 1),
            Some(now),
            now + WAITING_HOLD
        ));
        assert!(should_hold(
            true,
            true,
            act(2, 1),
            Some(now),
            now + WAITING_HOLD * 4
        ));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_system_assertion_holds_nothing_here() {
        let mut assertion = system_assertion();
        assert!(!assertion.take());
        assertion.release();
    }
}
