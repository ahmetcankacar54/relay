//! The ledger of Codex's and Antigravity's tokens, over made-up logs laid out like theirs.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use relay_core::fs_util::set_times;
use relay_core::shared::types::js::{date_parse, iso};
use relay_core::token_ledger::{
    AgentTokenLedger, AgentTokenLedgerOptions, Look, SignedIn, SignedInNow, TokenCounts,
    read_agent_ledger,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use tempfile::TempDir;

const NOW: &str = "2026-12-20T12:00:00.000Z";
const MINUTE: f64 = 60_000.0;
const DAY: f64 = 86_400_000.0;

/// A made-up home folder with a ledger beside it, on a clock the test moves.
struct Fx {
    dir: TempDir,
    now: Arc<Mutex<f64>>,
    zone: Arc<Mutex<String>>,
}

impl Fx {
    fn new() -> Self {
        Fx {
            dir: tempfile::tempdir().unwrap(),
            now: Arc::new(Mutex::new(date_parse(NOW))),
            zone: Arc::new(Mutex::new("UTC".into())),
        }
    }

    fn pass_time(&self, ms: f64) {
        *self.now.lock().unwrap() += ms;
    }

    /// Someone seen signed in now.
    fn look(&self, who: SignedIn) -> Look {
        Look {
            at: *self.now.lock().unwrap(),
            who,
        }
    }

    fn codex(&self) -> PathBuf {
        self.dir.path().join("codex")
    }

    fn google(&self) -> PathBuf {
        self.dir.path().join("google")
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("data").join("agent-token-ledger.json")
    }

    fn ledger(&self) -> AgentTokenLedger {
        self.ledger_with(None)
    }

    /// A ledger whose clock also moves by `step` every time it is read, for a small budget.
    fn ledger_with(&self, step: Option<f64>) -> AgentTokenLedger {
        let (now, zone) = (Arc::clone(&self.now), Arc::clone(&self.zone));
        fs::create_dir_all(self.dir.path().join("data")).unwrap();
        AgentTokenLedger::new(AgentTokenLedgerOptions {
            file: self.file(),
            codex: Some(self.codex()),
            antigravity: Some(self.google()),
            zone: Box::new(move || zone.lock().unwrap().clone()),
            now: Some(Box::new(move || {
                let mut now = now.lock().unwrap();
                *now += step.unwrap_or(0.0);
                *now
            })),
            budget_ms: step.map(|_| 0.0),
        })
    }

    /// Writes a session log that `account` opened at `at`.
    fn session(&self, id: &str, at: &str, account: Option<&str>, lines: &[Value]) -> PathBuf {
        self.session_on("openai", id, at, account, lines)
    }

    /// The same, on the models of `provider`.
    fn session_on(
        &self,
        provider: &str,
        id: &str,
        at: &str,
        account: Option<&str>,
        lines: &[Value],
    ) -> PathBuf {
        let folder = self.codex().join("sessions").join("2026").join("12");
        let folder = folder.join(&at[8..10]);
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join(format!("rollout-{}-{id}.jsonl", at[..19].replace(':', "-")));
        let meta = json!({ "timestamp": at, "ordinal": 0, "type": "session_meta", "payload": {
            "id": id, "timestamp": at, "creator_account_id": account, "model_provider": provider,
            "cwd": "/private/secret-project", "base_instructions": "a secret of the owner's" } });
        let text: String = std::iter::once(&meta)
            .chain(lines)
            .map(|line| format!("{line}\n"))
            .collect();
        self.write(&file, &text);
        file
    }

    fn write(&self, file: &Path, text: &str) {
        fs::write(file, text).unwrap();
        self.touch(file);
    }

    fn touch(&self, file: &Path) {
        let now = UNIX_EPOCH + Duration::from_millis(*self.now.lock().unwrap() as u64);
        set_times(file, now).unwrap();
    }

    fn append(&self, file: &Path, line: &Value) {
        let text = fs::read_to_string(file).unwrap();
        self.write(file, &format!("{text}{line}\n"));
    }

    fn conversation(&self, name: &str) -> PathBuf {
        let folder = self.google().join("antigravity-cli").join("conversations");
        fs::create_dir_all(&folder).unwrap();
        folder.join(format!("{name}.db"))
    }
}

fn model(name: &str) -> Value {
    json!({ "timestamp": NOW, "ordinal": 1, "type": "turn_context",
        "payload": { "model": name, "user_instructions": "a secret of the owner's" } })
}

/// A `token_count` line: the session so far and its last answer, as input, cached and output.
fn count(at: &str, total: [u64; 3], last: [u64; 3]) -> Value {
    let usage = |[input, cached, output]: [u64; 3]| {
        json!({ "input_tokens": input, "cached_input_tokens": cached,
            "cache_write_input_tokens": 0, "output_tokens": output,
            "reasoning_output_tokens": 0, "total_tokens": input + output })
    };
    json!({ "timestamp": at, "ordinal": 9, "type": "event_msg", "payload": { "type": "token_count",
        "info": { "total_token_usage": usage(total), "last_token_usage": usage(last) },
        "rate_limits": { "limit_id": "codex", "primary": { "used_percent": 40.0,
            "window_minutes": 10080, "resets_at": 1_798_286_400 }, "secondary": null } } })
}

fn finish(ledger: &mut AgentTokenLedger, signed_in: &SignedInNow) -> usize {
    (1..500)
        .find(|_| ledger.tick(signed_in).unwrap().complete)
        .expect("a pass that ends")
}

/// Codex signed in with the ChatGPT account `id`, seen now.
fn chatgpt(fx: &Fx, id: &str) -> SignedInNow {
    SignedInNow {
        codex: fx.look(SignedIn::Account(id.into())),
        ..SignedInNow::default()
    }
}

fn read(
    fx: &Fx,
    ledger: &mut AgentTokenLedger,
    account: &str,
) -> Vec<(String, String, String, [f64; 4], f64)> {
    finish(ledger, &chatgpt(fx, account));
    rows(ledger)
}

/// Date, whose, model, input / output / cache writes / cached, answers.
fn rows(ledger: &AgentTokenLedger) -> Vec<(String, String, String, [f64; 4], f64)> {
    let mut rows = Vec::new();
    for (date, by_who) in ledger.snapshot().days {
        for (who, by_model) in by_who {
            for (model, c) in by_model {
                let TokenCounts {
                    input,
                    output,
                    cache_write,
                    cache_read,
                    ..
                } = c;
                let used = [input, output, cache_write, cache_read];
                rows.push((date.clone(), who.clone(), model, used, c.responses));
            }
        }
    }
    rows.sort_by(|a, b| (&a.0, &a.1, &a.2).cmp(&(&b.0, &b.1, &b.2)));
    rows
}

fn row(
    date: &str,
    who: &str,
    model: &str,
    used: [f64; 4],
    answers: f64,
) -> (String, String, String, [f64; 4], f64) {
    (date.into(), who.into(), model.into(), used, answers)
}

#[test]
fn an_answer_counts_for_the_account_signed_in_when_it_came_not_for_the_one_that_opened_the_session()
{
    let fx = Fx::new();
    // `a` opens a session and goes on in it after the sign-in changed to `b`.
    fx.session(
        "one",
        "2026-12-18T10:00:00.000Z",
        Some("a"),
        &[
            model("gpt-6.3-astra"),
            count("2026-12-18T10:05:00.000Z", [100, 40, 10], [100, 40, 10]),
            count("2026-12-19T10:05:00.000Z", [400, 240, 30], [300, 200, 20]),
            count("2026-12-19T10:05:01.000Z", [400, 240, 30], [300, 200, 20]),
        ],
    );
    fx.session("two", "2026-12-18T11:00:00.000Z", Some("a"), &[]);
    fx.session(
        "three",
        "2026-12-19T10:00:00.000Z",
        Some("b"),
        &[
            model("gpt-6.2-sol"),
            count("2026-12-19T10:01:00.000Z", [50, 0, 5], [50, 0, 5]),
        ],
    );
    // Between the last sighting of `a` and the first of `b`: likely still `a`.
    fx.session(
        "four",
        "2026-12-18T09:00:00.000Z",
        Some("a"),
        &[
            model("gpt-6.3-astra"),
            count("2026-12-18T12:00:00.000Z", [7, 0, 1], [7, 0, 1]),
        ],
    );
    let mut ledger = fx.ledger();
    assert_eq!(
        read(&fx, &mut ledger, "b"),
        [
            row(
                "2026-12-18",
                "codex-est:a",
                "gpt-6.3-astra",
                [7.0, 1.0, 0.0, 0.0],
                1.0
            ),
            row(
                "2026-12-18",
                "codex:a",
                "gpt-6.3-astra",
                [60.0, 10.0, 0.0, 40.0],
                1.0
            ),
            row(
                "2026-12-19",
                "codex:b",
                "gpt-6.2-sol",
                [50.0, 5.0, 0.0, 0.0],
                1.0
            ),
            row(
                "2026-12-19",
                "codex:b",
                "gpt-6.3-astra",
                [100.0, 20.0, 0.0, 200.0],
                1.0
            ),
        ]
    );
    // What the limits stood at is told only for an account that is certain.
    let limits = ledger.limits().to_vec();
    let accounts: Vec<&str> = limits.iter().map(|l| l.account.as_str()).collect();
    assert_eq!(accounts, ["a", "b", "b", "b"]);
    assert_eq!((limits[0].percent, limits[0].minutes), (40.0, 10_080.0));
    assert_eq!(iso(limits[0].resets_at), "2026-12-26T12:00:00.000Z");
    // The logs are not read again, so they stay until they are saved elsewhere, over a restart too.
    let mut again = fx.ledger();
    assert_eq!(again.limits(), limits);
    again.limits_kept(3);
    finish(&mut again, &chatgpt(&fx, "b"));
    assert_eq!(fx.ledger().limits(), &limits[3..]);
    let days = ledger.snapshot().days;
    let astra = &days.get("2026-12-19").unwrap().get("codex:b").unwrap();
    let cost = astra.get("gpt-6.3-astra").unwrap().cost.unwrap();
    assert!((cost - (100.0 * 8.0 + 200.0 * 0.4 + 20.0 * 40.0) / 1e6).abs() < 1e-12);
}

#[test]
fn relays_own_look_at_the_sign_in_tells_a_change_no_new_session_shows() {
    let fx = Fx::new();
    let log = fx.session(
        "one",
        "2026-12-20T11:00:00.000Z",
        Some("a"),
        &[model("gpt-6.3-astra")],
    );
    let mut ledger = fx.ledger();
    finish(&mut ledger, &chatgpt(&fx, "b"));
    fx.pass_time(5.0 * MINUTE);
    fx.append(
        &log,
        &count("2026-12-20T12:04:00.000Z", [10, 0, 1], [10, 0, 1]),
    );
    finish(&mut ledger, &chatgpt(&fx, "b"));
    assert_eq!(
        rows(&ledger),
        [row(
            "2026-12-20",
            "codex:b",
            "gpt-6.3-astra",
            [10.0, 1.0, 0.0, 0.0],
            1.0
        )]
    );
}

#[test]
fn a_look_counts_also_when_its_tick_ended_before_every_log_was_met() {
    let fx = Fx::new();
    let log = fx.session(
        "one",
        "2026-12-20T11:00:00.000Z",
        Some("a"),
        &[model("gpt-6.3-astra")],
    );
    // One step a tick: the first only meets the log.
    let mut ledger = fx.ledger_with(Some(1.0));
    assert!(!ledger.tick(&chatgpt(&fx, "b")).unwrap().complete);
    fx.append(
        &log,
        &count("2026-12-20T12:00:01.000Z", [10, 0, 1], [10, 0, 1]),
    );
    fx.pass_time(2_000.0);
    finish(&mut ledger, &chatgpt(&fx, "b"));
    assert_eq!(
        rows(&ledger),
        [row(
            "2026-12-20",
            "codex:b",
            "gpt-6.3-astra",
            [10.0, 1.0, 0.0, 0.0],
            1.0
        )]
    );
}

#[test]
fn a_scan_in_small_steps_a_restart_and_an_archived_log_count_everything_once() {
    let fx = Fx::new();
    let mut logs = Vec::new();
    for i in 0..5 {
        let at = format!("2026-12-1{i}T10:00:00.000Z");
        logs.push(fx.session(
            &format!("s{i}"),
            &at,
            Some("a"),
            &[
                model("gpt-6.3-astra"),
                count(&at, [10, 0, 1], [10, 0, 1]),
                count(&at, [30, 0, 3], [20, 0, 2]),
            ],
        ));
    }
    // A budget of nothing: one step a tick.
    let mut ledger = fx.ledger_with(Some(20.0 * MINUTE / 1_000.0));
    for _ in 0..7 {
        assert!(!ledger.tick(&SignedInNow::default()).unwrap().complete);
    }
    let progress = ledger.snapshot().progress;
    assert!(progress.scanned_bytes > 0.0 && progress.scanned_bytes < progress.total_bytes);
    // Whatever was not saved is counted again, and only that.
    drop(ledger);
    let mut ledger = fx.ledger();
    let all = read(&fx, &mut ledger, "a");
    assert_eq!(all.len(), 5);
    assert!(
        all.iter()
            .all(|r| r.3 == [30.0, 3.0, 0.0, 0.0] && r.4 == 2.0),
        "{all:?}"
    );
    // Archived, a log moves to another folder; it is read on, not again.
    let archive = fx.codex().join("archived_sessions");
    fs::create_dir_all(&archive).unwrap();
    let moved = archive.join(logs[4].file_name().unwrap());
    fs::rename(&logs[4], &moved).unwrap();
    fx.append(
        &moved,
        &count("2026-12-14T11:00:00.000Z", [36, 0, 4], [6, 0, 1]),
    );
    let mut ledger = fx.ledger();
    let all = read(&fx, &mut ledger, "a");
    assert_eq!(
        all[4],
        row(
            "2026-12-14",
            "codex:a",
            "gpt-6.3-astra",
            [36.0, 4.0, 0.0, 0.0],
            3.0
        )
    );
    // A log cut short is left alone, and so is what was counted.
    fx.write(&moved, "{}\n");
    let mut ledger = fx.ledger();
    assert_eq!(read(&fx, &mut ledger, "a"), all);
    // The same counts for a reader that never counts.
    assert_eq!(
        read_agent_ledger(&fx.file()).unwrap().unwrap().days,
        ledger.snapshot().days
    );
}

#[test]
fn what_codex_used_on_an_api_key_or_on_another_companys_model_is_no_certain_accounts() {
    let fx = Fx::new();
    let used = |at: &str, n: u64| [model("gpt-6.3-astra"), count(at, [n, 0, 1], [n, 0, 1])];
    let day = |time: &str| format!("2026-12-19T{time}:00.000Z");
    fx.session("one", &day("09:00"), Some("a"), &used(&day("09:01"), 1));
    // Its first line names no account, as with an API key.
    fx.session("key", &day("10:00"), None, &used(&day("10:01"), 20));
    // Relay's gateway may have used another account of its pool; a model on this computer none.
    let (gateway, local) = (day("10:10"), day("10:20"));
    fx.session_on("relay", "pool", &gateway, Some("a"), &used(&gateway, 300));
    fx.session_on("ollama", "local", &local, Some("a"), &used(&local, 4_000));
    fx.session("two", &day("11:00"), Some("a"), &[]);
    let mut ledger = fx.ledger();
    finish(&mut ledger, &chatgpt(&fx, "a"));
    let astra = |date: &str, who: &str, input: f64, answers: f64| {
        row(
            date,
            who,
            "gpt-6.3-astra",
            [input, answers, 0.0, 0.0],
            answers,
        )
    };
    let past = [
        astra("2026-12-19", "codex", 4_000.0, 1.0),
        astra("2026-12-19", "codex-est:a", 320.0, 2.0),
        astra("2026-12-19", "codex:a", 1.0, 1.0),
    ];
    assert_eq!(rows(&ledger), past);
    // Only a certain account's limits are known by it.
    assert_eq!(ledger.limits().len(), 1);
    // The owner changes to an API key: from then on it is no account's.
    fx.pass_time(5.0 * MINUTE);
    let key = SignedInNow {
        codex: fx.look(SignedIn::Another),
        ..SignedInNow::default()
    };
    let now = "2026-12-20T12:05:00.000Z";
    fx.session("later", now, None, &used(now, 5));
    finish(&mut ledger, &key);
    assert_eq!(rows(&ledger)[..3], past);
    assert_eq!(rows(&ledger)[3..], [astra("2026-12-20", "codex", 5.0, 1.0)]);
    assert_eq!(ledger.limits().len(), 1);
}

#[test]
fn an_account_used_in_between_keeps_its_answers_in_a_first_scan_too() {
    let fx = Fx::new();
    let used = |at: &str, n: u64| [model("gpt-6.3-astra"), count(at, [n, 0, 1], [n, 0, 1])];
    let at = |day: u32, time: &str| format!("2026-12-{day}T{time}:00.000Z");
    // `a`, for one session `b`, and `a` again until now.
    fx.session("1", &at(17, "09:00"), Some("a"), &used(&at(17, "11:00"), 1));
    fx.session("2", &at(17, "12:00"), Some("a"), &[]);
    fx.session(
        "3",
        &at(18, "09:00"),
        Some("b"),
        &used(&at(18, "11:00"), 20),
    );
    fx.session(
        "4",
        &at(19, "09:00"),
        Some("a"),
        &used(&at(19, "11:00"), 300),
    );
    let mut ledger = fx.ledger();
    finish(&mut ledger, &chatgpt(&fx, "a"));
    let astra = |date: &str, who: &str, input: f64| {
        row(date, who, "gpt-6.3-astra", [input, 1.0, 0.0, 0.0], 1.0)
    };
    assert_eq!(
        rows(&ledger),
        [
            astra("2026-12-17", "codex:a", 1.0),
            // Between the last sighting of `b` and the next of `a` nobody saw who it was.
            astra("2026-12-18", "codex-est:b", 20.0),
            astra("2026-12-19", "codex:a", 300.0),
        ]
    );
    let accounts: Vec<&str> = ledger.limits().iter().map(|l| l.account.as_str()).collect();
    assert_eq!(accounts, ["a", "a"]);
}

#[test]
fn a_log_that_cannot_be_read_to_its_end_is_read_on_at_the_next_pass() {
    let fx = Fx::new();
    let at = "2026-12-20T11:00:00.000Z";
    let log = fx.session(
        "one",
        at,
        Some("a"),
        &[model("gpt-6.3-astra"), count(at, [10, 0, 1], [10, 0, 1])],
    );
    // A budget of nothing: this tick only finds the log.
    let mut ledger = fx.ledger_with(Some(1.0));
    let me = chatgpt(&fx, "a");
    assert!(!ledger.tick(&me).unwrap().complete);
    // Reading a folder fails, on Windows already when it is opened.
    let kept = log.with_extension("kept");
    fs::rename(&log, &kept).unwrap();
    fs::create_dir(&log).unwrap();
    finish(&mut ledger, &me);
    assert!(rows(&ledger).is_empty());
    fs::remove_dir(&log).unwrap();
    fs::rename(&kept, &log).unwrap();
    finish(&mut ledger, &me);
    assert_eq!(rows(&ledger).len(), 1);
}

#[test]
fn a_saved_ledger_that_cannot_be_opened_or_makes_no_sense_is_never_written_over() {
    let fx = Fx::new();
    let at = "2026-12-20T11:00:00.000Z";
    let log = fx.session(
        "one",
        at,
        Some("a"),
        &[model("gpt-6.3-astra"), count(at, [10, 0, 1], [10, 0, 1])],
    );
    let me = chatgpt(&fx, "a");
    let mut ledger = fx.ledger();
    finish(&mut ledger, &me);
    let counted = rows(&ledger);
    assert_eq!(counted.len(), 1);
    drop(ledger);
    // Only the ledger still knows of it.
    fs::remove_file(&log).unwrap();
    let data = fx.dir.path().join("data");
    let aside = || {
        let names = fs::read_dir(&data).unwrap();
        names
            .map(|entry| entry.unwrap().path())
            .find(|path| path.to_string_lossy().ends_with(".set-aside"))
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let allow = |mode| fs::set_permissions(fx.file(), fs::Permissions::from_mode(mode));
        allow(0o000).unwrap();
        // An administrator reads it all the same.
        if fs::read(fx.file()).is_err() {
            let mut ledger = fx.ledger();
            assert!(ledger.tick(&me).is_err());
            assert!(rows(&ledger).is_empty());
            allow(0o600).unwrap();
            finish(&mut ledger, &me);
            assert_eq!(rows(&ledger), counted);
            assert_eq!(aside(), None);
        }
        allow(0o600).unwrap();
    }
    // One a later Relay wrote.
    let later = r#"{"version":2,"days":"laid out another way"}"#;
    fs::write(fx.file(), later).unwrap();
    let mut ledger = fx.ledger();
    finish(&mut ledger, &me);
    assert!(rows(&ledger).is_empty());
    assert_eq!(fs::read_to_string(aside().unwrap()).unwrap(), later);
}

#[test]
fn tokens_counted_before_their_model_had_a_price_get_one_in_the_day_and_in_its_line() {
    let fx = Fx::new();
    let used = |unpriced: u64| {
        json!({ "input": 1_000_000, "output": 0, "cacheWrite": 0, "cacheRead": 0,
            "responses": 1, "cost": 0, "unpriced": unpriced })
    };
    let slot = json!({ "input": 500_000, "output": 0, "cacheWrite": 0, "cacheRead": 0, "cost": 0 });
    let who = |value: Value| json!({ "2026-12-20": { "codex:a": value } });
    fs::create_dir_all(fx.dir.path().join("data")).unwrap();
    let saved = json!({ "version": 1, "zone": "UTC", "complete": true, "seen": {},
        "days": who(json!({ "gpt-6.3-astra": used(1_000_000), "gpt-7-new": used(1_000_000) })),
        "slots": who(json!({ "40": slot, "41": slot })) });
    fs::write(fx.file(), saved.to_string()).unwrap();
    let snapshot = fx.ledger().snapshot();
    let day = snapshot
        .days
        .get("2026-12-20")
        .unwrap()
        .get("codex:a")
        .unwrap();
    let astra = day.get("gpt-6.3-astra").unwrap();
    assert_eq!(
        (astra.cost, astra.unpriced, astra.cost_estimated),
        (Some(8.0), Some(0.0), Some(true))
    );
    assert_eq!(day.get("gpt-7-new").unwrap().unpriced, Some(1_000_000.0));
    let slots = snapshot.slots.unwrap();
    let line = slots.get("2026-12-20").unwrap().get("codex:a").unwrap();
    assert_eq!(
        line.values().map(|slot| slot.cost).collect::<Vec<_>>(),
        [4.0, 4.0]
    );
}

// --- Antigravity -------------------------------------------------------------------------------

fn varint(mut n: u64, out: &mut Vec<u8>) {
    while n > 0x7f {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn number(field: u64, n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    varint(field << 3, &mut out);
    varint(n, &mut out);
    out
}

fn bytes(field: u64, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    varint(field << 3 | 2, &mut out);
    varint(value.len() as u64, &mut out);
    out.extend_from_slice(value);
    out
}

/// An answer as Antigravity keeps it: input, cached, thinking and what it said.
fn answer(id: &str, step: u64, [input, cached, thought, said]: [u64; 4], output: u64) -> Vec<u8> {
    let usage = [
        number(1, 1535),
        number(2, input),
        number(3, output),
        number(5, cached),
        number(9, thought),
        number(10, said),
        bytes(11, id.as_bytes()),
    ]
    .concat();
    let call = [
        bytes(1, b"a secret of the owner's"),
        bytes(4, &usage),
        bytes(19, b"gemini-4-neon"),
        bytes(21, b"Gemini 4 Neon (High)"),
    ]
    .concat();
    let mut steps = Vec::new();
    varint(step, &mut steps);
    [bytes(1, &call), bytes(2, &steps)].concat()
}

fn made(at: &str) -> Vec<u8> {
    bytes(1, &number(1, (date_parse(at) / 1e3) as u64))
}

/// A conversation with one step a minute from `at`, and `answers` on their steps.
fn converse(file: &Path, at: &str, answers: &[Vec<u8>]) -> Connection {
    let db = Connection::open(file).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS steps (idx integer primary key, metadata blob);
         CREATE TABLE IF NOT EXISTS gen_metadata (idx integer primary key, data blob, size integer);",
    )
    .unwrap();
    for i in 0..10 {
        let at = iso(date_parse(at) + i as f64 * MINUTE);
        db.execute(
            "INSERT OR IGNORE INTO steps VALUES (?1, ?2)",
            (i, made(&at)),
        )
        .unwrap();
    }
    for (i, answer) in answers.iter().enumerate() {
        db.execute(
            "INSERT INTO gen_metadata VALUES (?1, ?2, 0)",
            (i as i64, answer),
        )
        .unwrap();
    }
    db
}

/// Antigravity signed in with Relay's account `id`, seen now; `only` when Relay has no other.
fn google(fx: &Fx, id: &str, only: bool) -> SignedInNow {
    SignedInNow {
        antigravity: fx.look(SignedIn::Account(id.into())),
        one_google: only,
        ..SignedInNow::default()
    }
}

const NEON: &str = "gemini-4-neon";

#[test]
fn antigravitys_answers_count_once_and_a_split_off_conversations_copies_not_at_all() {
    let fx = Fx::new();
    let first = [
        answer("r1", 1, [100, 900, 5, 15], 20),
        answer("r2", 2, [50, 1000, 0, 10], 10),
    ];
    let one = fx.conversation("one");
    drop(converse(&one, "2026-12-19T10:00:00.000Z", &first));
    fx.touch(&one);
    let split = [
        first[0].clone(),
        first[1].clone(),
        answer("r3", 3, [7, 0, 0, 3], 3),
    ];
    let two = fx.conversation("two");
    drop(converse(&two, "2026-12-19T10:00:00.000Z", &split));
    fx.touch(&two);
    fx.pass_time(5.0 * MINUTE);
    let mut ledger = fx.ledger();
    // Nobody saw who was signed in then, and Relay has more than one account.
    finish(&mut ledger, &google(&fx, "g1", false));
    let whole = [row(
        "2026-12-19",
        "antigravity",
        NEON,
        [157.0, 33.0, 0.0, 1900.0],
        3.0,
    )];
    assert_eq!(rows(&ledger), whole);
    let days = ledger.snapshot().days;
    let counts = days.get("2026-12-19").unwrap().get("antigravity").unwrap();
    let cost = counts.get(NEON).unwrap().cost.unwrap();
    assert!((cost - (157.0 * 3.0 + 33.0 * 15.0 + 1900.0 * 0.15) / 1e6).abs() < 1e-12);
    // Nothing is left behind in Antigravity's folder, and nothing counts twice after a restart.
    let names = |dir: &Path| fs::read_dir(dir).unwrap().count();
    assert_eq!(names(one.parent().unwrap()), 2);
    let mut again = fx.ledger();
    finish(&mut again, &google(&fx, "g1", false));
    assert_eq!(rows(&again), whole);
}

#[test]
fn antigravitys_past_is_likely_the_only_accounts_and_from_now_on_it_is_the_one_seen() {
    let fx = Fx::new();
    let past = fx.conversation("past");
    drop(converse(
        &past,
        "2026-12-18T10:00:00.000Z",
        &[answer("r1", 0, [10, 0, 0, 1], 1)],
    ));
    fx.touch(&past);
    fx.pass_time(5.0 * MINUTE);
    let mut ledger = fx.ledger();
    finish(&mut ledger, &google(&fx, "g1", true));
    let likely = row(
        "2026-12-18",
        "antigravity-est:g1",
        NEON,
        [10.0, 1.0, 0.0, 0.0],
        1.0,
    );
    assert_eq!(rows(&ledger), std::slice::from_ref(&likely));
    // Answers while Relay looks on, then under an account Relay does not have.
    let live = fx.conversation("live");
    drop(converse(
        &live,
        "2026-12-20T12:06:00.000Z",
        &[
            answer("r2", 0, [20, 0, 0, 2], 2),
            answer("r3", 1, [30, 0, 0, 3], 3),
        ],
    ));
    fx.touch(&live);
    fx.pass_time(3.0 * MINUTE);
    finish(&mut ledger, &google(&fx, "g1", true));
    fx.pass_time(2.5 * MINUTE);
    let other = || SignedInNow {
        antigravity: fx.look(SignedIn::Another),
        ..SignedInNow::default()
    };
    fx.touch(&live);
    fx.pass_time(2.0 * MINUTE);
    finish(&mut ledger, &other());
    let later = fx.conversation("later");
    drop(converse(
        &later,
        "2026-12-20T12:13:00.000Z",
        &[answer("r4", 0, [40, 0, 0, 4], 4)],
    ));
    fx.touch(&later);
    fx.pass_time(5.0 * MINUTE);
    finish(&mut ledger, &other());
    assert_eq!(
        rows(&ledger),
        [
            likely,
            row(
                "2026-12-20",
                "antigravity",
                NEON,
                [40.0, 4.0, 0.0, 0.0],
                1.0
            ),
            row(
                "2026-12-20",
                "antigravity:g1",
                NEON,
                [50.0, 5.0, 0.0, 0.0],
                2.0
            ),
        ]
    );
}

#[test]
fn a_second_google_account_in_relay_ends_the_guess_that_the_past_is_the_first_ones() {
    let fx = Fx::new();
    let mut ledger = fx.ledger();
    finish(&mut ledger, &google(&fx, "g1", true));
    // Relay has another one since, and cannot tell who is signed in just now.
    finish(&mut ledger, &SignedInNow::default());
    let past = fx.conversation("past");
    drop(converse(
        &past,
        "2026-12-18T10:00:00.000Z",
        &[answer("r1", 0, [10, 0, 0, 1], 1)],
    ));
    fx.touch(&past);
    fx.pass_time(5.0 * MINUTE);
    finish(&mut ledger, &SignedInNow::default());
    assert_eq!(
        rows(&ledger),
        [row(
            "2026-12-18",
            "antigravity",
            NEON,
            [10.0, 1.0, 0.0, 0.0],
            1.0
        )]
    );
}

#[test]
fn a_conversation_antigravity_has_open_is_read_from_its_log_and_its_last_answer_waits() {
    let fx = Fx::new();
    let file = fx.conversation("open");
    // Kept open: SQLite leaves everything in the log beside the database.
    let db = converse(
        &file,
        "2026-12-20T11:50:00.000Z",
        &[
            answer("r1", 0, [10, 0, 0, 1], 1),
            answer("r2", 1, [20, 0, 0, 2], 2),
        ],
    );
    let log = file.with_extension("db-wal");
    assert!(fs::metadata(&log).unwrap().len() > 0);
    let touch = || {
        fx.touch(&file);
        fx.touch(&log);
    };
    touch();
    let mut ledger = fx.ledger();
    finish(&mut ledger, &google(&fx, "g1", true));
    let counted = |n: f64, answers: f64| {
        [row(
            "2026-12-20",
            "antigravity-est:g1",
            NEON,
            [n * 10.0, n, 0.0, 0.0],
            answers,
        )]
    };
    assert_eq!(rows(&ledger), counted(1.0, 1.0));
    // Quiet for a minute: its numbers stand.
    fx.pass_time(MINUTE);
    finish(&mut ledger, &google(&fx, "g1", true));
    assert_eq!(rows(&ledger), counted(3.0, 2.0));
    db.execute(
        "INSERT INTO gen_metadata VALUES (2, ?1, 0)",
        [answer("r3", 2, [30, 0, 0, 3], 3)],
    )
    .unwrap();
    touch();
    fx.pass_time(MINUTE);
    finish(&mut ledger, &google(&fx, "g1", true));
    assert_eq!(rows(&ledger), counted(6.0, 3.0));
}

#[test]
fn counting_anew_keeps_codexs_past_whose_logs_are_compressed_by_then() {
    let fx = Fx::new();
    let astra = model("gpt-6.3-astra");
    let log = fx.session(
        "one",
        "2026-12-18T22:00:00.000Z",
        Some("a"),
        &[
            astra.clone(),
            count("2026-12-18T22:30:00.000Z", [10, 0, 1], [10, 0, 1]),
        ],
    );
    let file = fx.conversation("one");
    drop(converse(
        &file,
        "2026-12-18T22:30:00.000Z",
        &[answer("r1", 0, [20, 0, 0, 2], 2)],
    ));
    fx.touch(&file);
    fx.pass_time(5.0 * MINUTE);
    let codex = |date: &str| row(date, "codex:a", "gpt-6.3-astra", [10.0, 1.0, 0.0, 0.0], 1.0);
    let google_row = |date: &str| {
        let who = "antigravity-est:g1";
        row(date, who, NEON, [20.0, 2.0, 0.0, 0.0], 1.0)
    };
    let me = SignedInNow {
        codex: fx.look(SignedIn::Account("a".into())),
        ..google(&fx, "g1", true)
    };
    let mut ledger = fx.ledger();
    finish(&mut ledger, &me);
    assert_eq!(
        rows(&ledger),
        [google_row("2026-12-18"), codex("2026-12-18")]
    );
    // About a week later Codex has compressed the log, and the owner plans in another time zone.
    fs::rename(&log, log.with_extension("jsonl.zst")).unwrap();
    *fx.zone.lock().unwrap() = "Europe/Istanbul".into();
    let answered = count("2026-12-19T22:30:00.000Z", [10, 0, 1], [10, 0, 1]);
    fx.session(
        "two",
        "2026-12-19T22:00:00.000Z",
        Some("a"),
        &[astra, answered],
    );
    finish(&mut ledger, &me);
    let all = [
        codex("2026-12-18"),
        google_row("2026-12-19"),
        codex("2026-12-20"),
    ];
    assert_eq!(rows(&ledger), all);
    // Without the hashes of what was counted, Antigravity's answers are counted anew as well.
    drop(ledger);
    let seen = fx.dir.path().join("data").join("agent-token-ledger-seen");
    fs::remove_dir_all(&seen).unwrap();
    let mut ledger = fx.ledger();
    finish(&mut ledger, &me);
    assert_eq!(rows(&ledger), all);
    assert!(seen.exists());
    *fx.zone.lock().unwrap() = "Nowhere/None".into();
    assert!(ledger.tick(&me).is_err());
    assert_eq!(rows(&ledger), all);
}

/// Puts `answers` in the place of a conversation's answers from number `from` on.
fn go_back(db: &Connection, from: i64, answers: &[Vec<u8>]) {
    db.execute("DELETE FROM gen_metadata WHERE idx >= ?1", [from])
        .unwrap();
    for (i, answer) in (from..).zip(answers) {
        db.execute("INSERT INTO gen_metadata VALUES (?1, ?2, 0)", (i, answer))
            .unwrap();
    }
}

#[test]
fn an_account_seen_a_while_ago_only_likely_used_what_came_since() {
    let fx = Fx::new();
    let file = fx.conversation("one");
    let seen = google(&fx, "g1", false);
    let half_past = "2026-12-20T12:00:30.000Z";
    drop(converse(
        &file,
        half_past,
        &[
            answer("r1", 0, [10, 0, 0, 1], 1),
            answer("r2", 3, [20, 0, 0, 2], 2),
        ],
    ));
    fx.pass_time(5.0 * MINUTE);
    fx.touch(&file);
    fx.pass_time(2.0 * MINUTE);
    let mut ledger = fx.ledger();
    // The keychain is locked: Relay still has the look from seven minutes ago.
    finish(&mut ledger, &seen);
    let neon = |who: &str, n: f64| {
        let used = [n * 10.0, n, 0.0, 0.0];
        row("2026-12-20", who, NEON, used, 1.0)
    };
    assert_eq!(
        rows(&ledger),
        [neon("antigravity-est:g1", 2.0), neon("antigravity:g1", 1.0)]
    );
}

#[test]
fn an_answer_still_being_written_waits_also_in_a_long_pass_and_in_a_full_batch() {
    let fx = Fx::new();
    let at = "2026-12-20T11:50:00.000Z";
    let log = fx.session("log", at, Some("a"), &[]);
    // As many answers as are read at a time.
    let mut first: Vec<Vec<u8>> = (0..50)
        .map(|i| answer(&format!("r{i}"), i % 10, [10, 0, 0, 1], 1))
        .collect();
    let file = fx.conversation("long");
    let db = converse(&file, at, &first);
    let wal = file.with_extension("db-wal");
    let touch = || {
        fx.touch(&file);
        fx.touch(&wal);
    };
    touch();
    fx.pass_time(5.0 * MINUTE);
    // A budget of nothing: one step a tick, so the pass finds the conversation quiet and comes to
    // it only after Antigravity went on with it.
    let mut ledger = fx.ledger_with(Some(1.0));
    let look = || google(&fx, "g1", true);
    assert!(!ledger.tick(&look()).unwrap().complete);
    let write = |number: i64, answer: &Vec<u8>| {
        db.execute("DELETE FROM gen_metadata WHERE idx = ?1", [number])
            .unwrap();
        db.execute(
            "INSERT INTO gen_metadata VALUES (?1, ?2, 0)",
            (number, answer),
        )
        .unwrap();
        touch();
    };
    write(49, &answer("r49", 9, [10, 0, 0, 0], 0));
    finish(&mut ledger, &look());
    let counted = |ledger: &AgentTokenLedger| {
        let all = rows(ledger);
        assert_eq!(all.len(), 1, "{all:?}");
        (all[0].3[1], all[0].4)
    };
    assert_eq!(counted(&ledger), (49.0, 49.0));
    first[49] = answer("r49", 9, [10, 0, 0, 7], 7);
    write(49, &first[49]);
    fx.pass_time(MINUTE);
    finish(&mut ledger, &look());
    assert_eq!(counted(&ledger), (56.0, 50.0));
    assert_eq!(ledger.unread_since("2026-12-01"), 0);
    drop(log);
}

#[test]
fn a_conversation_taken_back_to_an_earlier_step_is_counted_on_from_there() {
    let fx = Fx::new();
    let file = fx.conversation("back");
    let talk = |ids: std::ops::Range<u64>| -> Vec<Vec<u8>> {
        ids.map(|i| answer(&format!("r{i}"), i % 10, [10, 0, 0, 1], 1))
            .collect()
    };
    let at = "2026-12-20T11:40:00.000Z";
    let db = converse(&file, at, &talk(0..5));
    fx.touch(&file);
    let mut ledger = fx.ledger();
    let mut answers = |after: &str| {
        for path in [file.clone(), file.with_extension("db-wal")] {
            fx.touch(&path);
        }
        fx.pass_time(5.0 * MINUTE);
        finish(&mut ledger, &google(&fx, "g1", true));
        let counted: f64 = rows(&ledger).iter().map(|row| row.4).sum();
        assert_eq!(ledger.unread_since("2026-12-01"), 0, "{after}");
        counted
    };
    assert_eq!(answers("the first five"), 5.0);
    // Two of them stay; what follows has their numbers, fewer than before and then more.
    go_back(&db, 2, &talk(5..6));
    assert_eq!(answers("a shorter one"), 6.0);
    go_back(&db, 1, &talk(6..15));
    assert_eq!(answers("a longer one"), 15.0);
    // Nothing changed but the time.
    assert_eq!(answers("the same"), 15.0);
}

#[test]
fn a_conversation_relay_does_not_understand_is_said_once_however_often_it_changes() {
    let fx = Fx::new();
    let file = fx.conversation("new layout");
    let db = Connection::open(&file).unwrap();
    db.execute_batch("CREATE TABLE answers (number integer, data blob)")
        .unwrap();
    let mut ledger = fx.ledger();
    for i in 0..3 {
        db.execute("INSERT INTO answers VALUES (?1, x'00')", [i])
            .unwrap();
        fx.touch(&file);
        fx.pass_time(5.0 * MINUTE);
        finish(&mut ledger, &google(&fx, "g1", true));
        assert_eq!(ledger.unread_since("2026-12-20"), 1);
        ledger = fx.ledger();
    }
}

#[cfg(unix)]
#[test]
fn a_conversation_antigravity_left_behind_in_a_crash_is_read_and_nothing_beside_it_changes() {
    let fx = Fx::new();
    let file = fx.conversation("open");
    let db = converse(
        &file,
        "2026-12-20T11:50:00.000Z",
        &[answer("r1", 0, [10, 0, 0, 1], 1)],
    );
    // Its log and index as they stood when Antigravity was gone, with nobody's lock on them.
    let left = fx.conversation("left");
    let with = |path: &Path, ending: &str| path.with_extension(ending);
    for ending in ["db", "db-wal", "db-shm"] {
        fs::copy(with(&file, ending), with(&left, ending)).unwrap();
        fx.touch(&with(&left, ending));
    }
    drop(db);
    fs::remove_file(&file).unwrap();
    let folder = left.parent().unwrap();
    let state = || {
        let mut files: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .map(|path| (path.clone(), fs::read(path).unwrap()))
            .collect();
        files.sort();
        files
    };
    let before = state();
    assert_eq!(before.len(), 3);
    fx.pass_time(5.0 * MINUTE);
    let mut ledger = fx.ledger();
    finish(&mut ledger, &google(&fx, "g1", true));
    let counted: f64 = rows(&ledger).iter().map(|row| row.4).sum();
    assert_eq!((counted, ledger.unread_since("2026-12-01")), (1.0, 0));
    assert!(before == state(), "a file in Antigravity's folder changed");
}

#[test]
fn an_answer_whose_numbers_do_not_add_up_is_said_to_be_unread_and_never_counted() {
    let fx = Fx::new();
    let file = fx.conversation("odd");
    drop(converse(
        &file,
        "2026-12-19T10:00:00.000Z",
        &[
            answer("r1", 0, [10, 0, 0, 1], 1),
            // The output is not its thinking and its answer.
            answer("r2", 1, [10, 0, 5, 5], 99),
            // Steps came of it, but it has no numbers where Relay knows them.
            answer("r3", 2, [0, 0, 0, 0], 0),
            b"not a message".to_vec(),
            answer("r5", 3, [20, 0, 0, 2], 2),
        ],
    ));
    fx.touch(&file);
    // Another program's database, one with nothing in it yet, and no database at all.
    let other = fx.conversation("other");
    Connection::open(&other)
        .unwrap()
        .execute_batch("CREATE TABLE notes (text)")
        .unwrap();
    drop(Connection::open(fx.conversation("empty")).unwrap());
    let empty = fx.conversation("empty");
    fs::write(&empty, "").unwrap();
    let broken = fx.conversation("broken");
    fs::write(
        &broken,
        "not a database, but long enough to look like one".repeat(40),
    )
    .unwrap();
    for file in [&other, &empty, &broken] {
        fx.touch(file);
    }
    fx.pass_time(5.0 * MINUTE);
    let mut ledger = fx.ledger();
    finish(&mut ledger, &google(&fx, "g1", true));
    assert_eq!(
        rows(&ledger),
        [row(
            "2026-12-19",
            "antigravity-est:g1",
            NEON,
            [30.0, 3.0, 0.0, 0.0],
            2.0
        )]
    );
    // Two answers on the 19th, and on the 20th the two files; the row that is no message has no
    // step, so it used nothing.
    assert_eq!(ledger.unread_since("2026-12-19"), 4);
    assert_eq!(ledger.unread_since("2026-12-20"), 2);
    assert_eq!(ledger.unread_since("2026-12-21"), 0);
    // Said once, not at every look.
    finish(&mut ledger, &google(&fx, "g1", true));
    assert_eq!(ledger.unread_since("2026-12-19"), 4);
}

#[test]
fn old_files_are_not_read_old_days_are_dropped_and_no_word_of_a_conversation_is_kept() {
    let fx = Fx::new();
    let log = fx.session(
        "one",
        "2026-12-18T10:00:00.000Z",
        Some("a"),
        &[
            model("gpt-6.3-astra"),
            count("2026-12-18T10:05:00.000Z", [10, 0, 1], [10, 0, 1]),
        ],
    );
    let old = fx.session(
        "two",
        "2026-12-01T10:00:00.000Z",
        Some("a"),
        &[
            model("gpt-6.3-astra"),
            count("2026-12-01T10:05:00.000Z", [10, 0, 1], [10, 0, 1]),
        ],
    );
    let long_ago = UNIX_EPOCH + Duration::from_millis((date_parse(NOW) - 91.0 * DAY) as u64);
    set_times(&old, long_ago).unwrap();
    let file = fx.conversation("one");
    drop(converse(
        &file,
        "2026-12-19T10:00:00.000Z",
        &[answer("r1", 0, [10, 0, 0, 1], 1)],
    ));
    fx.touch(&file);
    fx.pass_time(5.0 * MINUTE);
    let mut ledger = fx.ledger();
    finish(&mut ledger, &google(&fx, "g1", true));
    assert_eq!(ledger.snapshot().days.len(), 2);
    let saved = fs::read_to_string(fx.file()).unwrap();
    for word in [
        "secret",
        "rollout",
        "sessions",
        "conversations",
        "/private",
        "instructions",
    ] {
        assert!(!saved.contains(word), "{word}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(fx.file()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    fx.pass_time(125.0 * DAY);
    finish(&mut ledger, &google(&fx, "g1", true));
    assert_eq!(ledger.snapshot().days.len(), 0);
    let saved: Value = serde_json::from_str(&fs::read_to_string(fx.file()).unwrap()).unwrap();
    assert_eq!(saved["codex"]["files"], json!({}));
    assert_eq!(saved["antigravity"]["files"], json!({}));
    assert_eq!(saved["codex"]["signIns"][0]["account"], "a");
    drop(log);
}
