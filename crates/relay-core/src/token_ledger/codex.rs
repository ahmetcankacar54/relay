//! Codex's session logs, `<CODEX_HOME>/sessions/<year>/<month>/<day>/rollout-<time>-<id>.jsonl`,
//! or under `archived_sessions` once archived. After every answer Codex writes a `token_count`
//! line: the session's tokens so far, the answer's own, and what the limits stood at.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{MAX_LINE_BYTES, Stat, Usage, open_read, sha256_hex};
use crate::shared::types::js::{date_parse, ser_num};

/// `sessions/<year>/<month>/<day>` is three levels below the root.
const MAX_DEPTH: usize = 4;
/// Whose models a session ran on: OpenAI's, or those of Relay's own gateway where Codex is pointed
/// at it.
const OPENAI: &str = "openai";
const GATEWAY: &str = "relay";
/// The limit the plan counts by; others are named after one model or feature.
const PLAN_LIMIT: &str = "codex";

/// One session log on disk.
#[derive(Debug, Clone)]
pub(super) struct Rollout {
    pub path: PathBuf,
    /// A hash of its name, which holds the session's time and id: the same after it is archived
    /// or compressed.
    pub key: String,
    pub size: f64,
    pub mtime_ms: f64,
}

/// Who can have paid for a session's answers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Payer {
    /// The ChatGPT account signed in when an answer came.
    #[default]
    SignedIn,
    /// Likely that one. Relay's gateway may have used another of its pool, and a session that
    /// names no account may have run on an API key.
    Likely,
    /// No ChatGPT account: another company's model, or one on this computer.
    Nobody,
}

/// What is kept of a session log between reads, never its text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RolloutState {
    /// Size and time of the file when it was last read to its end; 0 before.
    #[serde(serialize_with = "ser_num")]
    pub size: f64,
    #[serde(serialize_with = "ser_num")]
    pub mtime_ms: f64,
    /// Bytes of text read, always just after a newline.
    #[serde(serialize_with = "ser_num")]
    pub offset: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The session's tokens at the last line read: input, cached, cache writes, output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<[f64; 4]>,
    /// Lines numbered below this were copied from the session this one was split off from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_from: Option<f64>,
    /// Who can have paid for its answers.
    #[serde(default)]
    pub payer: Payer,
    /// Cut short or replaced: never read again, and what was counted stays.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub broken: bool,
}

/// What a session log's first line says.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Opened {
    /// When the session began, epoch milliseconds.
    pub at: f64,
    /// The ChatGPT account signed in then; none with an API key.
    pub account: Option<String>,
    pub own_from: Option<f64>,
    pub payer: Payer,
}

/// How full a limit window was when an answer came.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Window {
    pub minutes: f64,
    pub percent: f64,
    /// Epoch milliseconds.
    pub resets_at: f64,
}

/// A line the ledger reads.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Line {
    /// The model the next answers come from.
    Model(String),
    Tokens(Box<Tokens>),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Tokens {
    pub time: f64,
    pub ordinal: Option<f64>,
    /// The session so far and the last answer: input, cached, cache writes, output. Codex counts
    /// cached tokens and cache writes as input too.
    pub total: Option<[f64; 4]>,
    pub last: Option<[f64; 4]>,
    pub windows: Vec<Window>,
}

/// Every session log under Codex's folder.
pub(super) fn list(home: &Path) -> Vec<Rollout> {
    let mut found = Vec::new();
    let mut folders = vec![
        (home.join("sessions"), 0),
        (home.join("archived_sessions"), 0),
    ];
    while let Some((folder, depth)) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            // A link is neither a file nor a folder here.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth + 1 < MAX_DEPTH {
                    folders.push((entry.path(), depth + 1));
                }
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|_| kind.is_file()) else {
                continue;
            };
            if !name.starts_with("rollout-") || !name.ends_with(".jsonl") {
                continue;
            }
            let path = entry.path();
            if let Ok(stat) = Stat::lstat(&path) {
                found.push(Rollout {
                    key: sha256_hex(name, super::FILE_KEY_BYTES),
                    path,
                    size: stat.size,
                    // Whole, so it is the same number again when the ledger is loaded.
                    mtime_ms: stat.mtime_ms.floor(),
                });
            }
        }
    }
    // Its name begins with the session's time.
    found.sort_by(|a, b| a.path.file_name().cmp(&b.path.file_name()));
    found
}

/// The log's text from `offset` on.
pub(super) fn open(path: &Path, offset: u64) -> io::Result<Box<dyn Read + Send>> {
    let mut file: File = open_read(path)?;
    file.seek(SeekFrom::Start(offset))?;
    Ok(Box::new(file))
}

/// The log's first line; none when it is not one of Codex's.
pub(super) fn opened(path: &Path) -> Option<Opened> {
    let mut first = Vec::new();
    BufReader::new(open(path, 0).ok()?.take(MAX_LINE_BYTES as u64))
        .read_until(b'\n', &mut first)
        .ok()?;
    let line: Value = serde_json::from_slice(&first).ok()?;
    if line["type"] != "session_meta" {
        return None;
    }
    let meta = &line["payload"];
    let at = meta["timestamp"]
        .as_str()
        .or(line["timestamp"].as_str())
        .map_or(f64::NAN, date_parse);
    let account = meta["creator_account_id"]
        .as_str()
        .filter(|id| super::is_id(id))
        .map(str::to_owned);
    let payer = match meta["model_provider"].as_str() {
        Some(GATEWAY) => Payer::Likely,
        Some(provider) if provider != OPENAI => Payer::Nobody,
        _ if account.is_none() => Payer::Likely,
        _ => Payer::SignedIn,
    };
    at.is_finite().then(|| Opened {
        at,
        account,
        own_from: meta["subagent_history_start_ordinal"].as_f64(),
        payer,
    })
}

/// Reads one line; none for the many the ledger has no use for.
pub(super) fn line(bytes: &[u8]) -> Option<Line> {
    let has = |word: &[u8]| memchr::memmem::find(bytes, word).is_some();
    if !has(b"\"token_count\"") && !has(b"\"turn_context\"") {
        return None;
    }
    let line: Value = serde_json::from_slice(bytes).ok()?;
    let payload = &line["payload"];
    if line["type"] == "turn_context" {
        return payload["model"]
            .as_str()
            .filter(|model| !model.is_empty() && model.len() <= super::MAX_MODEL_LENGTH)
            .map(|model| Line::Model(model.to_owned()));
    }
    if line["type"] != "event_msg" || payload["type"] != "token_count" {
        return None;
    }
    let time = line["timestamp"].as_str().map_or(f64::NAN, date_parse);
    if !time.is_finite() {
        return None;
    }
    let counts = |usage: &Value| {
        let count = |name: &str| super::amount(usage.get(name));
        usage.is_object().then(|| {
            [
                count("input_tokens"),
                count("cached_input_tokens"),
                count("cache_write_input_tokens"),
                count("output_tokens"),
            ]
        })
    };
    Some(Line::Tokens(Box::new(Tokens {
        time,
        ordinal: line["ordinal"].as_f64(),
        total: counts(&payload["info"]["total_token_usage"]),
        last: counts(&payload["info"]["last_token_usage"]),
        windows: windows(&payload["rate_limits"]),
    })))
}

fn windows(limits: &Value) -> Vec<Window> {
    if limits["limit_id"]
        .as_str()
        .is_some_and(|id| id != PLAN_LIMIT)
    {
        return Vec::new();
    }
    ["primary", "secondary"]
        .iter()
        .filter_map(|place| {
            let window = &limits[*place];
            Some(Window {
                minutes: window["window_minutes"].as_f64()?,
                percent: window["used_percent"].as_f64()?.clamp(0.0, 100.0),
                resets_at: window["resets_at"].as_f64()? * 1_000.0,
            })
        })
        .collect()
}

impl RolloutState {
    /// The tokens a line adds to the session: what its total grew by. Codex repeats a line when
    /// only the limits moved, and a session split off from another begins with that one's total.
    /// With it, how large the answer's prompt was, which some prices go by.
    pub fn add(&mut self, tokens: &Tokens) -> Option<(Usage, f64)> {
        let total = tokens.total.or(tokens.last)?;
        let last = tokens.last.unwrap_or(total);
        let before = self.total.replace(total);
        if let (Some(ordinal), Some(own_from)) = (tokens.ordinal, self.own_from)
            && ordinal < own_from
        {
            return None;
        }
        let grew = match before {
            Some(before) if (0..4).all(|i| total[i] >= before[i]) => {
                std::array::from_fn(|i| total[i] - before[i])
            }
            _ => last,
        };
        let [input, cached, written, output] = grew;
        let usage = Usage([(input - cached - written).max(0.0), output, written, cached]);
        (super::tokens_of(&usage) > 0.0).then_some((usage, last[0]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn count(ordinal: u64, total: [u64; 4], last: [u64; 4]) -> Vec<u8> {
        let usage = |[input, cached, written, output]: [u64; 4]| {
            json!({ "input_tokens": input, "cached_input_tokens": cached,
                "cache_write_input_tokens": written, "output_tokens": output,
                "reasoning_output_tokens": output / 2, "total_tokens": input + output })
        };
        json!({ "timestamp": "2026-12-20T10:00:00.000Z", "ordinal": ordinal, "type": "event_msg",
            "payload": { "type": "token_count",
                "info": { "total_token_usage": usage(total), "last_token_usage": usage(last) },
                "rate_limits": { "limit_id": "codex",
                    "primary": { "used_percent": 12.0, "window_minutes": 10080, "resets_at": 1_798_000_000 },
                    "secondary": null } } })
        .to_string()
        .into_bytes()
    }

    fn tokens(bytes: &[u8]) -> Tokens {
        match line(bytes) {
            Some(Line::Tokens(tokens)) => *tokens,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_line_adds_what_the_sessions_total_grew_by_and_a_repeated_one_nothing() {
        let mut state = RolloutState::default();
        let first = tokens(&count(1, [100, 60, 10, 5], [100, 60, 10, 5]));
        assert_eq!(
            state.add(&first),
            Some((Usage([30.0, 5.0, 10.0, 60.0]), 100.0))
        );
        // Codex writes the same totals again when only the limits moved.
        assert_eq!(state.add(&first), None);
        let next = tokens(&count(2, [250, 180, 10, 25], [150, 120, 0, 20]));
        assert_eq!(
            state.add(&next),
            Some((Usage([30.0, 20.0, 0.0, 120.0]), 150.0))
        );
        // A total that went back is another count: the answer's own numbers stand.
        let less = tokens(&count(3, [40, 0, 0, 4], [40, 0, 0, 4]));
        assert_eq!(state.add(&less), Some((Usage([40.0, 4.0, 0.0, 0.0]), 40.0)));
    }

    #[test]
    fn a_session_split_off_from_another_does_not_count_that_ones_tokens() {
        let mut state = RolloutState {
            own_from: Some(5.0),
            ..RolloutState::default()
        };
        let copied = tokens(&count(4, [9_000, 8_000, 0, 90], [500, 400, 0, 9]));
        assert_eq!(state.add(&copied), None);
        let own = tokens(&count(6, [9_600, 8_500, 0, 99], [600, 500, 0, 9]));
        assert_eq!(
            state.add(&own),
            Some((Usage([100.0, 9.0, 0.0, 500.0]), 600.0))
        );
        // One that names its base by reference begins with a total and no copied line.
        let mut state = RolloutState::default();
        assert_eq!(
            state.add(&own),
            Some((Usage([100.0, 9.0, 0.0, 500.0]), 600.0))
        );
    }

    #[test]
    fn a_line_says_what_the_plans_limits_stood_at() {
        let read = tokens(&count(1, [1, 0, 0, 1], [1, 0, 0, 1]));
        let weekly = Window {
            minutes: 10_080.0,
            percent: 12.0,
            resets_at: 1_798_000_000_000.0,
        };
        assert_eq!(read.windows, [weekly]);
        let other = String::from_utf8(count(1, [1, 0, 0, 1], [1, 0, 0, 1]))
            .unwrap()
            .replace(r#""limit_id":"codex""#, r#""limit_id":"codex_other""#);
        assert!(tokens(other.as_bytes()).windows.is_empty());
    }

    #[test]
    fn a_line_that_only_speaks_of_token_counts_is_not_one() {
        let said = json!({ "timestamp": "2026-12-20T10:00:00.000Z", "type": "response_item",
            "payload": { "type": "message", "text": "\"token_count\" \"turn_context\"" } });
        assert_eq!(line(said.to_string().as_bytes()), None);
        assert_eq!(line(b"{\"type\":\"turn_context\",\"payload\":{\"mod"), None);
        let turn = json!({ "type": "turn_context", "payload": { "model": "gpt-6.3-astra" } });
        assert_eq!(
            line(turn.to_string().as_bytes()),
            Some(Line::Model("gpt-6.3-astra".into()))
        );
    }
}
