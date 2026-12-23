//! What the Antigravity CLI says about the limits of the account it is signed in with: `agy
//! usage`, run only when asked ([`UsageReader::refresh`]), at most once every [`USAGE_EVERY`], one
//! run at a time, ended after [`USAGE_WAIT`]. A run that fails keeps the last figures and marks
//! them stale.
//!
//! Seen with agy 1.5.27 (2026-12-09): `agy usage` prints one tab-separated line per window of each
//! group of models: the group ("Gemini Models", "Claude and GPT models"), the window ("Weekly
//! Limit Remaining", "Five Hour Limit Remaining"), what is left ("30%", or "disabled" for a window
//! that does not apply now) and when it renews (an ISO time, empty when disabled). It names no
//! account. (`--json` exists in 1.5.27 but is not relied on: older CLIs print only the text.)

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use relay_core::clock::now_ms;
use relay_core::shared::types::js::date_parse;

use crate::delegate::{AgyUsageRow, agy_usage_rows};
use crate::env::Env;
use crate::model::{Agent, LimitSource, LimitWindow, Limits};
use crate::provider::{LimitsChanged, Stop};
use crate::providers::cli::cli_output;

/// `agy usage` runs at most this often.
pub const USAGE_EVERY: Duration = Duration::from_secs(5 * 60);
/// How long `agy usage` may take before it is ended with everything it started.
pub const USAGE_WAIT: Duration = Duration::from_secs(20);
/// The most of its output that is read.
const USAGE_MAX_BYTES: u64 = 64 * 1024;

#[derive(Default)]
struct UsageState {
    windows: Vec<LimitWindow>,
    signed_in: Option<bool>,
    as_of: Option<i64>,
    stale: bool,
    running: bool,
    last_run: Option<Instant>,
    reader: Option<JoinHandle<()>>,
    shut_down: bool,
}

impl UsageState {
    fn entry(&self) -> Limits {
        let mut entry = Limits::empty(Agent::Antigravity, LimitSource::Cli, None);
        entry.windows = self.windows.clone();
        entry.signed_in = self.signed_in;
        entry.as_of = self.as_of;
        entry.stale = self.stale;
        entry
    }
}

/// Runs `agy usage` for one provider (its CLI, its child environment) and keeps what it said.
pub(crate) struct UsageReader {
    exe: PathBuf,
    env: Env,
    every: Duration,
    wait: Duration,
    state: Mutex<UsageState>,
    stop: Stop,
    notify: Mutex<Option<LimitsChanged>>,
}

impl UsageReader {
    pub(crate) fn new(exe: PathBuf, env: Env, every: Duration, wait: Duration) -> Arc<Self> {
        Arc::new(Self {
            exe,
            env,
            every,
            wait,
            state: Mutex::new(UsageState::default()),
            stop: Stop::new(),
            notify: Mutex::new(None),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, UsageState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn entry(&self) -> Limits {
        self.state().entry()
    }

    pub(crate) fn set_notify(&self, notify: LimitsChanged) {
        *self.notify.lock().unwrap_or_else(|e| e.into_inner()) = Some(notify);
    }

    /// Starts a run of `agy usage` in the background unless one runs (the request joins it) or the
    /// last one started less than `every` ago. Returns at once.
    pub(crate) fn refresh(self: &Arc<Self>) {
        let mut state = self.state();
        if state.shut_down
            || state.running
            || state.last_run.is_some_and(|at| at.elapsed() < self.every)
        {
            return;
        }
        // The reader before this one has read (it may still be telling the engine): it is let go.
        state.running = true;
        state.last_run = Some(Instant::now());
        let me = Arc::clone(self);
        match thread::Builder::new()
            .name("relay-agy-usage".to_owned())
            .spawn(move || me.run())
        {
            Ok(handle) => state.reader = Some(handle),
            Err(_) => state.running = false,
        }
    }

    fn run(&self) {
        let cwd = std::env::temp_dir();
        let read = cli_output(
            &self.exe,
            &["usage"],
            Some(&cwd),
            &self.env,
            self.wait,
            USAGE_MAX_BYTES,
            Some(&self.stop),
        )
        .map(|text| usage_windows(&agy_usage_rows(&text)))
        .filter(|windows| !windows.is_empty());
        let changed = {
            let mut state = self.state();
            let before = state.entry();
            state.running = false;
            match read {
                Some(windows) => {
                    state.windows = windows;
                    state.signed_in = Some(true);
                    state.as_of = Some(now_ms());
                    state.stale = false;
                }
                None => state.stale = true,
            }
            state.entry() != before
        };
        if !changed || self.stop.is_set() {
            return;
        }
        let notify = self
            .notify
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(notify) = notify {
            notify();
        }
    }

    /// Ends a run still going, and waits for it.
    pub(crate) fn shutdown(&self) {
        self.stop.set();
        let reader = {
            let mut state = self.state();
            state.shut_down = true;
            state.reader.take()
        };
        if let Some(reader) = reader
            && reader.thread().id() != thread::current().id()
        {
            let _ = reader.join();
        }
    }
}

/// A lowercase id made of letters, digits and single dashes.
fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_owned()
}

/// Which known window agy's words name: `five-hour` or `weekly`.
fn known_window(words: &str) -> Option<(&'static str, &'static str)> {
    let lower = words.to_ascii_lowercase();
    if ["five hour", "five-hour", "5 hour", "5-hour", "5h"]
        .iter()
        .any(|w| lower.contains(w))
    {
        Some(("five-hour", "5h"))
    } else if lower.contains("week") {
        Some(("weekly", "weekly"))
    } else {
        None
    }
}

/// `agy usage`'s rows as limit windows: percent used (100 less what is left), renewal in Unix ms,
/// each under an id of its group and window, named with the group's own words. A window agy
/// marks disabled, or whose figure cannot be read, is left out.
pub(crate) fn usage_windows(rows: &[AgyUsageRow]) -> Vec<LimitWindow> {
    let mut out: Vec<LimitWindow> = Vec::new();
    for row in rows {
        let Some(left) = row
            .remaining
            .trim()
            .strip_suffix('%')
            .and_then(|n| n.trim().parse::<f64>().ok())
            .filter(|n| n.is_finite())
        else {
            continue;
        };
        let group = row.group.trim();
        let (id, label) = match known_window(&row.window) {
            Some((kind, words)) => (
                format!("agy-{}-{kind}", slug(group)),
                format!("{group} ({words})"),
            ),
            None => (
                format!("agy-{}-{}", slug(group), slug(&row.window)),
                format!("{group}: {}", row.window.trim()),
            ),
        };
        if out.iter().any(|known| known.id == id) {
            continue;
        }
        let resets_at = row
            .resets_at
            .as_deref()
            .map(date_parse)
            .filter(|ms| ms.is_finite())
            .map(|ms| ms as i64);
        out.push(LimitWindow {
            id,
            label,
            used_percent: (100.0 - left).clamp(0.0, 100.0),
            resets_at,
            model: None,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_usage_text_becomes_windows_with_percent_used() {
        let text = "Gemini Models\tWeekly Limit Remaining\t30%\t2026-12-12T23:31:42Z\n\
                    Gemini Models\tFive Hour Limit Remaining\t79%\t2026-12-09T07:32:42Z\n\
                    Claude and GPT models\tWeekly Limit Remaining\t0%\t2026-12-11T05:56:35Z\n\
                    Claude and GPT models\tFive Hour Limit Remaining\tdisabled\t\n\
                    a line that is not a row\n";
        let windows = usage_windows(&agy_usage_rows(text));
        assert_eq!(
            windows,
            vec![
                LimitWindow {
                    id: "agy-gemini-models-weekly".to_owned(),
                    label: "Gemini Models (weekly)".to_owned(),
                    used_percent: 70.0,
                    resets_at: Some(1_797_118_302_000),
                    model: None,
                },
                LimitWindow {
                    id: "agy-gemini-models-five-hour".to_owned(),
                    label: "Gemini Models (5h)".to_owned(),
                    used_percent: 21.0,
                    resets_at: Some(1_796_801_562_000),
                    model: None,
                },
                LimitWindow {
                    id: "agy-claude-and-gpt-models-weekly".to_owned(),
                    label: "Claude and GPT models (weekly)".to_owned(),
                    used_percent: 100.0,
                    resets_at: Some(1_796_968_595_000),
                    model: None,
                },
            ]
        );
        assert_eq!(
            usage_windows(&agy_usage_rows("Pool\tDaily Quota\t12.5%\t\n")),
            vec![LimitWindow {
                id: "agy-pool-daily-quota".to_owned(),
                label: "Pool: Daily Quota".to_owned(),
                used_percent: 87.5,
                resets_at: None,
                model: None,
            }]
        );
    }
}
