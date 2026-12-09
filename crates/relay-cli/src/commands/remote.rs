//! `relay remote`: the devices paired for phone access, which the Relay app serves (Settings →
//! Phone access). `pair` makes a one-time code, `devices` lists the paired devices and `revoke`
//! removes one; they change the same files as the app, under the lock they share. The old server
//! (`start`, `install`, `uninstall`) is gone: those print where phone access is now.

use relay_agents::devices::DeviceFiles;
use relay_core::process_lock::LockBy;
use relay_core::shared::phone_settings::phone_settings;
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

pub fn remote(run: &CommandRun<'_>) -> CliResult<i32> {
    let (io, t) = (run.io, run.t);
    let positionals = &run.parsed.positionals;
    match positionals.first().map(String::as_str) {
        // The old server's commands, whatever options they were given (a login item of the old
        // server passes them all).
        Some("start" | "install" | "uninstall") if positionals.len() == 1 => {
            Err(CliError::new(t.t("remote.phoneAccessIsNowInSettings"), exit::USAGE).into())
        }
        Some("pair") if positionals.len() == 1 => {
            let (files, port) = files(run)?;
            let code = files.new_pairing(io.now())?;
            // The app's address on this Mac itself, unless the command names another.
            let flags = &run.parsed.flags;
            let host = flags.str("host").unwrap_or("127.0.0.1");
            let port = flags.str("port").map_or(port.to_string(), str::to_string);
            io.out(&t.f(
                "remote.pairADeviceWithin5Minutes",
                Args::new().set("url", format!("http://{host}:{port}/pair#{code}")),
            ));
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
