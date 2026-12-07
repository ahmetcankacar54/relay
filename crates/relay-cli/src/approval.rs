//! A permission question from a running remote turn, and its answer, as two files in the
//! turn's folder: `relay remote` shows the question to the owner's device and writes the
//! answer; whoever asked waits here for it.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;

/// How long a question waits for the owner before the answer is no.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(600);
/// How much of what the tool wants to do the question shows.
const DETAIL: usize = 1500;

/// Asks whether `tool` may do `detail`. `Some(true)` is yes, `Some(false)` no, and `None`
/// that nobody answered: the time ran out, the turn's folder is gone, or `stopped` said so.
pub fn ask(
    dir: &Path,
    tool: &str,
    detail: &str,
    timeout: Duration,
    stopped: &dyn Fn() -> bool,
) -> Option<bool> {
    if !dir.is_dir() {
        return None;
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let (request, decision) = (
        dir.join(format!("{id}.request.json")),
        dir.join(format!("{id}.decision")),
    );
    let detail: String = detail.chars().take(DETAIL).collect();
    let question = json!({ "tool": tool, "detail": detail });
    std::fs::write(&request, question.to_string()).ok()?;
    let deadline = Instant::now() + timeout;
    let answer = loop {
        if let Ok(text) = std::fs::read_to_string(&decision) {
            break Some(text.trim() == "allow");
        }
        // The turn ended or was stopped: its folder is gone.
        if Instant::now() >= deadline || !dir.is_dir() || stopped() {
            break None;
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let _ = std::fs::remove_file(&request);
    let _ = std::fs::remove_file(&decision);
    answer
}
