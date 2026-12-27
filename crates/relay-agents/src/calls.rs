//! What a running turn's agent asks Relay to do, and Relay's answers, as files in a folder of the
//! thread's own. The agent's CLI runs `relay __agents`, a tool server ([`SERVER`]) that offers the
//! tools it finds there ([`Offer`]), leaves each call there and waits for its answer; the sessions
//! engine reads the calls and writes the answers. Whoever can write in the folder speaks for the
//! thread: it lies in Relay's own data folder, out of the reach of a sandboxed agent's commands.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The name the agents' CLIs know the server by, unlike any the owner would choose.
pub const SERVER: &str = "relay_agents";
/// Its tools: one gives work, the other waits for it.
pub const GIVE: &str = "delegate";
pub const RESULT: &str = "delegate_result";
/// The `relay` command that runs it.
pub const COMMAND: &str = "__agents";
/// The folder of the calls.
pub const DIR_ENV: &str = "RELAY_AGENTS_DIR";
/// The process that answers them. Once it is gone, nobody does.
pub const HOST_PID_ENV: &str = "RELAY_AGENTS_HOST_PID";

const OFFER: &str = "offer.json";
const CALL: &str = ".call.json";
const TAKEN: &str = ".taken";
const ANSWER: &str = ".answer.json";
const CANCEL: &str = ".cancel";
const UNREADABLE: &str = "Relay could not read this call.";
/// How often the server looks for an answer.
const ANSWER_POLL: Duration = Duration::from_millis(100);

/// Whether the tool `tool` of the server `server` is one of Relay's, by their whole names. Another
/// server may be called the same, so this only says something of a thread that has Relay's.
pub fn is_own(server: &str, tool: &str) -> bool {
    server == SERVER && [GIVE, RESULT].contains(&tool)
}

/// What the server offers: when to use its tools, and the tools as the protocol lists them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub instructions: String,
    pub tools: Vec<Value>,
}

/// One call of a tool.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub tool: String,
    #[serde(default)]
    pub arguments: Value,
}

/// The answer to a call: what the tool gives back, or one sentence that says why it did not run.
pub type Answer = Result<Value, String>;

/// `run`, tried again for a moment when it fails: Windows refuses a file that another program (a
/// virus scanner) looks at.
fn steady<T>(run: impl Fn() -> std::io::Result<T>) -> std::io::Result<T> {
    for _ in 0..5 {
        match run() {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                std::thread::sleep(Duration::from_millis(20));
            }
            done => return done,
        }
    }
    run()
}

/// Writes `text` to `dir/name` whole or not at all: whoever reads the folder never finds half.
fn put(dir: &Path, name: &str, text: &str) -> std::io::Result<()> {
    let temp = dir.join(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&temp, text)
        .and_then(|()| steady(|| std::fs::rename(&temp, dir.join(name))))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
}

fn read<T: for<'de> Deserialize<'de>>(file: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

/// The folder of one thread's calls, the engine's side: made for the thread and gone with this.
#[derive(Debug)]
pub struct CallFolder {
    path: PathBuf,
}

impl CallFolder {
    /// The folder of thread `thread_id` in `runs`, always the same one: a server that is told of
    /// it once finds it for as long as it runs.
    pub fn new(runs: &Path, thread_id: &str) -> Self {
        Self {
            path: runs.join(format!("calls-{thread_id}")),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What the server offers from now on; calls an earlier turn left are gone. The folder is
    /// made when it is not there.
    pub fn offer(&self, offer: &Offer) -> std::io::Result<()> {
        relay_core::fs_util::create_private_dir_all(&self.path)?;
        for name in names(&self.path) {
            if name != OFFER {
                let _ = std::fs::remove_file(self.path.join(name));
            }
        }
        put(&self.path, OFFER, &serde_json::to_string(offer)?)
    }
}

impl Drop for CallFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// The files of `dir`, in the order they were written.
fn names(dir: &Path) -> Vec<String> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let written = entry.metadata().and_then(|meta| meta.modified()).ok();
            Some((written, entry.file_name().into_string().ok()?))
        })
        .collect();
    files.sort();
    files.into_iter().map(|(_, name)| name).collect()
}

/// What came into a thread's folder since the last look.
#[derive(Debug, Default)]
pub struct Arrived {
    /// Each call with its id; for one that cannot be read, what to answer.
    pub calls: Vec<(String, Result<Call, String>)>,
    /// The calls nobody waits for any more, by id.
    pub cancelled: Vec<String>,
}

/// Takes what came into the folder `dir`, the calls in their order; none of them is found again.
pub fn arrived(dir: &Path) -> Arrived {
    let mut found = Arrived::default();
    for name in names(dir) {
        let file = dir.join(&name);
        if let Some(id) = name.strip_suffix(CALL) {
            // Out of the way before it is read: a call that cannot be taken yet is left for the
            // next look, and none is done twice.
            let taken = dir.join(format!("{id}{TAKEN}"));
            if std::fs::rename(&file, &taken).is_err() {
                continue;
            }
            let call = steady(|| std::fs::read_to_string(&taken))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .ok_or_else(|| UNREADABLE.to_owned());
            let _ = std::fs::remove_file(&taken);
            found.calls.push((id.to_owned(), call));
        } else if let Some(id) = name.strip_suffix(CANCEL) {
            let _ = std::fs::remove_file(&file);
            found.cancelled.push(id.to_owned());
        }
    }
    found
}

/// Answers the call `id` of the folder `dir`.
pub fn answer(dir: &Path, id: &str, answer: &Answer) {
    if let Ok(text) = serde_json::to_string(answer) {
        let _ = put(dir, &format!("{id}{ANSWER}"), &text);
    }
}

/// What the folder `dir` offers now; nothing when it is gone.
pub fn offered(dir: &Path) -> Offer {
    read(&dir.join(OFFER)).unwrap_or_default()
}

/// Leaves `call` in the folder `dir` and waits for its answer, until `cancel` is set (the engine
/// is told), the folder is gone or `host_gone` says that nobody answers any more.
pub fn call(dir: &Path, call: &Call, cancel: &AtomicBool, host_gone: &dyn Fn() -> bool) -> Answer {
    const CLOSED: &str = "Relay does not run this session any more.";
    let id = uuid::Uuid::new_v4().simple().to_string();
    let text = serde_json::to_string(call).map_err(|error| error.to_string())?;
    put(dir, &format!("{id}{CALL}"), &text).map_err(|_| CLOSED.to_owned())?;
    let answer = dir.join(format!("{id}{ANSWER}"));
    loop {
        if let Some(answered) = read(&answer) {
            let _ = std::fs::remove_file(&answer);
            return answered;
        }
        if cancel.load(Ordering::SeqCst) {
            let _ = std::fs::write(dir.join(format!("{id}{CANCEL}")), "");
            return Err("The call was cancelled.".to_owned());
        }
        if !dir.is_dir() || host_gone() {
            return Err(CLOSED.to_owned());
        }
        std::thread::sleep(ANSWER_POLL);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;

    #[test]
    fn a_call_reaches_the_engine_once_and_its_answer_the_agent() {
        let runs = tempfile::tempdir().unwrap();
        let folder = CallFolder::new(runs.path(), "one");
        let offer = Offer {
            instructions: "Others can work for you.".into(),
            tools: vec![json!({ "name": "delegate" })],
        };
        folder.offer(&offer).unwrap();
        assert_eq!(offered(folder.path()), offer);

        let asked = Call {
            tool: "delegate".into(),
            arguments: json!({ "to": "codex" }),
        };
        let agent = {
            let (dir, asked) = (folder.path().to_owned(), asked.clone());
            std::thread::spawn(move || call(&dir, &asked, &AtomicBool::new(false), &|| false))
        };
        let (id, found) = loop {
            if let Some(first) = arrived(folder.path()).calls.pop() {
                break first;
            }
        };
        assert_eq!(found, Ok(asked));
        assert!(arrived(folder.path()).calls.is_empty());
        answer(folder.path(), &id, &Ok(json!({ "status": "finished" })));
        assert_eq!(agent.join().unwrap(), Ok(json!({ "status": "finished" })));
        // Nothing but the offer is left.
        assert_eq!(names(folder.path()), [OFFER]);
    }

    #[test]
    fn a_call_that_cannot_be_read_is_answered_too() {
        let runs = tempfile::tempdir().unwrap();
        let folder = CallFolder::new(runs.path(), "one");
        folder.offer(&Offer::default()).unwrap();
        std::fs::write(folder.path().join("bad.call.json"), "{").unwrap();
        // One that cannot be taken stays for the next look.
        std::fs::create_dir_all(folder.path().join("held.taken").join("x")).unwrap();
        std::fs::write(
            folder.path().join("held.call.json"),
            r#"{"tool":"delegate"}"#,
        )
        .unwrap();
        let first = arrived(folder.path()).calls;
        assert_eq!(first, [("bad".to_owned(), Err(UNREADABLE.to_owned()))]);
        std::fs::remove_dir_all(folder.path().join("held.taken")).unwrap();
        // Several come in the order they were made.
        std::thread::sleep(Duration::from_millis(20));
        let later = r#"{"tool":"delegate_result"}"#;
        std::fs::write(folder.path().join("a.call.json"), later).unwrap();
        let next = arrived(folder.path()).calls;
        let tools: Vec<&str> = next
            .iter()
            .map(|(_, call)| call.as_ref().unwrap().tool.as_str())
            .collect();
        assert_eq!(tools, [GIVE, RESULT]);
        assert!(arrived(folder.path()).calls.is_empty());
    }

    #[test]
    fn a_call_ends_when_it_is_cancelled_when_its_folder_goes_and_when_nobody_answers() {
        let runs = tempfile::tempdir().unwrap();
        let folder = CallFolder::new(runs.path(), "one");
        folder.offer(&Offer::default()).unwrap();
        let asked = Call {
            tool: "delegate".into(),
            arguments: Value::Null,
        };
        let cancel = Arc::new(AtomicBool::new(true));
        assert!(call(folder.path(), &asked, &cancel, &|| false).is_err());
        let left = arrived(folder.path());
        assert_eq!(left.cancelled, [left.calls[0].0.clone()]);

        let on = AtomicBool::new(false);
        assert!(call(folder.path(), &asked, &on, &|| true).is_err());
        // The next turn finds none of it.
        folder.offer(&Offer::default()).unwrap();
        assert!(arrived(folder.path()).calls.is_empty());

        let dir = folder.path().to_owned();
        drop(folder);
        assert!(!dir.exists());
        assert!(call(&dir, &asked, &on, &|| false).is_err());
        assert_eq!(offered(&dir), Offer::default());
    }
}
