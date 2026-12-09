//! Paired devices and the gate a paired phone passes: who may talk to the engine over HTTP, how a
//! device pairs, where it is answered, and how it loses everything when it is removed. Ports of
//! the old `relay remote` server's checks are named after the test they come from.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use relay_agents::api::ApiCode;
use relay_agents::devices::{
    COOKIE, Device, DeviceFiles, DeviceGate, NEW_DEVICE_FULL_ACCESS, OLD_DEVICE_FULL_ACCESS,
    PAIR_TTL_MS, sha,
};
use relay_agents::engine::{Engine, NewThread};
use relay_agents::http::{Admission, Gate, Head, MARKER_HEADER, PAIR_PATH, Paired, serve};
use relay_agents::model::{
    AccessMode, Agent, Caller, ItemKind, Message, MessageState, Op, ThreadState,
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
            files.set_full_access(&format!("dev{i:05}"), true).unwrap();
        }
    });
    let b = spawn(cli.clone(), |files, i| {
        if i % 2 == 1 {
            files
                .rename(&format!("dev{i:05}"), &format!("Renamed {i}"))
                .unwrap();
        }
    });
    let c = spawn(cli.clone(), |files, i| {
        if i % 5 == 4 {
            files.remove(&format!("dev{i:05}")).unwrap();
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
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<io::Result<()>>>,
}

impl Server {
    fn start(tailnet: Option<&str>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let rig = Rig::new(port, tailnet);
        let stop = Arc::new(AtomicBool::new(false));
        let gate: Arc<dyn Gate> = rig.gate.clone();
        let (engine, flag) = (Arc::clone(&rig.engine), Arc::clone(&stop));
        let handle = std::thread::spawn(move || serve(engine, gate, listener, flag));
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
        self.stop.store(true, Ordering::SeqCst);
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
        // A page file (none is served yet), a wrong code, a body that is not a pairing.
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
