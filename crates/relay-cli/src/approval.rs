//! A permission question from a running remote turn, and its answer, as two files in the
//! turn's folder: `relay remote` shows the question to the owner's device and writes the
//! answer; whoever asked waits here for it.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;

/// How long a question waits for the owner before the answer is no.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(600);
/// The longest action a question can show. A longer one is refused unasked: the owner must
/// never allow something whose end they could not read.
pub const MAX_DETAIL: usize = 8000;

/// The text as the owner must see it: every character that could hide or reorder what
/// follows (control characters, direction marks) is written out as its code point.
pub fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let hidden = (c.is_control() && c != '\n')
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{061C}' | '\u{FEFF}');
        match c {
            '\t' => out.push(' '),
            c if hidden => out.push_str(&format!("\\u{{{:04X}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.trim().to_string()
}

/// Asks whether `tool` may do `detail`. `Some(true)` is yes, `Some(false)` no, and `None`
/// that nobody answered: the time ran out, the turn's folder is gone, `stopped` said so, or
/// the question could not be put honestly (nothing to show, or too long to show whole).
pub fn ask(
    dir: &Path,
    tool: &str,
    detail: &str,
    timeout: Duration,
    stopped: &dyn Fn() -> bool,
) -> Option<bool> {
    let detail = visible(detail);
    if !dir.is_dir() || detail.is_empty() || detail.chars().count() > MAX_DETAIL {
        return None;
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let (request, decision) = (
        dir.join(format!("{id}.request.json")),
        dir.join(format!("{id}.decision")),
    );
    let question = json!({ "tool": visible(tool), "detail": detail });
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
