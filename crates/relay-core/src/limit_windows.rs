//! Every limit window Relay saw, of every account and agent: how full it got and when it filled,
//! kept 100 days in `limit-windows.json`.
//!
//! The usage history counts Claude's five-hour periods, which its accounts are switched by. This
//! is for looking back, and for the agents whose plan counts by the week. A window is known by
//! when it resets, so what is seen of it may come in any order and more than once: read now, or
//! found later in Codex's logs.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::continuation_journal::{OwnFile, read_own_file, write_private_json};
use crate::shared::planning::{local_date, wall_time};
use crate::shared::token_usage_view::TokenAgent;
use crate::shared::types::js::{JsMap, date_parse, iso, ser_num, ser_opt_num};
use crate::shared::types::{
    Account, AccountProvider, AccountUsage, ModelWindowPeriod, UsageStatus, UsageWindow,
};
use crate::shared::usage_rollups::{LimitHitKind, UsageRollups};
use crate::shared::usage_statistics::{UsageSample, history_identity, usage_sample};
use crate::shared::usage_statistics_view::StatisticsHit;
use crate::shared::work_hours::shift_date;
use crate::token_ledger::LimitReading;

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const VERSION: u8 = 1;
const MINUTE_MS: f64 = 60_000.0;
const HOUR_MS: f64 = 60.0 * MINUTE_MS;
const DAY_MS: f64 = 24.0 * HOUR_MS;
/// Past the longest range the page shows.
const KEEP_MS: f64 = 100.0 * DAY_MS;
/// A window only fills up, so a reading lost with Relay is made good by the next one.
const SAVE_EVERY_MS: f64 = 10.0 * MINUTE_MS;

/// A plan's limit window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Length {
    FiveHours,
    Week,
}

impl Length {
    fn ms(self) -> f64 {
        match self {
            Length::FiveHours => 5.0 * HOUR_MS,
            Length::Week => 7.0 * DAY_MS,
        }
    }

    /// Two readings whose resets are this close are of one window: a provider reports the same
    /// reset a little differently each time.
    fn near(self) -> f64 {
        match self {
            Length::FiveHours => 10.0 * MINUTE_MS,
            Length::Week => HOUR_MS,
        }
    }
}

/// One window, in epoch milliseconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Seen {
    #[serde(serialize_with = "ser_num")]
    resets_at: f64,
    /// The most of it seen used.
    #[serde(serialize_with = "ser_num")]
    percent: f64,
    /// First and last seen.
    #[serde(serialize_with = "ser_num")]
    from: f64,
    #[serde(serialize_with = "ser_num")]
    to: f64,
    /// First seen full.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "ser_opt_num"
    )]
    full_at: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Series {
    five_hour: Vec<Seen>,
    weekly: Vec<Seen>,
}

impl Series {
    fn of(&mut self, length: Length) -> &mut Vec<Seen> {
        match length {
            Length::FiveHours => &mut self.five_hour,
            Length::Week => &mut self.weekly,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Kept {
    version: u8,
    /// By whose limit it is: a Claude identity as the usage history files it, `codex:<ChatGPT
    /// account>`, or `antigravity:<Relay account>:<pool>`.
    series: JsMap<Series>,
}

/// A week of an account's limit, as the Limits page draws it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitWeek {
    /// ISO times; a week cut short by the provider ends when the next one began.
    pub from: String,
    pub to: String,
    /// The most of it seen used, 0–100.
    #[serde(serialize_with = "ser_num")]
    pub percent: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_at: Option<String>,
    /// It goes on (`true` or absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<bool>,
}

/// An account's weeks in a range, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyLimits {
    pub account_id: String,
    /// Absent for Claude's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<TokenAgent>,
    pub name: String,
    /// Antigravity counts its models in pools, each with a limit of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    pub weeks: Vec<LimitWeek>,
    /// How full the finished ones got on average, of those Relay watched fill up: of the weeks
    /// before it kept them it knows only the full ones, which would make every account look full.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "ser_opt_num"
    )]
    pub average: Option<f64>,
}

/// What `LimitWindows::history` goes by.
#[derive(Debug, Clone, Copy)]
pub struct LimitHistoryInput<'a> {
    pub accounts: &'a [Account],
    /// 7, 30 or 90 local days, today the last.
    pub range: u32,
    pub account_id: Option<&'a str>,
    pub agent: Option<TokenAgent>,
    pub zone: &'a str,
    pub now: f64,
}

/// A look back at the limits.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LimitHistory {
    /// When the range begins, as an ISO time.
    pub from: String,
    pub weekly: Vec<WeeklyLimits>,
    /// When a limit of Codex's or Antigravity's was full; the usage history has Claude's.
    pub hits: Vec<StatisticsHit>,
}

pub struct LimitWindows {
    file: PathBuf,
    now: Box<dyn Fn() -> f64 + Send + Sync>,
    kept: Kept,
    /// Nothing was kept before this run.
    new: bool,
    /// What was kept cannot be opened now: nothing is saved over it before it is.
    shut: bool,
    dirty: bool,
    saved_at: f64,
}

impl LimitWindows {
    pub fn new(file: impl Into<PathBuf>) -> Self {
        Self::with_clock(file, || crate::clock::now_ms() as f64)
    }

    /// A file that makes no sense is set aside, and the look back starts anew.
    pub fn with_clock(
        file: impl Into<PathBuf>,
        now: impl Fn() -> f64 + Send + Sync + 'static,
    ) -> Self {
        let file = file.into();
        let found = read_own_file(&file, MAX_BYTES, |kept: &Kept| kept.version == VERSION);
        LimitWindows {
            file,
            now: Box::new(now),
            new: found == OwnFile::New,
            shut: found == OwnFile::Shut,
            kept: match found {
                OwnFile::Read(kept) => kept,
                OwnFile::New | OwnFile::Shut => Kept::default(),
            },
            dirty: false,
            saved_at: f64::NEG_INFINITY,
        }
    }

    /// Whether nothing was kept before this run: what the usage history still has of Claude's
    /// weeks can then be taken in.
    pub fn is_new(&self) -> bool {
        self.new
    }

    /// A fresh reading of an account's limits.
    pub fn observe(&mut self, account: &Account, usage: &AccountUsage) {
        match account.provider {
            None | Some(AccountProvider::Claude) => {
                if let Some(sample) = usage_sample(account, usage) {
                    self.take_sample(&sample);
                }
                return;
            }
            Some(_) => {}
        }
        let at = usage.checked_at.as_deref().map_or(f64::NAN, date_parse);
        if usage.status != UsageStatus::Ready || usage.stale || usage.issue.is_some() {
            return;
        }
        if let Some(series) = codex_series(account) {
            for (length, window) in [
                (Length::FiveHours, &usage.five_hour),
                (Length::Week, &usage.seven_day),
            ] {
                self.note_window(&series, length, at, window.as_ref());
            }
        } else if account.provider == Some(AccountProvider::Antigravity) {
            for window in usage.model_windows.iter().flatten() {
                let length = match window.period {
                    Some(ModelWindowPeriod::FiveHour) => Length::FiveHours,
                    Some(ModelWindowPeriod::SevenDay) => Length::Week,
                    None => continue,
                };
                let resets_at = window.resets_at.as_deref().map_or(f64::NAN, date_parse);
                let series = format!("{}{}", pools_of(account), window.label);
                self.note(&series, length, at, window.used_percent, resets_at);
            }
        }
    }

    /// Readings found in Codex's logs.
    pub fn take_readings(&mut self, readings: &[LimitReading]) {
        for reading in readings {
            let length = match reading.minutes {
                300.0 => Length::FiveHours,
                10_080.0 => Length::Week,
                _ => continue,
            };
            self.note(
                &format!("codex:{}", reading.account),
                length,
                reading.at,
                reading.percent,
                reading.resets_at,
            );
        }
    }

    /// What the usage history has of Claude's weeks: its samples of the last days, and the weekly
    /// limits it saw full before them.
    pub fn take_past(&mut self, samples: &[UsageSample], rollups: Option<&UsageRollups>) {
        for hit in rollups.iter().flat_map(|rollups| &rollups.hits) {
            if hit.kind == LimitHitKind::Weekly {
                let resets_at = hit.reset_at.as_deref().map_or(f64::NAN, date_parse);
                let at = date_parse(&hit.at);
                self.note(&hit.identity, Length::Week, at, 100.0, resets_at);
            }
        }
        for sample in samples {
            self.take_sample(sample);
        }
    }

    /// Only the week: the usage history keeps Claude's five-hour periods.
    fn take_sample(&mut self, sample: &UsageSample) {
        let at = date_parse(&sample.checked_at);
        self.note_window(
            &sample.identity,
            Length::Week,
            at,
            sample.seven_day.as_ref(),
        );
    }

    fn note_window(&mut self, series: &str, length: Length, at: f64, window: Option<&UsageWindow>) {
        if let Some(window) = window {
            let resets_at = window.resets_at.as_deref().map_or(f64::NAN, date_parse);
            self.note(series, length, at, window.used_percent, resets_at);
        }
    }

    /// One window was `percent` full at `at`. An unused one has no fixed reset yet, and one that
    /// was reset already says what was, not when.
    fn note(&mut self, series: &str, length: Length, at: f64, percent: f64, resets_at: f64) {
        let left = resets_at - at;
        let known = left > 0.0 && left <= length.ms() + length.near() && percent > 0.0;
        if !known || at > (self.now)() || percent > 100.0 {
            return;
        }
        let seen = Seen {
            resets_at,
            percent,
            from: at,
            to: at,
            full_at: (percent >= 100.0).then_some(at),
        };
        self.add(series, length, seen);
    }

    /// Takes in what was seen of a window, at one time or over a while.
    fn add(&mut self, series: &str, length: Length, new: Seen) {
        let series = self
            .kept
            .series
            .entry_or_insert_with(series, Series::default);
        let windows = series.of(length);
        let same = |seen: &&mut Seen| (seen.resets_at - new.resets_at).abs() <= length.near();
        let Some(seen) = windows.iter_mut().rev().find(same) else {
            let place = windows.partition_point(|seen| seen.resets_at < new.resets_at);
            windows.insert(place, new);
            self.dirty = true;
            return;
        };
        let before = seen.clone();
        if new.to >= seen.to {
            // Its latest word on the reset stands.
            (seen.to, seen.resets_at) = (new.to, new.resets_at);
        }
        seen.from = seen.from.min(new.from);
        seen.percent = seen.percent.max(new.percent);
        seen.full_at = match (seen.full_at, new.full_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self.dirty |= *seen != before;
    }

    /// Saves what is new, at most every ten minutes. A failed save is tried again later.
    pub fn save_when_due(&mut self) {
        let since = (self.now)() - self.saved_at;
        if !(0.0..SAVE_EVERY_MS).contains(&since) {
            self.save();
        }
    }

    /// Saves what is new, as before Relay quits. Whether everything is saved.
    pub fn save(&mut self) -> bool {
        if self.shut {
            self.open_again();
        }
        if !self.dirty || self.shut {
            return !self.shut;
        }
        let now = (self.now)();
        for series in self.kept.series.values_mut() {
            for windows in [&mut series.five_hour, &mut series.weekly] {
                windows.retain(|seen| seen.resets_at >= now - KEEP_MS);
            }
        }
        self.kept
            .series
            .retain(|_, series| !series.five_hour.is_empty() || !series.weekly.is_empty());
        self.kept.version = VERSION;
        self.saved_at = now;
        self.dirty = write_private_json(&self.file, &self.kept, MAX_BYTES).is_err();
        !self.dirty
    }

    /// Opens what was kept, and adds what was seen since to it.
    fn open_again(&mut self) {
        let found = read_own_file(&self.file, MAX_BYTES, |kept: &Kept| kept.version == VERSION);
        self.shut = found == OwnFile::Shut;
        let OwnFile::Read(kept) = found else {
            return;
        };
        for (name, mut series) in std::mem::replace(&mut self.kept, kept).series {
            for length in [Length::FiveHours, Length::Week] {
                for seen in std::mem::take(series.of(length)) {
                    self.add(&name, length, seen);
                }
            }
        }
    }

    /// The accounts' weeks in a range, and when Codex's and Antigravity's limits were full.
    pub fn history(&self, input: &LimitHistoryInput<'_>) -> LimitHistory {
        let today = local_date(input.now, input.zone);
        let first = shift_date(&today, 1.0 - f64::from(input.range));
        let from = wall_time(&first, "00:00", input.zone)
            .unwrap_or(input.now - f64::from(input.range) * DAY_MS);
        let mut history = LimitHistory {
            from: iso(from),
            ..LimitHistory::default()
        };
        for account in input.accounts {
            let agent = match account.provider {
                Some(AccountProvider::Codex) => Some(TokenAgent::Codex),
                Some(AccountProvider::Antigravity) => Some(TokenAgent::Antigravity),
                _ => None,
            };
            if input.account_id.is_some_and(|id| id != account.id)
                || input
                    .agent
                    .is_some_and(|only| only != agent.unwrap_or(TokenAgent::Claude))
            {
                continue;
            }
            for (pool, series) in self.series_of(account) {
                let weeks = spans(&series.weekly, Length::Week, input.now);
                let shown: Vec<&Span> = weeks.iter().filter(|week| week.to > from).collect();
                if agent.is_some() {
                    let five = spans(&series.five_hour, Length::FiveHours, input.now);
                    for (kind, spans) in [
                        (LimitHitKind::FiveHour, &five),
                        (LimitHitKind::Weekly, &weeks),
                    ] {
                        history.hits.extend(spans.iter().filter_map(|span| {
                            let at = span.full_at.filter(|at| *at >= from)?;
                            Some(StatisticsHit {
                                account_id: Some(account.id.clone()),
                                former: None,
                                name: account.name.clone(),
                                pool: pool.clone(),
                                kind,
                                at: iso(at),
                                until: (!span.open).then(|| iso(span.to.max(at))),
                            })
                        }));
                    }
                }
                if shown.is_empty() {
                    continue;
                }
                let done: Vec<f64> = shown
                    .iter()
                    .filter(|week| !week.open && !week.only_full)
                    .map(|week| week.percent)
                    .collect();
                history.weekly.push(WeeklyLimits {
                    account_id: account.id.clone(),
                    agent,
                    name: account.name.clone(),
                    pool,
                    average: (!done.is_empty())
                        .then(|| (done.iter().sum::<f64>() / done.len() as f64).round()),
                    weeks: shown.into_iter().map(Span::week).collect(),
                });
            }
        }
        history
            .hits
            .sort_by(|a, b| date_parse(&b.at).total_cmp(&date_parse(&a.at)));
        history
    }

    /// What was kept of an account's limits: one series, or one for each of its pools.
    fn series_of(&self, account: &Account) -> Vec<(Option<String>, &Series)> {
        if account.provider == Some(AccountProvider::Antigravity) {
            let of = pools_of(account);
            return self
                .kept
                .series
                .iter()
                .filter_map(|(key, series)| Some((Some(key.strip_prefix(&of)?.to_owned()), series)))
                .collect();
        }
        let key = match account.provider {
            None | Some(AccountProvider::Claude) => history_identity(account),
            Some(_) => codex_series(account),
        };
        key.and_then(|key| self.kept.series.get(&key))
            .map(|series| (None, series))
            .into_iter()
            .collect()
    }
}

fn codex_series(account: &Account) -> Option<String> {
    let id = account.auth.as_ref()?.account_uuid.as_ref()?;
    (account.provider == Some(AccountProvider::Codex) && !id.is_empty())
        .then(|| format!("codex:{id}"))
}

fn pools_of(account: &Account) -> String {
    format!("antigravity:{}:", account.id)
}

/// A window with the time it took up.
struct Span {
    from: f64,
    to: f64,
    percent: f64,
    full_at: Option<f64>,
    /// It was full when it was first seen: nothing else is known of it.
    only_full: bool,
    open: bool,
}

impl Span {
    fn week(&self) -> LimitWeek {
        LimitWeek {
            from: iso(self.from),
            to: iso(self.to),
            percent: self.percent,
            full_at: self.full_at.map(iso),
            open: self.open.then_some(true),
        }
    }
}

/// The windows in time order. One began its length before its reset, and ended there, or where
/// the next one began: a provider may start a new one early, as at a change of plan.
fn spans(windows: &[Seen], length: Length, now: f64) -> Vec<Span> {
    let mut windows: Vec<&Seen> = windows.iter().collect();
    windows.sort_by(|a, b| a.from.total_cmp(&b.from));
    let start = |seen: &Seen| (seen.resets_at - length.ms()).min(seen.from);
    let mut spans: Vec<Span> = Vec::new();
    for (i, seen) in windows.iter().enumerate() {
        let next = windows.get(i + 1).map_or(f64::INFINITY, |next| start(next));
        // Never before it was last seen.
        let to = seen.resets_at.min(next.max(seen.to));
        spans.push(Span {
            from: start(seen).max(spans.last().map_or(f64::NEG_INFINITY, |last| last.to)),
            to,
            percent: seen.percent,
            full_at: seen.full_at,
            only_full: seen.full_at == Some(seen.from),
            open: to > now,
        });
    }
    spans
}
