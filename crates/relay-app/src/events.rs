//! The push channels to Relay's pages (Electron's `webContents.send`): each payload is the JSON
//! array of the old send's arguments, emitted to one webview label, which the UI bridge
//! (src/data/tauri-bridge.ts) listens on.

use serde::Serialize;
use serde_json::{Value, json};
use tauri::{Emitter, EventTarget};

use crate::state::app;

pub const MAIN: &str = "main";
pub const PANEL: &str = "panel";
pub const SWITCH: &str = "switch";

/// Sends `args` on `channel` to the webview `label` (none listening: nothing happens). Without
/// a running app (tests) nothing is sent.
pub fn emit(label: &str, channel: &str, args: Vec<Value>) {
    let Some(app) = app() else { return };
    let _ = app.emit_to(EventTarget::webview(label), channel, Value::Array(args));
}

fn to_value(value: impl Serialize) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// Tells every Relay renderer (main window and menu bar panel) that state changed.
pub fn changed() {
    emit(MAIN, "relay:changed", Vec::new());
    emit(PANEL, "relay:changed", Vec::new());
    // The Sessions page's Limits row reads the accounts it shows from the sessions engine.
    crate::services::sessions::app_changed();
}

/// The main window goes to `target` (a page of src/app/routes.ts) with an optional intent.
pub fn navigate(target: &str, want: Option<&str>) {
    let want = want.map_or(Value::Null, |want| json!(want));
    emit(MAIN, "relay:navigate", vec![json!(target), want]);
}

/// A widget's switch link: the main window asks for its switch review.
pub fn switch_request() {
    emit(MAIN, "relay:switch-request", Vec::new());
}

/// A terminal's output, exit or state (`TerminalEvent`), to the main window.
pub fn terminal(event: impl Serialize) {
    emit(MAIN, "relay:terminal", vec![to_value(event)]);
}

/// A sign-in flow's progress (`AuthFlow`), to the main window.
pub fn auth(flow: impl Serialize) {
    emit(MAIN, "relay:auth", vec![to_value(flow)]);
}

/// The menu bar panel was shown or hidden.
pub fn panel_visibility(shown: bool) {
    emit(PANEL, "relay:panel-visibility", vec![json!(shown)]);
}

/// The switch window's next scene (`SwitchSceneView`).
pub fn switch_scene(view: impl Serialize) {
    emit(SWITCH, "relay:switch-scene", vec![to_value(view)]);
}

/// Live session engine operations (a batch of envelopes or `{ "resync": true }`), to the main
/// window only.
pub fn sessions(batch: impl Serialize) {
    emit(MAIN, "relay:sessions", vec![to_value(batch)]);
}

/// The sessions summary may have changed (a session started or stopped waiting, failed, was
/// read, added or removed): told to the menu bar panel only while it is open, and the panel reads
/// the summary on each one. A hidden panel is told nothing: it reads the summary when it is shown.
/// No payload.
pub fn sessions_summary_changed() {
    tell_open_panel(
        || crate::windows::panel::TrayPanel::current().is_some_and(|panel| panel.is_open()),
        || emit(PANEL, "relay:sessions-summary-changed", Vec::new()),
    );
}

/// Runs `send` only when `open` says the panel is open now.
fn tell_open_panel(open: impl FnOnce() -> bool, send: impl FnOnce()) {
    if open() {
        send();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::tell_open_panel;

    #[test]
    fn the_summary_change_is_told_only_to_an_open_panel() {
        let sent = Cell::new(0);
        tell_open_panel(|| false, || sent.set(sent.get() + 1));
        assert_eq!(sent.get(), 0, "a hidden panel is told nothing");
        tell_open_panel(|| true, || sent.set(sent.get() + 1));
        assert_eq!(sent.get(), 1, "an open panel is told");
    }
}
