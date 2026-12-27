//! The tokens of the agents other than Claude Code, by day, account and model, from what Codex
//! and Antigravity write on this computer. Kept beside [`TokenLedger`](super::TokenLedger) in a
//! file of its own, so neither can spoil the other's counts: `agent-token-ledger.json`, and
//! `agent-token-ledger-seen/<date>.bin` for the answers already counted.
//!
//! Like that ledger it only reads, a little at a time, and keeps counts, dates, model names, ids
//! and hashes of file names: never a word of a conversation, nor where it was.

use std::collections::VecDeque;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::antigravity::{self, Conversation, ConversationState, Looks, Trouble};
use super::codex::{self, Line, Payer, Rollout, RolloutState};
use super::sign_ins::SignIns;
use super::{
    CHUNK_BYTES, DAY_MS, KEEP_DAYS, LedgerDays, LedgerProgress, LedgerSlots, LedgerSnapshot,
    MAX_LINE_BYTES, PERSIST_EVERY_MS, SLOT_DAYS, SeenDays, TickResult, TokenCounts,
    TokenLedgerError, Usage, bucket, counts_fields, counts_usage, hash_of, price_slots,
    slot_bucket, slot_fields, tokens_of,
};
use crate::continuation_journal::{
    OwnFile, PrivateJsonError, read_own_file, read_private_json, write_private_json,
};
use crate::fs_util::dirname;
use crate::shared::planning::{local_date, local_slot};
use crate::shared::time_zones::valid_time_zone;
use crate::shared::types::js::{JsMap, ser_num};
use crate::shared::vendor_prices::response_cost;

const VERSION: u8 = 1;
const MAX_BYTES: u64 = 16 * 1024 * 1024;
/// A file first seen untouched for longer is never read.
const MAX_AGE_DAYS: f64 = 90.0;
/// Answers read from a conversation at a time, so a long one does not hold up a tick.
const ANSWERS_AT_ONCE: u32 = 50;
/// A closed conversation written to this recently is left alone: a write may not be over.
const SETTLE_MS: f64 = 2_000.0;
/// The last answer of a conversation counts once nothing was written for this long, or another
/// one follows it: until then its numbers may still change.
const LAST_ANSWER_MS: f64 = 60_000.0;

/// Whose tokens they are, as the ledger's days name it: `codex:<ChatGPT account>` or
/// `antigravity:<Relay account>`, with `-est` after the agent when the account is likely but
/// not certain, and the agent alone when it is not known.
pub const CODEX: &str = "codex";
pub const ANTIGRAVITY: &str = "antigravity";
pub const ESTIMATED: &str = "-est";
/// [`SignedIn::Another`] in the record of the sign-ins.
const ANOTHER: &str = "?";

pub struct AgentTokenLedgerOptions {
    /// `<userData>/agent-token-ledger.json`.
    pub file: PathBuf,
    /// Codex's folder, `~/.codex`.
    pub codex: Option<PathBuf>,
    /// The folder of Google's agents, `~/.gemini`.
    pub antigravity: Option<PathBuf>,
    /// The planning time zone that days are calendar dates in.
    pub zone: Box<dyn FnMut() -> String + Send>,
    /// Epoch ms; the clock by default.
    pub now: Option<Box<dyn FnMut() -> f64 + Send>>,
    /// Wall time one tick may work for; it may finish the step it is in. 200 ms by default.
    pub budget_ms: Option<f64>,
}

/// Who an agent is signed in as.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SignedIn {
    /// Relay cannot tell.
    #[default]
    Unknown,
    /// An account, by ChatGPT's id for Codex and Relay's for Antigravity.
    Account(String),
    /// None of those: an API key, or a Google account Relay does not have.
    Another,
}

/// One look at who an agent is signed in as.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    /// When it was taken, epoch ms: an old look says nothing of what came after it.
    pub at: f64,
    pub who: SignedIn,
}

/// Relay's last looks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SignedInNow {
    pub codex: Look,
    pub antigravity: Look,
    /// Relay has one account of Antigravity's and no other.
    pub one_google: bool,
}

/// How full a plan's limit was when an answer came.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitReading {
    /// The ChatGPT account.
    pub account: String,
    /// Epoch ms.
    #[serde(serialize_with = "ser_num")]
    pub at: f64,
    /// The window's length.
    #[serde(serialize_with = "ser_num")]
    pub minutes: f64,
    #[serde(serialize_with = "ser_num")]
    pub percent: f64,
    /// Epoch ms.
    #[serde(serialize_with = "ser_num")]
    pub resets_at: f64,
}

/// What the ledger holds of one agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Agent<S> {
    sign_ins: SignIns,
    /// By a hash of the file's name.
    files: JsMap<S>,
}

impl<S> Default for Agent<S> {
    fn default() -> Self {
        Agent {
            sign_ins: SignIns::default(),
            files: JsMap::new(),
        }
    }
}

/// `agent-token-ledger.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Kept {
    version: u8,
    /// The time zone answers are dated in; none until the first tick names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    zone: Option<String>,
    /// A full pass has finished since the counts were last emptied.
    complete: bool,
    codex: Agent<RolloutState>,
    antigravity: Agent<ConversationState>,
    /// By date, answers of Antigravity's whose numbers Relay could not make out.
    unread: JsMap<u64>,
    /// Limit readings nobody has taken over yet: no log is read twice, so they are saved with it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    limits: Vec<LimitReading>,
    days: LedgerDays,
    slots: LedgerSlots,
    /// The length of each day's seen file that goes with these files.
    seen: JsMap<u64>,
}

/// One look at everything, possibly over many ticks.
#[derive(Default)]
struct Pass {
    /// Session logs seen for the first time: their first line says who was signed in. All of
    /// them are read before any answer is counted.
    met: VecDeque<Rollout>,
    rollouts: VecDeque<Rollout>,
    conversations: VecDeque<Conversation>,
}

/// A session log the budget paused in the middle.
struct Cursor {
    key: String,
    reader: Box<dyn Read + Send>,
    /// The unfinished line so far; dropped once it is over the line limit.
    pending: Vec<u8>,
    line_bytes: usize,
}

struct Tick {
    started: f64,
    deadline: f64,
    zone: String,
    /// The oldest date kept, and the oldest whose quarter hours are.
    cutoff: String,
    slot_cutoff: String,
}

/// One answer to count.
struct Counted<'a> {
    time: f64,
    who: String,
    model: &'a str,
    usage: Usage,
    /// The whole prompt's size: some prices go by it.
    prompt: f64,
}

impl Kept {
    fn count(&mut self, answer: &Counted<'_>, tick: &Tick) {
        let date = local_date(answer.time, &tick.zone);
        if date < tick.cutoff {
            return;
        }
        let cost = response_cost(answer.model, &date, answer.prompt, &answer.usage.0);
        let counts = bucket(&mut self.days, &date, &answer.who, answer.model);
        for (field, value) in counts_fields(counts).into_iter().zip(answer.usage.0) {
            *field += value;
        }
        counts.responses += 1.0;
        match cost {
            Some(cost) => counts.cost = Some(counts.cost.unwrap_or(0.0) + cost),
            None => {
                counts.unpriced = Some(counts.unpriced.unwrap_or(0.0) + tokens_of(&answer.usage));
            }
        }
        if date >= tick.slot_cutoff {
            let quarter = local_slot(answer.time, &tick.zone) as u32;
            let slot = slot_bucket(&mut self.slots, &date, &answer.who, quarter);
            for (field, value) in slot_fields(slot).into_iter().zip(answer.usage.0) {
                *field += value;
            }
            slot.cost += cost.unwrap_or(0.0);
        }
    }

    fn note_unread(&mut self, time: f64, tick: &Tick) {
        let date = local_date(time, &tick.zone);
        if date >= tick.cutoff {
            *self.unread.entry_or_insert_with(&date, || 0) += 1;
        }
    }

    /// How many days and files are kept.
    fn size(&self) -> usize {
        self.days.len()
            + self.slots.len()
            + self.unread.len()
            + self.codex.files.len()
            + self.antigravity.files.len()
    }
}

/// `codex:<account>`, `codex-est:<account>` or `codex`.
fn who(agent: &str, account: Option<(&str, bool)>) -> String {
    match account {
        Some((ANOTHER, _)) | None => agent.to_owned(),
        Some((account, true)) => format!("{agent}:{account}"),
        Some((account, false)) => format!("{agent}{ESTIMATED}:{account}"),
    }
}

/// Counts what Codex and Antigravity write on this computer. A tick works within a time budget;
/// a first scan spreads over many ticks and goes on after a restart.
pub struct AgentTokenLedger {
    file: PathBuf,
    codex_home: Option<PathBuf>,
    google_home: Option<PathBuf>,
    zone: Box<dyn FnMut() -> String + Send>,
    now: Box<dyn FnMut() -> f64 + Send>,
    budget_ms: f64,
    kept: Kept,
    /// Antigravity's answers already counted.
    seen: SeenDays,
    /// Looks at who is signed in that wait for the session logs a pass has yet to meet.
    looks: VecDeque<SignedInNow>,
    /// The one Antigravity account Relay has, when it has just one.
    only_google: Option<String>,
    /// The saved ledger cannot be opened now. It is tried again at every tick, and nothing is
    /// counted before that: an empty one would be saved over it.
    shut: bool,
    /// The seen files could not be trusted: count what goes by them anew.
    must_start_over: bool,
    dirty: bool,
    last_persist: f64,
    persist_failed: bool,
    pass: Option<Pass>,
    cursor: Option<Cursor>,
    /// Bytes of the files this pass still has to read, and of all it found.
    left_bytes: f64,
    all_bytes: f64,
}

impl AgentTokenLedger {
    pub fn new(options: AgentTokenLedgerOptions) -> Self {
        let mut ledger = AgentTokenLedger {
            seen: SeenDays::new(dirname(&options.file).join("agent-token-ledger-seen")),
            file: options.file,
            codex_home: options.codex,
            google_home: options.antigravity,
            zone: options.zone,
            now: options
                .now
                .unwrap_or_else(|| Box::new(|| crate::clock::now_ms() as f64)),
            budget_ms: options.budget_ms.unwrap_or(200.0),
            kept: Kept::default(),
            looks: VecDeque::new(),
            only_google: None,
            shut: false,
            must_start_over: false,
            dirty: false,
            last_persist: f64::NEG_INFINITY,
            persist_failed: false,
            pass: None,
            cursor: None,
            left_bytes: 0.0,
            all_bytes: 0.0,
        };
        ledger.load();
        ledger
    }

    pub fn snapshot(&self) -> LedgerSnapshot {
        LedgerSnapshot {
            days: self.kept.days.clone(),
            slots: Some(self.kept.slots.clone()),
            // The first scan reads every kept day, so its quarter hours come whole.
            slots_since: Some(0.0),
            progress: LedgerProgress {
                scanned_bytes: (self.all_bytes - self.left_bytes).max(0.0),
                total_bytes: self.all_bytes,
                complete: self.kept.complete,
                error: self.persist_failed.then_some(true),
            },
        }
    }

    /// Answers of Antigravity's since `date` whose numbers Relay could not make out.
    pub fn unread_since(&self, date: &str) -> u64 {
        self.kept
            .unread
            .iter()
            .filter(|(day, _)| day.as_str() >= date)
            .map(|(_, count)| count)
            .sum()
    }

    /// The limit readings found, until [`Self::limits_kept`] says that they are saved elsewhere.
    /// After a crash in between they come again.
    pub fn limits(&self) -> &[LimitReading] {
        &self.kept.limits
    }

    /// The first `count` of the limit readings are saved elsewhere.
    pub fn limits_kept(&mut self, count: usize) {
        self.dirty |= count > 0;
        self.kept.limits.drain(..count.min(self.kept.limits.len()));
    }

    /// One budgeted step of a pass, with who is signed in now. The result says whether it
    /// finished the pass.
    pub fn tick(&mut self, signed_in: &SignedInNow) -> Result<TickResult, TokenLedgerError> {
        if self.shut {
            self.load();
        }
        if self.shut {
            return Err(TokenLedgerError::Shut);
        }
        let started = (self.now)();
        let zone = (self.zone)();
        if !valid_time_zone(&zone) {
            return Err(TokenLedgerError::InvalidZone(zone));
        }
        let tick = Tick {
            started,
            deadline: started + self.budget_ms,
            cutoff: local_date(started - KEEP_DAYS * DAY_MS, &zone),
            slot_cutoff: local_date(started - (SLOT_DAYS - 1.0) * DAY_MS, &zone),
            zone,
        };
        if self.must_start_over || self.kept.zone.as_ref().is_some_and(|z| *z != tick.zone) {
            self.start_over()?;
        }
        if self.kept.zone.is_none() {
            self.kept.zone = Some(tick.zone.clone());
            self.dirty = true;
        }
        let mut pass = match self.pass.take() {
            Some(pass) => pass,
            None => self.look(started),
        };
        self.looks.push_back(signed_in.clone());
        let done = self.steps(&mut pass, &tick);
        let complete = matches!(done, Ok(true));
        if !complete {
            self.pass = Some(pass);
        }
        done?;
        if complete && !self.kept.complete {
            self.kept.complete = true;
            self.dirty = true;
        }
        self.prune(&tick);
        // The hashes reach the disk before any count that goes with them.
        self.seen.flush()?;
        if self.dirty && (complete || (self.now)() - self.last_persist >= PERSIST_EVERY_MS) {
            // Counting goes on in memory; the progress says the ledger is unsaved, and the save
            // is tried again later.
            let _ = self.persist();
        }
        Ok(TickResult { complete })
    }

    fn notice(&mut self, signed_in: &SignedInNow) {
        match &signed_in.antigravity.who {
            _ if !signed_in.one_google => self.only_google = None,
            SignedIn::Account(id) => self.only_google = Some(id.clone()),
            SignedIn::Unknown | SignedIn::Another => {}
        }
        let Kept {
            codex, antigravity, ..
        } = &mut self.kept;
        for (sign_ins, look) in [
            (&mut codex.sign_ins, &signed_in.codex),
            (&mut antigravity.sign_ins, &signed_in.antigravity),
        ] {
            let account = match &look.who {
                SignedIn::Unknown => continue,
                SignedIn::Account(id) => id,
                SignedIn::Another => ANOTHER,
            };
            self.dirty |= sign_ins.seen(account, look.at);
        }
    }

    /// Lists what there is to read: files that are new or changed since they were last read.
    fn look(&mut self, now: f64) -> Pass {
        let mut pass = Pass::default();
        let too_old = now - MAX_AGE_DAYS * DAY_MS;
        (self.left_bytes, self.all_bytes) = (0.0, 0.0);
        let rollouts = self.codex_home.as_deref().map(codex::list);
        for rollout in rollouts.unwrap_or_default() {
            match self.kept.codex.files.get(&rollout.key) {
                None if rollout.mtime_ms < too_old => continue,
                None => pass.met.push_back(rollout.clone()),
                Some(state) if state.broken => continue,
                Some(state) if (state.size, state.mtime_ms) == (rollout.size, rollout.mtime_ms) => {
                    self.all_bytes += rollout.size;
                    continue;
                }
                Some(_) => {}
            }
            self.all_bytes += rollout.size;
            self.left_bytes += rollout.size;
            pass.rollouts.push_back(rollout);
        }
        let conversations = self.google_home.as_deref().map(antigravity::list);
        for conversation in conversations.unwrap_or_default() {
            match self.kept.antigravity.files.get(&conversation.key) {
                None if conversation.looks.changed_at() < too_old => continue,
                Some(state) if state.looks == conversation.looks => {
                    self.all_bytes += conversation.looks.size;
                    continue;
                }
                _ => {}
            }
            self.all_bytes += conversation.looks.size;
            self.left_bytes += conversation.looks.size;
            pass.conversations.push_back(conversation);
        }
        pass
    }

    /// At least one step per tick, so a tiny budget still gets on. Whether the pass is done.
    fn steps(&mut self, pass: &mut Pass, tick: &Tick) -> Result<bool, TokenLedgerError> {
        loop {
            if let Some(rollout) = pass.met.pop_front() {
                self.meet(&rollout);
            } else if let Some(look) = self.looks.pop_front() {
                // After the logs that were opened before it: a sighting between two others tells
                // less when it comes last. Every look counts, also one of a tick that ended
                // before all logs were met.
                self.notice(&look);
                continue;
            } else if let Some(rollout) = pass.rollouts.front() {
                if self.read_rollout(rollout, tick) {
                    self.left_bytes -= rollout.size;
                    pass.rollouts.pop_front();
                }
            } else if let Some(conversation) = pass.conversations.front() {
                if self.read_conversation(conversation, tick)? {
                    self.left_bytes -= conversation.looks.size;
                    pass.conversations.pop_front();
                }
            } else {
                self.left_bytes = 0.0;
                return Ok(true);
            }
            if (self.now)() >= tick.deadline {
                return Ok(false);
            }
        }
    }

    /// Reads the first line of a session log seen for the first time.
    fn meet(&mut self, rollout: &Rollout) {
        // Not one of Codex's, or not written yet: looked at again on the next pass.
        let Some(opened) = codex::opened(&rollout.path) else {
            return;
        };
        if let Some(account) = &opened.account {
            self.kept.codex.sign_ins.seen(account, opened.at);
        }
        let state = RolloutState {
            own_from: opened.own_from,
            payer: opened.payer,
            ..RolloutState::default()
        };
        self.keep(rollout, state);
    }

    fn keep(&mut self, rollout: &Rollout, state: RolloutState) {
        self.kept.codex.files.insert(rollout.key.as_str(), state);
        self.dirty = true;
    }

    /// Reads a session log on from where reading stopped; false when the budget paused it. One
    /// that cannot be opened is left as it is, so a bad file never stalls the scan.
    fn read_rollout(&mut self, rollout: &Rollout, tick: &Tick) -> bool {
        let Some(mut state) = self.kept.codex.files.get(&rollout.key).cloned() else {
            return true;
        };
        let paused = self.cursor.take().filter(|c| c.key == rollout.key);
        let mut cursor = match paused {
            Some(cursor) => cursor,
            None => {
                if rollout.size < state.offset {
                    state.broken = true;
                    self.keep(rollout, state);
                    return true;
                }
                let Ok(reader) = codex::open(&rollout.path, state.offset as u64) else {
                    return true;
                };
                Cursor {
                    key: rollout.key.clone(),
                    reader,
                    pending: Vec::new(),
                    line_bytes: 0,
                }
            }
        };
        let mut chunk = vec![0; CHUNK_BYTES];
        loop {
            let read = match cursor.reader.read(&mut chunk) {
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                // Not its end: the next pass reads on from here.
                Err(_) => {
                    self.keep(rollout, state);
                    return true;
                }
            };
            if read == 0 {
                (state.size, state.mtime_ms) = (rollout.size, rollout.mtime_ms);
                self.keep(rollout, state);
                return true;
            }
            let mut rest = &chunk[..read];
            while let Some(end) = memchr::memchr(b'\n', rest) {
                let length = cursor.line_bytes + end;
                // Oversized lines are skipped without parsing.
                if length <= MAX_LINE_BYTES {
                    let line = if cursor.pending.is_empty() {
                        codex::line(&rest[..end])
                    } else {
                        cursor.pending.extend_from_slice(&rest[..end]);
                        codex::line(&cursor.pending)
                    };
                    if let Some(line) = line {
                        self.count_line(&mut state, line, tick);
                    }
                }
                state.offset += (length + 1) as f64;
                cursor.pending.clear();
                cursor.line_bytes = 0;
                rest = &rest[end + 1..];
            }
            // A line with no newline yet stays unread: the offset stops before it.
            cursor.line_bytes += rest.len();
            if cursor.line_bytes <= MAX_LINE_BYTES {
                cursor.pending.extend_from_slice(rest);
            } else {
                cursor.pending.clear();
            }
            if (self.now)() >= tick.deadline {
                self.cursor = Some(cursor);
                self.keep(rollout, state);
                return false;
            }
        }
    }

    fn count_line(&mut self, state: &mut RolloutState, line: Line, tick: &Tick) {
        let tokens = match line {
            Line::Model(model) => {
                state.model = Some(model);
                return;
            }
            Line::Tokens(tokens) => tokens,
        };
        let account = match (state.payer, self.kept.codex.sign_ins.at(tokens.time)) {
            (Payer::SignedIn, account) => account,
            (Payer::Likely, account) => account.map(|(account, _)| (account, false)),
            (Payer::Nobody, _) => None,
        };
        if let Some((account, true)) = account.filter(|(account, _)| *account != ANOTHER) {
            let readings = tokens.windows.iter().map(|window| LimitReading {
                account: account.to_owned(),
                at: tokens.time,
                minutes: window.minutes,
                percent: window.percent,
                resets_at: window.resets_at,
            });
            self.kept.limits.extend(readings);
        }
        let who = who(CODEX, account);
        if let Some((usage, prompt)) = state.add(&tokens) {
            let answer = Counted {
                time: tokens.time,
                who,
                model: state.model.as_deref().unwrap_or("unknown"),
                usage,
                prompt,
            };
            self.kept.count(&answer, tick);
        }
    }

    /// Reads the next answers of a conversation; true when there are none left, or it is one
    /// for the next pass.
    fn read_conversation(
        &mut self,
        listed: &Conversation,
        tick: &Tick,
    ) -> Result<bool, TokenLedgerError> {
        // As it looks now: a long pass may have listed it a while ago.
        let Some(conversation) = listed.now() else {
            return Ok(true);
        };
        let quiet = (self.now)() - conversation.looks.changed_at();
        let state = self.kept.antigravity.files.get(&conversation.key);
        let mut state = state.cloned().unwrap_or_default();
        let live = conversation.is_open();
        if !live && (0.0..SETTLE_MS).contains(&quiet) {
            return Ok(true);
        }
        // One more than are counted at a time, to know whether the last one is among them.
        let read = antigravity::open(&conversation.path, live)
            .and_then(|db| antigravity::unread(&db, &mut state, ANSWERS_AT_ONCE + 1));
        // Read without a lock and written to meanwhile: half of it may be old and half new.
        if !live && Looks::of(&conversation.path) != Some(conversation.looks) {
            return Ok(true);
        }
        let mut answers = match read {
            Ok(answers) => answers,
            Err(Trouble::Busy) => return Ok(true),
            Err(Trouble::Unknown) => {
                // Said once, not every time it changes.
                if !state.odd {
                    self.kept.note_unread(conversation.looks.changed_at(), tick);
                }
                (state.looks, state.odd) = (conversation.looks, true);
                self.settle(&conversation, state);
                return Ok(true);
            }
        };
        let last = answers.len() <= ANSWERS_AT_ONCE as usize;
        answers.truncate(ANSWERS_AT_ONCE as usize);
        let waits = last && (0.0..LAST_ANSWER_MS).contains(&quiet) && answers.pop().is_some();
        for answer in &answers {
            self.count_answer(answer, &conversation, tick)?;
            (state.next, state.last) = (answer.number + 1, answer.mark());
        }
        // One not read to its end is read on at the next pass.
        state.looks = if last && !waits {
            conversation.looks
        } else {
            Looks::default()
        };
        state.odd = false;
        self.settle(&conversation, state);
        Ok(last)
    }

    fn settle(&mut self, conversation: &Conversation, state: ConversationState) {
        let files = &mut self.kept.antigravity.files;
        files.insert(conversation.key.as_str(), state);
        self.dirty = true;
    }

    fn count_answer(
        &mut self,
        answer: &antigravity::Answer,
        conversation: &Conversation,
        tick: &Tick,
    ) -> Result<(), TokenLedgerError> {
        let Some(usage) = answer.usage else {
            let time = answer.time.unwrap_or(conversation.looks.changed_at());
            self.kept.note_unread(time, tick);
            return Ok(());
        };
        let Some(time) = answer.time.filter(|_| tokens_of(&usage) > 0.0) else {
            return Ok(());
        };
        let date = local_date(time, &tick.zone);
        if date < tick.cutoff {
            return Ok(());
        }
        // A copy keeps its time, so it is on the same day as the original.
        if let Some(id) = &answer.id {
            let hash = hash_of(id);
            if self.seen.has(&date, &hash)? {
                return Ok(());
            }
            self.seen.add(&date, hash)?;
        }
        let sign_ins = &self.kept.antigravity.sign_ins;
        let account = sign_ins.at(time).or_else(|| {
            // Before Relay first looked nobody saw who was signed in. With one account in Relay,
            // and never another one seen, it was most likely that one.
            let only = sign_ins.only()?;
            (Some(only) == self.only_google.as_deref()).then_some((only, false))
        });
        let Usage([input, _, cache_write, cache_read]) = usage;
        let answer = Counted {
            time,
            who: who(ANTIGRAVITY, account),
            model: &answer.model,
            usage,
            prompt: input + cache_write + cache_read,
        };
        self.kept.count(&answer, tick);
        Ok(())
    }

    /// Counts Antigravity's answers anew: their counts, their hashes and what was read go
    /// together. The emptied ledger is saved before the seen files go; until this succeeds every
    /// tick tries it again. Codex's counts stay, on the days they were counted for: it compresses
    /// its logs after about a week, so most could not be counted again. Who was signed in stays
    /// known.
    fn start_over(&mut self) -> Result<(), TokenLedgerError> {
        self.must_start_over = true;
        let kept = &mut self.kept;
        kept.zone = None;
        kept.complete = false;
        kept.antigravity.files = JsMap::new();
        kept.unread = JsMap::new();
        only_codex(&mut kept.days);
        only_codex(&mut kept.slots);
        self.pass = None;
        self.cursor = None;
        self.seen.forget();
        self.persist()?;
        self.seen.remove_all()?;
        self.must_start_over = false;
        Ok(())
    }

    /// Drops days older than 120 days with their seen hashes, and files last written well before
    /// that: seen again they are too old to read, and if written to since, their old lines fall
    /// on dropped days.
    fn prune(&mut self, tick: &Tick) {
        let kept = &mut self.kept;
        let before = kept.size();
        kept.days.retain(|date, _| *date >= tick.cutoff);
        kept.slots.retain(|date, _| *date >= tick.slot_cutoff);
        kept.unread.retain(|date, _| *date >= tick.cutoff);
        let forget_before = tick.started - (KEEP_DAYS + 2.0) * DAY_MS;
        // One not read to its end yet has no time.
        let keep = |written: f64| written == 0.0 || written >= forget_before;
        kept.codex.files.retain(|_, state| keep(state.mtime_ms));
        let conversations = &mut kept.antigravity.files;
        conversations.retain(|_, state| keep(state.looks.changed_at()));
        kept.codex.sign_ins.forget_before(forget_before);
        kept.antigravity.sign_ins.forget_before(forget_before);
        self.dirty |= kept.size() != before;
        for date in self.seen.dates() {
            if date < tick.cutoff {
                self.seen.drop_day(&date);
                self.dirty = true;
            }
        }
    }

    fn persist(&mut self) -> Result<(), TokenLedgerError> {
        self.last_persist = (self.now)();
        self.kept.version = VERSION;
        self.kept.seen = self.seen.bytes.clone();
        if let Err(error) = write_private_json(&self.file, &self.kept, MAX_BYTES) {
            self.persist_failed = true;
            return Err(error.into());
        }
        self.persist_failed = false;
        self.dirty = false;
        self.seen.remove_dropped();
        Ok(())
    }

    /// A ledger that makes no sense starts empty, and so do the seen hashes, or the next scan
    /// would find every answer already counted.
    fn load(&mut self) {
        let found = read_own_file(&self.file, MAX_BYTES, |kept: &Kept| kept.version == VERSION);
        self.shut = matches!(found, OwnFile::Shut);
        self.kept = match found {
            OwnFile::Read(kept) => kept,
            OwnFile::New => Kept::default(),
            OwnFile::Shut => return,
        };
        let seen = &self.kept.seen;
        let seen = seen
            .iter()
            .map(|(date, length)| (date.clone(), (*length).into()));
        if !self.seen.restore(&seen.collect()) {
            self.must_start_over = true;
            self.seen.forget();
        }
        for (date, by_who) in self.kept.days.iter_mut() {
            for (who, by_model) in by_who.iter_mut() {
                for (model, counts) in by_model.iter_mut() {
                    let added = price_unpriced(model, date, counts);
                    if added > 0.0 {
                        price_slots(&mut self.kept.slots, date, who, added);
                        self.dirty = true;
                    }
                }
            }
        }
    }
}

/// Leaves the counts of Codex's accounts and no others.
fn only_codex<C>(days: &mut JsMap<JsMap<C>>) {
    days.retain(|_, by_who| {
        by_who.retain(|who, _| who.starts_with(CODEX));
        !by_who.is_empty()
    });
}

/// The ledger as it was last saved, for a reader that never counts: `relay tokens`. None when
/// there is none yet; one this Relay does not know is a [`PrivateJsonError::Json`].
pub fn read_agent_ledger(file: &Path) -> Result<Option<LedgerSnapshot>, PrivateJsonError> {
    let saved = match read_private_json(file, MAX_BYTES) {
        Err(error) if error.is_not_found() => return Ok(None),
        saved => serde_json::from_value::<Kept>(saved?)?,
    };
    if saved.version != VERSION {
        let error: serde_json::Error = serde::de::Error::custom("another version");
        return Err(error.into());
    }
    Ok(Some(LedgerSnapshot {
        days: saved.days,
        slots: Some(saved.slots),
        slots_since: Some(0.0),
        progress: LedgerProgress {
            complete: saved.complete,
            ..LedgerProgress::default()
        },
    }))
}

/// Gives tokens counted while their model had no price an estimated cost, now that it has one.
/// What it added.
fn price_unpriced(model: &str, date: &str, counts: &mut TokenCounts) -> f64 {
    let unpriced = counts.unpriced.unwrap_or(0.0);
    let usage = counts_usage(counts);
    let all = tokens_of(&usage);
    if unpriced <= 0.0 || all <= 0.0 {
        return 0.0;
    }
    // How large each prompt was is not known any more.
    let Some(whole) = response_cost(model, date, 0.0, &usage.0) else {
        return 0.0;
    };
    let added = whole * (unpriced / all).min(1.0);
    counts.cost = Some(counts.cost.unwrap_or(0.0) + added);
    counts.unpriced = Some(0.0);
    counts.cost_estimated = Some(true);
    added
}
