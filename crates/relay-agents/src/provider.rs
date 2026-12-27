//! The seam every agent adapter implements to run turns for the engine.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::model::{
    Agent, AppendField, ApprovalChoice, ApprovalOption, BackgroundCommand, Capabilities, Failure,
    FileDiff, ItemKind, ItemStatus, Limits, Model, Thread, TurnOptions, TurnUsage,
};

pub use crate::model::AccountInfo;

/// An account opened for one turn. `guard` is dropped when the turn ends.
pub struct OpenAccount {
    pub name: String,
    pub profile: PathBuf,
    pub guard: Box<dyn Send + Sync>,
}

impl fmt::Debug for OpenAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAccount")
            .field("name", &self.name)
            .field("profile", &self.profile)
            .field("guard", &"..")
            .finish()
    }
}

pub trait Accounts: Send + Sync {
    /// The accounts a thread of `agent` may run as. Empty when the agent has no account choice.
    fn list(&self, agent: Agent) -> Vec<AccountInfo>;
    /// Opens `account_id` for a turn of `agent`. The error is a plain sentence for the owner.
    fn open(&self, agent: Agent, account_id: &str) -> Result<OpenAccount, String>;
    /// What the host already knows about the limits of `account_id` (an account of
    /// [`Accounts::list`]), or, with `None`, of the account `agent`'s own CLI is signed in with.
    /// `None` when the host keeps nothing for it: the engine then shows the account with no
    /// figures, or asks the agent's provider ([`Provider::limits`]) for the CLI. Called outside
    /// the engine's lock; it reads only what the host keeps, and must not call into the engine.
    fn limits(&self, _agent: Agent, _account_id: Option<&str>) -> Option<Limits> {
        None
    }
    /// The account of [`Accounts::list`] that `agent`'s own app is signed in with now, for work
    /// where the owner chose none. Never a work account: that is only used where the owner does.
    fn in_use(&self, _agent: Agent) -> Option<String> {
        None
    }
}

/// Default [`Accounts`] implementation: no accounts exist and opening always fails.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoAccounts;

impl Accounts for NoAccounts {
    fn list(&self, _agent: Agent) -> Vec<AccountInfo> {
        Vec::new()
    }

    fn open(&self, _agent: Agent, _account_id: &str) -> Result<OpenAccount, String> {
        Err("No accounts are configured.".to_owned())
    }
}

/// One file of a message, already on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnFile {
    pub path: PathBuf,
    pub name: String,
    pub mime: String,
}

#[derive(Clone, Debug)]
pub struct TurnRequest {
    /// As it was when the turn started.
    pub thread: Thread,
    /// The project's folder.
    pub folder: PathBuf,
    /// The engine's message id for this turn.
    pub message_id: String,
    /// Model, effort and access for this turn.
    pub options: TurnOptions,
    pub text: String,
    pub files: Vec<TurnFile>,
    /// The account opened for this turn, when the thread names an account.
    pub account: Option<Arc<OpenAccount>>,
    /// What the provider asked to keep with the thread's native session
    /// ([`ProviderEvent::NativeRecord`]), as it was when the turn started.
    pub native_record: Option<String>,
    /// The tool server through which the turn's agent gives work to other agents; none for a
    /// sub-session, and while the owner has that turned off.
    pub agents: Option<AgentsServer>,
    /// A folder of Relay's own for what the turn passes through files, out of the reach of the
    /// commands of a sandboxed agent, which may write among the temporary files. It may not be
    /// there yet, and what is left in it goes when Relay opens again.
    pub runs: PathBuf,
}

/// How an agent's CLI runs the tool server of [`crate::calls`], over stdin and stdout. Its tools
/// need no permission: what they start is held to the turn's own access.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentsServer {
    /// The `relay` executable.
    pub command: PathBuf,
    /// The thread's folder of calls.
    pub dir: PathBuf,
}

impl AgentsServer {
    /// The longest one call takes to be answered, with room to spare: a CLI must not give up on
    /// one before.
    pub const CALL_LIMIT: Duration = Duration::from_secs(3600);

    pub fn args(&self) -> [&'static str; 1] {
        [crate::calls::COMMAND]
    }

    pub fn env(&self) -> [(&'static str, String); 2] {
        [
            (
                crate::calls::DIR_ENV,
                self.dir.to_string_lossy().into_owned(),
            ),
            (crate::calls::HOST_PID_ENV, std::process::id().to_string()),
        ]
    }
}

/// The owner's answer to an approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalAnswer {
    pub option_id: String,
    pub choice: ApprovalChoice,
}

struct ReplySlot<T> {
    value: Option<T>,
    closed: bool,
    /// Whether the [`ReplyReceiver`] still exists.
    receiver: bool,
}

struct ReplyInner<T> {
    slot: Mutex<ReplySlot<T>>,
    cv: Condvar,
}

/// Sender half of a one-shot answer held by the engine. Dropping it without answering ends
/// the provider's wait with no answer.
pub struct Reply<T> {
    inner: Arc<ReplyInner<T>>,
}

impl<T> fmt::Debug for Reply<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Reply(..)")
    }
}

/// Receiver half of a one-shot answer kept by the provider.
pub struct ReplyReceiver<T> {
    inner: Arc<ReplyInner<T>>,
}

impl<T> fmt::Debug for ReplyReceiver<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReplyReceiver(..)")
    }
}

impl<T> Reply<T> {
    /// Creates a matched `(Reply, ReplyReceiver)` one-shot pair.
    pub fn pair() -> (Self, ReplyReceiver<T>) {
        let inner = Arc::new(ReplyInner {
            slot: Mutex::new(ReplySlot {
                value: None,
                closed: false,
                receiver: true,
            }),
            cv: Condvar::new(),
        });
        (
            Self {
                inner: Arc::clone(&inner),
            },
            ReplyReceiver { inner },
        )
    }

    /// Delivers the answer to the waiting receiver. Returns `false` when the receiver was already
    /// gone, so nobody will ever read the answer.
    pub fn send(self, value: T) -> bool {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        slot.closed = true;
        let delivered = slot.receiver;
        if delivered {
            slot.value = Some(value);
        }
        self.inner.cv.notify_all();
        delivered
    }
}

impl<T> Drop for Reply<T> {
    fn drop(&mut self) {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        if !slot.closed {
            slot.closed = true;
            self.inner.cv.notify_all();
        }
    }
}

impl<T> Drop for ReplyReceiver<T> {
    fn drop(&mut self) {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        slot.receiver = false;
        slot.value = None;
    }
}

impl<T> ReplyReceiver<T> {
    /// Blocks until an answer arrives (`Some`) or the sender is dropped without answering (`None`).
    pub fn recv(&self) -> Option<T> {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        while slot.value.is_none() && !slot.closed {
            slot = self.inner.cv.wait(slot).unwrap_or_else(|e| e.into_inner());
        }
        slot.value.take()
    }

    /// Waits up to `timeout` for an answer. Returns `Err(RecvTimeoutError::Disconnected)` if the
    /// sender was dropped without answering, or `Err(RecvTimeoutError::Timeout)` if the wait
    /// expired first.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<T, RecvTimeoutError> {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(value) = slot.value.take() {
            return Ok(value);
        }
        if slot.closed {
            return Err(RecvTimeoutError::Disconnected);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(RecvTimeoutError::Timeout);
            };
            let (guard, wait_res) = self
                .inner
                .cv
                .wait_timeout(slot, remaining)
                .unwrap_or_else(|e| e.into_inner());
            slot = guard;
            if let Some(value) = slot.value.take() {
                return Ok(value);
            }
            if slot.closed {
                return Err(RecvTimeoutError::Disconnected);
            }
            if wait_res.timed_out() {
                return Err(RecvTimeoutError::Timeout);
            }
        }
    }
}

/// A stop flag the provider can poll or wait on with a timeout.
#[derive(Clone, Debug, Default)]
pub struct Stop {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl Stop {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self) {
        let (lock, cv) = &*self.inner;
        let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !*stopped {
            *stopped = true;
            cv.notify_all();
        }
    }

    pub fn is_set(&self) -> bool {
        let (lock, _) = &*self.inner;
        *lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits up to `duration` for stop to be set. Returns `true` if stop is set, `false` if the
    /// timeout elapsed first.
    pub fn wait(&self, duration: Duration) -> bool {
        let (lock, cv) = &*self.inner;
        let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
        if *stopped {
            return true;
        }
        let deadline = Instant::now() + duration;
        while !*stopped {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (guard, wait_res) = cv
                .wait_timeout(stopped, remaining)
                .unwrap_or_else(|e| e.into_inner());
            stopped = guard;
            if *stopped {
                return true;
            }
            if wait_res.timed_out() {
                return false;
            }
        }
        true
    }
}

/// What a provider reports while a turn runs. `key` is the provider's own name for an item
/// within this turn; the engine maps it to the stored item.
#[derive(Debug)]
pub enum ProviderEvent {
    NativeId(String),
    /// The provider's own record about the thread's native session (for example the mode that
    /// stands for `ask`). The engine keeps it with the thread's native id and hands it back on
    /// every later turn in [`TurnRequest::native_record`].
    NativeRecord(String),
    Title(String),
    Started {
        key: String,
        kind: ItemKind,
    },
    Updated {
        key: String,
        kind: ItemKind,
        status: ItemStatus,
    },
    Append {
        key: String,
        field: AppendField,
        chunk: String,
    },
    Approval {
        key: String,
        tool: String,
        /// Everything the action does that is not in `diffs`.
        detail: String,
        /// The file changes the action makes, as exact diffs (see `providers::diff::exact_file_diff`).
        diffs: Vec<FileDiff>,
        options: Vec<ApprovalOption>,
        reply: Reply<ApprovalAnswer>,
    },
    /// The CLI no longer waits for the answer to this approval, and had none from Relay.
    ApprovalWithdrawn {
        key: String,
    },
    /// The CLI did not get the answer to this approval: the owner's answer, if one was given,
    /// could not be passed on. Its card no longer says that anything was decided.
    ApprovalNotDelivered {
        key: String,
    },
    Question {
        key: String,
        prompt: String,
        choices: Vec<String>,
        reply: Reply<String>,
    },
    /// The CLI no longer waits for the answer to this question.
    QuestionWithdrawn {
        key: String,
    },
    Usage(TurnUsage),
    /// The model the agent chose by itself for a new session, by the agent's own name for it: what
    /// a turn runs on when it names no model. The engine keeps the last one for the agent (and its
    /// account), and marks it in the model list ([`Provider::mark_default`]).
    DefaultModel(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum TurnEnd {
    Completed,
    Interrupted,
    Failed(Failure),
}

pub trait Sink: Send + Sync {
    fn event(&self, event: ProviderEvent);
}

/// A conversation an agent keeps on this computer, started outside Relay (in a terminal, in the
/// vendor's own app). Its title is text another program wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalSession {
    pub native_id: String,
    /// The agent's title, or the first words of the first message; empty when neither is known.
    pub title: String,
    /// Unix ms; 0 when the agent does not say.
    pub updated_at: i64,
    /// Unix ms it started (its first message, or the creation of the file that keeps it); 0 when
    /// the agent does not say.
    pub created_at: i64,
    /// Claude only: the Relay account whose profile keeps it.
    pub account_id: Option<String>,
    pub account_name: Option<String>,
    /// Looks open in another program right now.
    pub live: bool,
}

/// One message of such a conversation: the owner's or the agent's words, as the agent kept them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalMessage {
    pub from_owner: bool,
    pub text: String,
    /// Unix ms, when the agent's record says.
    pub at: Option<i64>,
}

/// Told when what a provider's [`Provider::capabilities`] says changed by itself (not because a
/// turn asked). The engine hands one to every provider it holds; a provider calls it outside any
/// lock of its own.
pub type CapabilitiesChanged = Arc<dyn Fn() + Send + Sync>;

/// Told when what a provider's [`Provider::limits`] says changed (its CLI reported new figures, or
/// a read of them ended). A provider calls it outside any lock of its own.
pub type LimitsChanged = Arc<dyn Fn() + Send + Sync>;

pub trait Provider: Send + Sync {
    fn capabilities(&self) -> Capabilities;
    /// Keeps `notify`, to be called whenever [`Provider::capabilities`] comes to say something else
    /// by itself (a handshake that tells what the CLI takes). Called by the engine before the
    /// provider runs anything; a provider whose capabilities never change ignores it.
    fn on_capabilities_changed(&self, _notify: CapabilitiesChanged) {}
    /// What the agent's CLI last reported about the limits of the account it is signed in with
    /// (`source` is [`crate::model::LimitSource::Cli`]). `None` when the provider has no such
    /// source. It never starts anything to find out.
    fn limits(&self) -> Option<Limits> {
        None
    }
    /// Lets the provider read its CLI's limits again, in the background, when its own rules allow
    /// (for Antigravity: at most once every five minutes, one read at a time). Returns at once;
    /// the new figures are told through the [`Provider::on_limits_changed`] notifier.
    fn refresh_limits(&self) {}
    /// Keeps `notify`, to be called whenever [`Provider::limits`] comes to say something else.
    /// Called by the engine before the provider runs anything.
    fn on_limits_changed(&self, _notify: LimitsChanged) {}
    fn models(&self, account_id: Option<&str>) -> Vec<Model>;
    /// Marks the default in `models` (this provider's own list, which marks none): the one `ran`
    /// stands for, which the agent last chose by itself ([`ProviderEvent::DefaultModel`]). A name
    /// the list does not hold marks nothing. A pure function of its arguments: the engine calls it
    /// under its lock.
    fn mark_default(&self, models: &mut Vec<Model>, ran: &str) {
        for model in models {
            let level = model.variants.iter().find(|v| v.id == ran);
            if level.is_none() && model.id != ran {
                continue;
            }
            if let Some(level) = level {
                model.default_effort = Some(level.effort.clone());
            }
            model.is_default = true;
            return;
        }
    }
    /// Conversations this agent keeps for `folder` (compared as canonical paths), newest first,
    /// at most `limit`. Called outside the engine's lock. The error is a plain sentence.
    fn external_sessions(
        &self,
        _folder: &Path,
        _limit: usize,
    ) -> Result<Vec<ExternalSession>, String> {
        Ok(Vec::new())
    }
    /// The conversation `native_id` found again in the agent's own record, for `account_id` when
    /// the agent has accounts: `None` unless that record says it belongs to `folder`.
    fn external_session(
        &self,
        _folder: &Path,
        _native_id: &str,
        _account_id: Option<&str>,
    ) -> Result<Option<ExternalSession>, String> {
        Ok(None)
    }
    /// The messages of one of them, oldest first, at most the last `limit`. Only a conversation
    /// whose record says it belongs to `folder` is read.
    fn external_messages(
        &self,
        _folder: &Path,
        _native_id: &str,
        _account_id: Option<&str>,
        _limit: usize,
    ) -> Result<Vec<ExternalMessage>, String> {
        Ok(Vec::new())
    }
    /// Runs one turn to its end on the calling thread. It must come back soon after `stop` is set.
    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd;
    /// Ends whatever the provider still keeps running for a thread that was removed: its process,
    /// or commands its turns left running. Called with the thread's native id once its turn has
    /// ended, outside the engine's lock; the engine does not wait for it beyond a short limit.
    fn forget_thread(&self, _native_id: &str) {}
    /// The commands the turns of thread `native_id` left running in the background, as the agent
    /// lists them now. Empty when there are none, when the agent keeps none between turns (the
    /// default), or when nothing that held the thread runs any more. `None` when they could not
    /// be listed completely (an error, a refusal, or no answer in time, on any page): the engine
    /// then keeps what it knew. It never starts anything to find out, and answers within a few
    /// seconds. Called outside the engine's lock.
    fn background_commands(&self, _native_id: &str) -> Option<Vec<BackgroundCommand>> {
        Some(Vec::new())
    }
    /// Whether the agent may keep commands running between turns, which
    /// [`Provider::background_commands`] then lists: until a complete listing after a turn's end,
    /// such a turn may still be writing in its folder. False by default (none are kept).
    fn reports_background_commands(&self) -> bool {
        false
    }
    /// Ends the commands the turns of thread `native_id` left running in the background (the
    /// owner's `thread.stopCommands`). Called outside the engine's lock, while no turn of the
    /// thread runs or starts; returns within a few seconds. Never ends work of another thread: when
    /// they cannot be ended without that, `Err` says so in one plain sentence. Nothing by default.
    fn stop_commands(&self, _native_id: &str) -> Result<(), String> {
        Ok(())
    }
    /// Ends everything it started. Called once when the engine shuts down.
    fn shutdown(&self) {}
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    #[test]
    fn reply_delivers_answer_and_drop_signals_no_answer() {
        let (tx, rx) = Reply::pair();
        let handle = thread::spawn(move || {
            tx.send("yes".to_owned());
        });
        assert_eq!(rx.recv(), Some("yes".to_owned()));
        assert_eq!(rx.recv(), None);
        handle.join().unwrap();

        let (tx2, rx2) = Reply::<String>::pair();
        drop(tx2);
        assert_eq!(rx2.recv(), None);
        assert_eq!(
            rx2.recv_timeout(Duration::from_millis(20)),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn reply_send_reports_whether_a_receiver_was_still_there() {
        let (tx, rx) = Reply::pair();
        assert!(tx.send(1u32));
        assert_eq!(rx.recv(), Some(1));

        let (tx2, rx2) = Reply::<u32>::pair();
        drop(rx2);
        assert!(!tx2.send(2));
    }

    #[test]
    fn reply_recv_timeout_distinguishes_timeout_and_answer() {
        let (tx, rx) = Reply::pair();
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(10)),
            Err(RecvTimeoutError::Timeout)
        );
        tx.send(42u32);
        assert_eq!(rx.recv_timeout(Duration::from_millis(50)), Ok(42));
    }

    #[test]
    fn stop_flag_polls_and_wakes_waiter_immediately() {
        let stop = Stop::new();
        assert!(!stop.is_set());
        assert!(!stop.wait(Duration::from_millis(10)));

        let stop2 = stop.clone();
        let start = Instant::now();
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(15));
            stop2.set();
        });
        assert!(stop.wait(Duration::from_secs(5)));
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(stop.is_set());
        assert!(stop.wait(Duration::ZERO));
        handle.join().unwrap();
    }
}
