//! Paired devices and the gate a paired phone passes: who may talk to the engine over HTTP, how a
//! device pairs, where it is answered, and how it loses everything when it is removed. Ports of
//! the old `relay remote` server's checks are named after the test they come from.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use relay_agents::api::ApiCode;
use relay_agents::assets::{Assets, LIST_FILE, ListedAssets, NoAssets};
use relay_agents::devices::{
    COOKIE, Device, DeviceFiles, DeviceGate, NEW_DEVICE_FULL_ACCESS, OLD_DEVICE_FULL_ACCESS,
    PAIR_TTL_MS, PairedDevices, sha,
};
use relay_agents::engine::{Engine, HELD_UNCHECKED_TEXT, NewMessage, NewThread};
use relay_agents::http::{
    API_POLICY, Admission, Gate, Head, IMMUTABLE_CACHE, MARKER_HEADER, MAX_STREAMS,
    MAX_STREAMS_PER_DEVICE, PAGE_POLICY, PAIR_PATH, Paired, Stopper, serve,
};
use relay_agents::model::{
    AccessMode, Agent, Caller, ItemKind, Message, MessageState, Op, ThreadState, TurnOptions,
};
use relay_agents::providers;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const TAILNET: &str = "mac.tail1234.ts.net";
const PORT: u16 = 8318;
const TIMEOUT: Duration = Duration::from_secs(5);

fn engine(dir: &Path) -> Arc<Engine> {
    let store = Store::open(dir, LockBy::App).unwrap();
    Engine::new(store, providers::fake(Duration::from_millis(5))).unwrap()
}

/// An engine and a device gate on made-up folders, with a clock the test moves.
struct Rig {
    _dir: TempDir,
    engine: Arc<Engine>,
    files: DeviceFiles,
    gate: Arc<DeviceGate>,
    now: Arc<AtomicI64>,
}

impl Rig {
    fn new(port: u16, tailnet: Option<&str>) -> Self {
        let dir = tempdir().unwrap();
        let engine = engine(&dir.path().join("sessions"));
        let files = DeviceFiles::new(dir.path().join("relay/remote"), LockBy::App);
        let now = Arc::new(AtomicI64::new(1_000_000));
        let clock = Arc::clone(&now);
        let gate = DeviceGate::new(&engine, files.clone(), port, tailnet)
            .unwrap()
            .with_clock(move || clock.load(Ordering::SeqCst));
        Self {
            _dir: dir,
            engine,
            files,
            gate: Arc::new(gate),
            now,
        }
    }

    /// The same files as `relay remote revoke` in another process sees them.
    fn cli_files(&self) -> DeviceFiles {
        DeviceFiles::new(self.files.dir(), LockBy::Cli)
    }

    fn code(&self) -> String {
        self.files
            .new_pairing(self.now.load(Ordering::SeqCst))
            .unwrap()
    }

    /// Pairs a device on `host` and returns its id and its cookie (`relay_device=<value>`).
    fn pair_on(&self, host: &str) -> (String, String) {
        let origin = own_origin(host);
        let head = Head {
            method: "POST",
            path: PAIR_PATH,
            host: Some(host),
            origin: Some(&origin),
            authorization: None,
            cookie: None,
            marker: true,
            funnel: false,
            forwarded: false,
        };
        assert_eq!(self.gate.admit(&head), Ok(Admission::Pair));
        let paired = self.gate.pair(&head, &self.code(), "Phone").unwrap();
        let cookie = cookie_of(&paired);
        (paired.answer.device.id, cookie)
    }

    fn get(&self, host: &str, path: &str, cookie: Option<&str>) -> Result<Admission, u16> {
        self.gate
            .admit(&Head {
                method: "GET",
                path,
                host: Some(host),
                origin: None,
                authorization: None,
                cookie,
                marker: true,
                funnel: false,
                forwarded: false,
            })
            .map_err(|refusal| refusal.status)
    }

    fn post(&self, host: &str, cookie: Option<&str>) -> Result<Admission, u16> {
        let origin = own_origin(host);
        self.gate
            .admit(&Head {
                method: "POST",
                path: "/api/v2/call",
                host: Some(host),
                origin: Some(&origin),
                authorization: None,
                cookie,
                marker: true,
                funnel: false,
                forwarded: false,
            })
            .map_err(|refusal| refusal.status)
    }

    fn phone_project(&self) -> (TempDir, String) {
        let folder = tempdir().unwrap();
        let project = self.engine.add_project(folder.path()).unwrap();
        self.engine.set_project_phone(&project.id, true).unwrap();
        (folder, project.id)
    }

    fn thread(&self, project_id: &str, title: &str) -> String {
        self.engine
            .create_thread(NewThread {
                project_id: project_id.to_owned(),
                agent: Agent::Claude,
                account_id: None,
                account_name: None,
                native_id: None,
                title: title.to_owned(),
                model: None,
                effort: None,
                access: AccessMode::Edit,
            })
            .unwrap()
            .id
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

fn own_origin(host: &str) -> String {
    match host.strip_suffix(":443").unwrap_or(host) {
        TAILNET => format!("https://{TAILNET}"),
        other => format!("http://{other}"),
    }
}

fn cookie_of(paired: &Paired) -> String {
    paired.set_cookie.split(';').next().unwrap().to_owned()
}

fn loopback() -> String {
    format!("127.0.0.1:{PORT}")
}

#[test]
fn only_the_tailnet_name_and_the_loopback_names_are_answered() {
    // Ported from `only_the_names_the_server_listens_on_are_answered`.
    let r = Rig::new(PORT, Some("Mac.Tail1234.ts.net"));
    for host in [
        "127.0.0.1:8318",
        "localhost:8318",
        "LocalHost:8318",
        "[::1]:8318",
        "mac.tail1234.ts.net",
        "MAC.tail1234.TS.net",
        "mac.tail1234.ts.net:443",
    ] {
        assert_eq!(r.get(host, "/", None), Ok(Admission::PageFile), "{host}");
    }
    for host in [
        "localhost",
        "127.0.0.1",
        "127.0.0.1:9999",
        "evil.example",
        "evil.example:8318",
        "evil.tail9.ts.net",
        "mac.tail1234.ts.net:8318",
        "mac.tail1234.ts.net.evil.example",
        "100.101.102.103:8318",
        "192.168.1.5:8318",
        "",
    ] {
        assert_eq!(r.get(host, "/", None), Err(403), "{host}");
    }
    let no_host = r.gate.admit(&Head {
        method: "GET",
        path: "/",
        host: None,
        origin: None,
        authorization: None,
        cookie: None,
        marker: false,
        funnel: false,
        forwarded: false,
    });
    assert_eq!(no_host.unwrap_err().status, 403);

    // Without a configured name no tailnet name is answered, and a bad name is not configured.
    let plain = Rig::new(PORT, None);
    assert_eq!(plain.get(TAILNET, "/", None), Err(403));
    assert_eq!(
        plain.get("localhost:8318", "/", None),
        Ok(Admission::PageFile)
    );
    let dir = tempdir().unwrap();
    let engine = engine(dir.path());
    for bad in ["tail1234.ts.net", "mac.example.com", "*.tail1234.ts.net"] {
        assert!(
            DeviceGate::new(
                &engine,
                DeviceFiles::new(dir.path().join("remote"), LockBy::App),
                PORT,
                Some(bad)
            )
            .is_err(),
            "{bad}"
        );
    }
    engine.shutdown();
}

#[test]
fn nothing_but_the_page_files_and_pairing_is_served_to_a_device_that_is_not_paired() {
    // Ported from `nothing_but_the_page_and_pairing_is_served_to_a_device_that_is_not_paired`.
    let r = Rig::new(PORT, Some(TAILNET));
    let host = loopback();
    for path in ["/", "/pair", "/assets/index-3f2a9c.js", "/assets/app.css"] {
        assert_eq!(r.get(&host, path, None), Ok(Admission::PageFile), "{path}");
    }
    // A page file needs no marker; nothing else is public.
    let bare = r.gate.admit(&Head {
        method: "GET",
        path: "/",
        host: Some(&host),
        origin: None,
        authorization: None,
        cookie: None,
        marker: false,
        funnel: false,
        forwarded: false,
    });
    assert_eq!(bare, Ok(Admission::PageFile));
    for path in [
        "/api/v2/events",
        "/index.html",
        "/panel.html",
        "/assets/../devices.json",
        "/assets/a%2Fb.js",
        "/pair/x",
    ] {
        assert_eq!(r.get(&host, path, None), Err(401), "{path}");
    }
    assert_eq!(r.post(&host, None), Err(401));
    assert_eq!(r.post(&host, Some("relay_device=abc.def")), Err(401));
    assert_eq!(r.post(&host, Some("relay_device=")), Err(401));
    // A page file is only answered to a GET.
    let posted = r.gate.admit(&Head {
        method: "POST",
        path: "/",
        host: Some(&host),
        origin: Some(&own_origin(&host)),
        authorization: None,
        cookie: None,
        marker: true,
        funnel: false,
        forwarded: false,
    });
    assert_eq!(posted.unwrap_err().status, 401);
}

#[test]
fn a_pairing_code_works_once_for_five_minutes_and_gives_up_after_five_wrong_tries() {
    // Ported from the old test of the same name.
    let r = Rig::new(PORT, None);
    let host = loopback();
    let origin = own_origin(&host);
    let head = Head {
        method: "POST",
        path: PAIR_PATH,
        host: Some(&host),
        origin: Some(&origin),
        authorization: None,
        cookie: None,
        marker: true,
        funnel: false,
        forwarded: false,
    };
    let pair = |code: &str| r.gate.pair(&head, code, "Phone").map_err(|e| e.status);

    // No code was made: nothing pairs.
    assert_eq!(pair("anything").err(), Some(401));

    let code = r.code();
    assert_eq!(code.len(), 20);
    assert_eq!(pair("nope").err(), Some(401));
    let paired = pair(&code).unwrap();
    assert_eq!(paired.answer.device.name, "Phone");
    let cookie = cookie_of(&paired);
    // Only a hash of the device's secret is stored; the code is gone once used.
    let stored = std::fs::read_to_string(r.files.dir().join("devices.json")).unwrap();
    let secret = cookie.split('.').nth(1).unwrap();
    assert!(!stored.contains(secret));
    assert!(stored.contains(&sha(secret)));
    assert!(!r.files.dir().join("pairing.json").exists());
    assert_eq!(pair(&code).err(), Some(401));

    // Five minutes, then the code is gone.
    let late = r.code();
    r.now.store(1_000_000 + PAIR_TTL_MS + 1, Ordering::SeqCst);
    assert_eq!(pair(&late).err(), Some(401));
    assert!(!r.files.dir().join("pairing.json").exists());

    // Five wrong tries, then not even the right code pairs.
    let guarded = r.code();
    for _ in 0..5 {
        assert_eq!(pair("guess").err(), Some(401));
    }
    assert_eq!(pair(&guarded).err(), Some(401));
    // A long name is cut to 60 characters.
    let long = "x".repeat(200);
    let named = r
        .gate
        .pair(&head, &r.code(), &long)
        .unwrap()
        .answer
        .device
        .name;
    assert_eq!(named.chars().count(), 60);
    assert_eq!(r.files.devices().len(), 2);
}

#[test]
fn a_request_from_another_site_or_without_the_page_s_header_is_refused() {
    // Ported from `a_post_from_another_site_or_without_the_page_s_header_is_refused` and
    // `an_origin_on_another_port_or_scheme_is_another_site`.
    let r = Rig::new(PORT, Some(TAILNET));
    let host = loopback();
    let (_, cookie) = r.pair_on(&host);
    let ask = |method: &str, path: &str, host: &str, origin: Option<&str>, marker: bool| {
        r.gate
            .admit(&Head {
                method,
                path,
                host: Some(host),
                origin,
                authorization: None,
                cookie: Some(&cookie),
                marker,
                funnel: false,
                forwarded: false,
            })
            .map_err(|e| e.status)
    };
    let own = own_origin(&host);
    let me = Ok(Admission::Caller(Caller::Device {
        id: r.files.devices()[0].id.clone(),
    }));
    assert_eq!(ask("POST", "/api/v2/call", &host, Some(&own), true), me);
    // No marker, another site, or (new) no origin at all on a request that is not a GET.
    assert_eq!(
        ask("POST", "/api/v2/call", &host, Some(&own), false),
        Err(403)
    );
    assert_eq!(ask("POST", "/api/v2/call", &host, None, true), Err(403));
    for origin in [
        "https://evil.example",
        "http://127.0.0.1:3000",
        "https://127.0.0.1:8318",
        "http://127.0.0.1",
        "http://localhost:8318",
        "null",
    ] {
        assert_eq!(
            ask("POST", "/api/v2/call", &host, Some(origin), true),
            Err(403),
            "{origin}"
        );
        // A GET carrying another site's origin is refused too: the event stream and page files.
        assert_eq!(
            ask("GET", "/api/v2/events", &host, Some(origin), true),
            Err(403),
            "{origin}"
        );
        assert_eq!(ask("GET", "/", &host, Some(origin), false), Err(403));
    }
    // A GET needs the marker, and needs no origin.
    assert_eq!(ask("GET", "/api/v2/events", &host, None, false), Err(403));
    assert_eq!(ask("GET", "/api/v2/events", &host, None, true), me);
    assert_eq!(ask("GET", "/api/v2/events", &host, Some(&own), true), me);
    // Pairing needs the marker and the page's origin like any other change.
    assert_eq!(ask("POST", PAIR_PATH, &host, None, true), Err(403));
    assert_eq!(ask("POST", PAIR_PATH, &host, Some(&own), false), Err(403));
    assert_eq!(
        ask("POST", PAIR_PATH, &host, Some("https://evil.example"), true),
        Err(403)
    );
    // On the tailnet name the page is HTTPS on that very name.
    for origin in [
        "http://mac.tail1234.ts.net",
        "https://mac.tail1234.ts.net:443",
        "https://evil.tail9.ts.net",
    ] {
        assert_eq!(
            ask("POST", PAIR_PATH, TAILNET, Some(origin), true),
            Err(403),
            "{origin}"
        );
    }
    assert_eq!(
        ask(
            "POST",
            PAIR_PATH,
            TAILNET,
            Some("https://MAC.tail1234.ts.net"),
            true
        ),
        Ok(Admission::Pair)
    );
}

#[test]
fn a_device_is_answered_only_where_it_paired() {
    // Ported from `a_tailnet_name_is_answered_only_for_the_device_that_paired_through_it`, and
    // the reverse: a device paired on loopback is not answered on the tailnet name.
    let r = Rig::new(PORT, Some(TAILNET));
    let (phone, on_tailnet) = r.pair_on(TAILNET);
    let (dev, on_loopback) = r.pair_on(&loopback());
    let phone = Ok(Admission::Caller(Caller::Device { id: phone }));
    let dev = Ok(Admission::Caller(Caller::Device { id: dev }));
    assert_eq!(r.post(TAILNET, Some(&on_tailnet)), phone);
    assert_eq!(r.post("mac.tail1234.ts.net:443", Some(&on_tailnet)), phone);
    assert_eq!(r.get(TAILNET, "/api/v2/events", Some(&on_tailnet)), phone);
    for host in [
        loopback(),
        format!("localhost:{PORT}"),
        format!("[::1]:{PORT}"),
    ] {
        assert_eq!(r.post(&host, Some(&on_tailnet)), Err(401), "{host}");
        assert_eq!(r.post(&host, Some(&on_loopback)), dev, "{host}");
    }
    assert_eq!(r.post(TAILNET, Some(&on_loopback)), Err(401));
    // Another name that points here, as a rebinding page would use, is not served at all.
    assert_eq!(r.post("evil.tail9.ts.net", Some(&on_tailnet)), Err(403));
    let stored = r.files.devices();
    assert_eq!(stored[0].host.as_deref(), Some(TAILNET));
    assert_eq!(stored[1].host, None);
}

#[test]
fn devices_paired_with_the_old_server_stay_paired_and_read_their_full_access_from_one_constant() {
    let r = Rig::new(PORT, Some(TAILNET));
    // `devices.json` as the old server wrote it: no `full_access`.
    std::fs::create_dir_all(r.files.dir()).unwrap();
    let old = json!([
        { "id": "a1b2c3d4", "name": "Old phone", "hash": sha("tailnet-secret"),
          "created_at": 5, "host": TAILNET },
        { "id": "e5f6a7b8", "name": "Old laptop", "hash": sha("loopback-secret"),
          "created_at": 6 }
    ]);
    std::fs::write(
        r.files.dir().join("devices.json"),
        serde_json::to_string_pretty(&old).unwrap(),
    )
    .unwrap();
    assert_eq!(
        r.post(TAILNET, Some(&format!("{COOKIE}=a1b2c3d4.tailnet-secret"))),
        Ok(Admission::Caller(Caller::Device {
            id: "a1b2c3d4".to_owned()
        }))
    );
    assert_eq!(
        r.post(
            &loopback(),
            Some(&format!("{COOKIE}=e5f6a7b8.loopback-secret"))
        ),
        Ok(Admission::Caller(Caller::Device {
            id: "e5f6a7b8".to_owned()
        }))
    );
    // A record without `full_access` reads as the one constant; the owner chose off.
    const { assert!(!OLD_DEVICE_FULL_ACCESS) };
    for device in r.files.devices() {
        assert_eq!(device.full_access, None);
        assert_eq!(device.may_use_full_access(), OLD_DEVICE_FULL_ACCESS);
        assert!(!r.files.full_access(&device.id));
    }
    // A device paired here starts with Full access off, written down.
    const { assert!(!NEW_DEVICE_FULL_ACCESS) };
    let (id, _) = r.pair_on(TAILNET);
    let fresh = r.files.device(&id).unwrap();
    assert_eq!(fresh.full_access, Some(NEW_DEVICE_FULL_ACCESS));
    // The owner's switch, a rename, and a device the old server pairs (written without it).
    r.files.set_full_access(&id, true).unwrap().unwrap();
    assert!(r.files.full_access(&id));
    r.files.rename(&id, "Pocket").unwrap().unwrap();
    assert_eq!(r.files.device(&id).unwrap().name, "Pocket");
    let code = r.code();
    let by_old = r
        .cli_files()
        .pair(&code, "Via old server", 1_000_000, None, None)
        .unwrap()
        .unwrap();
    let raw = std::fs::read_to_string(r.files.dir().join("devices.json")).unwrap();
    let tree: Value = serde_json::from_str(&raw).unwrap();
    let entry = tree
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == by_old.device.id.as_str())
        .unwrap();
    assert!(entry.get("full_access").is_none());
    assert!(entry.get("host").is_none());
    assert_eq!(r.files.devices().len(), 4);
}

#[cfg(unix)]
#[test]
fn the_files_are_private_and_written_whole() {
    use std::os::unix::fs::PermissionsExt;
    let r = Rig::new(PORT, None);
    let code = r.code();
    let pairing = std::fs::read_to_string(r.files.dir().join("pairing.json")).unwrap();
    assert!(!pairing.contains(&code));
    r.pair_on(&loopback());
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(r.files.dir()), 0o700);
    assert_eq!(mode(&r.files.dir().join("devices.json")), 0o600);
    // No temporary file and no lock is left behind.
    let names: Vec<String> = std::fs::read_dir(r.files.dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["devices.json".to_owned()]);
}

/// `change` once it gets the lock. One call waits 5 s for it, which writers that never rest can
/// outlast on a slow machine (seen in CI on Windows), so it is asked for again.
fn when_it_gets_the_lock<T>(change: impl Fn() -> io::Result<T>) -> T {
    for _ in 0..12 {
        match change() {
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
            done => return done.unwrap(),
        }
    }
    panic!("the lock was never free for a minute");
}

#[test]
fn two_writers_do_not_lose_each_other_s_change() {
    let dir = tempdir().unwrap();
    let app = DeviceFiles::new(dir.path().join("remote"), LockBy::App);
    let cli = DeviceFiles::new(dir.path().join("remote"), LockBy::Cli);
    let seed: Vec<Device> = (0..40)
        .map(|i| Device {
            id: format!("dev{i:05}"),
            name: format!("Device {i}"),
            hash: sha(&format!("secret-{i}")),
            created_at: i,
            host: None,
            full_access: None,
        })
        .collect();
    app.replace(&seed).unwrap();
    let start = Arc::new(Barrier::new(3));
    let spawn = |files: DeviceFiles, work: fn(&DeviceFiles, usize)| {
        let start = Arc::clone(&start);
        std::thread::spawn(move || {
            start.wait();
            for i in 0..40 {
                work(&files, i);
            }
        })
    };
    // The app turns Full access on for the even devices, the CLI renames the odd ones, and a
    // third writer removes every fifth device: each a read, a change and a write of one file.
    let a = spawn(app.clone(), |files, i| {
        if i % 2 == 0 {
            when_it_gets_the_lock(|| files.set_full_access(&format!("dev{i:05}"), true));
        }
    });
    let b = spawn(cli.clone(), |files, i| {
        if i % 2 == 1 {
            when_it_gets_the_lock(|| files.rename(&format!("dev{i:05}"), &format!("Renamed {i}")));
        }
    });
    let c = spawn(cli.clone(), |files, i| {
        if i % 5 == 4 {
            when_it_gets_the_lock(|| files.remove(&format!("dev{i:05}")));
        }
    });
    for writer in [a, b, c] {
        writer.join().unwrap();
    }
    let devices = app.devices();
    assert_eq!(devices.len(), 32);
    for i in 0..40 {
        let found = devices.iter().find(|d| d.id == format!("dev{i:05}"));
        if i % 5 == 4 {
            assert!(found.is_none(), "dev{i} should be removed");
            continue;
        }
        let device = found.unwrap();
        if i % 2 == 0 {
            assert_eq!(device.full_access, Some(true), "dev{i}");
            assert_eq!(device.name, format!("Device {i}"));
        } else {
            assert_eq!(device.full_access, None, "dev{i}");
            assert_eq!(device.name, format!("Renamed {i}"));
        }
    }
}

// Over a real socket.

struct Server {
    rig: Rig,
    port: u16,
    stop: Stopper,
    handle: Option<JoinHandle<io::Result<()>>>,
}

impl Server {
    fn start(tailnet: Option<&str>) -> Self {
        Self::with_assets(tailnet, Arc::new(NoAssets))
    }

    fn with_assets(tailnet: Option<&str>, assets: Arc<dyn Assets>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let rig = Rig::new(port, tailnet);
        let stop = Stopper::new();
        let gate: Arc<dyn Gate> = rig.gate.clone();
        let (engine, flag) = (Arc::clone(&rig.engine), stop.clone());
        let handle = std::thread::spawn(move || serve(engine, gate, assets, listener, flag));
        Self {
            rig,
            port,
            stop,
            handle: Some(handle),
        }
    }

    fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.stop();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct Answer {
    status: u16,
    headers: HashMap<String, Vec<String>>,
    body: Vec<u8>,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(name)
            .and_then(|values| values.first())
            .map(String::as_str)
    }
}

fn read_head(reader: &mut BufReader<TcpStream>) -> (u16, HashMap<String, Vec<String>>) {
    let mut status = String::new();
    reader.read_line(&mut status).unwrap();
    let code = status
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("bad status line {status:?}"));
    let mut headers: HashMap<String, Vec<String>> = HashMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers
                .entry(name.trim().to_ascii_lowercase())
                .or_default()
                .push(value.trim().to_owned());
        }
    }
    (code, headers)
}

fn connect(port: u16) -> TcpStream {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(TIMEOUT)).unwrap();
    stream
}

fn head_text(method: &str, path: &str, headers: &[(&str, &str)], length: Option<usize>) -> String {
    let mut text = format!("{method} {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(length) = length {
        text.push_str(&format!("Content-Length: {length}\r\n"));
    }
    text.push_str("Connection: close\r\n\r\n");
    text
}

fn read_answer(stream: TcpStream) -> Answer {
    let mut reader = BufReader::new(stream);
    let (status, headers) = read_head(&mut reader);
    let length = headers
        .get("content-length")
        .and_then(|v| v.first())
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).unwrap();
    Answer {
        status,
        headers,
        body,
    }
}

fn send(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
    let mut stream = connect(port);
    let length = (method != "GET").then_some(body.len());
    stream
        .write_all(head_text(method, path, headers, length).as_bytes())
        .unwrap();
    stream.write_all(body.as_bytes()).unwrap();
    read_answer(stream)
}

fn pair_http(port: u16, host: &str, origin: &str, code: &str) -> Answer {
    let body = json!({ "code": code, "name": "Phone" }).to_string();
    send(
        port,
        "POST",
        PAIR_PATH,
        &[("Host", host), ("Origin", origin), (MARKER_HEADER, "1")],
        &body,
    )
}

fn call_http(srv: &Server, cookie: &str, method: &str, params: Value) -> Answer {
    let (host, origin) = (srv.host(), srv.origin());
    let body = json!({ "method": method, "params": params }).to_string();
    send(
        srv.port,
        "POST",
        "/api/v2/call",
        &[
            ("Host", &host),
            ("Origin", &origin),
            (MARKER_HEADER, "1"),
            ("Cookie", cookie),
        ],
        &body,
    )
}

/// An open event stream; each frame the server sends is one chunk.
struct Stream {
    reader: BufReader<TcpStream>,
}

impl Stream {
    fn open(srv: &Server, cookie: &str) -> Self {
        let host = srv.host();
        let mut stream = connect(srv.port);
        stream
            .write_all(
                format!(
                    "GET /api/v2/events HTTP/1.1\r\nHost: {host}\r\n{MARKER_HEADER}: 1\r\nCookie: {cookie}\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
        let mut reader = BufReader::new(stream);
        let (status, headers) = read_head(&mut reader);
        assert_eq!(status, 200);
        assert!(!headers.contains_key("set-cookie"));
        Self { reader }
    }

    /// The next frame; `None` when the stream ended.
    fn next(&mut self) -> io::Result<Option<String>> {
        let mut size = String::new();
        if self.reader.read_line(&mut size)? == 0 {
            return Ok(None);
        }
        let size = usize::from_str_radix(size.trim(), 16).unwrap();
        if size == 0 {
            return Ok(None);
        }
        let mut chunk = vec![0u8; size + 2];
        self.reader.read_exact(&mut chunk)?;
        chunk.truncate(size);
        Ok(Some(String::from_utf8(chunk).unwrap()))
    }

    /// Reads frames until the stream ends, failing on one that carries `never`.
    fn ends_without(&mut self, never: &str) {
        let until = Instant::now() + TIMEOUT;
        while Instant::now() < until {
            match self.next().unwrap() {
                None => return,
                Some(frame) => assert!(!frame.contains(never), "sent after removal: {frame}"),
            }
        }
        panic!("the stream did not end");
    }

    /// Reads frames until one carries `text`.
    fn wait_for(&mut self, text: &str) {
        loop {
            match self.next().unwrap() {
                Some(frame) if frame.contains(text) => return,
                Some(_) => continue,
                None => panic!("the stream ended before {text}"),
            }
        }
    }
}

#[test]
fn the_cookie_is_http_only_strict_and_host_only_and_secure_on_the_tailnet_name() {
    // Ported from `the_server_answers_over_a_real_socket_with_headers_that_keep_the_page_to_itself`
    // (its pairing half; the page's own headers are package C1a-3's).
    let srv = Server::start(Some(TAILNET));
    let code = srv.rig.code();
    let paired = pair_http(srv.port, &srv.host(), &srv.origin(), &code);
    assert_eq!(paired.status, 200);
    let id = srv.rig.files.devices()[0].id.clone();
    assert_eq!(
        paired.json(),
        json!({ "result": { "device": { "id": id, "name": "Phone" } } })
    );
    let cookie = paired.header("set-cookie").unwrap().to_owned();
    assert!(cookie.starts_with(&format!("{COOKIE}={id}.")));
    let attributes: Vec<&str> = cookie.split(';').skip(1).map(str::trim).collect();
    assert_eq!(
        attributes,
        ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age=31536000"]
    );
    assert_eq!(paired.header("cache-control"), Some("no-store"));
    // Pairing does not mention the code anywhere in its answer.
    assert!(!String::from_utf8_lossy(&paired.body).contains(&code));

    // The tailnet name: the same cookie, and `Secure` (HTTPS is ended by `tailscale serve`).
    let tailnet_code = srv.rig.code();
    let secure = pair_http(
        srv.port,
        TAILNET,
        &format!("https://{TAILNET}"),
        &tailnet_code,
    );
    assert_eq!(secure.status, 200);
    let cookie = secure.header("set-cookie").unwrap();
    let attributes: Vec<&str> = cookie.split(';').skip(1).map(str::trim).collect();
    assert_eq!(
        attributes,
        [
            "HttpOnly",
            "SameSite=Strict",
            "Path=/",
            "Max-Age=31536000",
            "Secure"
        ]
    );
    assert!(!cookie.to_ascii_lowercase().contains("domain"));
}

#[test]
fn a_set_cookie_is_never_sent_on_any_other_answer() {
    let srv = Server::start(Some(TAILNET));
    let (host, origin) = (srv.host(), srv.origin());
    let (_, cookie) = srv.rig.pair_on(&host);
    let mut answers = vec![
        // Refused: another name, another site, no marker, not paired.
        send(srv.port, "GET", "/", &[("Host", "evil.example")], ""),
        send(
            srv.port,
            "GET",
            "/api/v2/events",
            &[
                ("Host", &host),
                (MARKER_HEADER, "1"),
                ("Origin", "https://evil.example"),
            ],
            "",
        ),
        send(srv.port, "POST", "/api/v2/call", &[("Host", &host)], "{}"),
        call_http(&srv, "relay_device=nope.nope", "state.get", json!({})),
        // A page file (this server has none), a wrong code, a body that is not a pairing.
        send(srv.port, "GET", "/", &[("Host", &host)], ""),
        pair_http(srv.port, &host, &origin, "wrong-code-0000000000"),
        send(
            srv.port,
            "POST",
            PAIR_PATH,
            &[("Host", &host), ("Origin", &origin), (MARKER_HEADER, "1")],
            "{\"code\":1}",
        ),
        // A paired device's own calls.
        call_http(&srv, &cookie, "state.get", json!({})),
        call_http(&srv, &cookie, "project.add", json!({ "path": "/tmp" })),
    ];
    let statuses: Vec<u16> = answers.iter().map(|a| a.status).collect();
    assert_eq!(statuses, [403, 403, 403, 401, 404, 401, 400, 200, 403]);
    // The answer to a refused body does not repeat what was sent.
    assert!(!String::from_utf8_lossy(&answers[6].body).contains("code\":1"));
    for answer in answers.drain(..) {
        assert!(!answer.headers.contains_key("set-cookie"));
        assert_eq!(answer.header("cache-control"), Some("no-store"));
    }
    // The event stream's head carries none either (asserted in `Stream::open`).
    let _stream = Stream::open(&srv, &cookie);
}

#[test]
fn a_device_removed_while_its_stream_is_open_gets_no_further_batch() {
    let srv = Server::start(None);
    let (_folder, project) = srv.rig.phone_project();
    let thread = srv.rig.thread(&project, "Before");
    let (id, cookie) = srv.rig.pair_on(&srv.host());

    // Removed by `relay remote revoke` in another process: the server is not told; the stream
    // asks before its next batch, finds the file changed, and ends without sending it.
    let mut stream = Stream::open(&srv, &cookie);
    srv.rig
        .engine
        .update_thread(
            &thread,
            relay_agents::engine::ThreadPatch {
                title: Some("Seen".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    stream.wait_for("Seen");
    srv.rig.cli_files().remove(&id).unwrap().unwrap();
    srv.rig
        .engine
        .update_thread(
            &thread,
            relay_agents::engine::ThreadPatch {
                title: Some("Secret after removal".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    stream.ends_without("Secret after removal");
    // And the next request is refused.
    assert_eq!(call_http(&srv, &cookie, "state.get", json!({})).status, 401);

    // Removed from the app: the stream ends at once, before anything else happens.
    let (id, cookie) = srv.rig.pair_on(&srv.host());
    let mut stream = Stream::open(&srv, &cookie);
    let removed = srv.rig.gate.remove_device(&id).unwrap().unwrap();
    assert_eq!(removed.id, id);
    stream.ends_without("never");
    srv.rig
        .engine
        .update_thread(
            &thread,
            relay_agents::engine::ThreadPatch {
                title: Some("After the app removed it".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(call_http(&srv, &cookie, "state.get", json!({})).status, 401);
}

#[test]
fn a_call_whose_body_was_still_arriving_when_its_device_was_removed_is_refused() {
    let srv = Server::start(None);
    let (id, cookie) = srv.rig.pair_on(&srv.host());
    let (host, origin) = (srv.host(), srv.origin());
    let body = json!({ "method": "state.get", "params": {} }).to_string();
    let mut stream = connect(srv.port);
    stream
        .write_all(
            head_text(
                "POST",
                "/api/v2/call",
                &[
                    ("Host", &host),
                    ("Origin", &origin),
                    (MARKER_HEADER, "1"),
                    ("Cookie", &cookie),
                ],
                Some(body.len()),
            )
            .as_bytes(),
        )
        .unwrap();
    let (first, rest) = body.split_at(10);
    stream.write_all(first.as_bytes()).unwrap();
    stream.flush().unwrap();
    std::thread::sleep(Duration::from_millis(150));
    // The gate passed this request; the device goes, in another process, while its body arrives.
    srv.rig.cli_files().remove(&id).unwrap().unwrap();
    stream.write_all(rest.as_bytes()).unwrap();
    let answer = read_answer(stream);
    assert_eq!(answer.status, 403);
    assert_eq!(answer.json()["error"]["code"], "forbidden");
    assert!(!answer.headers.contains_key("set-cookie"));
}

#[test]
fn a_message_a_removed_device_queued_does_not_start() {
    let r = Rig::new(PORT, None);
    let (_folder, project) = r.phone_project();
    let thread = r.thread(&project, "Queue");
    let (id, _) = r.pair_on(&loopback());
    let phone = Caller::Device { id: id.clone() };
    let desktop = r.engine.subscribe(Caller::Desktop);
    // The first message asks a question, so the turn waits; the second waits behind it.
    r.engine
        .call(
            &phone,
            "thread.send",
            json!({ "id": thread, "clientMsgId": "m-first", "text": "question hold?" }),
        )
        .unwrap();
    let question = loop {
        let env = desktop.recv_timeout(TIMEOUT).unwrap();
        if let Op::ItemUpsert { item } = &env.op
            && matches!(item.kind, ItemKind::Question { .. })
        {
            break item.id.clone();
        }
    };
    let queued = r
        .engine
        .call(
            &phone,
            "thread.send",
            json!({ "id": thread, "clientMsgId": "m-second", "text": "say never" }),
        )
        .unwrap();
    assert_eq!(queued["queued"], true);
    let message: Message = serde_json::from_value(queued["message"].clone()).unwrap();
    assert_eq!(message.device.as_deref(), Some(id.as_str()));

    r.gate.remove_device(&id).unwrap().unwrap();
    // Every call of the removed device is refused.
    let refused = r.engine.call(&phone, "state.get", json!({})).unwrap_err();
    assert_eq!(refused.code, ApiCode::Forbidden);
    // The desktop ends the first turn: the removed device's waiting message is not started.
    r.engine
        .call(
            &Caller::Desktop,
            "question.answer",
            json!({ "threadId": thread, "itemId": question, "answer": "yes" }),
        )
        .unwrap();
    let until = Instant::now() + TIMEOUT;
    loop {
        let stored = r
            .engine
            .with_store(|s| s.message("m-second"))
            .unwrap()
            .unwrap();
        if stored.state == MessageState::Failed {
            break;
        }
        assert!(Instant::now() < until, "the waiting message is {stored:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    let until = Instant::now() + TIMEOUT;
    loop {
        let stored = r.engine.with_store(|s| s.thread(&thread)).unwrap().unwrap();
        if stored.state == ThreadState::Idle {
            assert_eq!(stored.turn, 1);
            break;
        }
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Makes `file` one that can be neither replaced nor removed (`uchg`), or lifts that.
#[cfg(target_os = "macos")]
fn set_immutable(file: &Path, on: bool) {
    let status = std::process::Command::new("/usr/bin/chflags")
        .arg(if on { "uchg" } else { "nouchg" })
        .arg(file)
        .status()
        .unwrap();
    assert!(status.success());
}

#[cfg(target_os = "macos")]
#[test]
fn a_wrong_try_that_cannot_be_counted_and_a_used_code_that_cannot_be_removed_pair_nothing() {
    let r = Rig::new(PORT, None);
    let dir = r.files.dir().to_path_buf();
    let code = r.code();
    let host = loopback();
    let origin = own_origin(&host);
    let head = Head {
        method: "POST",
        path: PAIR_PATH,
        host: Some(&host),
        origin: Some(&origin),
        authorization: None,
        cookie: None,
        marker: true,
        funnel: false,
        forwarded: false,
    };
    // The pairing file can be neither replaced nor removed now: no try can be counted, the code
    // cannot be taken away.
    let pairing = dir.join("pairing.json");
    set_immutable(&pairing, true);
    let wrong = r.files.pair("wrong-guess", "Phone", 1_000_000, None, None);
    let right = r.files.pair(&code, "Phone", 1_000_000, None, None);
    let through_gate = r.gate.pair(&head, &code, "Phone").err().map(|e| e.status);
    set_immutable(&pairing, false);
    // The wrong try is refused; the right code, whose pairing could not be taken away, pairs
    // nothing and says so (the gate answers it as busy).
    assert!(matches!(wrong, Ok(None)));
    assert!(right.is_err());
    assert_eq!(through_gate, Some(503));
    assert!(r.files.devices().is_empty());
}

#[test]
fn a_device_name_keeps_no_control_or_direction_characters_and_an_empty_one_is_refused() {
    let r = Rig::new(PORT, None);
    let host = loopback();
    let origin = own_origin(&host);
    let head = Head {
        method: "POST",
        path: PAIR_PATH,
        host: Some(&host),
        origin: Some(&origin),
        authorization: None,
        cookie: None,
        marker: true,
        funnel: false,
        forwarded: false,
    };
    let named = r
        .gate
        .pair(
            &head,
            &r.code(),
            "  \u{202E}Pho\u{0007}ne\u{200F}\u{2066}\u{001B}[31m ",
        )
        .unwrap()
        .answer
        .device
        .name;
    assert_eq!(named, "Phone[31m");

    // Nothing left once cleaned: an invalid request, and the code is not looked at.
    let code = r.code();
    for empty in ["", "   ", "\u{202E}\u{200E}\n\t", "\u{0000}\u{061C}"] {
        let refused = r.gate.pair(&head, &code, empty).err().unwrap();
        assert_eq!(refused.status, 400, "{empty:?}");
        assert_eq!(
            refused.message,
            "The request must carry a pairing code and a name."
        );
    }
    assert!(r.files.dir().join("pairing.json").exists());
    assert!(
        r.files
            .pair(&code, "\u{2069}", 1_000_000, None, None)
            .is_err()
    );
    assert!(
        r.files
            .pair(&code, "Pocket", 1_000_000, None, None)
            .unwrap()
            .is_some()
    );
    // A rename is cleaned the same way.
    let (id, _) = r.pair_on(&host);
    assert_eq!(
        r.files
            .rename(&id, "\u{202A}Desk\u{202C}")
            .unwrap()
            .unwrap()
            .name,
        "Desk"
    );
    assert!(r.files.rename(&id, "\u{200E}").is_err());
}

#[test]
fn a_stray_device_cookie_set_for_the_parent_domain_does_not_shadow_the_real_one() {
    let r = Rig::new(PORT, Some(TAILNET));
    let (id, cookie) = r.pair_on(TAILNET);
    let me = Ok(Admission::Caller(Caller::Device { id }));
    // Another name in the tailnet set a `relay_device` for `.ts.net`: it comes first.
    let stray = format!("{COOKIE}=deadbeef.not-a-secret; {cookie}");
    assert_eq!(r.post(TAILNET, Some(&stray)), me);
    let mixed = format!("{COOKIE}=; theme=dark; {cookie}; {COOKIE}=x.y");
    assert_eq!(r.post(TAILNET, Some(&mixed)), me);
    // Strays alone name no device.
    let alone = format!("{COOKIE}=deadbeef.not-a-secret");
    assert_eq!(r.post(TAILNET, Some(&alone)).err(), Some(401));
}

#[test]
fn a_request_that_came_through_funnel_is_refused_whatever_it_carries() {
    let srv = Server::start(None);
    let (host, origin) = (srv.host(), srv.origin());
    let (_, cookie) = srv.rig.pair_on(&host);
    let body = json!({ "method": "state.get", "params": {} }).to_string();
    let call = |funnel: Option<&str>| {
        let mut headers = vec![
            ("Host", host.as_str()),
            ("Origin", origin.as_str()),
            (MARKER_HEADER, "1"),
            ("Cookie", cookie.as_str()),
        ];
        if let Some(value) = funnel {
            headers.push(("Tailscale-Funnel-Request", value));
        }
        send(srv.port, "POST", "/api/v2/call", &headers, &body)
    };
    // The paired device's own cookie is answered without it, refused with it, whatever its value.
    assert_eq!(call(None).status, 200);
    for value in ["?1", "", "0", "false"] {
        let answer = call(Some(value));
        assert_eq!(answer.status, 403, "{value:?}");
        assert!(!answer.headers.contains_key("set-cookie"));
    }

    // A right pairing code is refused too, and stays unused.
    let code = srv.rig.code();
    let pair = json!({ "code": code, "name": "Phone" }).to_string();
    let refused = send(
        srv.port,
        "POST",
        PAIR_PATH,
        &[
            ("Host", &host),
            ("Origin", &origin),
            (MARKER_HEADER, "1"),
            ("Tailscale-Funnel-Request", "?1"),
        ],
        &pair,
    );
    assert_eq!(refused.status, 403);
    assert!(!refused.headers.contains_key("set-cookie"));
    assert_eq!(srv.rig.files.devices().len(), 1);
    assert_eq!(pair_http(srv.port, &host, &origin, &code).status, 200);

    // A page file and the event stream are refused the same way, before anything else is read.
    let page = send(
        srv.port,
        "GET",
        "/",
        &[("Host", &host), ("Tailscale-Funnel-Request", "?1")],
        "",
    );
    assert_eq!(page.status, 403);
    let head = Head {
        method: "GET",
        path: "/api/v2/events",
        host: Some(&host),
        origin: None,
        authorization: None,
        cookie: Some(&cookie),
        marker: true,
        funnel: true,
        forwarded: false,
    };
    assert_eq!(srv.rig.gate.admit(&head).unwrap_err().status, 403);
    assert_eq!(
        srv.rig
            .gate
            .pair(&head, "any", "Phone")
            .err()
            .map(|e| e.status),
        Some(403)
    );
}

// The phone page's files and the budget of streams.

const ENTRY: &str = "<!doctype html><title>phone</title>";
const SCRIPT: &str = "console.log('phone')";

/// A built page in a made-up folder: the phone entry and its files on the list, and beside them
/// what the build also holds but the list does not name (the desktop's entries and scripts, a
/// source map, the list itself).
fn built_page() -> (TempDir, Arc<dyn Assets>) {
    let dir = tempdir().unwrap();
    let write = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("remote.html", ENTRY);
    write("assets/remote-AbCd1234.js", SCRIPT);
    write("assets/remote-EfGh5678.css", "body{}");
    write("assets/icon.png", "png");
    write("index.html", "desktop entry");
    write("panel.html", "panel entry");
    write("assets/main-XyZw9876.js", "desktop script");
    write("assets/remote-AbCd1234.js.map", "{}");
    write(
        LIST_FILE,
        r#"{"version":1,"entry":"remote.html","files":[
            {"path":"assets/remote-AbCd1234.js","hashed":true},
            {"path":"assets/remote-EfGh5678.css","hashed":true},
            {"path":"assets/icon.png","hashed":false}
        ]}"#,
    );
    let assets = ListedAssets::from_dir(dir.path()).unwrap();
    (dir, Arc::new(assets))
}

/// A `GET` as a browser opens a page: no marker, no origin.
fn browse(srv: &Server, path: &str, cookie: Option<&str>) -> Answer {
    let host = srv.host();
    let mut headers = vec![("Host", host.as_str())];
    if let Some(cookie) = cookie {
        headers.push(("Cookie", cookie));
    }
    send(srv.port, "GET", path, &headers, "")
}

/// A `GET` as the page's own script sends it: the marker and the device's cookie.
fn fetch(srv: &Server, path: &str, cookie: &str) -> Answer {
    let host = srv.host();
    send(
        srv.port,
        "GET",
        path,
        &[("Host", &host), (MARKER_HEADER, "1"), ("Cookie", cookie)],
        "",
    )
}

/// Every answer: never sniffed, never framed, no referrer.
fn assert_guarded(answer: &Answer, what: &str) {
    assert_eq!(
        answer.header("x-content-type-options"),
        Some("nosniff"),
        "{what}"
    );
    assert_eq!(
        answer.header("referrer-policy"),
        Some("no-referrer"),
        "{what}"
    );
    assert_eq!(answer.header("x-frame-options"), Some("DENY"), "{what}");
    assert!(
        answer
            .header("content-security-policy")
            .is_some_and(|policy| policy.contains("frame-ancestors 'none'")),
        "{what}"
    );
    assert!(!answer.headers.contains_key("set-cookie"), "{what}");
}

/// An answer that is not a page file: JSON, never stored, nothing loads from it.
fn assert_api(answer: &Answer, what: &str) {
    assert_guarded(answer, what);
    assert_eq!(answer.header("cache-control"), Some("no-store"), "{what}");
    assert_eq!(
        answer.header("content-security-policy"),
        Some(API_POLICY),
        "{what}"
    );
    assert_eq!(
        answer.header("content-type"),
        Some("application/json"),
        "{what}"
    );
}

#[test]
fn the_page_policy_allows_the_server_itself_and_nothing_else() {
    let directives: Vec<&str> = PAGE_POLICY.split("; ").collect();
    assert_eq!(
        directives,
        [
            "default-src 'none'",
            "script-src 'self'",
            "style-src 'self'",
            "font-src 'self'",
            "img-src 'self' data:",
            "connect-src 'self'",
            "manifest-src 'self'",
            "frame-ancestors 'none'",
            "base-uri 'none'",
            "form-action 'none'",
            "object-src 'none'",
        ]
    );
    assert_eq!(API_POLICY, "default-src 'none'; frame-ancestors 'none'");
}

#[test]
fn the_phone_page_is_served_from_its_list_with_its_policy_and_nothing_else_is() {
    let (_build, assets) = built_page();
    let srv = Server::with_assets(None, assets);

    // The entry at `/` and `/pair`, to anyone who reaches the name: never stored.
    for path in ["/", "/pair", "/?from=home", "/pair?x=1"] {
        let page = browse(&srv, path, None);
        assert_eq!(page.status, 200, "{path}");
        assert_eq!(page.body, ENTRY.as_bytes(), "{path}");
        assert_eq!(
            page.header("content-type"),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(page.header("cache-control"), Some("no-store"), "{path}");
        assert_eq!(page.header("content-security-policy"), Some(PAGE_POLICY));
        assert_guarded(&page, path);
    }
    // A file whose name carries a content hash is kept long; one without is fetched each time.
    let script = browse(&srv, "/assets/remote-AbCd1234.js", None);
    assert_eq!(script.status, 200);
    assert_eq!(script.body, SCRIPT.as_bytes());
    assert_eq!(
        script.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(script.header("cache-control"), Some(IMMUTABLE_CACHE));
    assert_eq!(script.header("content-security-policy"), Some(PAGE_POLICY));
    assert_guarded(&script, "script");
    let style = browse(&srv, "/assets/remote-EfGh5678.css", None);
    assert_eq!(
        style.header("content-type"),
        Some("text/css; charset=utf-8")
    );
    assert_eq!(style.header("cache-control"), Some(IMMUTABLE_CACHE));
    let icon = browse(&srv, "/assets/icon.png", None);
    assert_eq!(icon.status, 200);
    assert_eq!(icon.header("content-type"), Some("image/png"));
    assert_eq!(icon.header("cache-control"), Some("no-store"));
    assert_eq!(icon.header("content-security-policy"), Some(PAGE_POLICY));
    assert_guarded(&icon, "icon");

    // In the build, but not on the list: 404, to anyone.
    for path in [
        "/assets/main-XyZw9876.js",
        "/assets/remote-AbCd1234.js.map",
        "/assets/remote.html",
        "/assets/phone-assets.json",
        "/assets/missing-AbCd1234.js",
    ] {
        let refused = browse(&srv, path, None);
        assert_eq!(refused.status, 404, "{path}");
        assert_api(&refused, path);
    }

    // Any other path is 404 also for a paired device's own request; without one the gate
    // refuses it before (401 or 403). Never the file.
    let (_, cookie) = srv.rig.pair_on(&srv.host());
    let others = [
        "/index.html",
        "/panel.html",
        "/remote.html",
        "/phone-assets.json",
        "/pair/",
        "/assets",
        "/assets/",
        "/assets/../index.html",
        "/assets/..%2Findex.html",
        "/assets/a%2Fb.js",
        "/assets/a%2fb.js",
        "/assets/a%5Cb.js",
        "/assets//etc/passwd",
        "/assets/remote-AbCd1234.js/",
        "/Assets/remote-AbCd1234.js",
    ];
    for path in others {
        let paired = fetch(&srv, path, &cookie);
        assert_eq!(paired.status, 404, "{path}");
        assert_api(&paired, path);
        let browsed = browse(&srv, path, Some(&cookie));
        assert!(
            matches!(browsed.status, 401 | 403 | 404),
            "{path}: {}",
            browsed.status
        );
        assert_api(&browsed, path);
        let stranger = browse(&srv, path, None);
        assert!(
            matches!(stranger.status, 401 | 403 | 404),
            "{path}: {}",
            stranger.status
        );
        for answer in [&paired, &browsed, &stranger] {
            let body = String::from_utf8_lossy(&answer.body);
            assert!(!body.contains("entry") && !body.contains("phone"), "{path}");
        }
    }
    // Neither a raw backslash nor a path that starts like an address is ever a file.
    for path in ["/assets/a\\b.js", "//assets/remote-AbCd1234.js"] {
        let answer = browse(&srv, path, Some(&cookie));
        assert_ne!(answer.status, 200, "{path}");
        assert!(
            !String::from_utf8_lossy(&answer.body).contains("phone"),
            "{path}"
        );
    }
    // A page file is only answered to a GET.
    let origin = srv.origin();
    let posted = send(
        srv.port,
        "POST",
        "/",
        &[
            ("Host", &srv.host()),
            ("Origin", &origin),
            (MARKER_HEADER, "1"),
            ("Cookie", &cookie),
        ],
        "{}",
    );
    assert_eq!(posted.status, 404);
    assert_api(&posted, "POST /");
}

#[test]
fn every_kind_of_answer_carries_the_guard_headers_and_api_answers_are_never_stored() {
    let (_build, assets) = built_page();
    let srv = Server::with_assets(None, assets);
    let (host, origin) = (srv.host(), srv.origin());
    let (_, cookie) = srv.rig.pair_on(&host);
    let answers = [
        (
            "another name",
            send(srv.port, "GET", "/", &[("Host", "evil.example")], ""),
        ),
        (
            "not paired",
            call_http(&srv, "relay_device=nope.nope", "state.get", json!({})),
        ),
        (
            "another site",
            send(
                srv.port,
                "POST",
                "/api/v2/call",
                &[
                    ("Host", &host),
                    ("Origin", "https://evil.example"),
                    (MARKER_HEADER, "1"),
                ],
                "{}",
            ),
        ),
        ("a call", call_http(&srv, &cookie, "state.get", json!({}))),
        (
            "a refused call",
            call_http(&srv, &cookie, "project.add", json!({ "path": "/tmp" })),
        ),
        (
            "a wrong code",
            pair_http(srv.port, &host, &origin, "wrong-code-0000000000"),
        ),
        ("not found", fetch(&srv, "/api/v2/nothing", &cookie)),
    ];
    let statuses: Vec<u16> = answers.iter().map(|(_, a)| a.status).collect();
    assert_eq!(statuses, [403, 401, 403, 200, 403, 401, 404]);
    for (what, answer) in &answers {
        assert_api(answer, what);
    }
    // A pairing that works: the only answer with a cookie, otherwise guarded the same way.
    let paired = pair_http(srv.port, &host, &origin, &srv.rig.code());
    assert_eq!(paired.status, 200);
    assert!(paired.headers.contains_key("set-cookie"));
    assert_eq!(paired.header("cache-control"), Some("no-store"));
    assert_eq!(paired.header("content-security-policy"), Some(API_POLICY));
    assert_eq!(paired.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(paired.header("referrer-policy"), Some("no-referrer"));
    // The event stream's head.
    let mut stream = connect(srv.port);
    stream
        .write_all(
            format!(
                "GET /api/v2/events HTTP/1.1\r\nHost: {host}\r\n{MARKER_HEADER}: 1\r\nCookie: {cookie}\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
    let (status, headers) = read_head(&mut BufReader::new(stream));
    assert_eq!(status, 200);
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.first())
            .map(String::as_str)
    };
    assert_eq!(header("content-type"), Some("text/event-stream"));
    assert_eq!(header("cache-control"), Some("no-store"));
    assert_eq!(header("content-security-policy"), Some(API_POLICY));
    assert_eq!(header("x-content-type-options"), Some("nosniff"));
    assert_eq!(header("referrer-policy"), Some("no-referrer"));
}

/// Opens one more event stream for `cookie` and answers its refusal (`None` when it opened).
fn try_stream(srv: &Server, cookie: &str) -> Option<Answer> {
    let answer = fetch(srv, "/api/v2/events", cookie);
    (answer.status != 200).then_some(answer)
}

#[test]
fn the_forty_ninth_stream_is_refused_while_pairing_and_calls_still_work() {
    let srv = Server::start(None);
    let host = srv.host();
    let (_folder, project) = srv.rig.phone_project();
    let thread = srv.rig.thread(&project, "Before");

    // Twelve devices with four streams each: the whole budget of streams.
    let devices: Vec<(String, String)> = (0..MAX_STREAMS / MAX_STREAMS_PER_DEVICE)
        .map(|_| srv.rig.pair_on(&host))
        .collect();
    let mut streams: Vec<Vec<Stream>> = devices
        .iter()
        .map(|(_, cookie)| {
            (0..MAX_STREAMS_PER_DEVICE)
                .map(|_| Stream::open(&srv, cookie))
                .collect()
        })
        .collect();

    // One more stream, of a device with none open: 503, with a sentence.
    let (_, late) = srv.rig.pair_on(&host);
    let refused = try_stream(&srv, &late).expect("the 49th stream opened");
    assert_eq!(refused.status, 503);
    assert_eq!(refused.json()["error"]["code"], "busy");
    let sentence = refused.json()["error"]["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(sentence.ends_with('.') && sentence.len() > 20, "{sentence}");
    assert_api(&refused, "49th stream");

    // Pairing and calls still find room.
    let code = srv.rig.code();
    assert_eq!(pair_http(srv.port, &host, &srv.origin(), &code).status, 200);
    assert_eq!(call_http(&srv, &late, "state.get", json!({})).status, 200);
    let (_, first_cookie) = &devices[0];
    assert_eq!(
        call_http(&srv, first_cookie, "state.get", json!({})).status,
        200
    );

    // A fifth stream of a device opens, also with the budget full, and closes that device's
    // first; its other streams stay.
    let fifth = Stream::open(&srv, first_cookie);
    let mut first_device = std::mem::take(&mut streams[0]);
    let mut oldest = first_device.remove(0);
    oldest.ends_without("never");
    first_device.push(fifth);
    srv.rig
        .engine
        .update_thread(
            &thread,
            relay_agents::engine::ThreadPatch {
                title: Some("Still here".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    for stream in &mut first_device {
        stream.wait_for("Still here");
    }
    // The budget is still full for everyone else.
    assert_eq!(try_stream(&srv, &late).map(|a| a.status), Some(503));

    // When a device's streams end, their places come back.
    drop(streams.pop());
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match try_stream(&srv, &late) {
            None => break,
            Some(answer) => assert_eq!(answer.status, 503),
        }
        assert!(
            Instant::now() < deadline,
            "the closed streams' places never came back"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

// A phone's waiting message when Relay starts again, and the device files when they cannot be
// read.

/// A paired device and a message it queued in a thread open to phones, as an engine that has
/// stopped left them. The folders live in `dir`.
struct LeftWaiting {
    files: DeviceFiles,
    device: String,
    thread: String,
    store: std::path::PathBuf,
    _folder: TempDir,
}

impl LeftWaiting {
    fn new(dir: &Path) -> Self {
        let files = DeviceFiles::new(dir.join("relay/remote"), LockBy::App);
        let code = files.new_pairing(0).unwrap();
        let device = files
            .pair(&code, "Phone", 0, None, Some(false))
            .unwrap()
            .unwrap()
            .device
            .id;
        let store = dir.join("sessions");
        let folder = tempdir().unwrap();
        let engine = engine(&store);
        let project = engine.add_project(folder.path()).unwrap();
        engine.set_project_phone(&project.id, true).unwrap();
        let thread = engine
            .create_thread(NewThread {
                project_id: project.id,
                agent: Agent::Claude,
                account_id: None,
                account_name: None,
                native_id: None,
                title: "Left waiting".to_owned(),
                model: None,
                effort: None,
                access: AccessMode::Edit,
            })
            .unwrap()
            .id;
        let message = Message {
            id: "m-phone".to_owned(),
            thread_id: thread.clone(),
            text: "from the phone".to_owned(),
            attachments: Vec::new(),
            options: TurnOptions {
                model: None,
                effort: None,
                access: AccessMode::Edit,
            },
            state: MessageState::Queued,
            item_id: None,
            device: Some(device.clone()),
            created_at: 1,
            started_at: None,
            ended_at: None,
        };
        engine.with_store(|s| s.enqueue(message)).unwrap();
        engine.shutdown();
        Self {
            files,
            device,
            thread,
            store,
            _folder: folder,
        }
    }

    /// Relay started again: an engine on the same store, with no device rights installed.
    fn restart(&self) -> Arc<Engine> {
        engine(&self.store)
    }

    fn desktop_sends(&self, engine: &Engine) {
        engine
            .send(
                &self.thread,
                NewMessage {
                    id: "m-desktop".to_owned(),
                    text: "from the desktop".to_owned(),
                    attachments: Vec::new(),
                    options: None,
                    device: None,
                },
            )
            .unwrap();
    }
}

fn message_state(engine: &Engine, id: &str) -> MessageState {
    engine.with_store(|s| s.message(id)).unwrap().unwrap().state
}

fn wait_message(engine: &Engine, id: &str, want: MessageState) {
    let until = Instant::now() + TIMEOUT;
    loop {
        let state = message_state(engine, id);
        if state == want {
            return;
        }
        assert!(Instant::now() < until, "{id} is {state:?}, not {want:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_phone_s_waiting_message_runs_after_a_restart_when_the_rights_are_installed_first() {
    let dir = tempdir().unwrap();
    let left = LeftWaiting::new(dir.path());
    let engine = left.restart();
    // The app installs the rights read from the same files when the engine starts, before the
    // phone server runs (one `PairedDevices` it gives every gate later).
    let devices = PairedDevices::new(left.files.clone());
    engine.set_device_rights(devices.clone());
    left.desktop_sends(&engine);
    wait_message(&engine, "m-phone", MessageState::Completed);
    wait_message(&engine, "m-desktop", MessageState::Completed);
    // A gate started later shares the same rights.
    let gate = DeviceGate::with_devices(&engine, devices, PORT, None).unwrap();
    assert!(gate.devices().may_act(&left.device));
    engine.shutdown();
}

#[test]
fn a_phone_s_waiting_message_fails_when_its_phone_was_removed_while_relay_was_closed() {
    let dir = tempdir().unwrap();
    let left = LeftWaiting::new(dir.path());
    // `relay remote revoke` while no server runs.
    DeviceFiles::new(left.files.dir(), LockBy::Cli)
        .remove(&left.device)
        .unwrap()
        .unwrap();
    let engine = left.restart();
    engine.set_device_rights(PairedDevices::new(left.files.clone()));
    left.desktop_sends(&engine);
    wait_message(&engine, "m-phone", MessageState::Failed);
    wait_message(&engine, "m-desktop", MessageState::Completed);
    engine.shutdown();
}

#[test]
fn a_phone_s_waiting_message_waits_while_no_rights_are_installed_and_runs_once_they_are() {
    let dir = tempdir().unwrap();
    let left = LeftWaiting::new(dir.path());
    let engine = left.restart();
    let desktop = engine.subscribe(Caller::Desktop);
    let phone = Caller::Device {
        id: left.device.clone(),
    };
    // The device's own calls are refused while nothing can check its right.
    assert_eq!(
        engine
            .call(&phone, "state.get", json!({}))
            .unwrap_err()
            .code,
        ApiCode::Forbidden
    );

    // The desktop's message waits behind the phone's, which is held, not failed.
    left.desktop_sends(&engine);
    let until = Instant::now() + TIMEOUT;
    loop {
        let env = desktop.recv_timeout(TIMEOUT).unwrap();
        if let Op::ItemUpsert { item } = &env.op
            && let ItemKind::Notice { code, text, .. } = &item.kind
        {
            assert_eq!(code, "held-unchecked");
            assert_eq!(text, HELD_UNCHECKED_TEXT);
            break;
        }
        assert!(Instant::now() < until);
    }
    assert_eq!(message_state(&engine, "m-phone"), MessageState::Queued);
    assert_eq!(message_state(&engine, "m-desktop"), MessageState::Queued);
    let refused = engine.resume(&left.thread).unwrap_err();
    assert_eq!(refused.to_string(), HELD_UNCHECKED_TEXT);
    assert_eq!(message_state(&engine, "m-phone"), MessageState::Queued);

    // The rights are installed, and the owner continues the session: both run.
    engine.set_device_rights(PairedDevices::new(left.files.clone()));
    engine.resume(&left.thread).unwrap();
    wait_message(&engine, "m-phone", MessageState::Completed);
    wait_message(&engine, "m-desktop", MessageState::Completed);
    engine.shutdown();
}

#[test]
fn a_phone_s_waiting_message_waits_while_the_device_file_was_never_read_and_runs_after_a_good_read()
{
    let dir = tempdir().unwrap();
    let left = LeftWaiting::new(dir.path());
    let good = std::fs::read_to_string(left.files.dir().join("devices.json")).unwrap();
    // Relay starts while `devices.json` cannot be read: no list of devices was ever read.
    write_devices_file(&left.files, "{ not json");
    let engine = left.restart();
    let devices = PairedDevices::new(left.files.clone());
    assert!(!devices.known());
    engine.set_device_rights(devices.clone());
    let desktop = engine.subscribe(Caller::Desktop);
    let phone = Caller::Device {
        id: left.device.clone(),
    };
    // The device's own calls stay refused meanwhile.
    assert_eq!(
        engine
            .call(&phone, "state.get", json!({}))
            .unwrap_err()
            .code,
        ApiCode::Forbidden
    );

    // The phone's message is held, not failed as sent by a removed phone.
    left.desktop_sends(&engine);
    let until = Instant::now() + TIMEOUT;
    loop {
        let env = desktop.recv_timeout(TIMEOUT).unwrap();
        if let Op::ItemUpsert { item } = &env.op
            && let ItemKind::Notice { code, .. } = &item.kind
        {
            assert_eq!(code, "held-unchecked");
            break;
        }
        assert!(Instant::now() < until);
    }
    assert_eq!(message_state(&engine, "m-phone"), MessageState::Queued);
    assert_eq!(message_state(&engine, "m-desktop"), MessageState::Queued);
    let refused = engine.resume(&left.thread).unwrap_err();
    assert_eq!(refused.to_string(), HELD_UNCHECKED_TEXT);
    assert_eq!(message_state(&engine, "m-phone"), MessageState::Queued);

    // A good read says the phone is still paired; the owner continues the session: both run.
    write_devices_file(&left.files, &good);
    assert!(devices.known());
    engine.resume(&left.thread).unwrap();
    wait_message(&engine, "m-phone", MessageState::Completed);
    wait_message(&engine, "m-desktop", MessageState::Completed);
    engine.shutdown();
}

/// Writes `text` as `devices.json` the way every writer does, by rename.
fn write_devices_file(files: &DeviceFiles, text: &str) {
    let temp = files.dir().join(".devices.json.test");
    std::fs::write(&temp, text).unwrap();
    std::fs::rename(temp, files.dir().join("devices.json")).unwrap();
}

#[test]
fn one_bad_read_of_the_device_file_takes_no_right_away_and_writes_nothing() {
    let r = Rig::new(PORT, None);
    let (id, cookie) = r.pair_on(&loopback());
    let phone = Caller::Device { id: id.clone() };
    let good = std::fs::read_to_string(r.files.dir().join("devices.json")).unwrap();

    // Not a list of devices (a write being restored, a bad edit): every right stays, the
    // request that read it is answered busy, and nothing is written over it.
    write_devices_file(&r.files, "{ not json");
    assert!(r.engine.device_allowed(&phone));
    assert_eq!(r.post(&loopback(), Some(&cookie)), Err(503));
    let code = r.code();
    let origin = own_origin(&loopback());
    let head = Head {
        method: "POST",
        path: PAIR_PATH,
        host: Some(&loopback()),
        origin: Some(&origin),
        authorization: None,
        cookie: None,
        marker: true,
        funnel: false,
        forwarded: false,
    };
    assert_eq!(
        r.gate.pair(&head, &code, "Second").err().map(|e| e.status),
        Some(503)
    );
    assert!(r.cli_files().remove(&id).is_err());
    assert!(r.cli_files().set_full_access(&id, true).is_err());
    assert_eq!(
        std::fs::read_to_string(r.files.dir().join("devices.json")).unwrap(),
        "{ not json"
    );

    // Restored: the device is still allowed, and the same code pairs once.
    write_devices_file(&r.files, &good);
    assert!(r.engine.device_allowed(&phone));
    assert!(matches!(
        r.post(&loopback(), Some(&cookie)),
        Ok(Admission::Caller(Caller::Device { .. }))
    ));
    assert!(r.gate.pair(&head, &code, "Second").is_ok());
    assert_eq!(r.files.devices().len(), 2);
}

#[cfg(unix)]
#[test]
fn a_device_file_that_cannot_be_read_takes_no_right_away_and_pairs_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let r = Rig::new(PORT, None);
    let (id, cookie) = r.pair_on(&loopback());
    let phone = Caller::Device { id: id.clone() };
    let file = r.files.dir().join("devices.json");
    let before = std::fs::read(&file).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = std::fs::read(&file).is_err();
    let code = r.code();
    let paired = r.files.pair(&code, "Second", 1_000_000, None, Some(false));
    let allowed = r.engine.device_allowed(&phone);
    let admitted = r.post(&loopback(), Some(&cookie));
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    if !unreadable {
        // Run as a user who reads every file: nothing to test here.
        return;
    }
    assert!(paired.is_err());
    assert!(allowed);
    assert_eq!(admitted, Err(503));
    assert_eq!(std::fs::read(&file).unwrap(), before);
    // Readable again: still allowed, and the code was left for the next try.
    assert!(matches!(
        r.post(&loopback(), Some(&cookie)),
        Ok(Admission::Caller(_))
    ));
    assert!(
        r.files
            .pair(&code, "Second", 1_000_000, None, Some(false))
            .unwrap()
            .is_some()
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_pairing_whose_device_cannot_be_saved_leaves_its_code_for_the_retry() {
    let r = Rig::new(PORT, None);
    r.pair_on(&loopback());
    let devices = r.files.dir().join("devices.json");
    let before = std::fs::read(&devices).unwrap();
    let code = r.code();
    let host = loopback();
    let origin = own_origin(&host);
    let head = Head {
        method: "POST",
        path: PAIR_PATH,
        host: Some(&host),
        origin: Some(&origin),
        authorization: None,
        cookie: None,
        marker: true,
        funnel: false,
        forwarded: false,
    };
    // `devices.json` cannot be replaced now: the device cannot be saved.
    set_immutable(&devices, true);
    let failed = r.gate.pair(&head, &code, "Second").err().map(|e| e.status);
    set_immutable(&devices, false);
    assert_eq!(failed, Some(503));
    assert_eq!(std::fs::read(&devices).unwrap(), before);
    // The phone was told to try again: the same code pairs it, once.
    assert!(r.gate.pair(&head, &code, "Second").is_ok());
    assert_eq!(r.files.devices().len(), 2);
    assert_eq!(
        r.gate.pair(&head, &code, "Third").err().map(|e| e.status),
        Some(401)
    );
    // No stray file is left beside them.
    let names: Vec<String> = std::fs::read_dir(r.files.dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with('.'))
        .collect();
    assert!(names.is_empty(), "{names:?}");
}

#[test]
fn a_request_a_proxy_forwarded_is_never_placed_on_loopback() {
    let r = Rig::new(PORT, Some(TAILNET));
    let (_, cookie) = r.pair_on(&loopback());
    let host = loopback();
    let origin = own_origin(&host);
    let head = |forwarded: bool| Head {
        method: "POST",
        path: "/api/v2/call",
        host: Some(&host),
        origin: Some(&origin),
        authorization: None,
        cookie: Some(&cookie),
        marker: true,
        funnel: false,
        forwarded,
    };
    assert!(matches!(
        r.gate.admit(&head(false)),
        Ok(Admission::Caller(_))
    ));
    assert_eq!(r.gate.admit(&head(true)).unwrap_err().status, 403);
    // Pairing too, before the code is looked at.
    let code = r.code();
    let pair = Head {
        path: PAIR_PATH,
        cookie: None,
        ..head(true)
    };
    assert_eq!(
        r.gate.pair(&pair, &code, "Phone").err().map(|e| e.status),
        Some(403)
    );
    assert!(r.files.dir().join("pairing.json").exists());
    // On the tailnet name, where `tailscale serve` always sets them, they are expected.
    let tailnet_origin = own_origin(TAILNET);
    let on_tailnet = Head {
        method: "GET",
        path: "/",
        host: Some(TAILNET),
        origin: Some(&tailnet_origin),
        authorization: None,
        cookie: None,
        marker: false,
        funnel: false,
        forwarded: true,
    };
    assert_eq!(r.gate.admit(&on_tailnet), Ok(Admission::PageFile));
}

#[test]
fn the_forwarding_headers_of_a_proxy_are_read_from_the_request() {
    let srv = Server::start(None);
    let (host, origin) = (srv.host(), srv.origin());
    let (_, cookie) = srv.rig.pair_on(&host);
    let body = json!({ "method": "state.get", "params": {} }).to_string();
    let call = |extra: Option<(&str, &str)>| {
        let mut headers = vec![
            ("Host", host.as_str()),
            ("Origin", origin.as_str()),
            (MARKER_HEADER, "1"),
            ("Cookie", cookie.as_str()),
        ];
        headers.extend(extra);
        send(srv.port, "POST", "/api/v2/call", &headers, &body).status
    };
    assert_eq!(call(None), 200);
    assert_eq!(call(Some(("X-Forwarded-For", "100.64.0.7"))), 403);
    assert_eq!(call(Some(("X-Forwarded-Host", host.as_str()))), 403);
}
