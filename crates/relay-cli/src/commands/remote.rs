//! `relay remote`: the devices paired for phone access, which the Relay app serves (Settings →
//! Phone access). `pair` makes a one-time code, `devices` lists the paired devices and `revoke`
//! removes one; they change the same files as the app, under the lock they share. The old server
//! (`start`, `install`, `uninstall`) is gone: those print where phone access is now, and
//! `uninstall` still removes the login item an older `relay remote install` made.

use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;

use relay_agents::devices::DeviceFiles;
use relay_core::process_lock::LockBy;
use relay_core::shared::phone_settings::{PHONE_ADDRESS_FILE, phone_address, phone_settings};
use relay_i18n::Args;

use crate::CommandRun;
use crate::context::{Needs, open_context};
use crate::errors::CliResult;
use crate::io::{CliError, exit};
use crate::output::table;

fn usage(run: &CommandRun<'_>) -> CliError {
    CliError::new(run.t.t("remote.usageRelayRemote"), exit::USAGE)
}

/// The paired devices and the pairing code in Relay's data folder, and the loopback port the app
/// listens on for phones.
fn files(run: &CommandRun<'_>) -> CliResult<(DeviceFiles, u16)> {
    let ctx = open_context(run.io, run.deps, &run.parsed.flags, Needs::READ)?;
    let port = ctx
        .store
        .with_state(|state| phone_settings(state.settings.phone.as_ref()).port);
    Ok((
        DeviceFiles::new(ctx.paths.data.join("remote"), LockBy::Cli),
        port,
    ))
}

/// The label of the login item (launch agent) the old `relay remote install` made (macOS only).
#[cfg(target_os = "macos")]
const OLD_AGENT: &str = "app.relay.remote";

/// `~/Library/LaunchAgents/app.relay.remote.plist`, where the old `relay remote install` wrote
/// its login item.
#[cfg(target_os = "macos")]
fn old_agent_file(home: &str) -> PathBuf {
    PathBuf::from(home)
        .join("Library/LaunchAgents")
        .join(format!("{OLD_AGENT}.plist"))
}

/// Removes the old server's login item as `relay remote uninstall` always did: `launchctl
/// bootout <domain>/app.relay.remote`, then its file. Only when its file is there (else false and
/// nothing runs): while it is, launchd starts the old command again every 30 seconds.
#[cfg(target_os = "macos")]
fn remove_old_agent(launchctl: &Path, file: &Path, domain: &str) -> bool {
    if std::fs::symlink_metadata(file).is_err() {
        return false;
    }
    let _ = std::process::Command::new(launchctl)
        .args(["bootout", &format!("{domain}/{OLD_AGENT}")])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let _ = std::fs::remove_file(file);
    true
}

#[cfg(target_os = "macos")]
fn remove_real_old_agent(run: &CommandRun<'_>) -> bool {
    // SAFETY: getuid only reads the process's own user id.
    let domain = format!("gui/{}", unsafe { libc::getuid() });
    remove_old_agent(
        Path::new("/bin/launchctl"),
        &old_agent_file(run.io.var("HOME").unwrap_or_default()),
        &domain,
    )
}

#[cfg(not(target_os = "macos"))]
fn remove_real_old_agent(_run: &CommandRun<'_>) -> bool {
    false
}

/// The pairing link: the address the app gives phones when it serves them on its tailnet name
/// (what it keeps in [`PHONE_ADDRESS_FILE`]), else this Mac's own loopback address, which works on
/// this Mac only (then `false`). An address the command names is used as it is.
fn pair_link(run: &CommandRun<'_>, dir: &Path, port: u16, code: &str) -> (String, bool) {
    let flags = &run.parsed.flags;
    let named = flags.str("host").is_some() || flags.str("port").is_some();
    if !named
        && let Ok(text) = std::fs::read_to_string(dir.join(PHONE_ADDRESS_FILE))
        && let Some(address) = phone_address(&text)
    {
        return (format!("{address}/pair#{code}"), true);
    }
    let host = flags.str("host").unwrap_or("127.0.0.1");
    let port = flags.str("port").map_or(port.to_string(), str::to_string);
    (format!("http://{host}:{port}/pair#{code}"), named)
}

pub fn remote(run: &CommandRun<'_>) -> CliResult<i32> {
    let (io, t) = (run.io, run.t);
    let positionals = &run.parsed.positionals;
    match positionals.first().map(String::as_str) {
        // The old server's commands, whatever options they were given (a login item of the old
        // server passes them all).
        // An older `relay remote install`'s login item keeps starting the old command until it
        // goes: `uninstall` still removes it.
        Some("uninstall") if positionals.len() == 1 && remove_real_old_agent(run) => {
            io.out(&t.t("remote.phoneAccessIsNowInSettings"));
            Ok(exit::OK)
        }
        Some("start" | "install" | "uninstall") if positionals.len() == 1 => {
            Err(CliError::new(t.t("remote.phoneAccessIsNowInSettings"), exit::USAGE).into())
        }
        Some("pair") if positionals.len() == 1 => {
            let (files, port) = files(run)?;
            let code = files.new_pairing(io.now())?;
            let (link, for_phones) = pair_link(run, files.dir(), port, &code);
            io.out(&t.f(
                "remote.pairADeviceWithin5Minutes",
                Args::new().set("url", link),
            ));
            if !for_phones {
                io.out(&t.t("remote.thisLinkOpensOnThisMacOnly"));
            }
            Ok(exit::OK)
        }
        Some("devices") if positionals.len() == 1 => {
            let devices = files(run)?.0.devices();
            if devices.is_empty() {
                io.out(&t.t("remote.noDeviceIsPaired"));
                return Ok(exit::OK);
            }
            let rows: Vec<Vec<String>> = devices
                .iter()
                .map(|d| vec![d.id.clone(), d.name.clone()])
                .collect();
            io.out(&table(&["ID".to_string(), t.t("list.name")], &rows));
            Ok(exit::OK)
        }
        Some("revoke") if positionals.len() == 2 => {
            // Under the lock the app shares; the app's server refuses the device at once.
            let Some(gone) = files(run)?.0.remove(&positionals[1])? else {
                return Err(
                    CliError::new(t.t("remote.noPairedDeviceHasThatId"), exit::FAILED).into(),
                );
            };
            io.out(&t.f(
                "remote.canNoLongerConnect",
                Args::new().set("name", gone.name.as_str()),
            ));
            Ok(exit::OK)
        }
        _ => Err(usage(run).into()),
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// A stand-in `launchctl` that logs its arguments beside itself.
    fn stand_in(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("launchctl");
        std::fs::write(
            &script,
            "#!/bin/sh\necho \"$*\" >> \"$(dirname \"$0\")/calls\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    #[test]
    fn the_old_login_item_is_booted_out_then_its_file_removed_and_without_one_nothing_runs() {
        let temp = tempfile::tempdir().unwrap();
        let launchctl = stand_in(temp.path());
        let home = temp.path().join("home");
        let file = old_agent_file(&home.to_string_lossy());
        assert!(file.ends_with("Library/LaunchAgents/app.relay.remote.plist"));

        // No login item: nothing runs.
        assert!(!remove_old_agent(&launchctl, &file, "gui/501"));
        assert!(!temp.path().join("calls").exists());

        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "<plist/>").unwrap();
        assert!(remove_old_agent(&launchctl, &file, "gui/501"));
        assert_eq!(
            std::fs::read_to_string(temp.path().join("calls")).unwrap(),
            "bootout gui/501/app.relay.remote\n"
        );
        assert!(!file.exists());
    }
}
