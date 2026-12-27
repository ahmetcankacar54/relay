//! What a running turn's agent asks Relay to do, and Relay's answers, as files in a folder of the
//! thread's own. The agent's CLI runs `relay __agents`, a tool server ([`SERVER`]) that offers the
//! tools it finds there ([`Offer`]), leaves each call there and waits for its answer; the sessions
//! engine reads the calls and writes the answers. Only the owner's own processes can open the
//! folder.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The name the agents' CLIs know the server by, unlike any the owner would choose: a tool call
/// that names it is Relay's own.
pub const SERVER: &str = "relay_agents";
/// The `relay` command that runs it.
pub const COMMAND: &str = "__agents";
/// The folder of the calls.
pub const DIR_ENV: &str = "RELAY_AGENTS_DIR";
/// The process that answers them. Once it is gone, nobody does.
pub const HOST_PID_ENV: &str = "RELAY_AGENTS_HOST_PID";

const OFFER: &str = "offer.json";
const CALL: &str = ".call.json";
const ANSWER: &str = ".answer.json";
const CANCEL: &str = ".cancel";
/// How often the server looks for an answer.
const ANSWER_POLL: Duration = Duration::from_millis(100);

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

/// Writes `text` to `dir/name` whole or not at all: whoever reads the folder never finds half.
fn put(dir: &Path, name: &str, text: &str) -> std::io::Result<()> {
    let temp = dir.join(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&temp, text)
        .and_then(|()| std::fs::rename(&temp, dir.join(name)))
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
    pub fn create() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "relay-session-agents-{}",
            uuid::Uuid::new_v4().simple()
        ));
        relay_core::fs_util::create_private_dir(&path)?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What the server offers from now on; calls an earlier turn left are gone.
    pub fn offer(&self, offer: &Offer) -> std::io::Result<()> {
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

fn names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}

/// What came into a thread's folder since the last look.
#[derive(Debug, Default)]
pub struct Arrived {
    /// Each call with its id.
    pub calls: Vec<(String, Call)>,
    /// The calls nobody waits for any more, by id.
    pub cancelled: Vec<String>,
}

/// Takes what came into the folder `dir`; nothing of it is found again.
pub fn arrived(dir: &Path) -> Arrived {
    let mut found = Arrived::default();
    for name in names(dir) {
        let file = dir.join(&name);
        if let Some(id) = name.strip_suffix(CALL) {
            if let Some(call) = read(&file) {
                found.calls.push((id.to_owned(), call));
            }
        } else if let Some(id) = name.strip_suffix(CANCEL) {
            found.cancelled.push(id.to_owned());
        } else {
            continue;
        }
        let _ = std::fs::remove_file(&file);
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
        let folder = CallFolder::create().unwrap();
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
        assert_eq!(found, asked);
        assert!(arrived(folder.path()).calls.is_empty());
        answer(folder.path(), &id, &Ok(json!({ "status": "finished" })));
        assert_eq!(agent.join().unwrap(), Ok(json!({ "status": "finished" })));
        // Nothing but the offer is left.
        assert_eq!(names(folder.path()), [OFFER]);
    }

    #[test]
    fn a_call_ends_when_it_is_cancelled_when_its_folder_goes_and_when_nobody_answers() {
        let folder = CallFolder::create().unwrap();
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
