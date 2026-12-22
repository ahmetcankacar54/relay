//! Paired devices: the records the app and `relay remote pair|devices|revoke` share, the one-time
//! pairing code, each device's right to act, and [`DeviceGate`], the gate a paired phone passes.
//!
//! The two files live in Relay's data folder (`remote/devices.json` and `remote/pairing.json`),
//! readable by this user only and written by rename. Every change of them is made under one
//! lock that the app and the `relay remote` commands share, so two writers never lose each
//! other's change; reading takes no lock.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, SystemTime};

use relay_core::fs_util::FileId;
use relay_core::process_lock::{LockBy, ProcessLock, ProcessLockError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::api::{PairAnswer, PairedDevice};
use crate::engine::{DeviceRights, Engine};
use crate::http::{Admission, Gate, Head, PAIR_PATH, Paired, Refusal, constant_time_eq};
use crate::model::Caller;

/// The cookie a paired device carries: `<id>.<secret>`. The old server's name, so a phone paired
/// with it keeps its cookie.
pub const COOKIE: &str = "relay_device";
/// How long a pairing code lives.
pub const PAIR_TTL_MS: i64 = 5 * 60_000;
/// Wrong codes a pairing takes before it is gone.
pub const PAIR_ATTEMPTS: u32 = 5;
/// The length of a pairing code.
pub const PAIR_CODE_LEN: usize = 20;
/// The longest device name kept, in characters.
pub const MAX_DEVICE_NAME: usize = 60;
/// Whether a device whose record has no `full_access` (one paired with the old server) may use
/// Full access. The owner decided: off until they turn it on.
pub const OLD_DEVICE_FULL_ACCESS: bool = false;
/// Whether a device paired through [`DeviceGate`] may use Full access before the owner says.
pub const NEW_DEVICE_FULL_ACCESS: bool = false;
/// What the shared lock says it is held for.
pub const LOCK_KIND: &str = "devices";
/// How long a change waits for another process's change of the files.
const LOCK_WAIT: Duration = Duration::from_secs(5);
const LOCK_FILE: &str = "devices.lock";
const DEVICES_FILE: &str = "devices.json";
const PAIRING_FILE: &str = "pairing.json";
/// The cookie lives a year; it ends earlier when the device is removed.
const COOKIE_MAX_AGE: u32 = 31_536_000;

const NOT_SERVED: Refusal = Refusal {
    status: 403,
    message: "This name is not served.",
};
const OTHER_SITE: Refusal = Refusal {
    status: 403,
    message: "This request did not come from Relay's page.",
};
const NOT_PAIRED: Refusal = Refusal {
    status: 401,
    message: "This device is not paired.",
};
const CODE_REFUSED: Refusal = Refusal {
    status: 401,
    message: "That pairing code is not valid any more.",
};
const NO_NAME: Refusal = Refusal {
    status: 400,
    message: "The request must carry a pairing code and a name.",
};
const FILES_BUSY: Refusal = Refusal {
    status: 503,
    message: "Relay could not pair this device now. Try again.",
};

/// The hex SHA-256 of `text`: how a pairing code and a device's secret are kept.
pub fn sha(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn secret() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// A paired device. Only the hash of its secret is kept.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub hash: String,
    pub created_at: i64,
    /// The tailnet name the device paired through; it is answered on that name only. None: it
    /// paired on another name (loopback), and is answered on loopback only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Whether it may use Full access; a record without it reads as [`OLD_DEVICE_FULL_ACCESS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_access: Option<bool>,
}

impl Device {
    /// Whether the device may use Full access.
    pub fn may_use_full_access(&self) -> bool {
        self.full_access.unwrap_or(OLD_DEVICE_FULL_ACCESS)
    }
}

/// A device just paired, with the value of its cookie (`<id>.<secret>`), which is kept nowhere.
pub struct NewDevice {
    pub device: Device,
    pub cookie: String,
}

#[derive(Serialize, Deserialize)]
struct Pairing {
    hash: String,
    expires_at: i64,
    attempts: u32,
}

/// Whether `c` is taken out of a device's name: a control character (Unicode category Cc) or a
/// bidirectional control, which could change how Settings or a terminal shows other text.
fn unshown(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// A device's name as it is kept: without control characters and bidirectional controls,
/// trimmed, at most [`MAX_DEVICE_NAME`] characters; `None` when nothing is left.
pub fn device_name(name: &str) -> Option<String> {
    let cleaned: String = name.chars().filter(|c| !unshown(*c)).collect();
    let kept: String = cleaned.trim().chars().take(MAX_DEVICE_NAME).collect();
    let kept = kept.trim_end().to_owned();
    (!kept.is_empty()).then_some(kept)
}

/// The device a request's `Cookie` header names with its secret, among `devices`. Any
/// `relay_device` value may be the one: another name in the same tailnet can set a cookie of that
/// name for the parent domain, which then comes first.
pub fn device_by_cookie(devices: &[Device], cookies: Option<&str>) -> Option<Device> {
    cookies?
        .split(';')
        .filter_map(|part| {
            part.trim()
                .strip_prefix(COOKIE)
                .and_then(|rest| rest.strip_prefix('='))
        })
        .find_map(|token| {
            let (id, secret) = token.split_once('.')?;
            let hash = sha(secret);
            devices
                .iter()
                .find(|d| d.id == id && constant_time_eq(d.hash.as_bytes(), hash.as_bytes()))
                .cloned()
        })
}

/// The `Set-Cookie` value that hands a device its cookie: never with a `Domain`, `Secure` when
/// the page is served over HTTPS (the tailnet name).
pub fn set_cookie(value: &str, secure: bool) -> String {
    let mut cookie =
        format!("{COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={COOKIE_MAX_AGE}");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// `devices.json` and `pairing.json` in one folder. Reads take no lock; every change takes the
/// lock the app and the `relay remote` commands share.
#[derive(Clone, Debug)]
pub struct DeviceFiles {
    dir: PathBuf,
    by: LockBy,
}

/// Gives the shared lock back however a change ends.
struct Held<'a>(&'a ProcessLock);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl DeviceFiles {
    /// The files in `dir`, changed as `by` (the app or the CLI; never `LockBy::Unknown`).
    pub fn new(dir: impl Into<PathBuf>, by: LockBy) -> Self {
        Self {
            dir: dir.into(),
            by,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn devices_path(&self) -> PathBuf {
        self.dir.join(DEVICES_FILE)
    }

    fn read<T: for<'de> Deserialize<'de>>(&self, name: &str) -> Option<T> {
        serde_json::from_str(&std::fs::read_to_string(self.dir.join(name)).ok()?).ok()
    }

    fn write<T: Serialize>(&self, name: &str, value: &T) -> io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let (file, temp) = (
            self.dir.join(name),
            self.dir
                .join(format!(".{name}.{}", uuid::Uuid::new_v4().simple())),
        );
        let written = (|| {
            std::fs::write(
                &temp,
                serde_json::to_string_pretty(value).unwrap_or_default(),
            )?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
                std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
            }
            std::fs::rename(&temp, file)
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written
    }

    /// Runs `change` holding the lock every writer of these files takes.
    fn locked<T>(&self, change: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        let shared = ProcessLock::new(self.dir.join(LOCK_FILE), self.by);
        shared
            .acquire(LOCK_KIND, LOCK_WAIT)
            .map_err(|err| match err {
                ProcessLockError::Io(err) => err,
                ProcessLockError::Busy(_) => io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Another Relay process is changing the paired devices.",
                ),
            })?;
        let _held = Held(&shared);
        change()
    }

    /// The paired devices; none when the file is missing or cannot be read.
    pub fn devices(&self) -> Vec<Device> {
        self.read_devices().unwrap_or_default()
    }

    /// The paired devices as `devices.json` holds them now: none when it is missing, the error
    /// when it cannot be read or is not a list of devices (it may be one being restored).
    pub fn read_devices(&self) -> io::Result<Vec<Device>> {
        match std::fs::read_to_string(self.devices_path()) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(err) => Err(err),
        }
    }

    pub fn device(&self, id: &str) -> Option<Device> {
        self.devices().into_iter().find(|d| d.id == id)
    }

    /// Whether device `id` may use Full access; a device that is not paired may not.
    pub fn full_access(&self, id: &str) -> bool {
        self.device(id).is_some_and(|d| d.may_use_full_access())
    }

    /// The device a request's `Cookie` header names with its secret.
    pub fn device_by_cookie(&self, cookies: Option<&str>) -> Option<Device> {
        device_by_cookie(&self.devices(), cookies)
    }

    /// Writes the whole list at once.
    pub fn replace(&self, devices: &[Device]) -> io::Result<()> {
        self.locked(|| self.write(DEVICES_FILE, &devices))
    }

    /// A new one-time code that pairs one device within five minutes; it replaces any other.
    pub fn new_pairing(&self, now: i64) -> io::Result<String> {
        let code = secret()[..PAIR_CODE_LEN].to_string();
        self.locked(|| {
            self.write(
                PAIRING_FILE,
                &Pairing {
                    hash: sha(&code),
                    expires_at: now + PAIR_TTL_MS,
                    attempts: 0,
                },
            )
        })?;
        Ok(code)
    }

    /// Pairs a device with the one-time code: `None` when the code is wrong (it counts against the
    /// pairing), used, expired or out of tries. `host` is the tailnet name it paired through;
    /// `full_access` is written as given (`None` for the old server, whose devices read as
    /// [`OLD_DEVICE_FULL_ACCESS`]). A name with nothing left once cleaned ([`device_name`]) is
    /// refused before the code is looked at (`InvalidInput`). Fails closed: a wrong try whose
    /// count cannot be written ends the pairing (as far as it can be removed), and a right code
    /// whose pairing cannot be removed pairs nothing and answers the error. A right code while
    /// `devices.json` cannot be read, or whose device cannot be written, pairs nothing, answers
    /// the error and leaves the code as it was, so it works on the next try.
    pub fn pair(
        &self,
        code: &str,
        name: &str,
        now: i64,
        host: Option<String>,
        full_access: Option<bool>,
    ) -> io::Result<Option<NewDevice>> {
        let Some(name) = device_name(name) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a device needs a name",
            ));
        };
        self.locked(|| {
            let Some(mut pairing) = self.read::<Pairing>(PAIRING_FILE) else {
                return Ok(None);
            };
            let file = self.dir.join(PAIRING_FILE);
            if now > pairing.expires_at || pairing.attempts >= PAIR_ATTEMPTS {
                let _ = std::fs::remove_file(file);
                return Ok(None);
            }
            if !constant_time_eq(pairing.hash.as_bytes(), sha(code).as_bytes()) {
                pairing.attempts += 1;
                if self.write(PAIRING_FILE, &pairing).is_err() {
                    // A try that cannot be counted must not leave the code open to more.
                    let _ = std::fs::remove_file(file);
                }
                return Ok(None);
            }
            // The list a new device joins must be the one in the file: one that cannot be read
            // pairs nothing (the code stays for a later try), so no device is written away.
            let mut devices = self.read_devices()?;
            // A code is used once: one that cannot be taken away pairs nothing.
            std::fs::remove_file(&file)?;
            let id = loop {
                let id = secret()[..8].to_string();
                if !devices.iter().any(|d| d.id == id) {
                    break id;
                }
            };
            let secret = secret();
            let device = Device {
                id: id.clone(),
                name,
                hash: sha(&secret),
                created_at: now,
                host,
                full_access,
            };
            devices.push(device.clone());
            if let Err(err) = self.write(DEVICES_FILE, &devices) {
                // Nothing was paired: the code is put back as it was, so the phone that is told
                // to try again can, with the same code.
                let _ = self.write(PAIRING_FILE, &pairing);
                return Err(err);
            }
            Ok(Some(NewDevice {
                device,
                cookie: format!("{id}.{secret}"),
            }))
        })
    }

    /// Changes one device's record; `None` when no device has that id. Writes nothing when
    /// `devices.json` cannot be read.
    fn change_device(
        &self,
        id: &str,
        change: impl FnOnce(&mut Device),
    ) -> io::Result<Option<Device>> {
        self.locked(|| {
            let mut devices = self.read_devices()?;
            let Some(device) = devices.iter_mut().find(|d| d.id == id) else {
                return Ok(None);
            };
            change(device);
            let changed = device.clone();
            self.write(DEVICES_FILE, &devices)?;
            Ok(Some(changed))
        })
    }

    /// Removes a device; `None` when no device has that id. Writes nothing when `devices.json`
    /// cannot be read. A running server learns it at its next request or stream batch.
    pub fn remove(&self, id: &str) -> io::Result<Option<Device>> {
        self.locked(|| {
            let mut devices = self.read_devices()?;
            let Some(at) = devices.iter().position(|d| d.id == id) else {
                return Ok(None);
            };
            let gone = devices.remove(at);
            self.write(DEVICES_FILE, &devices)?;
            Ok(Some(gone))
        })
    }

    /// Renames a device; a name with nothing left once cleaned ([`device_name`]) is refused
    /// (`InvalidInput`).
    pub fn rename(&self, id: &str, name: &str) -> io::Result<Option<Device>> {
        let Some(name) = device_name(name) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a device needs a name",
            ));
        };
        self.change_device(id, |device| device.name = name)
    }

    pub fn set_full_access(&self, id: &str, on: bool) -> io::Result<Option<Device>> {
        self.change_device(id, |device| device.full_access = Some(on))
    }
}

/// What tells that `devices.json` changed without reading it: its length, its modification time
/// and which file it is (every write renames a new one in).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    file: Option<(u64, u64)>,
}

fn stamp_of(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(Stamp {
        len: meta.len(),
        modified: meta.modified().ok(),
        file: FileId::of_path(path).ok().map(|id| (id.dev, id.ino)),
    })
}

#[derive(Default)]
struct Known {
    /// The stamp of the file as it was just before it was last read; None before any read, or
    /// when it was missing.
    stamp: Option<Stamp>,
    read: bool,
    devices: Vec<Device>,
    /// Each device's right to act, once seen in the file. It turns `false` when the device leaves
    /// the file or is removed, and never turns back.
    rights: HashMap<String, Arc<AtomicBool>>,
}

/// The paired devices a running server knows, and each one's right to act. A device that leaves
/// `devices.json` (removed by the app or by `relay remote revoke` in another process) loses its
/// right the next time anything asks.
pub struct PairedDevices {
    files: DeviceFiles,
    known: Mutex<Known>,
}

impl PairedDevices {
    /// The devices of `files`, read once now. One instance may serve every gate the host starts
    /// ([`DeviceGate::with_devices`]); installed in the engine when it starts
    /// ([`Engine::set_device_rights`]), it answers each device's right from the files also while
    /// no server runs.
    pub fn new(files: DeviceFiles) -> Arc<Self> {
        let devices = Arc::new(Self {
            files,
            known: Mutex::new(Known::default()),
        });
        let _ = devices.load();
        devices
    }

    pub fn files(&self) -> &DeviceFiles {
        &self.files
    }

    /// Reads `devices.json` now: the devices in it, and the ids that just lost their right. When
    /// it cannot be read, the error; the last list read and every right stay as they were.
    pub fn load(&self) -> io::Result<(Vec<Device>, Vec<String>)> {
        let mut known = lock(&self.known);
        let removed = self.read_into(&mut known)?;
        Ok((known.devices.clone(), removed))
    }

    /// Reads `devices.json` again only when its stamp changed; the ids that just lost their right.
    /// When it cannot be read, the error, with nothing changed.
    pub fn refresh(&self) -> io::Result<Vec<String>> {
        let mut known = lock(&self.known);
        self.refresh_locked(&mut known)
    }

    fn refresh_locked(&self, known: &mut Known) -> io::Result<Vec<String>> {
        if known.read && stamp_of(&self.files.devices_path()) == known.stamp {
            return Ok(Vec::new());
        }
        self.read_into(known)
    }

    /// Reads the file into `known`. Reads are made one at a time under the lock of `known`, and
    /// the stamp is taken before the read, so a change made while reading is read again next time.
    /// A missing file is no devices; a file that cannot be read or is not a list of devices
    /// changes nothing (it is read again next time): one bad read never takes a right away.
    fn read_into(&self, known: &mut Known) -> io::Result<Vec<String>> {
        let stamp = stamp_of(&self.files.devices_path());
        let devices = self.files.read_devices()?;
        known.stamp = stamp;
        known.read = true;
        let mut removed = Vec::new();
        for (id, right) in &known.rights {
            if !devices.iter().any(|d| &d.id == id) && right.swap(false, Ordering::SeqCst) {
                removed.push(id.clone());
            }
        }
        for device in &devices {
            known
                .rights
                .entry(device.id.clone())
                .or_insert_with(|| Arc::new(AtomicBool::new(true)));
        }
        known.devices = devices;
        Ok(removed)
    }

    /// Whether device `id` may act now: it is in `devices.json` as the file is now (read again
    /// whenever its stamp changed, also when no request came in) and was not removed. While the
    /// file cannot be read, as the last list read says.
    pub fn may_act(&self, id: &str) -> bool {
        let mut known = lock(&self.known);
        let _ = self.refresh_locked(&mut known);
        Self::holds(&known, id)
    }

    /// Whether `devices.json` was read once (tried again now when it was not): until then no
    /// device may act, yet nothing says that any was removed.
    pub fn known(&self) -> bool {
        let mut known = lock(&self.known);
        let _ = self.refresh_locked(&mut known);
        known.read
    }

    fn holds(known: &Known, id: &str) -> bool {
        known
            .rights
            .get(id)
            .is_some_and(|right| right.load(Ordering::SeqCst))
    }

    /// Takes the right of device `id` away at once, for good.
    pub fn revoke(&self, id: &str) {
        lock(&self.known)
            .rights
            .entry(id.to_owned())
            .or_insert_with(|| Arc::new(AtomicBool::new(false)))
            .store(false, Ordering::SeqCst);
    }
}

impl DeviceRights for PairedDevices {
    fn allowed(&self, device_id: &str) -> bool {
        self.may_act(device_id)
    }

    fn known(&self) -> bool {
        PairedDevices::known(self)
    }
}

/// Where a request came in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The configured tailnet name: HTTPS, ended by `tailscale serve`.
    Tailnet,
    /// `127.0.0.1`, `localhost` or `[::1]` with the port: plain HTTP, for development.
    Loopback,
}

/// A tailnet name in its plain form: `<machine>.<tailnet>.ts.net`, lower case, without a
/// trailing dot; anything else is no name. The one rule for what a tailnet name is, for the gate
/// and for the app that reads it from Tailscale.
pub fn tailnet_name(name: &str) -> Option<String> {
    let name = name.trim().trim_end_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = name.split('.').collect();
    let fits = labels.len() >= 4
        && name.ends_with(".ts.net")
        && labels.iter().all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
    fits.then_some(name)
}

/// The page's public files: `/`, `/pair` and one file directly in `/assets/`, named plainly.
fn is_page_file(path: &str) -> bool {
    match path {
        "/" | "/pair" => true,
        _ => path.strip_prefix("/assets/").is_some_and(|name| {
            !name.is_empty()
                && !name.starts_with('.')
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        }),
    }
}

/// The gate of the owner's paired devices. It answers exactly one tailnet name (HTTPS ended by
/// `tailscale serve`, which forwards to loopback) and the loopback names with the port it
/// listens on (plain HTTP, for development); the trusted name is the configured one, never one
/// taken from forwarding headers. A request on any other name is refused before anything else
/// of it is read.
pub struct DeviceGate {
    devices: Arc<PairedDevices>,
    engine: Weak<Engine>,
    port: u16,
    tailnet: Option<String>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
}

impl DeviceGate {
    /// A gate for a server on loopback `port`, answering also `tailnet` (`<machine>.<tailnet>
    /// .ts.net`) when given, with devices of its own read from `files`. It makes `engine` ask
    /// those devices' rights before a device acts. For the CLI's development server and tests;
    /// the app uses [`DeviceGate::with_devices`].
    pub fn new(
        engine: &Arc<Engine>,
        files: DeviceFiles,
        port: u16,
        tailnet: Option<&str>,
    ) -> io::Result<Self> {
        Self::with_devices(engine, PairedDevices::new(files), port, tailnet)
    }

    /// As [`DeviceGate::new`], with `devices` the host installed in `engine` when it started
    /// (or installs now), so every gate and the engine share one answer for each device's right.
    pub fn with_devices(
        engine: &Arc<Engine>,
        devices: Arc<PairedDevices>,
        port: u16,
        tailnet: Option<&str>,
    ) -> io::Result<Self> {
        let tailnet = match tailnet {
            Some(name) => Some(tailnet_name(name).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "A tailnet name looks like machine.tailnet.ts.net.",
                )
            })?),
            None => None,
        };
        engine.set_device_rights(Arc::clone(&devices) as Arc<dyn DeviceRights>);
        Ok(Self {
            devices,
            engine: Arc::downgrade(engine),
            port,
            tailnet,
            now: Box::new(relay_core::clock::now_ms),
        })
    }

    /// The clock pairing codes are checked against (for tests).
    pub fn with_clock(mut self, now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.now = Box::new(now);
        self
    }

    pub fn devices(&self) -> &Arc<PairedDevices> {
        &self.devices
    }

    /// Removes a device from the app: its record goes, its right goes at once, and its open
    /// streams end.
    pub fn remove_device(&self, id: &str) -> io::Result<Option<Device>> {
        let removed = self.devices.files().remove(id);
        // Taken away also when the file could not be written: the owner asked for it.
        self.devices.revoke(id);
        self.drop_devices(&[id.to_owned()]);
        removed
    }

    fn drop_devices(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        if let Some(engine) = self.engine.upgrade() {
            for id in ids {
                engine.drop_device(id);
            }
        }
    }

    /// Where a request came in, by its `Host`, and the page's own origin there. `tailscale serve`
    /// forwards the client's `Host` unchanged to loopback and sets `X-Forwarded-For` and
    /// `X-Forwarded-Host` itself: a request that carries either came through a proxy and is never
    /// placed on loopback, whatever its `Host` says.
    fn place(&self, head: &Head<'_>) -> Option<(Place, String)> {
        let host = head.host?.trim();
        if let Some(tailnet) = &self.tailnet {
            let name = host.strip_suffix(":443").unwrap_or(host);
            if name.eq_ignore_ascii_case(tailnet) {
                return Some((Place::Tailnet, format!("https://{tailnet}")));
            }
        }
        if head.forwarded {
            return None;
        }
        let port = self.port;
        let loopback = host == format!("127.0.0.1:{port}")
            || host == format!("[::1]:{port}")
            || host.eq_ignore_ascii_case(&format!("localhost:{port}"));
        loopback.then(|| {
            (
                Place::Loopback,
                format!("http://{}", host.to_ascii_lowercase()),
            )
        })
    }
}

impl Gate for DeviceGate {
    fn caller(&self, head: &Head<'_>) -> Result<Caller, Refusal> {
        match self.admit(head)? {
            Admission::Caller(caller) => Ok(caller),
            Admission::PageFile | Admission::Pair => Err(NOT_PAIRED),
        }
    }

    fn admit(&self, head: &Head<'_>) -> Result<Admission, Refusal> {
        // From the internet through Funnel: refused before anything else is read, as a name that
        // is not served.
        if head.funnel {
            return Err(NOT_SERVED);
        }
        let (place, own) = self.place(head).ok_or(NOT_SERVED)?;
        // An origin, when there is one, is the page's own; a GET from another site (the event
        // stream too) is refused like any other request.
        if head
            .origin
            .is_some_and(|origin| !origin.trim().eq_ignore_ascii_case(&own))
        {
            return Err(OTHER_SITE);
        }
        if head.method == "GET" && is_page_file(head.path) {
            return Ok(Admission::PageFile);
        }
        // A browser cannot add the marker across sites without a preflight this server never
        // answers; a request that changes something names the page's origin.
        if !head.marker || (head.method != "GET" && head.origin.is_none()) {
            return Err(OTHER_SITE);
        }
        if head.method == "POST" && head.path == PAIR_PATH {
            return Ok(Admission::Pair);
        }
        // Read on every request, so a device removed in another process is out at once. A file
        // that cannot be read now fails this request only: every device keeps its right.
        let (devices, removed) = self.devices.load().map_err(|_| FILES_BUSY)?;
        self.drop_devices(&removed);
        let device = device_by_cookie(&devices, head.cookie).ok_or(NOT_PAIRED)?;
        if !self.devices.may_act(&device.id) {
            return Err(NOT_PAIRED);
        }
        // A device is answered only where it paired: on the tailnet name it paired through, or on
        // loopback when it paired there.
        let paired_here = match place {
            Place::Tailnet => device
                .host
                .as_deref()
                .zip(self.tailnet.as_deref())
                .is_some_and(|(paired, tailnet)| paired.eq_ignore_ascii_case(tailnet)),
            Place::Loopback => device.host.is_none(),
        };
        if !paired_here {
            return Err(NOT_PAIRED);
        }
        Ok(Admission::Caller(Caller::Device { id: device.id }))
    }

    fn pair(&self, head: &Head<'_>, code: &str, name: &str) -> Result<Paired, Refusal> {
        if head.funnel {
            return Err(NOT_SERVED);
        }
        let (place, _) = self.place(head).ok_or(NOT_SERVED)?;
        // A name with nothing left once cleaned is no name: the code is not even looked at.
        if device_name(name).is_none() {
            return Err(NO_NAME);
        }
        let host = match place {
            Place::Tailnet => self.tailnet.clone(),
            Place::Loopback => None,
        };
        let secure = host.is_some();
        let paired = self
            .devices
            .files()
            .pair(code, name, (self.now)(), host, Some(NEW_DEVICE_FULL_ACCESS))
            .map_err(|_| FILES_BUSY)?
            .ok_or(CODE_REFUSED)?;
        if let Ok((_, removed)) = self.devices.load() {
            self.drop_devices(&removed);
        }
        Ok(Paired {
            answer: PairAnswer {
                device: PairedDevice {
                    id: paired.device.id.clone(),
                    name: paired.device.name.clone(),
                },
            },
            set_cookie: set_cookie(&paired.cookie, secure),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tailnet_name_is_its_plain_lower_case_form_or_nothing() {
        assert_eq!(
            tailnet_name("Mac.Tail1234.ts.net."),
            Some("mac.tail1234.ts.net".to_owned())
        );
        for bad in [
            "ts.net",
            "tail1234.ts.net",
            "mac.tail1234.ts.net:443",
            "https://mac.tail1234.ts.net",
            "mac.tail1234.example.com",
            "mac..ts.net",
            "-mac.tail1234.ts.net",
            "mac.tail1234.ts.net/x",
        ] {
            assert_eq!(tailnet_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_the_entry_pairing_and_plain_asset_names_are_page_files() {
        for public in ["/", "/pair", "/assets/index-3f2a.js", "/assets/app.css"] {
            assert!(is_page_file(public), "{public}");
        }
        for private in [
            "",
            "/index.html",
            "/panel.html",
            "/pair/",
            "/assets/",
            "/assets/.env",
            "/assets/../devices.json",
            "/assets/a/b.js",
            "/assets/a%2Fb.js",
            "/assets/a\\b.js",
            "/api/v2/state",
        ] {
            assert!(!is_page_file(private), "{private}");
        }
    }

    #[test]
    fn a_cookie_names_a_device_only_with_its_secret() {
        let device = Device {
            id: "abcd1234".to_owned(),
            name: "Phone".to_owned(),
            hash: sha("s3cret"),
            created_at: 0,
            host: None,
            full_access: None,
        };
        let devices = [device.clone()];
        assert_eq!(
            device_by_cookie(&devices, Some("a=b; relay_device=abcd1234.s3cret")),
            Some(device)
        );
        for cookie in [
            "relay_device=abcd1234.wrong",
            "relay_device=other.s3cret",
            "relay_device=abcd1234",
            "xrelay_device=abcd1234.s3cret",
            "",
        ] {
            assert_eq!(device_by_cookie(&devices, Some(cookie)), None, "{cookie}");
        }
        assert_eq!(device_by_cookie(&devices, None), None);
    }
}
