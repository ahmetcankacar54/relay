//! One Antigravity turn through `agy acp`, so that its permission requests can be answered.

use serde_json::Value;

use crate::delegate::{Live, Outcome};

/// Runs one turn and waits for it. `None` means this way of running the agent is not
/// available here, and the caller falls back to the CLI's plain headless mode.
pub fn turn(_live: &Live<'_>) -> Option<Outcome> {
    let _ = Value::Null;
    None
}
