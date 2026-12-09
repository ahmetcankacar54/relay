//! `relay remote` after the old server went (C3): its commands say where phone access is now,
//! with any options the old login item passed, and `pair`, `devices` and `revoke` work on the
//! device files the app shares. (`cli_remote_devices.rs` pairs and revokes through the gate.)

use std::path::Path;
use std::process::Command;

use relay_agents::devices::DeviceFiles;
use relay_core::process_lock::LockBy;

const MOVED: &str = "relay: Phone access is now a switch in Relay’s Settings: open Relay, then Settings → Phone access.";

fn relay(home: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_relay"))
        .args(args)
        .env("RELAY_HOME", home)
        .env("RELAY_LANG", "en")
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn the_old_server_s_commands_print_one_line_and_touch_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("Relay");
    std::fs::create_dir_all(&home).unwrap();
    for args in [
        &["remote", "start"][..],
        // As the old login item ran it.
        &[
            "remote",
            "start",
            "--yes",
            "--host",
            "127.0.0.1",
            "--root",
            "/tmp",
            "--port",
            "8318",
            "--accounts",
            "Personal",
            "--notify",
            "https://ntfy.example/topic",
        ][..],
        &["remote", "install", "--host", "127.0.0.1"][..],
        &["remote", "uninstall"][..],
    ] {
        let (code, out, err) = relay(&home, args);
        assert_eq!(code, 2, "{args:?}: {out}{err}");
        assert_eq!(out, "", "{args:?}");
        assert_eq!(err.trim_end(), MOVED, "{args:?}");
    }
    // Nothing was written: no pairing code, no address file, no session file.
    assert!(!home.join("remote").exists());

    // In the owner's language too.
    let out = Command::new(env!("CARGO_BIN_EXE_relay"))
        .args(["remote", "start"])
        .env("RELAY_HOME", &home)
        .env("RELAY_LANG", "tr")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim_end(),
        "relay: Telefon erişimi artık Relay Ayarları’nda bir anahtar: Relay’i aç, sonra Ayarlar → Telefon erişimi."
    );

    // The usage names only what is left.
    let (code, _, err) = relay(&home, &["remote"]);
    assert_eq!(code, 2);
    assert_eq!(
        err.trim_end(),
        "relay: Usage: relay remote pair [--host <address>] [--port <n>] | devices | revoke <id>"
    );
}

#[test]
fn pair_devices_and_revoke_work_on_the_files_the_app_shares() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("Relay");
    std::fs::create_dir_all(&home).unwrap();

    // The link is the app's address on this Mac (its port unless the command names another).
    let (code, out, err) = relay(&home, &["remote", "pair"]);
    assert_eq!(code, 0, "{err}");
    let link = out.trim().rsplit(' ').next().unwrap();
    let code_part = link
        .strip_prefix("http://127.0.0.1:8318/pair#")
        .unwrap_or_else(|| panic!("{out}"));
    assert_eq!(code_part.len(), 20);
    let (_, out, _) = relay(&home, &["remote", "pair", "--port", "9001"]);
    assert!(out.contains("http://127.0.0.1:9001/pair#"), "{out}");

    // The newest code pairs a device through the files the app reads.
    let files = DeviceFiles::new(home.join("remote"), LockBy::App);
    let code = out.trim().rsplit('#').next().unwrap();
    let paired = files
        .pair(code, "Phone", relay_core::clock::now_ms(), None, None)
        .unwrap()
        .expect("the code pairs");
    let (code, out, _) = relay(&home, &["remote", "devices"]);
    assert_eq!(code, 0);
    assert!(
        out.contains(&paired.device.id) && out.contains("Phone"),
        "{out}"
    );

    let (code, out, _) = relay(&home, &["remote", "revoke", &paired.device.id]);
    assert_eq!(code, 0);
    assert_eq!(out.trim(), "Phone can no longer connect.");
    assert!(files.devices().is_empty());
    let (_, out, _) = relay(&home, &["remote", "devices"]);
    assert_eq!(out.trim(), "No device is paired.");
    let (code, _, err) = relay(&home, &["remote", "revoke", &paired.device.id]);
    assert_eq!(code, 1);
    assert_eq!(err.trim(), "relay: No paired device has that id.");
}
