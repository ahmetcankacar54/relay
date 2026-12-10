//! The bridge's channel table: every channel the UI calls (src/data/tauri-bridge.ts) has a
//! handler, and nothing else is registered. Plus the dispatch rules that need no running core:
//! who may call, unknown channels, and the argument checks of `Call`.

use std::collections::BTreeSet;
use std::path::PathBuf;

use relay_app::ipc::{Call, Sender, dispatch, dispatch_send, invoke_channels, send_channels};
use serde_json::{Value, json};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every `"relay:<name>"` literal between `start` and the `}` that closes its object.
fn channels_in_block(source: &str, start: &str) -> BTreeSet<String> {
    let from = source
        .find(start)
        .unwrap_or_else(|| panic!("{start} not found"));
    let block = &source[from..];
    let block = &block[..block.find("\n}").expect("block end")];
    quoted_channels(block)
}

fn quoted_channels(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut rest = text;
    while let Some(at) = rest.find("\"relay:") {
        let tail = &rest[at + 1..];
        let end = tail.find('"').expect("closing quote");
        found.insert(tail[..end].to_owned());
        rest = &tail[end..];
    }
    found
}

fn registered_invoke() -> BTreeSet<String> {
    invoke_channels().into_iter().collect()
}

fn registered_send() -> BTreeSet<String> {
    send_channels().into_iter().collect()
}

#[test]
fn every_bridge_channel_has_a_handler_and_no_other_is_registered() {
    let bridge = std::fs::read_to_string(repo().join("src/data/tauri-bridge.ts")).unwrap();
    let mut invoke = channels_in_block(&bridge, "export const CHANNELS = {");
    invoke.insert("relay:legacy-ui-storage".into());
    let mut send = channels_in_block(&bridge, "export const SEND_CHANNELS = {");
    send.insert("relay:switch-ready".into());
    let registered = registered_invoke();
    let missing: Vec<_> = invoke.difference(&registered).collect();
    let extra: Vec<_> = registered.difference(&invoke).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "invoke channels: missing {missing:?}, extra {extra:?}"
    );
    assert_eq!(registered_send(), send);
}

#[test]
fn only_the_main_window_and_the_panel_may_invoke() {
    let call = Call::new(Sender::Switch, Vec::new());
    assert_eq!(
        dispatch("relay:snapshot", &call),
        Err("Invalid IPC source.".to_owned())
    );
    let panel = Call::new(Sender::Panel, vec![json!("state.get"), json!({})]);
    assert_eq!(
        dispatch("relay:sessions-call", &panel),
        Err("Invalid IPC source.".to_owned())
    );
    let panel_link = Call::new(Sender::Panel, vec![json!("https://example.com")]);
    assert_eq!(
        dispatch("relay:sessions-open-link", &panel_link),
        Err("Invalid IPC source.".to_owned())
    );
    let switch_link = Call::new(Sender::Switch, vec![json!("https://example.com")]);
    assert_eq!(
        dispatch("relay:sessions-open-link", &switch_link),
        Err("Invalid IPC source.".to_owned())
    );
    // Settings → Sessions' CLI calls are the main window's alone.
    for (channel, args) in [
        ("relay:sessions-cli-info", vec![]),
        ("relay:sessions-pick-cli", vec![json!("codex")]),
        (
            "relay:sessions-set-cli-path",
            vec![json!("antigravity"), Value::Null],
        ),
    ] {
        assert!(registered_invoke().contains(channel), "{channel}");
        for sender in [Sender::Panel, Sender::Switch] {
            assert_eq!(
                dispatch(channel, &Call::new(sender, args.clone())),
                Err("Invalid IPC source.".to_owned()),
                "{channel}"
            );
        }
    }
}

/// The panel may call `update-settings`, but no call it may make carries a CLI path: the settings
/// patch has no `sessions.cliPaths`, and the two calls that set one are the main window's.
#[test]
fn the_panel_cannot_set_a_cli_path_by_any_call() {
    let patch = relay_core::store::settings_patch_schema();
    for paths in [
        json!({ "codex": "/tmp/codex" }),
        json!({ "antigravity": "/tmp/agy" }),
    ] {
        assert!(
            patch
                .parse(&json!({ "sessions": { "cliPaths": paths } }))
                .is_err()
        );
    }
    assert!(
        patch
            .parse(&json!({ "sessions": { "keepAwake": false } }))
            .is_ok()
    );
    let panel = |args: Vec<Value>| Call::new(Sender::Panel, args);
    assert_eq!(
        dispatch(
            "relay:sessions-set-cli-path",
            &panel(vec![json!("codex"), json!("/tmp/codex")])
        ),
        Err("Invalid IPC source.".to_owned())
    );
    assert_eq!(
        dispatch(
            "relay:sessions-pick-cli",
            &panel(vec![json!("antigravity")])
        ),
        Err("Invalid IPC source.".to_owned())
    );
}

/// Settings → Phone access's calls are the main window's alone, and the panel's one settings
/// call (`update-settings`) cannot turn phone access on, open an account to phones or show the
/// CLIs' limits on them.
#[test]
fn only_the_main_window_opens_anything_to_a_phone() {
    const ACCOUNT: &str = "7b0f1c8e-1111-4c3a-9a55-000000000001";
    for (channel, args) in [
        ("relay:phone-status", vec![]),
        ("relay:phone-set-enabled", vec![json!(true)]),
        ("relay:phone-pair", vec![]),
        ("relay:phone-devices", vec![]),
        ("relay:phone-remove-device", vec![json!("abcd1234")]),
        (
            "relay:phone-set-device-full-access",
            vec![json!("abcd1234"), json!(true)],
        ),
        (
            "relay:phone-set-account",
            vec![json!(ACCOUNT), json!(true), json!(true)],
        ),
        ("relay:phone-set-cli-limits", vec![json!(true)]),
    ] {
        assert!(registered_invoke().contains(channel), "{channel}");
        for sender in [Sender::Panel, Sender::Switch] {
            assert_eq!(
                dispatch(channel, &Call::new(sender, args.clone())),
                Err("Invalid IPC source.".to_owned()),
                "{channel}"
            );
        }
    }
    let patch = relay_core::store::settings_patch_schema();
    for phone in [
        json!({ "enabled": true }),
        json!({ "accounts": [ACCOUNT] }),
        json!({ "cliLimits": true }),
    ] {
        assert!(patch.parse(&json!({ "phone": phone })).is_err(), "{phone}");
    }
    assert!(patch.parse(&json!({ "phone": { "port": 9000 } })).is_ok());
}

/// The panel's sessions summary and its Open are the panel's alone: the main window and the
/// switch window are refused. The panel itself passes the caller rule (the core is not up here,
/// so it hears that instead), and still gets no engine call of its own.
#[test]
fn only_the_panel_reads_the_sessions_summary_and_opens_a_session_from_it() {
    const THREAD: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
    for (channel, args) in [
        ("relay:sessions-summary", vec![]),
        ("relay:sessions-open-thread", vec![json!(THREAD)]),
    ] {
        assert!(registered_invoke().contains(channel), "{channel}");
        for sender in [Sender::Main, Sender::Switch] {
            assert_eq!(
                dispatch(channel, &Call::new(sender, args.clone())),
                Err("Invalid IPC source.".to_owned()),
                "{channel} from {sender:?}"
            );
        }
        assert_eq!(
            dispatch(channel, &Call::new(Sender::Panel, args.clone())),
            Err("Relay is still starting.".to_owned()),
            "{channel} from the panel"
        );
    }
    assert_eq!(
        dispatch(
            "relay:sessions-call",
            &Call::new(Sender::Panel, vec![json!("thread.focus"), json!({})])
        ),
        Err("Invalid IPC source.".to_owned())
    );
}

/// Opening a project's folder is the main window's alone (the Sessions page's command palette):
/// the panel and the switch window are refused, whatever they ask for. The main window passes the
/// caller rule (the core is not up here, so it hears that instead).
#[test]
fn only_the_main_window_opens_a_projects_folder() {
    const PROJECT: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
    let channel = "relay:sessions-open-folder";
    assert!(registered_invoke().contains(channel));
    for how in ["finder", "terminal"] {
        let args = vec![json!(PROJECT), json!(how)];
        for sender in [Sender::Panel, Sender::Switch] {
            assert_eq!(
                dispatch(channel, &Call::new(sender, args.clone())),
                Err("Invalid IPC source.".to_owned()),
                "{how} from {sender:?}"
            );
        }
        assert_eq!(
            dispatch(channel, &Call::new(Sender::Main, args)),
            Err("Relay is still starting.".to_owned()),
            "{how} from the main window"
        );
    }
}

#[test]
fn an_unknown_channel_is_refused_as_electron_refused_it() {
    let call = Call::new(Sender::Main, Vec::new());
    assert_eq!(
        dispatch("relay:nope", &call),
        Err("No handler registered for 'relay:nope'".to_owned())
    );
    assert!(dispatch("snapshot", &call).is_err());
}

#[test]
fn a_call_before_startup_is_refused() {
    let call = Call::new(Sender::Main, Vec::new());
    assert_eq!(
        dispatch("relay:snapshot", &call),
        Err("Relay is still starting.".to_owned())
    );
}

#[test]
fn one_way_channels_keep_their_windows() {
    let main = Call::new(Sender::Main, vec![json!(100)]);
    assert_eq!(
        dispatch_send("relay:panel-size", &main),
        Err("Invalid IPC source.".to_owned())
    );
    assert_eq!(
        dispatch_send("relay:panel-close", &main),
        Err("Invalid IPC source.".to_owned())
    );
    assert_eq!(
        dispatch_send("relay:switch-ready", &main),
        Err("Invalid IPC source.".to_owned())
    );
    let switch = Call::new(Sender::Switch, vec![json!(crate_uuid()), json!("x")]);
    assert_eq!(
        dispatch_send("relay:write", &switch),
        Err("Invalid IPC source.".to_owned())
    );
}

fn crate_uuid() -> String {
    "6f1c3d2e-8a4b-4c5d-9e6f-7a8b9c0d1e2f".into()
}

#[test]
fn ids_are_uuids_and_say_so_as_zod_did() {
    let call = Call::new(
        Sender::Main,
        vec![json!("../../invalid"), json!(crate_uuid())],
    );
    let error = call.id(0).unwrap_err();
    let issues: Value = serde_json::from_str(&error).expect("zod issues as JSON");
    assert_eq!(issues[0]["code"], "invalid_format");
    assert_eq!(issues[0]["path"], json!([]));
    assert_eq!(call.id(1).unwrap(), crate_uuid());
}

#[test]
fn optional_arguments_take_null_and_missing() {
    let call = Call::new(Sender::Main, vec![Value::Null]);
    assert_eq!(call.opt_id(0).unwrap(), None);
    assert_eq!(call.opt_id(3).unwrap(), None);
    assert!(call.id(0).is_err(), "a required id refuses null");
    let bad = Call::new(Sender::Main, vec![json!(7)]);
    assert!(bad.opt_id(0).is_err());
}

#[test]
fn numbers_keep_their_bounds() {
    let call = Call::new(Sender::Main, vec![json!(168), json!(169), json!(1.5)]);
    assert_eq!(call.int(0, 0.0, 168.0).unwrap(), 168);
    let too_big: Value = serde_json::from_str(&call.int(1, 0.0, 168.0).unwrap_err()).unwrap();
    assert_eq!(too_big[0]["code"], "too_big");
    assert!(call.int(2, 0.0, 168.0).is_err(), "not an integer");
}

#[test]
fn session_keys_are_one_to_a_hundred_characters() {
    let call = Call::new(
        Sender::Main,
        vec![json!(""), json!("k".repeat(100)), json!("k".repeat(101))],
    );
    assert!(call.key(0).is_err());
    assert!(call.key(1).is_ok());
    assert!(call.key(2).is_err());
}

#[test]
fn enums_refuse_what_they_do_not_list() {
    let call = Call::new(
        Sender::Main,
        vec![json!("en"), json!("invalid"), Value::Null],
    );
    assert_eq!(call.one_of(0, &["en", "tr"]).unwrap(), "en");
    assert!(call.one_of(1, &["en", "tr"]).is_err());
    assert_eq!(call.opt_one_of(2, &["en", "tr"]).unwrap(), None);
}
