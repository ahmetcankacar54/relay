//! What Relay keeps of every account's limit windows, and the look back the Limits page takes.

#[path = "common/shared_views.rs"]
mod helpers;

use std::path::Path;
use std::sync::{Arc, Mutex};

use helpers::{from_json, named, to_json};
use relay_core::limit_windows::{LimitHistory, LimitHistoryInput, LimitWindows};
use relay_core::shared::token_usage_view::TokenAgent;
use relay_core::shared::types::js::{date_parse, iso};
use relay_core::shared::types::{Account, AccountUsage};
use relay_core::shared::usage_rollups::UsageRollups;
use relay_core::shared::usage_statistics::{UsageSample, history_identity};
use relay_core::token_ledger::LimitReading;
use serde_json::{Value, json};

const NOW: &str = "2026-12-20T12:00:00.000Z";
const WEEK: f64 = 10_080.0;
const FIVE_HOURS: f64 = 300.0;

fn claude() -> Account {
    let mut account = named("ann", "Ann", "pro");
    account.auth = Some(from_json(json!({ "loggedIn": true, "checkedAt": NOW,
        "accountUuid": "ann-uuid", "orgId": "ann-org" })));
    account
}

fn other(id: &str, name: &str, provider: &str, uuid: Option<&str>) -> Account {
    let mut account = named(id, name, "unknown");
    account.provider = Some(from_json(json!(provider)));
    account.auth = Some(from_json(json!({ "loggedIn": true, "checkedAt": NOW,
        "accountUuid": uuid })));
    account
}

fn accounts() -> Vec<Account> {
    vec![
        claude(),
        other("cod", "Codex", "codex", Some("gpt-1")),
        other("agy", "Antigravity", "antigravity", None),
    ]
}

struct Fx {
    dir: tempfile::TempDir,
    now: Arc<Mutex<f64>>,
}

impl Fx {
    fn new() -> Self {
        Fx {
            dir: tempfile::tempdir().unwrap(),
            now: Arc::new(Mutex::new(date_parse(NOW))),
        }
    }
    fn file(&self) -> std::path::PathBuf {
        self.dir.path().join("limit-windows.json")
    }
    fn windows(&self) -> LimitWindows {
        let now = Arc::clone(&self.now);
        LimitWindows::with_clock(self.file(), move || *now.lock().unwrap())
    }
    fn at(&self, time: &str) {
        *self.now.lock().unwrap() = date_parse(time);
    }
}

fn reading(at: &str, minutes: f64, percent: f64, resets_at: &str) -> LimitReading {
    LimitReading {
        account: "gpt-1".into(),
        at: date_parse(at),
        minutes,
        percent,
        resets_at: date_parse(resets_at),
    }
}

fn look(windows: &LimitWindows, range: u32) -> LimitHistory {
    look_at(windows, range, None, None)
}

fn look_at(
    windows: &LimitWindows,
    range: u32,
    account_id: Option<&str>,
    agent: Option<TokenAgent>,
) -> LimitHistory {
    windows.history(&LimitHistoryInput {
        accounts: &accounts(),
        range,
        account_id,
        agent,
        zone: "UTC",
        now: date_parse(NOW),
    })
}

/// Name, pool, average, and each week as `from – to percent` with `!` when full and `…` while open.
fn weeks(history: &LimitHistory) -> Vec<String> {
    history
        .weekly
        .iter()
        .map(|row| {
            let weeks: Vec<String> = row
                .weeks
                .iter()
                .map(|week| {
                    let day = |time: &str| time[5..16].replace('T', " ");
                    let full = if week.full_at.is_some() { "!" } else { "" };
                    let open = if week.open == Some(true) { "…" } else { "" };
                    format!(
                        "{}–{} {}{full}{open}",
                        day(&week.from),
                        day(&week.to),
                        week.percent
                    )
                })
                .collect();
            let pool = row
                .pool
                .as_ref()
                .map(|p| format!(" · {p}"))
                .unwrap_or_default();
            let average = row.average.map(|a| format!(" ({a})")).unwrap_or_default();
            format!("{}{pool}{average}: {}", row.name, weeks.join(", "))
        })
        .collect()
}

#[test]
fn a_week_is_known_by_its_reset_whatever_order_its_readings_come_in() {
    let fx = Fx::new();
    let mut windows = fx.windows();
    let readings = [
        reading(
            "2026-12-10T10:00:00.000Z",
            WEEK,
            60.0,
            "2026-12-16T08:00:03.000Z",
        ),
        reading(
            "2026-12-09T09:00:00.000Z",
            WEEK,
            20.0,
            "2026-12-16T08:00:00.000Z",
        ),
        reading(
            "2026-12-12T10:00:00.000Z",
            WEEK,
            100.0,
            "2026-12-16T08:00:01.000Z",
        ),
        reading(
            "2026-12-11T10:00:00.000Z",
            WEEK,
            100.0,
            "2026-12-16T08:00:01.000Z",
        ),
        reading(
            "2026-12-17T10:00:00.000Z",
            WEEK,
            30.0,
            "2026-12-24T09:00:00.000Z",
        ),
        // Nothing used yet, already reset, of another length, and from tomorrow.
        reading(
            "2026-12-18T10:00:00.000Z",
            WEEK,
            0.0,
            "2026-12-25T10:00:00.000Z",
        ),
        reading(
            "2026-12-18T10:00:00.000Z",
            WEEK,
            50.0,
            "2026-12-18T09:00:00.000Z",
        ),
        reading(
            "2026-12-18T10:00:00.000Z",
            1_440.0,
            50.0,
            "2026-12-19T09:00:00.000Z",
        ),
        reading(
            "2026-12-21T10:00:00.000Z",
            WEEK,
            90.0,
            "2026-12-24T09:00:00.000Z",
        ),
    ];
    windows.take_readings(&readings);
    windows.take_readings(&readings);
    let history = look(&windows, 30);
    assert_eq!(history.from, "2026-11-21T00:00:00.000Z");
    assert_eq!(
        weeks(&history),
        ["Codex (100): 12-09 08:00–12-16 08:00 100!, 12-17 09:00–12-24 09:00 30…"]
    );
    assert_eq!(
        history.weekly[0].weeks[0].full_at.as_deref(),
        Some("2026-12-11T10:00:00.000Z")
    );
    // Seven days: the week that ended on the 16th still reaches into them.
    assert_eq!(look(&windows, 7).weekly[0].weeks.len(), 2);
}

#[test]
fn a_week_the_provider_cut_short_ends_where_the_next_one_began() {
    let fx = Fx::new();
    let mut windows = fx.windows();
    windows.take_readings(&[
        reading(
            "2026-12-14T02:03:00.000Z",
            WEEK,
            5.0,
            "2026-12-21T02:00:00.000Z",
        ),
        reading(
            "2026-12-15T01:46:00.000Z",
            WEEK,
            24.0,
            "2026-12-21T02:00:00.000Z",
        ),
        reading(
            "2026-12-15T08:42:00.000Z",
            WEEK,
            1.0,
            "2026-12-22T08:42:00.000Z",
        ),
        reading(
            "2026-12-19T00:13:00.000Z",
            WEEK,
            88.0,
            "2026-12-22T08:42:00.000Z",
        ),
    ]);
    assert_eq!(
        weeks(&look(&windows, 30)),
        ["Codex (24): 12-14 02:00–12-15 08:42 24, 12-15 08:42–12-22 08:42 88…"]
    );
}

#[test]
fn a_reading_of_each_kind_of_account_is_kept_and_only_a_good_one() {
    let fx = Fx::new();
    let mut windows = fx.windows();
    let list = accounts();
    let read = |id: &str, more: Value| -> AccountUsage {
        let mut usage = json!({ "accountId": id, "status": "ready", "stale": false,
            "checkedAt": "2026-12-20T11:00:00.000Z" });
        for (key, value) in more.as_object().unwrap() {
            usage[key] = value.clone();
        }
        from_json(usage)
    };
    let week =
        |percent: f64| json!({ "usedPercent": percent, "resetsAt": "2026-12-23T00:00:00.000Z" });
    let five = json!({ "usedPercent": 100, "resetsAt": "2026-12-20T13:00:00.000Z" });
    windows.observe(
        &list[0],
        &read("ann", json!({ "sevenDay": week(40.0), "fiveHour": five })),
    );
    windows.observe(
        &list[1],
        &read("cod", json!({ "sevenDay": week(50.0), "fiveHour": five })),
    );
    windows.observe(&list[2], &read("agy", json!({ "fiveHour": five, "modelWindows": [
        { "key": "a", "label": "Gemini", "period": "seven_day", "usedPercent": 60, "resetsAt": "2026-12-23T00:00:00.000Z" },
        { "key": "b", "label": "Gemini", "period": "five_hour", "usedPercent": 100, "resetsAt": "2026-12-20T14:00:00.000Z" },
        { "key": "c", "label": "Claude & GPT", "period": "seven_day", "usedPercent": 70, "resetsAt": "2026-12-23T00:00:00.000Z" },
        { "key": "d", "label": "Odd", "usedPercent": 80, "resetsAt": "2026-12-23T00:00:00.000Z" } ] })));
    let kept = [
        "Ann: 12-16 00:00–12-23 00:00 40…",
        "Codex: 12-16 00:00–12-23 00:00 50…",
        "Antigravity · Gemini: 12-16 00:00–12-23 00:00 60…",
        "Antigravity · Claude & GPT: 12-16 00:00–12-23 00:00 70…",
    ];
    assert_eq!(weeks(&look(&windows, 30)), kept);
    // A reading that failed, or an old one shown again, says nothing new.
    for bad in [
        json!({ "stale": true }),
        json!({ "issue": "expired" }),
        json!({ "status": "error" }),
    ] {
        let mut bad = bad;
        bad["sevenDay"] = week(99.0);
        windows.observe(&list[0], &read("ann", bad.clone()));
        windows.observe(&list[1], &read("cod", bad));
    }
    let history = look(&windows, 30);
    assert_eq!(weeks(&history), kept);
    // The usage history has Claude's hits; these are the others', newest first.
    let hits: Vec<Value> = history.hits.iter().map(to_json).collect();
    let hit = |id: &str, name: &str, pool: Option<&str>| {
        let mut hit = json!({ "accountId": id, "name": name });
        if let Some(pool) = pool {
            hit["pool"] = json!(pool);
        }
        hit["kind"] = json!("five-hour");
        hit["at"] = json!("2026-12-20T11:00:00.000Z");
        hit
    };
    assert_eq!(
        hits,
        [
            hit("cod", "Codex", None),
            hit("agy", "Antigravity", Some("Gemini"))
        ]
    );
    // One account's, or one agent's.
    assert_eq!(weeks(&look_at(&windows, 30, Some("cod"), None)), kept[1..2]);
    let agent = |agent| weeks(&look_at(&windows, 30, None, Some(agent)));
    assert_eq!(agent(TokenAgent::Claude), kept[..1]);
    assert_eq!(agent(TokenAgent::Codex), kept[1..2]);
    assert_eq!(agent(TokenAgent::Antigravity), kept[2..]);
}

#[test]
fn a_limit_was_full_until_it_was_reset_or_a_new_one_began() {
    let fx = Fx::new();
    let mut windows = fx.windows();
    windows.take_readings(&[
        reading(
            "2026-12-13T20:18:00.000Z",
            FIVE_HOURS,
            40.0,
            "2026-12-14T01:18:00.000Z",
        ),
        reading(
            "2026-12-13T21:19:00.000Z",
            FIVE_HOURS,
            100.0,
            "2026-12-14T01:18:00.000Z",
        ),
        reading(
            "2026-12-14T01:59:00.000Z",
            FIVE_HOURS,
            100.0,
            "2026-12-14T06:20:00.000Z",
        ),
        reading(
            "2026-12-14T02:03:00.000Z",
            FIVE_HOURS,
            1.0,
            "2026-12-14T07:03:00.000Z",
        ),
    ]);
    let hits: Vec<(String, Option<String>)> = look(&windows, 30)
        .hits
        .into_iter()
        .map(|hit| (hit.at, hit.until))
        .collect();
    assert_eq!(
        hits,
        [
            (
                "2026-12-14T01:59:00.000Z".into(),
                Some("2026-12-14T02:03:00.000Z".into())
            ),
            (
                "2026-12-13T21:19:00.000Z".into(),
                Some("2026-12-14T01:18:00.000Z".into())
            ),
        ]
    );
}

#[test]
fn claudes_past_weeks_come_from_the_usage_history_once() {
    let fx = Fx::new();
    let mut windows = fx.windows();
    assert!(windows.is_new());
    let identity = history_identity(&claude()).unwrap();
    let sample = |at: &str, percent: f64| -> UsageSample {
        from_json(
            json!({ "accountId": "ann", "identity": identity, "checkedAt": at,
            "sevenDay": { "usedPercent": percent, "resetsAt": "2026-12-19T00:00:00.000Z" } }),
        )
    };
    let rollups: UsageRollups = from_json(
        json!({ "version": 2, "hours": {}, "windows": {}, "last": {},
        "hits": [
            { "identity": identity, "kind": "weekly", "at": "2026-11-30T22:00:00.000Z", "resetAt": "2026-12-03T07:00:00.000Z" },
            { "identity": identity, "kind": "five-hour", "at": "2026-12-01T22:00:00.000Z", "resetAt": "2026-12-02T01:00:00.000Z" },
            { "identity": identity, "kind": "weekly", "at": "2026-12-01T22:00:00.000Z" } ] }),
    );
    windows.take_past(
        &[
            sample("2026-12-13T10:00:00.000Z", 20.0),
            sample("2026-12-18T10:00:00.000Z", 77.0),
        ],
        Some(&rollups),
    );
    let past = ["Ann (77): 11-26 07:00–12-03 07:00 100!, 12-12 00:00–12-19 00:00 77"];
    assert_eq!(weeks(&look(&windows, 30)), past);
    windows.save_when_due();
    let again = fx.windows();
    assert!(!again.is_new());
    assert_eq!(weeks(&look(&again, 30)), past);
}

#[test]
fn it_is_saved_at_most_every_ten_minutes_and_forgets_after_a_hundred_days() {
    let fx = Fx::new();
    let written = |file: &Path| std::fs::read_to_string(file).ok();
    let mut windows = fx.windows();
    windows.save_when_due();
    assert_eq!(written(&fx.file()), None);
    windows.take_readings(&[reading(
        "2026-12-19T10:00:00.000Z",
        WEEK,
        10.0,
        "2026-12-24T09:00:00.000Z",
    )]);
    windows.save_when_due();
    let first = written(&fx.file()).unwrap();
    windows.take_readings(&[reading(
        "2026-12-20T10:00:00.000Z",
        WEEK,
        20.0,
        "2026-12-24T09:00:00.000Z",
    )]);
    fx.at("2026-12-20T12:09:00.000Z");
    windows.save_when_due();
    assert_eq!(written(&fx.file()).unwrap(), first);
    fx.at("2026-12-20T12:10:00.000Z");
    windows.save_when_due();
    assert_ne!(written(&fx.file()).unwrap(), first);
    // A hundred days after its reset.
    fx.at(&iso(
        date_parse("2026-12-24T09:00:00.000Z") + 101.0 * 86_400_000.0
    ));
    windows.take_readings(&[reading(
        "2027-04-04T08:00:00.000Z",
        FIVE_HOURS,
        5.0,
        "2027-04-04T12:00:00.000Z",
    )]);
    windows.save_when_due();
    let saved: Value = serde_json::from_str(&written(&fx.file()).unwrap()).unwrap();
    assert_eq!(saved["series"]["codex:gpt-1"]["weekly"], json!([]));
    assert_eq!(
        saved["series"]["codex:gpt-1"]["fiveHour"][0]["percent"],
        json!(5)
    );
    // A file that cannot be read starts anew.
    std::fs::write(fx.file(), "{").unwrap();
    assert!(fx.windows().is_new());
}

#[test]
fn a_range_counts_days_on_the_calendar_also_where_the_clocks_changed() {
    let fx = Fx::new();
    let windows = fx.windows();
    let from = |now: &str, range: u32, zone: &str| {
        let input = LimitHistoryInput {
            accounts: &accounts(),
            range,
            account_id: None,
            agent: None,
            zone,
            now: date_parse(now),
        };
        windows.history(&input).from
    };
    // Half past midnight on the 9th in New York, a day after its clocks went forward: from the
    // 3rd on, which began at 5 o'clock in UTC.
    assert_eq!(
        from("2026-03-09T04:30:00.000Z", 7, "America/New_York"),
        "2026-03-03T05:00:00.000Z"
    );
}

#[test]
fn a_saved_look_back_that_makes_no_sense_is_set_aside_and_one_that_is_shut_is_not_written_over() {
    let fx = Fx::new();
    let read = reading(
        "2026-12-19T12:00:00.000Z",
        WEEK,
        40.0,
        "2026-12-24T12:00:00.000Z",
    );
    let later = r#"{"version":2,"series":[]}"#;
    std::fs::write(fx.file(), later).unwrap();
    let mut windows = fx.windows();
    assert!(windows.is_new());
    windows.take_readings(std::slice::from_ref(&read));
    windows.save();
    let aside = std::fs::read_dir(fx.dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().ends_with(".set-aside"))
        .unwrap();
    assert_eq!(std::fs::read_to_string(aside).unwrap(), later);
    assert_eq!(look(&fx.windows(), 30).weekly.len(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let saved = std::fs::read(fx.file()).unwrap();
        let allow = |mode| std::fs::set_permissions(fx.file(), PermissionsExt::from_mode(mode));
        allow(0o000).unwrap();
        // An administrator reads it all the same.
        if std::fs::read(fx.file()).is_err() {
            let mut windows = fx.windows();
            assert!(!windows.is_new());
            let fuller = LimitReading {
                percent: 90.0,
                at: read.at + 60_000.0,
                ..read
            };
            windows.take_readings(&[fuller]);
            assert!(!windows.save());
            allow(0o600).unwrap();
            assert_eq!(std::fs::read(fx.file()).unwrap(), saved);
            // Opened again, what was seen meanwhile joins what was kept.
            assert!(windows.save());
            let history = look(&fx.windows(), 30);
            assert_eq!(weeks(&history), ["Codex: 12-17 12:00–12-24 12:00 90…"]);
        }
    }
}
