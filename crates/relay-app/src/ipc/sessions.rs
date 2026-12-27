//! The sessions engine RPC bridge: main-window-only channels `relay:sessions-call` (forwarding
//! `[method, params]` to `relay_agents::engine::Engine::call`) and `relay:sessions-open-link`
//! (opening a validated `http` or `https` URL in the default browser), plus the Settings page's
//! calls for the Codex and Antigravity CLIs: `relay:sessions-cli-info`, `relay:sessions-pick-cli`
//! and `relay:sessions-set-cli-path`. The menu bar panel has two of its own, read-only toward the
//! engine: `relay:sessions-summary` (what needs the owner, as the app reads it) and
//! `relay:sessions-open-thread` (the main window with that session open). The Sessions page's
//! command palette has `relay:sessions-open-folder`, main window only: a project's folder (or,
//! from a session with a working copy, the copy's), found by its id in the engine and checked by
//! it, shown in Finder (the file manager) or, on macOS, opened in Terminal. Settings → Sessions
//! has the working copies folder: `relay:sessions-worktree-folder`,
//! `relay:sessions-pick-worktree-folder` and `relay:sessions-set-worktree-folder`, main window
//! only.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use relay_agents::api::ApiError;
use relay_agents::model::{Agent, Caller};
use relay_core::shared::routes::{Destination, ThreadId};
use relay_core::store::{SESSION_CLI_PATH_MAX, schema};
use serde_json::{Value, json};
use url::Url;

use super::{Call, Callers, IpcResult, Registry, done, reply};
use crate::services::sessions::NO_ENGINE_MESSAGE;
use crate::state::STATE;
use crate::windows::panel::TrayPanel;

const MAX_METHOD_LEN: usize = 64;
const MAX_LINK_LEN: usize = 2048;
/// A project id is the engine's (32 hexadecimal characters); anything longer names no project.
const MAX_PROJECT_ID_LEN: usize = 64;
const FOLDER_NOT_OPENED: &str = "Relay could not open the project folder.";
const TERMINAL_NOT_OPENED: &str = "Relay could not open Terminal.";
const TERMINAL_MAC_ONLY: &str = "Terminal can open the folder only on macOS.";
/// What Terminal's shells get from Relay's environment, when it is set.
const TERMINAL_KEPT_VARS: [&str; 5] = ["HOME", "USER", "LOGNAME", "TMPDIR", "LANG"];
/// Terminal's PATH: the system's own folders, never Relay's.
const TERMINAL_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

pub fn register(registry: &mut Registry) {
    registry.handle_for("sessions-call", Callers::Main, sessions_call);
    registry.handle_for("sessions-open-link", Callers::Main, sessions_open_link);
    registry.handle_for("sessions-cli-info", Callers::Main, sessions_cli_info);
    registry.handle_for("sessions-pick-cli", Callers::Main, sessions_pick_cli);
    registry.handle_for(
        "sessions-set-cli-path",
        Callers::Main,
        sessions_set_cli_path,
    );
    // The panel's only sessions calls: neither writes to the engine.
    registry.handle_for("sessions-summary", Callers::Panel, sessions_summary);
    registry.handle_for("sessions-open-thread", Callers::Panel, sessions_open_thread);
    // The Sessions page's command palette: never the panel or any other window.
    registry.handle_for("sessions-open-folder", Callers::Main, sessions_open_folder);
    // Settings → Sessions' working copies folder: the main window's alone.
    registry.handle_for(
        "sessions-worktree-folder",
        Callers::Main,
        sessions_worktree_folder,
    );
    registry.handle_for(
        "sessions-pick-worktree-folder",
        Callers::Main,
        sessions_pick_worktree_folder,
    );
    registry.handle_for(
        "sessions-set-worktree-folder",
        Callers::Main,
        sessions_set_worktree_folder,
    );
}

fn sessions_worktree_folder(_call: &Call) -> IpcResult {
    Ok(crate::services::sessions::worktree_folder())
}

fn sessions_pick_worktree_folder(_call: &Call) -> IpcResult {
    crate::services::sessions::pick_worktree_folder()
}

/// `[path | null]`: a path of 1 to [`SESSION_CLI_PATH_MAX`] characters, or none (the default).
fn worktree_folder_arg(call: &Call) -> Result<Option<String>, String> {
    if call.args.len() > 1 {
        return Err("Expected one folder path or null.".to_owned());
    }
    if call.absent(0) {
        Ok(None)
    } else {
        call.string(0, 1, SESSION_CLI_PATH_MAX).map(Some)
    }
}

fn sessions_set_worktree_folder(call: &Call) -> IpcResult {
    crate::services::sessions::set_worktree_folder(worktree_folder_arg(call)?)
}

/// What opens a project's folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderApp {
    /// Finder on macOS, the file manager elsewhere.
    Finder,
    /// Terminal, on macOS only.
    Terminal,
}

/// What the palette opens: a project's folder, or from one of its sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FolderTarget {
    project_id: String,
    app: FolderApp,
    /// The session the palette was opened from, when it names one: its working copy opens.
    thread_id: Option<String>,
}

/// `[projectId, "finder" | "terminal", threadId?]`, `terminal` only where `macos`, the session
/// id one the engine makes (or `null`); each refusal is one plain sentence.
fn open_folder_target(call: &Call, macos: bool) -> Result<FolderTarget, String> {
    if !(2..=3).contains(&call.args.len()) {
        return Err(
            "Expected a project id, what opens its folder and maybe a session id.".to_owned(),
        );
    }
    let (project_id, app) = open_folder_args(call, macos)?;
    let thread_id = if call.absent(2) {
        None
    } else {
        let id = call
            .arg(2)
            .as_str()
            .and_then(ThreadId::parse)
            .ok_or_else(|| "Session id must be 32 lowercase hexadecimal characters.".to_owned())?;
        Some(id.as_str().to_owned())
    };
    Ok(FolderTarget {
        project_id,
        app,
        thread_id,
    })
}

/// `[projectId, "finder" | "terminal"]` (and what follows, read by [`open_folder_target`]),
/// `terminal` only where `macos`; each refusal is one plain sentence.
fn open_folder_args(call: &Call, macos: bool) -> Result<(String, FolderApp), String> {
    if call.args.len() < 2 {
        return Err("Expected a project id and what opens its folder.".to_owned());
    }
    let id = call
        .arg(0)
        .as_str()
        .filter(|id| !id.is_empty() && id.chars().count() <= MAX_PROJECT_ID_LEN)
        .ok_or_else(|| "A project id must be text of 1 to 64 characters.".to_owned())?;
    let app = match call.arg(1).as_str() {
        Some("finder") => FolderApp::Finder,
        Some("terminal") if macos => FolderApp::Terminal,
        Some("terminal") => return Err(TERMINAL_MAC_ONLY.to_owned()),
        _ => return Err("The folder opens in “finder” or “terminal”.".to_owned()),
    };
    Ok((id.to_owned(), app))
}

/// `/usr/bin/open -a Terminal <folder>` with Relay's environment cleared: `open -a` hands the
/// caller's environment to the app it starts, so Terminal's shells get only HOME, USER, LOGNAME,
/// TMPDIR and LANG (when `var` has them) and the system's own PATH.
fn terminal_command(folder: &Path, var: impl Fn(&str) -> Option<OsString>) -> Command {
    let mut command = Command::new("/usr/bin/open");
    command.arg("-a").arg("Terminal").arg(folder).env_clear();
    for key in TERMINAL_KEPT_VARS {
        if let Some(value) = var(key) {
            command.env(key, value);
        }
    }
    command
        .env("PATH", TERMINAL_PATH)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// What the palette does with a project's folder, built before anything runs.
#[derive(Debug)]
enum FolderAction {
    /// Show the folder in Finder (the file manager elsewhere), selected in the folder around it:
    /// it is revealed, never opened, so a folder that is a package (an `.app`) never launches.
    Reveal(PathBuf),
    /// Run Terminal in the folder ([`terminal_command`]).
    Terminal(Command),
}

/// The action for `app` on `folder`, the folder as the engine resolved and checked it.
fn folder_action(
    folder: PathBuf,
    app: FolderApp,
    var: impl Fn(&str) -> Option<OsString>,
) -> FolderAction {
    match app {
        FolderApp::Finder => FolderAction::Reveal(folder),
        FolderApp::Terminal => FolderAction::Terminal(terminal_command(&folder, var)),
    }
}

/// Shows a project's folder in Finder (the file manager elsewhere) or opens it in Terminal; from
/// a session with a working copy, the copy's folder.
fn sessions_open_folder(call: &Call) -> IpcResult {
    let target = open_folder_target(call, cfg!(target_os = "macos"))?;
    let folder =
        crate::services::sessions::session_folder(&target.project_id, target.thread_id.as_deref())?;
    match folder_action(folder, target.app, |key| std::env::var_os(key)) {
        FolderAction::Reveal(folder) => STATE
            .shell()
            .show_item_in_folder(&folder)
            .map_err(|_| FOLDER_NOT_OPENED.to_owned())?,
        FolderAction::Terminal(mut command) => {
            let opened = command.status().is_ok_and(|status| status.success());
            if !opened {
                return Err(TERMINAL_NOT_OPENED.to_owned());
            }
        }
    }
    done()
}

/// The panel's sessions summary, or `{ "available": false }` while no engine runs.
fn sessions_summary(_call: &Call) -> IpcResult {
    let Some(summary) = crate::services::sessions::summary() else {
        return reply(json!({ "available": false }));
    };
    let mut value = serde_json::to_value(summary).map_err(|e| e.to_string())?;
    if let Value::Object(map) = &mut value {
        map.insert("available".into(), Value::Bool(true));
    }
    Ok(value)
}

/// Where `[threadId]` opens: the Sessions page with that thread (`oturumlar/<id>`). The id must
/// be one the engine makes (32 lowercase hexadecimal characters); whether the thread is still
/// there is the page's to say, as for a notification's click.
fn thread_target(call: &Call) -> Result<String, String> {
    if call.args.len() != 1 {
        return Err("Expected one session id.".to_owned());
    }
    let id = call
        .arg(0)
        .as_str()
        .and_then(ThreadId::parse)
        .ok_or_else(|| "Session id must be 32 lowercase hexadecimal characters.".to_owned())?;
    Ok(Destination::SessionsThread(id).as_string())
}

/// Shows the main window with the session open, as a notification's click does, and hides the
/// panel.
fn sessions_open_thread(call: &Call) -> IpcResult {
    let target = thread_target(call)?;
    if let Some(app) = crate::state::app() {
        crate::windows::main::open_page(app, &target, None);
    }
    if let Some(panel) = TrayPanel::current() {
        panel.hide();
    }
    done()
}

/// The agent whose CLI a call names: `codex` or `antigravity`.
fn cli_agent(call: &Call) -> Result<Agent, String> {
    match call.one_of(0, &["codex", "antigravity"])?.as_str() {
        "codex" => Ok(Agent::Codex),
        _ => Ok(Agent::Antigravity),
    }
}

/// `[agent, path | null]`: a path of 1 to [`SESSION_CLI_PATH_MAX`] characters, or none.
fn cli_path_args(call: &Call) -> Result<(Agent, Option<String>), String> {
    let agent = cli_agent(call)?;
    let path = if call.absent(1) {
        None
    } else {
        Some(call.string(1, 1, SESSION_CLI_PATH_MAX)?)
    };
    Ok((agent, path))
}

fn sessions_cli_info(_call: &Call) -> IpcResult {
    Ok(crate::services::sessions::cli_info())
}

fn sessions_pick_cli(call: &Call) -> IpcResult {
    crate::services::sessions::pick_cli(cli_agent(call)?)
}

fn sessions_set_cli_path(call: &Call) -> IpcResult {
    let (agent, path) = cli_path_args(call)?;
    crate::services::sessions::set_cli_path(agent, path)
}

/// Formats an [`ApiError`] as the JSON error string `{"code":"…","message":"…"}` returned over IPC.
pub(crate) fn api_error_text(error: &ApiError) -> String {
    serde_json::to_string(error).unwrap_or_else(|_| {
        json!({
            "code": "internal",
            "message": error.message,
        })
        .to_string()
    })
}

fn no_engine_error() -> String {
    api_error_text(&ApiError::busy(NO_ENGINE_MESSAGE))
}

fn parse_args(call: &Call) -> Result<(String, Value), String> {
    let method = call.string(0, 1, MAX_METHOD_LEN)?;
    let params = call.value(1, &schema::record(schema::any_string(), schema::unknown()))?;
    Ok((method, params))
}

fn sessions_call(call: &Call) -> IpcResult {
    let (method, params) = parse_args(call)?;
    let Some(engine) = crate::services::sessions::engine() else {
        return Err(no_engine_error());
    };
    // What a new turn runs on, and the models it offers.
    if matches!(
        method.as_str(),
        "models.get" | "thread.create" | "thread.send"
    ) {
        crate::services::sessions::find_claude_again();
    }
    // The page reads the forwarder's subscription: its `thread.focus` is that subscription's.
    let subscription = crate::services::sessions::forwarder_subscription();
    engine
        .call_from(&Caller::Desktop, subscription, &method, params)
        .map_err(|error| api_error_text(&error))
}

fn validate_link(call: &Call) -> Result<String, String> {
    if call.args.len() != 1 {
        return Err("Expected one link URL.".to_owned());
    }
    let Some(raw) = call.arg(0).as_str() else {
        return Err("Link must be a text URL.".to_owned());
    };
    if raw.is_empty() {
        return Err("Link must not be empty.".to_owned());
    }
    if raw.chars().count() > MAX_LINK_LEN {
        return Err("Link must be at most 2,048 characters long.".to_owned());
    }
    let parsed = Url::parse(raw).map_err(|_| "Link is not a valid URL.".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Only http and https links can be opened.".to_owned());
    }
    if parsed.host_str().is_none() {
        return Err("Link must include a host.".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Links with a user name or password cannot be opened.".to_owned());
    }
    Ok(parsed.into())
}

fn sessions_open_link(call: &Call) -> IpcResult {
    let url = validate_link(call)?;
    STATE.shell().open_external(&url)?;
    done()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Sender;

    #[test]
    fn api_error_maps_to_expected_json_text() {
        let cases = [
            (
                ApiError::not_found("Not found."),
                r#"{"code":"not-found","message":"Not found."}"#,
            ),
            (
                ApiError::forbidden("Only the desktop app may add projects."),
                r#"{"code":"forbidden","message":"Only the desktop app may add projects."}"#,
            ),
            (
                ApiError::invalid("Unknown method: nope."),
                r#"{"code":"invalid","message":"Unknown method: nope."}"#,
            ),
            (
                ApiError::busy("The sessions store is busy."),
                r#"{"code":"busy","message":"The sessions store is busy."}"#,
            ),
            (
                ApiError::internal("Internal store error."),
                r#"{"code":"internal","message":"Internal store error."}"#,
            ),
        ];
        for (error, expected) in cases {
            let text = api_error_text(&error);
            assert_eq!(text, expected);
            let roundtrip: ApiError = serde_json::from_str(&text).unwrap();
            assert_eq!(roundtrip, error);
        }
    }

    #[test]
    fn the_open_thread_call_takes_one_engine_thread_id() {
        const ID: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
        let target = |args: Vec<Value>| thread_target(&Call::new(Sender::Panel, args));
        assert_eq!(target(vec![json!(ID)]), Ok(format!("oturumlar/{ID}")));
        for bad in [
            vec![],
            vec![json!(ID), json!("extra")],
            vec![json!(ID.to_uppercase())],
            vec![json!(&ID[..31])],
            vec![json!(format!("{ID}0"))],
            vec![json!("0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0")],
            vec![json!(format!("ayarlar/{}", &ID[..24]))],
            vec![json!("g".repeat(32))],
            vec![json!(42)],
            vec![Value::Null],
        ] {
            let error = target(bad.clone()).unwrap_err();
            assert!(error.ends_with('.'), "{bad:?}: {error}");
        }
    }

    #[test]
    fn the_open_folder_call_takes_a_project_id_finder_or_terminal_and_maybe_a_session() {
        const ID: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
        const THREAD: &str = "00112233445566778899aabbccddeeff";
        let args = |values: Vec<Value>, macos: bool| {
            open_folder_target(&Call::new(Sender::Main, values), macos)
                .map(|target| (target.project_id, target.app, target.thread_id))
        };
        for macos in [true, false] {
            assert_eq!(
                args(vec![json!(ID), json!("finder")], macos),
                Ok((ID.to_owned(), FolderApp::Finder, None))
            );
        }
        assert_eq!(
            args(vec![json!(ID), json!("terminal")], true),
            Ok((ID.to_owned(), FolderApp::Terminal, None))
        );
        assert_eq!(
            args(vec![json!(ID), json!("finder"), json!(THREAD)], true),
            Ok((ID.to_owned(), FolderApp::Finder, Some(THREAD.to_owned())))
        );
        assert_eq!(
            args(vec![json!(ID), json!("terminal"), Value::Null], true),
            Ok((ID.to_owned(), FolderApp::Terminal, None))
        );
        for bad in [
            vec![json!(ID), json!("finder"), json!(THREAD.to_uppercase())],
            vec![json!(ID), json!("finder"), json!(&THREAD[..31])],
            vec![json!(ID), json!("finder"), json!(42)],
            vec![json!(ID), json!("finder"), json!(THREAD), json!("extra")],
            vec![],
            vec![json!(ID)],
            vec![json!(ID), json!("finder"), json!("extra")],
            vec![json!(""), json!("finder")],
            vec![json!("a".repeat(MAX_PROJECT_ID_LEN + 1)), json!("finder")],
            vec![json!(42), json!("finder")],
            vec![json!(ID), json!("Finder")],
            vec![json!(ID), json!("/Users/alice/docs")],
            vec![json!(ID), Value::Null],
        ] {
            let error = args(bad.clone(), true).unwrap_err();
            assert!(error.ends_with('.'), "{bad:?}: {error}");
        }
    }

    #[test]
    fn the_set_worktree_folder_call_takes_a_path_or_null() {
        let arg = |values: Vec<Value>| worktree_folder_arg(&Call::new(Sender::Main, values));
        assert_eq!(
            arg(vec![json!("/Users/me/Copies")]),
            Ok(Some("/Users/me/Copies".to_owned()))
        );
        assert_eq!(arg(vec![Value::Null]), Ok(None));
        assert_eq!(arg(vec![]), Ok(None));
        let long = format!("/{}", "a".repeat(SESSION_CLI_PATH_MAX));
        for bad in [vec![json!("")], vec![json!(42)], vec![json!(long)]] {
            assert!(arg(bad.clone()).is_err(), "{bad:?}");
        }
        assert_eq!(
            arg(vec![json!("/a"), json!("/b")]),
            Err("Expected one folder path or null.".to_owned())
        );
    }

    #[test]
    fn terminal_is_refused_off_macos() {
        const ID: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
        let call = Call::new(Sender::Main, vec![json!(ID), json!("terminal")]);
        assert_eq!(
            open_folder_args(&call, false),
            Err(TERMINAL_MAC_ONLY.to_owned())
        );
        // The refusal comes before any project is looked up: this build, off macOS, says it so
        // whatever the id.
        if !cfg!(target_os = "macos") {
            assert_eq!(
                sessions_open_folder(&call),
                Err(TERMINAL_MAC_ONLY.to_owned())
            );
        }
    }

    #[test]
    fn the_terminal_command_clears_relays_environment() {
        let folder = Path::new("/Users/alice/my docs");
        let env = |key: &str| match key {
            "HOME" => Some(OsString::from("/Users/alice")),
            "USER" => Some(OsString::from("alice")),
            "LANG" => Some(OsString::from("tr_TR.UTF-8")),
            // Never passed on, set or not.
            "RELAY_HOME" | "OPENAI_API_KEY" | "PATH" | "DYLD_INSERT_LIBRARIES" => {
                Some(OsString::from("from-relay"))
            }
            _ => None,
        };
        let command = terminal_command(folder, env);
        assert_eq!(command.get_program(), "/usr/bin/open");
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["-a", "Terminal", "/Users/alice/my docs"]);
        let mut envs: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        envs.sort();
        assert_eq!(
            envs,
            [
                ("HOME".to_owned(), Some("/Users/alice".to_owned())),
                ("LANG".to_owned(), Some("tr_TR.UTF-8".to_owned())),
                ("PATH".to_owned(), Some(TERMINAL_PATH.to_owned())),
                ("USER".to_owned(), Some("alice".to_owned())),
            ]
        );
        // `get_envs` lists only what was set; on Unix the cleared start shows in the command as
        // written (Windows writes a command without its environment).
        let written = format!("{command:?}");
        if cfg!(unix) {
            assert!(written.starts_with("env -i "), "{written}");
        }
        assert!(!written.contains("from-relay"), "{written}");
    }

    /// Finder reveals the folder the engine checked, never opens it (a folder that is a package
    /// would launch); Terminal gets the same folder. Built, not run.
    #[test]
    fn finder_reveals_the_checked_folder_and_terminal_opens_it() {
        let folder = PathBuf::from("/Users/alice/Tools.app");
        let none = |_: &str| None;
        match folder_action(folder.clone(), FolderApp::Finder, none) {
            FolderAction::Reveal(shown) => assert_eq!(shown, folder),
            other => panic!("Finder must reveal the folder: {other:?}"),
        }
        match folder_action(folder, FolderApp::Terminal, none) {
            FolderAction::Terminal(command) => {
                let args: Vec<_> = command.get_args().collect();
                assert_eq!(args, ["-a", "Terminal", "/Users/alice/Tools.app"]);
            }
            other => panic!("Terminal must run in the folder: {other:?}"),
        }
    }

    #[test]
    fn no_engine_error_is_busy_json() {
        assert_eq!(
            no_engine_error(),
            r#"{"code":"busy","message":"Sessions are not available in this Relay process."}"#
        );
    }

    #[test]
    fn parse_args_checks_method_length_and_object_params() {
        let ok_call = Call::new(
            Sender::Main,
            vec![json!("state.get"), json!({ "archived": false })],
        );
        let (method, params) = parse_args(&ok_call).unwrap();
        assert_eq!(method, "state.get");
        assert_eq!(params, json!({ "archived": false }));

        let max_len = "a".repeat(MAX_METHOD_LEN);
        let ok_max = Call::new(Sender::Main, vec![json!(max_len), json!({})]);
        assert!(parse_args(&ok_max).is_ok());

        let too_long = "a".repeat(MAX_METHOD_LEN + 1);
        assert!(parse_args(&Call::new(Sender::Main, vec![json!(too_long), json!({})])).is_err());
        assert!(parse_args(&Call::new(Sender::Main, vec![json!(""), json!({})])).is_err());
        assert!(parse_args(&Call::new(Sender::Main, vec![json!(42), json!({})])).is_err());
        assert!(parse_args(&Call::new(Sender::Main, vec![json!("state.get")])).is_err());
        assert!(
            parse_args(&Call::new(
                Sender::Main,
                vec![json!("state.get"), Value::Null]
            ))
            .is_err()
        );
        assert!(
            parse_args(&Call::new(
                Sender::Main,
                vec![json!("state.get"), json!([1, 2])]
            ))
            .is_err()
        );
    }

    #[test]
    fn cli_path_args_take_codex_or_antigravity_and_a_path_or_null() {
        let args = |values: Vec<Value>| cli_path_args(&Call::new(Sender::Main, values));
        assert_eq!(
            args(vec![json!("codex"), json!("/opt/homebrew/bin/codex")]),
            Ok((Agent::Codex, Some("/opt/homebrew/bin/codex".to_owned())))
        );
        assert_eq!(
            args(vec![json!("antigravity"), Value::Null]),
            Ok((Agent::Antigravity, None))
        );
        assert_eq!(
            args(vec![json!("antigravity")]),
            Ok((Agent::Antigravity, None))
        );
        assert!(args(vec![json!("claude"), json!("/usr/local/bin/claude")]).is_err());
        assert!(args(vec![json!("agy"), Value::Null]).is_err());
        assert!(args(vec![json!("codex"), json!("")]).is_err());
        assert!(args(vec![json!("codex"), json!(42)]).is_err());
        let long = format!("/{}", "a".repeat(SESSION_CLI_PATH_MAX));
        assert!(args(vec![json!("codex"), json!(long)]).is_err());
    }

    #[test]
    fn validate_link_allows_only_plain_http_and_https_within_limit() {
        assert_eq!(
            validate_link(&Call::new(
                Sender::Main,
                vec![json!("https://example.com/path?a=1#frag")]
            ))
            .unwrap(),
            "https://example.com/path?a=1#frag"
        );
        assert_eq!(
            validate_link(&Call::new(Sender::Main, vec![json!("http://example.com")])).unwrap(),
            "http://example.com/"
        );

        let exact = format!("https://example.com/{}", "a".repeat(MAX_LINK_LEN - 20));
        assert_eq!(exact.chars().count(), MAX_LINK_LEN);
        assert!(validate_link(&Call::new(Sender::Main, vec![json!(exact)])).is_ok());

        let too_long = format!("https://example.com/{}", "a".repeat(MAX_LINK_LEN - 19));
        assert_eq!(too_long.chars().count(), MAX_LINK_LEN + 1);

        let bad_cases = [
            vec![],
            vec![json!("https://example.com"), json!("extra")],
            vec![json!(42)],
            vec![json!("")],
            vec![json!(too_long)],
            vec![json!("not a url")],
            vec![json!("/relative/path")],
            vec![json!("javascript:alert(1)")],
            vec![json!("data:text/html,<script>alert(1)</script>")],
            vec![json!("file:///etc/passwd")],
            vec![json!("mailto:test@example.com")],
            vec![json!("https://user@example.com")],
            vec![json!("https://:pass@example.com")],
            vec![json!("https://user:pass@example.com/secret")],
        ];
        for args in bad_cases {
            let err = validate_link(&Call::new(Sender::Main, args)).unwrap_err();
            assert!(!err.is_empty());
            assert!(err.ends_with('.'), "expected plain sentence, got: {err}");
        }
    }
}
