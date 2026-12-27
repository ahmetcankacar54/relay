//! Antigravity's conversations, one SQLite database each:
//! `~/.gemini/antigravity/conversations/<id>.db`, and beside it `antigravity-cli` for `agy`.
//! Every answer is a row of `gen_metadata`, a protobuf message Google does not document. Its
//! numbers carry their own check, an output that is its thinking and its answer together, so a
//! layout that changed is noticed and said instead of counted wrong.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::{MAX_ID_LENGTH, MAX_MODEL_LENGTH, Stat, Usage, sha256_hex};
use crate::shared::types::js::ser_num;

/// Antigravity's own ids of models that go by another name on Google's price list.
const ALIASES: [(&str, &str); 1] = [("gemini-pro-orchestrator-argon", "gemini-4-argon")];
/// What Antigravity adds to a model's id: how hard it thinks, and which trial it is.
const ID_ENDINGS: [&str; 10] = [
    "-thinking",
    "-trial",
    "-agy",
    "-xhigh",
    "-high",
    "-medium",
    "-low",
    "-minimal",
    "-a",
    "-tiered",
];

/// Enough of a hash to tell one answer from another that stands in its place.
const MARK_BYTES: usize = 6;

/// One conversation on disk.
#[derive(Debug, Clone)]
pub(super) struct Conversation {
    pub path: PathBuf,
    /// A hash of its path, so no folder name is ever saved.
    pub key: String,
    pub looks: Looks,
}

/// What a change to a conversation changes: the size and time of the database and of the log
/// SQLite keeps beside it while the conversation is open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Looks {
    #[serde(serialize_with = "ser_num")]
    pub size: f64,
    #[serde(serialize_with = "ser_num")]
    pub mtime_ms: f64,
    #[serde(serialize_with = "ser_num")]
    pub log_size: f64,
    #[serde(serialize_with = "ser_num")]
    pub log_mtime_ms: f64,
}

/// What is kept of a conversation between reads.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ConversationState {
    /// How it looked when it was last read to its end.
    #[serde(flatten)]
    pub looks: Looks,
    /// The number of the first answer not read yet.
    pub next: i64,
    /// A hash of the id of the answer before it. Another one in its place means that the
    /// conversation was taken back to an earlier step and went on from there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
    /// Not laid out as Relay knows it, which was said.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub odd: bool,
}

/// One answer.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Answer {
    pub number: i64,
    /// Epoch milliseconds; none when no step of the conversation came of it.
    pub time: Option<f64>,
    /// The provider's id for it: a conversation split off from another holds copies.
    pub id: Option<String>,
    pub model: String,
    /// What it used; none when the numbers do not add up.
    pub usage: Option<Usage>,
}

impl Answer {
    /// What tells it from another answer of its conversation: a hash of its id.
    pub fn mark(&self) -> Option<String> {
        self.id.as_deref().map(|id| sha256_hex(id, MARK_BYTES))
    }
}

impl Conversation {
    /// The same conversation as it looks now; none once it is gone.
    pub fn now(&self) -> Option<Conversation> {
        Some(Conversation {
            looks: Looks::of(&self.path)?,
            ..self.clone()
        })
    }

    /// Whether Antigravity has it open: its newest answers are then in the log beside it, which
    /// SQLite reads as one moment's picture.
    pub fn is_open(&self) -> bool {
        self.looks.log_size > 0.0 && beside(&self.path, "-shm").exists()
    }

    fn of(path: PathBuf) -> Option<Conversation> {
        let looks = Looks::of(&path)?;
        Some(Conversation {
            key: sha256_hex(&path.to_string_lossy(), super::FILE_KEY_BYTES),
            looks,
            path,
        })
    }
}

impl Looks {
    pub fn of(path: &Path) -> Option<Looks> {
        let stat = Stat::lstat(path).ok().filter(|stat| stat.is_file)?;
        let log = Stat::lstat(&beside(path, "-wal")).ok();
        // Whole times, so they are the same numbers again when the ledger is loaded.
        Some(Looks {
            size: stat.size,
            mtime_ms: stat.mtime_ms.floor(),
            log_size: log.map_or(0.0, |log| log.size),
            log_mtime_ms: log.map_or(0.0, |log| log.mtime_ms.floor()),
        })
    }

    pub fn changed_at(&self) -> f64 {
        self.mtime_ms.max(self.log_mtime_ms)
    }
}

fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ending);
    name.into()
}

/// Every conversation of the app and of `agy`.
pub(super) fn list(home: &Path) -> Vec<Conversation> {
    let mut found = Vec::new();
    for of in ["antigravity", "antigravity-cli", "antigravity-ide"] {
        let Ok(entries) = fs::read_dir(home.join(of).join("conversations")) else {
            continue;
        };
        found.extend(
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ending| ending == "db"))
                .filter_map(Conversation::of),
        );
    }
    found.sort_by(|a, b| a.looks.mtime_ms.total_cmp(&b.looks.mtime_ms));
    found
}

/// Why a conversation could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Trouble {
    /// Antigravity is at work on it: tried again later.
    Busy,
    /// Not laid out as Relay knows it.
    Unknown,
}

impl From<rusqlite::Error> for Trouble {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(
                ErrorCode::DatabaseBusy
                | ErrorCode::DatabaseLocked
                | ErrorCode::CannotOpen
                | ErrorCode::ReadOnly
                | ErrorCode::SystemIoFailure
                | ErrorCode::OutOfMemory
                | ErrorCode::OperationInterrupted,
            ) => Trouble::Busy,
            _ => Trouble::Unknown,
        }
    }
}

/// Opens a conversation without a trace. A closed one is read as it stands, with no lock taken
/// and no file made beside it; one Antigravity has open (`live`) through the files it has there,
/// none of which is written.
pub(super) fn open(path: &Path, live: bool) -> Result<Connection, Trouble> {
    let how = if live {
        "mode=ro&readonly_shm=1"
    } else {
        "immutable=1"
    };
    let db = Connection::open_with_flags(
        format!("{}?{how}", file_uri(path)),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::ZERO)?;
    Ok(db)
}

/// `path` as the URI SQLite opens a file by.
fn file_uri(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let mut uri = String::from(if path.starts_with('/') {
        "file://"
    } else {
        // `C:/Users/…`.
        "file:///"
    });
    for c in path.chars() {
        match c {
            '%' | '?' | '#' => uri.push_str(&format!("%{:02X}", c as u32)),
            _ => uri.push(c),
        }
    }
    uri
}

/// The next `limit` answers after those `state` says were counted. The one counted last is looked
/// at again: with another in its place the conversation was taken back and went on from an earlier
/// step, so `state` is set back too and it is read from its start.
pub(super) fn unread(
    db: &Connection,
    state: &mut ConversationState,
    limit: u32,
) -> Result<Vec<Answer>, Trouble> {
    if state.next > 0 {
        let mut found = answers(db, state.next - 1, limit + 1)?;
        let same = |last: &Answer| last.number == state.next - 1 && last.mark() == state.last;
        if found.first().is_some_and(same) {
            found.remove(0);
            return Ok(found);
        }
        (state.next, state.last) = (0, None);
    }
    answers(db, 0, limit)
}

/// Up to `limit` answers, from number `from` on.
fn answers(db: &Connection, from: i64, limit: u32) -> Result<Vec<Answer>, Trouble> {
    // One just made has nothing in it yet.
    if db.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0)) == Ok(0) {
        return Ok(Vec::new());
    }
    let mut rows =
        db.prepare("SELECT idx, data FROM gen_metadata WHERE idx >= ?1 ORDER BY idx LIMIT ?2")?;
    let mut step = db.prepare("SELECT metadata FROM steps WHERE idx = ?1")?;
    let mut rows = rows.query((from, limit))?;
    let mut answers = Vec::new();
    while let Some(row) = rows.next()? {
        let data = row.get_ref(1)?.as_blob_or_null();
        let (mut answer, steps) = read(row.get(0)?, data.ok().flatten().unwrap_or_default());
        for number in steps {
            let made = step
                .query_row([number], |row| {
                    Ok(row
                        .get_ref(0)?
                        .as_blob_or_null()
                        .ok()
                        .flatten()
                        .and_then(made_at))
                })
                .optional()?
                .flatten();
            answer.time = match (answer.time, made) {
                (Some(first), Some(made)) => Some(first.min(made)),
                (first, made) => first.or(made),
            };
        }
        answers.push(answer);
    }
    Ok(answers)
}

/// An answer read from its row, and the numbers of the steps that came of it.
fn read(number: i64, data: &[u8]) -> (Answer, Vec<i64>) {
    let mut answer = Answer {
        number,
        time: None,
        id: None,
        model: String::new(),
        usage: None,
    };
    let (mut id, mut name, mut used, mut steps) = ("", "", None, Vec::new());
    for field in Fields(data) {
        match field {
            Field(1, Part::Bytes(call)) => {
                for field in Fields(call) {
                    match field {
                        Field(4, Part::Bytes(usage)) => used = Some(usage),
                        Field(19, Part::Bytes(text)) => {
                            id = std::str::from_utf8(text).unwrap_or("")
                        }
                        Field(21, Part::Bytes(text)) => {
                            name = std::str::from_utf8(text).unwrap_or("");
                        }
                        _ => {}
                    }
                }
            }
            Field(2, Part::Bytes(numbers)) => {
                let mut rest = numbers;
                while let Some(number) = varint(&mut rest) {
                    steps.push(number as i64);
                }
            }
            _ => {}
        }
    }
    answer.model = model(id, name);
    let (mut input, mut output, mut cached, mut thought, mut said) = (0, 0, 0, 0, 0);
    for field in Fields(used.unwrap_or_default()) {
        match field {
            Field(2, Part::Number(n)) => input = n,
            Field(3, Part::Number(n)) => output = n,
            Field(5, Part::Number(n)) => cached = n,
            Field(9, Part::Number(n)) => thought = n,
            Field(10, Part::Number(n)) => said = n,
            Field(11, Part::Bytes(text)) => {
                answer.id = std::str::from_utf8(text)
                    .ok()
                    .filter(|id| !id.is_empty() && id.len() <= MAX_ID_LENGTH)
                    .map(str::to_owned);
            }
            _ => {}
        }
    }
    // Far more than any model takes at once is not a count of tokens.
    let sane = [input, output, cached].iter().all(|n| *n < 100_000_000);
    // Only an answer that failed, of which no step came, used nothing.
    let empty = input == 0 && cached == 0;
    if sane && output == thought.saturating_add(said) && (!empty || steps.is_empty()) {
        answer.usage = Some(Usage([input as f64, output as f64, 0.0, cached as f64]));
    }
    (answer, steps)
}

/// When a step was made: field 1 of its metadata, a timestamp.
fn made_at(metadata: &[u8]) -> Option<f64> {
    let stamp = Fields(metadata).find_map(|field| match field {
        Field(1, Part::Bytes(stamp)) => Some(stamp),
        _ => None,
    })?;
    let (mut seconds, mut nanos) = (0.0, 0.0);
    for field in Fields(stamp) {
        match field {
            Field(1, Part::Number(n)) => seconds = n as f64,
            Field(2, Part::Number(n)) => nanos = n as f64,
            _ => {}
        }
    }
    // Between 2020 and 2100.
    (1_577_836_800.0..4_102_444_800.0)
        .contains(&seconds)
        .then(|| (seconds * 1_000.0 + nanos / 1e6).floor())
}

/// The model as Google's price list calls it. Antigravity's id also says how hard it thinks
/// ("gemini-4-hydrogen-tiered-high"), and names some only by their part in its work
/// ("gemini-flash-worker-agy"): those go by the name it shows, "Gemini 4 Hydrogen (Orchestrator)".
fn model(id: &str, name: &str) -> String {
    if let Some((_, model)) = ALIASES.iter().find(|(alias, _)| *alias == id) {
        return (*model).to_owned();
    }
    let mut id = id.trim();
    while let Some(short) = ID_ENDINGS.iter().find_map(|end| id.strip_suffix(end)) {
        id = short;
    }
    let shown = name.split(" (").next().unwrap_or("").trim();
    let plain = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'.' | b'-');
    // A version is what tells one model from the next of its name.
    let versioned = |text: &str| text.bytes().any(|c| c.is_ascii_digit());
    let mut model = if !versioned(id) && versioned(shown) && shown.bytes().all(plain) {
        shown.to_lowercase().replace(' ', "-")
    } else {
        id.to_owned()
    };
    // Anthropic writes a version with a dash.
    if model.starts_with("claude-") {
        model = model.replace('.', "-");
    }
    if model.is_empty() || model.len() > MAX_MODEL_LENGTH {
        return "unknown".to_owned();
    }
    model
}

/// One field of a protobuf message: its number and what it holds.
struct Field<'a>(u64, Part<'a>);

enum Part<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    /// Four or eight bytes, which nothing here needs.
    Fixed,
}

/// A message's fields, up to its end or to where it stops being one.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, length: u64) -> Option<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(usize::try_from(length).ok()?)?;
        self.0 = rest;
        Some(part)
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = Field<'a>;

    fn next(&mut self) -> Option<Field<'a>> {
        let tag = varint(&mut self.0)?;
        let part = match tag & 7 {
            0 => Part::Number(varint(&mut self.0)?),
            1 => self.take(8).map(|_| Part::Fixed)?,
            2 => {
                let length = varint(&mut self.0)?;
                Part::Bytes(self.take(length)?)
            }
            5 => self.take(4).map(|_| Part::Fixed)?,
            _ => return None,
        };
        Some(Field(tag >> 3, part))
    }
}

/// Seven bits a byte, the low ones first, as long as the eighth is set.
fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for (i, byte) in bytes.iter().take(10).enumerate() {
        value |= u64::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            *bytes = &bytes[i + 1..];
            return Some(value);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_goes_by_its_price_lists_name_whatever_its_effort() {
        for (id, name, expected) in [
            ("gemini-4-neon", "Gemini 4 Neon (High)", "gemini-4-neon"),
            ("gemini-4-neon-a", "Gemini 4 Neon (XHigh)", "gemini-4-neon"),
            ("gemini-4-hydrogen-tiered-xhigh", "", "gemini-4-hydrogen"),
            (
                "gemini-flash-worker-agy",
                "Gemini 4 Hydrogen (Orchestrator)",
                "gemini-4-hydrogen",
            ),
            (
                "gemini-pro-orchestrator-argon",
                "Orchestrator (Argon)",
                "gemini-4-argon",
            ),
            ("gemini-3.8-flash-tiered", "", "gemini-3.8-flash"),
            (
                "claude-opus-5-5-thinking",
                "Claude Opus 5.5 (Thinking)",
                "claude-opus-5-5",
            ),
            (
                "gpt-oss-120b-medium",
                "GPT-OSS 120B (Medium)",
                "gpt-oss-120b",
            ),
            ("gemini-4-neon", "Gemini Neon (High)", "gemini-4-neon"),
            ("", "Claude Opus 5.5 (Thinking)", "claude-opus-5-5"),
            ("", "", "unknown"),
        ] {
            assert_eq!(model(id, name), expected, "{id} {name}");
        }
    }

    #[test]
    fn a_path_becomes_a_uri_sqlite_opens() {
        assert_eq!(
            file_uri(Path::new("/Users/a b/100%/x?#.db")),
            "file:///Users/a b/100%25/x%3F%23.db"
        );
        assert_eq!(
            file_uri(Path::new(r"C:\Users\a\x.db")),
            "file:///C:/Users/a/x.db"
        );
    }

    #[test]
    fn what_is_no_message_ends_where_it_stops_being_one() {
        assert_eq!(Fields(&[]).count(), 0);
        // A length past the end, a number with no end, a kind that is not there.
        assert_eq!(Fields(&[0x12, 0x7f, 1]).count(), 0);
        assert_eq!(Fields(&[0x80; 12]).count(), 0);
        assert_eq!(Fields(&[0x0b]).count(), 0);
        let mut rest: &[u8] = &[0xac, 0x02, 0x01];
        assert_eq!((varint(&mut rest), rest), (Some(300), &[0x01][..]));
    }
}
