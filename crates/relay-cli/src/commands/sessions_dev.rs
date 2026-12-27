//! `relay __sessions-dev`: hidden development server exposing the sessions engine over loopback
//! HTTP for plain-browser UI work and end-to-end tests.
//!
//! With `--phone <built page folder>` it also serves the engine as a paired phone reaches it: a
//! second loopback listener behind the device gate ([`DeviceGate`], loopback names only), with the
//! phone page's files from the build's list ([`ListedAssets`]) and the paired devices' files in
//! `<data>/devices`. It prints `sessions-dev-phone <url> <devices folder>` after its first line.

use std::ffi::OsString;
use std::net::TcpListener;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use relay_agents::assets::{Assets, ListedAssets, NoAssets};
use relay_agents::devices::{DeviceFiles, DeviceGate};
use relay_agents::engine::{Accounts, Engine, NoAccounts, Policy, RelayAccounts};
use relay_agents::http::{Gate, Stopper, TokenGate, serve};
use relay_agents::providers::{self, InstalledOptions};
use relay_agents::store::Store as SessionsStore;
use relay_core::fs_util::real_path;
use relay_core::process_lock::LockBy;
use relay_core::shared::session_settings::session_settings;

use crate::CommandRun;
use crate::context::{Needs, cli_paths, open_context};
use crate::errors::CliResult;
use crate::io::{CliError, exit};

const FAKE_STEP: Duration = Duration::from_millis(150);

/// Nothing more is open to phones than by default; the agents may give each other work, as the
/// owner's default is.
struct DevPolicy;

impl Policy for DevPolicy {
    fn delegation(&self) -> bool {
        true
    }
}
const USAGE: &str = "Usage: relay __sessions-dev --data <folder> [--port <n>] [--fake] [--phone <built page folder>]";

fn lexical_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn resolve_path(path: &Path, cwd: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let cleaned = lexical_clean(&abs);
    let mut tail: Vec<OsString> = Vec::new();
    let mut cur = cleaned.as_path();
    loop {
        if let Ok(real) = real_path(cur) {
            let mut full = real;
            for part in tail.into_iter().rev() {
                full.push(part);
            }
            return lexical_clean(&full);
        }
        match cur.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                match cur.parent() {
                    Some(parent) => cur = parent,
                    None => return cleaned,
                }
            }
            None => return cleaned,
        }
    }
}

fn is_same_or_inside(candidate: &Path, base: &Path) -> bool {
    #[cfg(any(target_os = "macos", windows))]
    {
        let mut cand_it = candidate.components();
        for base_comp in base.components() {
            let Some(cand_comp) = cand_it.next() else {
                return false;
            };
            let a = base_comp.as_os_str().to_string_lossy().to_lowercase();
            let b = cand_comp.as_os_str().to_string_lossy().to_lowercase();
            if a != b {
                return false;
            }
        }
        true
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        candidate.starts_with(base)
    }
}

fn random_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

pub fn sessions_dev(run: &CommandRun<'_>) -> CliResult<i32> {
    if !run.parsed.positionals.is_empty() {
        return Err(CliError::new(USAGE, exit::USAGE).into());
    }
    let flags = &run.parsed.flags;
    let Some(data_arg) = flags.str("data").map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(CliError::new(USAGE, exit::USAGE).into());
    };
    let port =
        match flags.str("port") {
            None => 0u16,
            Some(raw) => raw.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| {
                CliError::new("Port must be a number from 1 to 65535.", exit::USAGE)
            })?,
        };
    let fake = flags.truthy("fake");
    let phone_page = flags
        .str("phone")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|dir| resolve_path(Path::new(dir), &run.io.cwd));

    let relay_data = resolve_path(&cli_paths(&run.io.env).data, &run.io.cwd);
    let data_dir = resolve_path(Path::new(data_arg), &run.io.cwd);
    if is_same_or_inside(&data_dir, &relay_data) {
        return Err(CliError::new(
            "Refusing to open a sessions store in Relay's own data folder.",
            exit::USAGE,
        )
        .into());
    }

    let bind_addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&bind_addr).map_err(|err| {
        CliError::new(
            format!("Could not listen on {bind_addr}: {err}"),
            exit::FAILED,
        )
    })?;
    let actual_port = listener.local_addr()?.port();

    let own_exe = (!run.deps.self_exe.as_os_str().is_empty()).then(|| run.deps.self_exe.clone());
    let (providers, accounts): (_, Arc<dyn Accounts>) = if fake {
        (providers::fake(FAKE_STEP), Arc::new(NoAccounts))
    } else {
        let ctx = open_context(run.io, run.deps, flags, Needs::READ)?;
        let accounts: Arc<dyn Accounts> = Arc::new(RelayAccounts::new(
            Arc::clone(&ctx.store),
            ctx.paths.locks.clone(),
        ));
        let (claude_executable, chosen) = ctx.store.with_state(|state| {
            (
                state.executable.clone(),
                session_settings(state.settings.sessions.as_ref()).cli_paths,
            )
        });
        let found = providers::installed(
            &run.io.env,
            InstalledOptions {
                accounts: Arc::clone(&accounts),
                approver: own_exe.clone(),
                claude_executable,
                codex_executable: chosen.codex,
                antigravity_executable: chosen.antigravity,
            },
        );
        (found, accounts)
    };

    let store = SessionsStore::open(&data_dir, LockBy::Cli)
        .map_err(|err| CliError::new(err.to_string(), exit::FAILED))?;
    let engine = Engine::with_policy_and_accounts(store, providers, Arc::new(DevPolicy), accounts)
        .map_err(|err| CliError::new(err.to_string(), exit::FAILED))?;
    engine.set_agents_command(own_exe);
    // No project may be, hold or lie inside Relay's own data folder.
    engine.set_data_folder(&relay_data);

    let token = random_token();
    let gate: Arc<dyn Gate> = Arc::new(TokenGate::new(actual_port, token.clone()));
    let stop = Stopper::new();
    let stopper = stop.clone();
    run.io.signal(Some(Arc::new(move |_| stopper.stop())));
    run.io.out(&format!(
        "sessions-dev http://127.0.0.1:{actual_port} {token}"
    ));

    // The phone's side: its own loopback listener behind the device gate, stopped with the rest.
    let phone = match &phone_page {
        Some(page) => Some(start_phone(&engine, &data_dir, page, stop.clone())?),
        None => None,
    };
    if let Some((url, devices, _)) = &phone {
        run.io
            .out(&format!("sessions-dev-phone {url} {}", devices.display()));
    }

    // The token gate never answers the phone page's files.
    let served = serve(
        Arc::clone(&engine),
        gate,
        Arc::new(NoAssets),
        listener,
        stop.clone(),
    );
    stop.stop();
    if let Some((_, _, thread)) = phone {
        let _ = thread.join();
    }
    run.io.signal(None);
    engine.shutdown();
    served?;
    Ok(exit::OK)
}

/// Serves `engine` to paired phones on a free loopback port behind the device gate, with the
/// phone page's files from the built page in `page` (none when it was built without the phone's
/// entry: the page then answers 404, and says so). The address, the devices' folder and the
/// server's thread.
fn start_phone(
    engine: &Arc<Engine>,
    data_dir: &Path,
    page: &Path,
    stop: Stopper,
) -> CliResult<(
    String,
    PathBuf,
    std::thread::JoinHandle<std::io::Result<()>>,
)> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| {
        CliError::new(
            format!("Could not listen on 127.0.0.1 for phones: {err}"),
            exit::FAILED,
        )
    })?;
    let port = listener.local_addr()?.port();
    let devices = data_dir.join("devices");
    let gate = DeviceGate::new(engine, DeviceFiles::new(&devices, LockBy::Cli), port, None)?;
    let assets: Arc<dyn Assets> = match ListedAssets::from_dir(page) {
        Ok(assets) => Arc::new(assets),
        Err(err) => {
            eprintln!("No phone page to serve from {}: {err}", page.display());
            Arc::new(NoAssets)
        }
    };
    let engine = Arc::clone(engine);
    let gate: Arc<dyn Gate> = Arc::new(gate);
    let thread = std::thread::Builder::new()
        .name("sessions-dev-phone".into())
        .spawn(move || serve(engine, gate, assets, listener, stop))?;
    Ok((format!("http://127.0.0.1:{port}"), devices, thread))
}
