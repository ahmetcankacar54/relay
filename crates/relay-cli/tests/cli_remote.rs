//! `relay remote`: who may talk to the server, and what a paired device can make it do. Turns
//! run through a stand-in runner that records what it was asked.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use relay_cli::remote::{
    AccountChoice, Config, Incoming, PAIR_TTL_MS, Remote, RemoteFiles, Reply, SignIn, Turn,
    TurnRunner, host_allowed,
};
use relay_cli::remote_server::serve;
use serde_json::{Value, json};

/// A turn as the runner saw it: agent, task, session to resume, account, read-only.
type Seen = (String, String, Option<String>, Option<String>, bool);

#[derive(Default)]
struct Recorder {
    turns: Mutex<Vec<Seen>>,
    /// The sign-ins started: account name and language.
    sign_ins: Mutex<Vec<(String, String)>>,
    /// While set, a turn waits until its cancel flag or this is cleared.
    hold: AtomicBool,
}

impl TurnRunner for Recorder {
    fn run(&self, turn: &Turn) -> Value {
        self.turns.lock().unwrap().push((
            turn.agent.as_str().to_string(),
            turn.request.task.clone(),
            turn.request.resume.clone(),
            turn.account.as_ref().map(|a| a.id.clone()),
            turn.request.read_only,
        ));
        let cancel = turn.request.cancel.clone().unwrap();
        while self.hold.load(Ordering::SeqCst) && !cancel.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        if cancel.load(Ordering::SeqCst) {
            return json!({ "ok": false, "error": "Stopped before it finished." });
        }
        if turn.request.task == "Sign me out." {
            return json!({ "ok": false, "error": "Claude Code is no longer signed in.", "signedOut": true });
        }
        json!({ "ok": true, "session": "native-1", "response": format!("did: {}", turn.request.task), "files": ["/x/a.png"] })
    }
    fn limits(&self) -> Result<Value, String> {
        Ok(json!({ "accounts": [] }))
    }
    fn sign_in(&self, account: &AccountChoice, lang: &str) -> Result<Box<dyn SignIn>, String> {
        let mut started = self.sign_ins.lock().unwrap();
        started.push((account.name.clone(), lang.to_string()));
        Ok(Box::new(FakeSignIn {
            url: format!(
                "https://claude.ai/oauth/authorize?{}-{}",
                account.id,
                started.len()
            ),
        }))
    }
}

/// A sign-in that takes the code "good#1" and no other.
struct FakeSignIn {
    url: String,
}

impl SignIn for FakeSignIn {
    fn url(&self) -> &str {
        &self.url
    }
    fn finish(self: Box<Self>, code: &str) -> Result<String, String> {
        match code {
            "good#1" => Ok("Signed in.".into()),
            _ => Err("Wrong code.".into()),
        }
    }
}

struct Rig {
    _temp: tempfile::TempDir,
    root: PathBuf,
    files: RemoteFiles,
    remote: Arc<Remote>,
    runner: Arc<Recorder>,
    now: Arc<AtomicI64>,
    notices: Arc<Mutex<Vec<(String, bool)>>>,
}

fn rig(accounts: Vec<AccountChoice>) -> Rig {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("projects");
    std::fs::create_dir_all(root.join("app/deep")).unwrap();
    std::fs::create_dir_all(root.join(".hidden")).unwrap();
    std::fs::create_dir_all(base.join("elsewhere")).unwrap();
    let files = RemoteFiles {
        dir: base.join("data/remote"),
    };
    let runner = Arc::new(Recorder::default());
    let now = Arc::new(AtomicI64::new(1_000_000));
    let clock = now.clone();
    let notices = Arc::new(Mutex::new(Vec::new()));
    let seen = notices.clone();
    let notify: relay_cli::remote::Notify =
        Arc::new(move |agent: &str, ok: bool| seen.lock().unwrap().push((agent.to_string(), ok)));
    let remote = Remote::new(
        files.clone(),
        Config {
            bind: "127.0.0.1".into(),
            roots: vec![root.clone()],
            accounts,
            notify: Some(notify),
        },
        runner.clone(),
        Arc::new(move || clock.load(Ordering::SeqCst)),
    );
    Rig {
        _temp: temp,
        root,
        files,
        remote,
        runner,
        now,
        notices,
    }
}

impl Rig {
    fn send(&self, method: &str, path: &str, cookie: Option<&str>, body: Value) -> Reply {
        self.remote.handle(&Incoming {
            method,
            path,
            host: Some("127.0.0.1:8318"),
            origin: None,
            cookie,
            marker: method == "POST",
            body: &body.to_string(),
        })
    }
    /// Pairs a device and returns its cookie.
    fn paired(&self) -> String {
        let code = self
            .files
            .new_pairing(self.now.load(Ordering::SeqCst))
            .unwrap();
        let reply = self.send(
            "POST",
            "/api/pair",
            None,
            json!({ "code": code, "name": "Phone" }),
        );
        assert_eq!(reply.status, 200);
        reply.cookie.unwrap().split(';').next().unwrap().to_string()
    }
    fn wait_idle(&self, cookie: &str, id: &str) -> Value {
        for _ in 0..500 {
            let session = json_of(&self.send(
                "GET",
                &format!("/api/sessions/{id}"),
                Some(cookie),
                json!(null),
            ));
            if session["running"] == false {
                return session;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the session never finished");
    }
}

fn json_of(reply: &Reply) -> Value {
    serde_json::from_str(&reply.body).unwrap()
}

#[test]
fn only_the_names_the_server_listens_on_are_answered() {
    assert!(host_allowed(Some("127.0.0.1:8318"), "127.0.0.1"));
    assert!(host_allowed(Some("localhost"), "127.0.0.1"));
    assert!(host_allowed(
        Some("100.101.102.103:8318"),
        "100.101.102.103"
    ));
    assert!(host_allowed(
        Some("mac.tail1234.ts.net:8318"),
        "100.101.102.103"
    ));
    assert!(!host_allowed(Some("mac.tail1234.ts.net"), "127.0.0.1"));
    assert!(!host_allowed(Some("evil.example"), "127.0.0.1"));
    assert!(!host_allowed(Some("192.168.1.5:8318"), "100.101.102.103"));
    assert!(!host_allowed(None, "127.0.0.1"));
    let r = rig(Vec::new());
    let reply = r.remote.handle(&Incoming {
        method: "GET",
        path: "/",
        host: Some("evil.example"),
        origin: None,
        cookie: None,
        marker: false,
        body: "",
    });
    assert_eq!(reply.status, 403);
}

#[test]
fn nothing_but_the_page_and_pairing_is_served_to_a_device_that_is_not_paired() {
    let r = rig(Vec::new());
    let page = r.send("GET", "/", None, json!(null));
    assert_eq!(page.status, 200);
    assert!(page.content_type.starts_with("text/html"));
    for path in ["/api/state", "/api/limits", "/api/sessions/abc"] {
        assert_eq!(r.send("GET", path, None, json!(null)).status, 401, "{path}");
    }
    let start = json!({ "agent": "codex", "folder": r.root, "prompt": "x" });
    assert_eq!(
        r.send("POST", "/api/sessions", None, start.clone()).status,
        401
    );
    assert_eq!(
        r.send("POST", "/api/sessions", Some("relay_device=abc.def"), start)
            .status,
        401
    );
    assert!(r.runner.turns.lock().unwrap().is_empty());
}

#[test]
fn a_pairing_code_works_once_for_five_minutes_and_gives_up_after_five_wrong_tries() {
    let r = rig(Vec::new());
    let code = r.files.new_pairing(1_000_000).unwrap();
    let wrong = r.send(
        "POST",
        "/api/pair",
        None,
        json!({ "code": "nope", "name": "x" }),
    );
    assert_eq!(wrong.status, 401);
    let ok = r.send(
        "POST",
        "/api/pair",
        None,
        json!({ "code": code, "name": "Phone" }),
    );
    assert_eq!(ok.status, 200);
    let cookie = ok.cookie.unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    // Only a hash of the device's secret is stored.
    let stored = std::fs::read_to_string(r.files.dir.join("devices.json")).unwrap();
    let secret = cookie.split(';').next().unwrap().split('.').nth(1).unwrap();
    assert!(!stored.contains(secret));
    assert_eq!(
        r.send(
            "POST",
            "/api/pair",
            None,
            json!({ "code": code, "name": "again" })
        )
        .status,
        401
    );

    let late = r.files.new_pairing(1_000_000).unwrap();
    r.now.store(1_000_000 + PAIR_TTL_MS + 1, Ordering::SeqCst);
    assert_eq!(
        r.send(
            "POST",
            "/api/pair",
            None,
            json!({ "code": late, "name": "x" })
        )
        .status,
        401
    );

    let guarded = r.files.new_pairing(r.now.load(Ordering::SeqCst)).unwrap();
    for _ in 0..5 {
        r.send(
            "POST",
            "/api/pair",
            None,
            json!({ "code": "guess", "name": "x" }),
        );
    }
    assert_eq!(
        r.send(
            "POST",
            "/api/pair",
            None,
            json!({ "code": guarded, "name": "x" })
        )
        .status,
        401
    );
    assert_eq!(r.files.devices().len(), 1);
}

#[test]
fn a_post_from_another_site_or_without_the_page_s_header_is_refused() {
    let r = rig(Vec::new());
    let cookie = r.paired();
    let body = json!({ "agent": "codex", "folder": r.root, "prompt": "x" }).to_string();
    let post = |origin: Option<&str>, marker: bool| {
        r.remote
            .handle(&Incoming {
                method: "POST",
                path: "/api/sessions",
                host: Some("127.0.0.1:8318"),
                origin,
                cookie: Some(&cookie),
                marker,
                body: &body,
            })
            .status
    };
    assert_eq!(post(None, false), 403);
    assert_eq!(post(Some("https://evil.example"), true), 403);
    assert!(r.runner.turns.lock().unwrap().is_empty());
    assert_eq!(post(Some("http://127.0.0.1:8318"), true), 200);
}

#[test]
fn a_session_runs_each_message_as_one_turn_and_continues_the_agent_s_own_conversation() {
    let r = rig(Vec::new());
    let cookie = r.paired();
    let state = json_of(&r.send("GET", "/api/state", Some(&cookie), json!(null)));
    let app = r.root.join("app").to_string_lossy().into_owned();
    assert_eq!(state["folders"], json!([r.root.to_string_lossy(), app]));
    let made = r.send(
        "POST",
        "/api/sessions",
        Some(&cookie),
        json!({ "agent": "codex", "folder": app, "readOnly": true, "prompt": "  Fix the test.\nKeep it small.  " }),
    );
    assert_eq!(made.status, 200, "{}", made.body);
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    let session = r.wait_idle(&cookie, &id);
    assert_eq!(session["messages"][0]["role"], "user");
    assert_eq!(session["messages"][1]["role"], "agent");
    assert_eq!(
        session["messages"][1]["text"],
        "did: Fix the test.\nKeep it small."
    );
    assert_eq!(session["messages"][1]["files"], json!(["/x/a.png"]));

    let next = r.send(
        "POST",
        &format!("/api/sessions/{id}/messages"),
        Some(&cookie),
        json!({ "prompt": "And the docs." }),
    );
    assert_eq!(next.status, 200);
    r.wait_idle(&cookie, &id);
    let turns = r.runner.turns.lock().unwrap().clone();
    assert_eq!(
        turns,
        vec![
            (
                "codex".into(),
                "Fix the test.\nKeep it small.".into(),
                None,
                None,
                true
            ),
            (
                "codex".into(),
                "And the docs.".into(),
                Some("native-1".into()),
                None,
                true
            ),
        ]
    );
    // The conversation is still there after the server starts again.
    let again = Remote::new(
        r.files.clone(),
        Config {
            bind: "127.0.0.1".into(),
            roots: vec![r.root.clone()],
            accounts: Vec::new(),
            notify: None,
        },
        r.runner.clone(),
        Arc::new(|| 0),
    );
    let kept = again.handle(&Incoming {
        method: "GET",
        path: &format!("/api/sessions/{id}"),
        host: Some("localhost"),
        origin: None,
        cookie: Some(&cookie),
        marker: false,
        body: "",
    });
    assert_eq!(json_of(&kept)["messages"].as_array().unwrap().len(), 4);
}

#[test]
fn a_session_opens_only_in_an_allowed_folder_and_claude_only_as_an_allowed_account() {
    let r = rig(vec![AccountChoice {
        id: "acc-1".into(),
        name: "Personal".into(),
    }]);
    let cookie = r.paired();
    let start = |body: Value| r.send("POST", "/api/sessions", Some(&cookie), body).status;
    let outside = r.root.parent().unwrap().join("elsewhere");
    assert_eq!(
        start(json!({ "agent": "codex", "folder": outside, "prompt": "x" })),
        400
    );
    assert_eq!(
        start(json!({ "agent": "codex", "folder": r.root.join("app/deep"), "prompt": "x" })),
        400
    );
    assert_eq!(
        start(
            json!({ "agent": "codex", "folder": r.root.join("app/../../elsewhere"), "prompt": "x" })
        ),
        400
    );
    assert_eq!(
        start(json!({ "agent": "gemini", "folder": r.root, "prompt": "x" })),
        400
    );
    assert_eq!(
        start(json!({ "agent": "codex", "folder": r.root, "prompt": "  " })),
        400
    );
    assert_eq!(
        start(json!({ "agent": "claude", "account": "Work", "folder": r.root, "prompt": "x" })),
        403
    );
    assert_eq!(
        start(json!({ "agent": "claude", "folder": r.root, "prompt": "x" })),
        403
    );
    assert!(r.runner.turns.lock().unwrap().is_empty());
    let state = json_of(&r.send("GET", "/api/state", Some(&cookie), json!(null)));
    assert_eq!(state["accounts"], json!(["Personal"]));
    assert_eq!(state["sessions"], json!([]));
}

#[test]
fn a_working_session_takes_no_second_message_and_can_be_stopped_and_a_revoked_device_is_out() {
    let r = rig(Vec::new());
    let cookie = r.paired();
    r.runner.hold.store(true, Ordering::SeqCst);
    let made = r.send(
        "POST",
        "/api/sessions",
        Some(&cookie),
        json!({ "agent": "antigravity", "folder": r.root, "prompt": "long job" }),
    );
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    let busy = r.send(
        "POST",
        &format!("/api/sessions/{id}/messages"),
        Some(&cookie),
        json!({ "prompt": "more" }),
    );
    assert_eq!(busy.status, 409);
    assert_eq!(
        r.send(
            "POST",
            &format!("/api/sessions/{id}/stop"),
            Some(&cookie),
            json!({})
        )
        .status,
        200
    );
    let session = r.wait_idle(&cookie, &id);
    assert_eq!(session["messages"][1]["text"], "Stopped.");
    assert_eq!(
        r.send(
            "POST",
            &format!("/api/sessions/{id}/stop"),
            Some(&cookie),
            json!({})
        )
        .status,
        409
    );

    r.files.save_devices(&[]).unwrap();
    assert_eq!(
        r.send("GET", "/api/state", Some(&cookie), json!(null))
            .status,
        401
    );
}

#[test]
fn the_server_answers_over_a_real_socket_with_headers_that_keep_the_page_to_itself() {
    let r = rig(Vec::new());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let (remote, flag) = (r.remote.clone(), stop.clone());
    let server = std::thread::spawn(move || serve(remote, listener, flag).unwrap());
    let ask = |request: String| {
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        text
    };
    let page = ask(format!(
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    ));
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("content-security-policy: default-src 'none'"));
    assert!(page.contains("x-frame-options: DENY"));
    assert!(page.contains("<title>Relay</title>"));
    let api = ask(format!(
        "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    ));
    assert!(api.starts_with("HTTP/1.1 401"), "{api}");
    let other =
        ask("GET / HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n".to_string());
    assert!(other.starts_with("HTTP/1.1 403"), "{other}");
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
}

#[test]
fn only_a_few_turns_run_at_once_and_a_session_outside_today_s_folder_does_not_run() {
    let r = rig(Vec::new());
    let cookie = r.paired();
    r.runner.hold.store(true, Ordering::SeqCst);
    let start = || {
        r.send(
            "POST",
            "/api/sessions",
            Some(&cookie),
            json!({ "agent": "codex", "folder": r.root, "prompt": "x" }),
        )
    };
    let ids: Vec<String> = (0..4)
        .map(|_| {
            let made = start();
            assert_eq!(made.status, 200, "{}", made.body);
            json_of(&made)["id"].as_str().unwrap().to_string()
        })
        .collect();
    assert_eq!(start().status, 429);
    let state = json_of(&r.send("GET", "/api/state", Some(&cookie), json!(null)));
    assert_eq!(state["sessions"].as_array().unwrap().len(), 4);
    r.runner.hold.store(false, Ordering::SeqCst);
    for id in &ids {
        r.wait_idle(&cookie, id);
    }
    // The server starts again for another folder: the old session stays readable but idle.
    let other = r.root.parent().unwrap().join("elsewhere");
    let moved = Remote::new(
        r.files.clone(),
        Config {
            bind: "127.0.0.1".into(),
            roots: vec![other],
            accounts: Vec::new(),
            notify: None,
        },
        r.runner.clone(),
        Arc::new(|| 0),
    );
    let before = r.runner.turns.lock().unwrap().len();
    let body = json!({ "prompt": "again" }).to_string();
    let refused = moved.handle(&Incoming {
        method: "POST",
        path: &format!("/api/sessions/{}/messages", ids[0]),
        host: Some("localhost"),
        origin: None,
        cookie: Some(&cookie),
        marker: true,
        body: &body,
    });
    assert_eq!(refused.status, 403);
    assert_eq!(r.runner.turns.lock().unwrap().len(), before);
}

#[test]
fn an_origin_on_another_port_or_scheme_is_another_site() {
    let r = rig(Vec::new());
    let cookie = r.paired();
    let body = json!({ "agent": "codex", "folder": r.root, "prompt": "x" }).to_string();
    for origin in [
        "http://127.0.0.1:3000",
        "https://127.0.0.1:8318",
        "http://127.0.0.1",
    ] {
        let reply = r.remote.handle(&Incoming {
            method: "POST",
            path: "/api/sessions",
            host: Some("127.0.0.1:8318"),
            origin: Some(origin),
            cookie: Some(&cookie),
            marker: true,
            body: &body,
        });
        assert_eq!(reply.status, 403, "{origin}");
    }
    assert!(r.runner.turns.lock().unwrap().is_empty());
}

#[test]
fn a_turn_that_ends_by_itself_is_told_without_its_text_and_a_stopped_one_is_not() {
    let r = rig(Vec::new());
    let cookie = r.paired();
    let made = r.send(
        "POST",
        "/api/sessions",
        Some(&cookie),
        json!({ "agent": "codex", "folder": r.root, "prompt": "secret plan" }),
    );
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    r.wait_idle(&cookie, &id);
    assert_eq!(
        *r.notices.lock().unwrap(),
        vec![("codex".to_string(), true)]
    );
    r.runner.hold.store(true, Ordering::SeqCst);
    r.send(
        "POST",
        &format!("/api/sessions/{id}/messages"),
        Some(&cookie),
        json!({ "prompt": "more" }),
    );
    r.send(
        "POST",
        &format!("/api/sessions/{id}/stop"),
        Some(&cookie),
        json!({}),
    );
    r.wait_idle(&cookie, &id);
    assert_eq!(r.notices.lock().unwrap().len(), 1);
}

#[test]
fn a_tailnet_name_is_answered_only_for_the_device_that_paired_through_it() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let files = RemoteFiles {
        dir: base.join("remote"),
    };
    let remote = Remote::new(
        files.clone(),
        Config {
            bind: "100.101.102.103".into(),
            roots: vec![base.clone()],
            accounts: Vec::new(),
            notify: None,
        },
        Arc::new(Recorder::default()),
        Arc::new(|| 0),
    );
    let ask = |method: &str, path: &str, host: &str, cookie: Option<&str>, body: &str| {
        remote.handle(&Incoming {
            method,
            path,
            host: Some(host),
            origin: None,
            cookie,
            marker: method == "POST",
            body,
        })
    };
    let code = files.new_pairing(0).unwrap();
    let paired = ask(
        "POST",
        "/api/pair",
        "mac.tail1.ts.net:8318",
        None,
        &json!({ "code": code, "name": "Phone" }).to_string(),
    );
    assert_eq!(paired.status, 200);
    let cookie = paired
        .cookie
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    assert_eq!(
        ask(
            "GET",
            "/api/state",
            "mac.tail1.ts.net:8318",
            Some(&cookie),
            ""
        )
        .status,
        200
    );
    assert_eq!(
        ask(
            "GET",
            "/api/state",
            "100.101.102.103:8318",
            Some(&cookie),
            ""
        )
        .status,
        200
    );
    // Another name that points here, as a rebinding page would use.
    assert_eq!(
        ask(
            "GET",
            "/api/state",
            "evil.tail9.ts.net:8318",
            Some(&cookie),
            ""
        )
        .status,
        401
    );
}

#[test]
fn limits_are_read_once_a_minute_at_most() {
    struct Counting(std::sync::atomic::AtomicUsize);
    impl TurnRunner for Counting {
        fn run(&self, _: &Turn) -> Value {
            json!({})
        }
        fn limits(&self) -> Result<Value, String> {
            let n = self.0.fetch_add(1, Ordering::SeqCst);
            Ok(json!({ "read": n }))
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let files = RemoteFiles {
        dir: base.join("remote"),
    };
    let now = Arc::new(AtomicI64::new(0));
    let clock = now.clone();
    let remote = Remote::new(
        files.clone(),
        Config {
            bind: "127.0.0.1".into(),
            roots: vec![base.clone()],
            accounts: Vec::new(),
            notify: None,
        },
        Arc::new(Counting(Default::default())),
        Arc::new(move || clock.load(Ordering::SeqCst)),
    );
    let code = files.new_pairing(0).unwrap();
    let body = json!({ "code": code, "name": "Phone" }).to_string();
    let paired = remote.handle(&Incoming {
        method: "POST",
        path: "/api/pair",
        host: Some("localhost"),
        origin: None,
        cookie: None,
        marker: true,
        body: &body,
    });
    let cookie = paired
        .cookie
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let read = || {
        json_of(&remote.handle(&Incoming {
            method: "GET",
            path: "/api/limits",
            host: Some("localhost"),
            origin: None,
            cookie: Some(&cookie),
            marker: false,
            body: "",
        }))["read"]
            .clone()
    };
    assert_eq!(read(), 0);
    assert_eq!(read(), 0);
    now.store(60_001, Ordering::SeqCst);
    assert_eq!(read(), 1);
}

/// A runner that shows progress, records the request and knows two sessions of the computer.
#[derive(Default)]
struct Rich {
    last: Mutex<Option<relay_cli::delegate::Request>>,
    hold: AtomicBool,
}

impl TurnRunner for Rich {
    fn run(&self, turn: &Turn) -> Value {
        *self.last.lock().unwrap() = Some(turn.request.clone());
        let progress = turn.request.progress.clone().unwrap();
        progress("tool", "Bash cargo test");
        progress("text", "Run");
        progress("delta", "ning.");
        let cancel = turn.request.cancel.clone().unwrap();
        while self.hold.load(Ordering::SeqCst) && !cancel.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        json!({ "ok": true, "session": "native-9", "response": "done" })
    }
    fn limits(&self) -> Result<Value, String> {
        Ok(json!({}))
    }
    fn models(&self) -> Value {
        json!({ "claude": [{ "id": "opus", "name": "Opus" }] })
    }
    fn desktop_sessions(&self, account: &AccountChoice) -> Vec<Value> {
        let root = std::env::var("RICH_ROOT").unwrap_or_default();
        vec![
            json!({ "id": "11111111-1111-4111-8111-111111111111", "folder": format!("{root}/app"), "title": "Fix login", "updatedAt": "2026-12-07T10:00:00Z" }),
            json!({ "id": "22222222-2222-4222-8222-222222222222", "folder": "/somewhere/else", "title": "Private", "updatedAt": "2026-12-07T11:00:00Z" }),
        ]
        .into_iter()
        .filter(|_| account.id == "acc-1")
        .collect()
    }
    fn desktop_transcript(&self, _: &AccountChoice, id: &str) -> Option<Value> {
        Some(json!([{ "role": "user", "text": format!("history of {id}") }]))
    }
}

struct RichRig {
    _temp: tempfile::TempDir,
    root: PathBuf,
    files: RemoteFiles,
    remote: Arc<Remote>,
    runner: Arc<Rich>,
    cookie: String,
}

fn rich() -> RichRig {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("projects");
    std::fs::create_dir_all(root.join("app")).unwrap();
    // SAFETY: the one test that reads it sets it first and no other thread uses it.
    unsafe { std::env::set_var("RICH_ROOT", &root) };
    let files = RemoteFiles {
        dir: base.join("remote"),
    };
    let runner = Arc::new(Rich::default());
    let remote = Remote::new(
        files.clone(),
        Config {
            bind: "127.0.0.1".into(),
            roots: vec![root.clone()],
            accounts: vec![AccountChoice {
                id: "acc-1".into(),
                name: "Personal".into(),
            }],
            notify: None,
        },
        runner.clone(),
        Arc::new(|| 5),
    );
    let code = files.new_pairing(0).unwrap();
    let body = json!({ "code": code, "name": "Phone" }).to_string();
    let paired = remote.handle(&Incoming {
        method: "POST",
        path: "/api/pair",
        host: Some("localhost"),
        origin: None,
        cookie: None,
        marker: true,
        body: &body,
    });
    let cookie = paired
        .cookie
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    RichRig {
        _temp: temp,
        root,
        files,
        remote,
        runner,
        cookie,
    }
}

impl RichRig {
    fn send(&self, method: &str, path: &str, body: Value) -> Reply {
        self.remote.handle(&Incoming {
            method,
            path,
            host: Some("localhost"),
            origin: None,
            cookie: Some(&self.cookie),
            marker: method == "POST",
            body: &body.to_string(),
        })
    }
    fn idle(&self, id: &str) -> Value {
        for _ in 0..500 {
            let session = json_of(&self.send("GET", &format!("/api/sessions/{id}"), json!(null)));
            if session["running"] == false {
                return session;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the session never finished");
    }
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

#[test]
fn a_working_session_shows_what_the_agent_does_and_the_question_it_asks() {
    let r = rich();
    r.runner.hold.store(true, Ordering::SeqCst);
    let made = r.send("POST", "/api/sessions", json!({ "agent": "claude", "account": "Personal", "folder": r.root, "prompt": "Run the tests.", "model": "opus" }));
    assert_eq!(made.status, 200, "{}", made.body);
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    let request = loop {
        if let Some(request) = r.runner.last.lock().unwrap().clone() {
            break request;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(request.model.as_deref(), Some("opus"));
    let asks = request.approval_dir.clone().unwrap();
    assert!(asks.starts_with(&r.files.dir));
    let shown = json_of(&r.send("GET", &format!("/api/sessions/{id}"), json!(null)));
    assert_eq!(
        shown["live"],
        json!([{ "kind": "tool", "text": "Bash cargo test" }, { "kind": "text", "text": "Running." }])
    );
    assert_eq!(shown["approval"], Value::Null);
    // The approver leaves a question; the device sees it and answers.
    std::fs::write(
        asks.join("q1.request.json"),
        json!({ "tool": "Bash", "detail": "cargo test" }).to_string(),
    )
    .unwrap();
    let shown = json_of(&r.send("GET", &format!("/api/sessions/{id}"), json!(null)));
    assert_eq!(
        shown["approval"],
        json!({ "tool": "Bash", "detail": "cargo test", "id": "q1" })
    );
    assert_eq!(
        r.send(
            "POST",
            &format!("/api/sessions/{id}/approve"),
            json!({ "id": "../x", "allow": true })
        )
        .status,
        404
    );
    assert_eq!(
        r.send(
            "POST",
            &format!("/api/sessions/{id}/approve"),
            json!({ "id": "q2", "allow": true })
        )
        .status,
        404
    );
    assert_eq!(
        r.send(
            "POST",
            &format!("/api/sessions/{id}/approve"),
            json!({ "id": "q1", "allow": true })
        )
        .status,
        200
    );
    assert_eq!(
        std::fs::read_to_string(asks.join("q1.decision")).unwrap(),
        "allow"
    );
    let shown = json_of(&r.send("GET", &format!("/api/sessions/{id}"), json!(null)));
    assert_eq!(shown["approval"], Value::Null);
    r.runner.hold.store(false, Ordering::SeqCst);
    let done = r.idle(&id);
    assert!(done.get("live").is_none());
    assert!(!asks.exists());
    assert_eq!(
        r.send(
            "POST",
            "/api/sessions",
            json!({ "agent": "codex", "folder": r.root, "prompt": "x", "model": "--oss" })
        )
        .status,
        400
    );
}

#[test]
fn attached_images_are_checked_saved_privately_and_handed_to_the_agent() {
    let r = rich();
    let start = |agent: &str, images: Value| {
        r.send(
            "POST",
            "/api/sessions",
            json!({ "agent": agent, "folder": r.root, "prompt": "Look.", "images": images }),
        )
    };
    assert_eq!(
        start(
            "codex",
            json!([{ "name": "x.png", "data": "bm90IGFuIGltYWdl" }])
        )
        .status,
        400
    );
    assert_eq!(start("codex", json!([{ "data": PNG }, { "data": PNG }, { "data": PNG }, { "data": PNG }, { "data": PNG }])).status, 400);
    assert!(r.runner.last.lock().unwrap().is_none());
    let made = start("codex", json!([{ "name": "../../evil.sh", "data": PNG }]));
    assert_eq!(made.status, 200, "{}", made.body);
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    r.idle(&id);
    let request = r.runner.last.lock().unwrap().clone().unwrap();
    assert_eq!(request.task, "Look.");
    let image = PathBuf::from(&request.images[0]);
    assert!(
        image.starts_with(r.files.dir.join("uploads").join(&id)),
        "{image:?}"
    );
    assert_eq!(image.extension().unwrap(), "png");
    // The image was there for the turn and is removed once it is over.
    assert!(!image.exists());
    // Antigravity is handed the image too, and its words are left as they are.
    let made = start("antigravity", json!([{ "data": PNG }]));
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    r.idle(&id);
    let request = r.runner.last.lock().unwrap().clone().unwrap();
    assert_eq!(request.task, "Look.");
    assert_eq!(request.images.len(), 1);
    assert!(request.extra_dirs.is_empty());
    // Claude Code has no way to take an image: it is told where it is and may read there.
    let made = r.send("POST", "/api/sessions", json!({ "agent": "claude", "account": "Personal", "folder": r.root, "prompt": "Look.", "images": [{ "data": PNG }] }));
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    r.idle(&id);
    let request = r.runner.last.lock().unwrap().clone().unwrap();
    assert!(request.images.is_empty());
    assert!(
        request.task.starts_with("Look.\n\nAttached images:\n"),
        "{}",
        request.task
    );
    assert_eq!(
        request.extra_dirs,
        vec![r.files.dir.join("uploads").join(&id)]
    );
}

#[test]
fn the_computer_s_own_sessions_in_an_open_folder_can_be_read_and_continued() {
    let r = rich();
    let models = json_of(&r.send("GET", "/api/models", json!(null)));
    assert_eq!(
        models,
        json!({ "claude": [{ "id": "opus", "name": "Opus" }] })
    );
    let listed = json_of(&r.send("GET", "/api/desktop", json!(null)));
    let app = r.root.join("app").to_string_lossy().into_owned();
    assert_eq!(
        listed["sessions"],
        json!([{ "id": "11111111-1111-4111-8111-111111111111", "folder": app, "title": "Fix login", "updatedAt": "2026-12-07T10:00:00Z", "account": "Personal", "agent": "claude" }])
    );
    let read = |id: &str, account: &str| {
        r.send(
            "POST",
            "/api/desktop/transcript",
            json!({ "id": id, "account": account }),
        )
    };
    assert_eq!(
        json_of(&read("11111111-1111-4111-8111-111111111111", "Personal"))["messages"][0]["text"],
        "history of 11111111-1111-4111-8111-111111111111"
    );
    assert_eq!(
        read("22222222-2222-4222-8222-222222222222", "Personal").status,
        404
    );
    assert_eq!(
        read("11111111-1111-4111-8111-111111111111", "Work").status,
        404
    );
    let go = |resume: &str| {
        r.send("POST", "/api/sessions", json!({ "agent": "claude", "account": "Personal", "resume": resume, "prompt": "Carry on." }))
    };
    assert_eq!(go("22222222-2222-4222-8222-222222222222").status, 404);
    let made = go("11111111-1111-4111-8111-111111111111");
    assert_eq!(made.status, 200, "{}", made.body);
    let made = json_of(&made);
    assert_eq!(made["title"], "Fix login");
    assert_eq!(made["folder"], app);
    r.idle(made["id"].as_str().unwrap());
    let request = r.runner.last.lock().unwrap().clone().unwrap();
    assert_eq!(
        request.resume.as_deref(),
        Some("11111111-1111-4111-8111-111111111111")
    );
    assert_eq!(request.cwd, r.root.join("app"));
}

#[test]
fn a_session_s_folder_shows_what_git_says_changed_and_the_page_can_go_on_a_home_screen() {
    let r = rich();
    let app = r.root.join("app");
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git")
            .arg("-C")
            .arg(&app)
            .args(args)
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&done.stderr)
        );
    };
    let made = r.send(
        "POST",
        "/api/sessions",
        json!({ "agent": "codex", "folder": app, "prompt": "x" }),
    );
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    r.idle(&id);
    let changes = |id: &str| r.send("GET", &format!("/api/sessions/{id}/changes"), json!(null));
    assert_eq!(json_of(&changes(&id)), json!({ "repository": false }));
    git(&["init", "-q"]);
    std::fs::write(app.join("a.txt"), "one\n").unwrap();
    git(&["add", "a.txt"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "-q",
        "-m",
        "first",
    ]);
    std::fs::write(app.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(app.join("new.txt"), "x").unwrap();
    let shown = json_of(&changes(&id));
    assert_eq!(shown["repository"], true);
    assert_eq!(shown["status"], " M a.txt\n?? new.txt\n");
    assert!(shown["diff"].as_str().unwrap().contains("+two"), "{shown}");
    assert_eq!(shown["truncated"], false);
    assert_eq!(changes("nope").status, 404);

    let manifest = r.remote.handle(&Incoming {
        method: "GET",
        path: "/manifest.webmanifest",
        host: Some("localhost"),
        origin: None,
        cookie: None,
        marker: false,
        body: "",
    });
    assert_eq!(manifest.content_type, "application/manifest+json");
    assert_eq!(json_of(&manifest)["display"], "standalone");
}

#[test]
fn the_login_item_runs_the_server_with_the_options_it_was_installed_with() {
    let plist = relay_cli::commands::remote::agent_plist(
        "/Users/a b/relay",
        &[
            "--host".into(),
            "100.1.2.3".into(),
            "--accounts".into(),
            "Me & <Work>".into(),
        ],
        "/data/remote/server.log",
        "/opt/homebrew/bin:/usr/bin",
    );
    for line in [
        "<string>app.relay.remote</string>",
        "    <string>/Users/a b/relay</string>\n    <string>remote</string>\n    <string>start</string>\n    <string>--yes</string>\n    <string>--host</string>\n    <string>100.1.2.3</string>",
        "<string>Me &amp; &lt;Work&gt;</string>",
        "<key>KeepAlive</key>\n  <true/>",
        "<string>/data/remote/server.log</string>",
        "<string>/opt/homebrew/bin:/usr/bin</string>",
    ] {
        assert!(plist.contains(line), "{line} in\n{plist}");
    }
}

#[test]
fn codex_and_antigravity_conversations_in_an_open_folder_are_listed_read_and_continued() {
    struct Others(Mutex<Option<relay_cli::delegate::Request>>, PathBuf);
    impl TurnRunner for Others {
        fn run(&self, turn: &Turn) -> Value {
            *self.0.lock().unwrap() = Some(turn.request.clone());
            json!({ "ok": true, "session": "thread-1", "response": "on it" })
        }
        fn limits(&self) -> Result<Value, String> {
            Ok(json!({}))
        }
        fn agent_sessions(&self) -> Vec<Value> {
            vec![
                json!({ "agent": "codex", "id": "thread-1", "folder": self.1.join("app"), "title": "Refactor", "updatedAt": "2026-12-07T09:00:00Z" }),
                json!({ "agent": "antigravity", "id": "conv-1", "folder": "/not/open", "title": "Elsewhere", "updatedAt": "2026-12-07T08:00:00Z" }),
                json!({ "agent": "antigravity", "id": "conv-2", "folder": "", "title": "No folder", "updatedAt": "" }),
            ]
        }
        fn agent_transcript(&self, agent: relay_cli::delegate::Agent, id: &str) -> Option<Value> {
            Some(json!([{ "role": "user", "text": format!("{} {id}", agent.as_str()) }]))
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("projects");
    std::fs::create_dir_all(root.join("app")).unwrap();
    let files = RemoteFiles {
        dir: base.join("remote"),
    };
    let runner = Arc::new(Others(Mutex::new(None), root.clone()));
    let remote = Remote::new(
        files.clone(),
        Config {
            bind: "127.0.0.1".into(),
            roots: vec![root.clone()],
            accounts: Vec::new(),
            notify: None,
        },
        runner.clone(),
        Arc::new(|| 5),
    );
    let code = files.new_pairing(0).unwrap();
    let body = json!({ "code": code, "name": "Phone" }).to_string();
    let paired = remote.handle(&Incoming {
        method: "POST",
        path: "/api/pair",
        host: Some("localhost"),
        origin: None,
        cookie: None,
        marker: true,
        body: &body,
    });
    let cookie = paired
        .cookie
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let send = |method: &str, path: &str, body: Value| {
        remote.handle(&Incoming {
            method,
            path,
            host: Some("localhost"),
            origin: None,
            cookie: Some(&cookie),
            marker: method == "POST",
            body: &body.to_string(),
        })
    };
    let app = root.join("app").to_string_lossy().into_owned();
    let listed = json_of(&send("GET", "/api/desktop", json!(null)));
    assert_eq!(
        listed["sessions"],
        json!([{ "agent": "codex", "id": "thread-1", "folder": app, "title": "Refactor", "updatedAt": "2026-12-07T09:00:00Z" }])
    );
    let read = |agent: &str, id: &str| {
        send(
            "POST",
            "/api/desktop/transcript",
            json!({ "agent": agent, "id": id }),
        )
    };
    assert_eq!(
        json_of(&read("codex", "thread-1"))["messages"][0]["text"],
        "codex thread-1"
    );
    assert_eq!(read("antigravity", "conv-1").status, 404);
    assert_eq!(read("antigravity", "thread-1").status, 404);
    let go = |agent: &str, id: &str| {
        send(
            "POST",
            "/api/sessions",
            json!({ "agent": agent, "resume": id, "prompt": "Go on." }),
        )
    };
    assert_eq!(go("antigravity", "conv-1").status, 404);
    assert_eq!(go("antigravity", "thread-1").status, 404);
    let made = go("codex", "thread-1");
    assert_eq!(made.status, 200, "{}", made.body);
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    for _ in 0..500 {
        if json_of(&send("GET", &format!("/api/sessions/{id}"), json!(null)))["running"] == false {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let request = runner.0.lock().unwrap().clone().unwrap();
    assert_eq!(request.resume.as_deref(), Some("thread-1"));
    assert_eq!(request.cwd, root.join("app"));
    // Once continued from a device it is one of the device's sessions, not listed twice.
    assert_eq!(
        json_of(&send("GET", "/api/desktop", json!(null)))["sessions"],
        json!([])
    );
    let strings = remote.handle(&Incoming {
        method: "GET",
        path: "/strings/tr",
        host: Some("localhost"),
        origin: None,
        cookie: None,
        marker: false,
        body: "",
    });
    assert_eq!(strings.status, 200);
    assert!(
        serde_json::from_str::<Value>(&strings.body)
            .unwrap()
            .is_object()
    );
}

#[test]
fn changes_never_run_what_a_repository_s_own_settings_name_and_never_look_above_the_folder() {
    let r = rich();
    let app = r.root.join("app");
    let git = |dir: &std::path::Path, args: &[&str]| {
        let done = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&done.stderr)
        );
    };
    // The folder above is a repository; the session's folder is not one itself.
    git(&r.root, &["init", "-q"]);
    std::fs::write(r.root.join("secret.txt"), "above").unwrap();
    let made = r.send(
        "POST",
        "/api/sessions",
        json!({ "agent": "codex", "folder": app, "prompt": "x" }),
    );
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    r.idle(&id);
    let changes = || json_of(&r.send("GET", &format!("/api/sessions/{id}/changes"), json!(null)));
    assert_eq!(changes(), json!({ "repository": false }));

    git(&app, &["init", "-q"]);
    std::fs::write(app.join("a.txt"), "one\n").unwrap();
    git(&app, &["add", "a.txt"]);
    git(
        &app,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "-m",
            "first",
        ],
    );
    std::fs::write(app.join("a.txt"), "two\n").unwrap();
    assert_eq!(changes()["status"], " M a.txt\n");
    // A filter the repository names would be run by git to read the change.
    let proof = r.root.join("ran");
    git(
        &app,
        &[
            "config",
            "filter.x.clean",
            &format!("touch {}; cat", proof.display()),
        ],
    );
    std::fs::write(app.join(".gitattributes"), "* filter=x\n").unwrap();
    assert_eq!(changes(), json!({ "repository": true, "hidden": true }));
    assert!(!proof.exists(), "the repository's filter was run");
}

#[test]
fn hidden_folders_are_not_opened_and_the_oldest_question_is_the_one_shown() {
    let r = rich();
    std::fs::create_dir_all(r.root.join(".git")).unwrap();
    let hidden = r.send(
        "POST",
        "/api/sessions",
        json!({ "agent": "codex", "folder": r.root.join(".git"), "prompt": "x" }),
    );
    assert_eq!(hidden.status, 400);

    r.runner.hold.store(true, Ordering::SeqCst);
    let made = r.send(
        "POST",
        "/api/sessions",
        json!({ "agent": "codex", "folder": r.root, "prompt": "x" }),
    );
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    let asks = loop {
        if let Some(request) = r.runner.last.lock().unwrap().clone() {
            break request.approval_dir.unwrap();
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    // The first question has the later name; it is still the one shown.
    std::fs::write(
        asks.join("zzz.request.json"),
        json!({ "tool": "Shell", "detail": "first" }).to_string(),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    std::fs::write(
        asks.join("aaa.request.json"),
        json!({ "tool": "Shell", "detail": "second" }).to_string(),
    )
    .unwrap();
    let shown = json_of(&r.send("GET", &format!("/api/sessions/{id}"), json!(null)));
    assert_eq!(shown["approval"]["detail"], "first");
    r.runner.hold.store(false, Ordering::SeqCst);
    r.idle(&id);
    // A message for a session that is not there saves nothing.
    let lost = r.send(
        "POST",
        "/api/sessions/nope/messages",
        json!({ "prompt": "x", "images": [{ "data": PNG }] }),
    );
    assert_eq!(lost.status, 404);
    assert!(!r.files.dir.join("uploads/nope").exists());
    // An image is gone once its turn is over.
    assert!(!r.files.dir.join("uploads").join(&id).exists());
}

#[test]
fn a_session_at_rest_can_be_removed_from_the_list_and_a_working_one_cannot() {
    let r = rig(Vec::new());
    let cookie = r.paired();
    r.runner.hold.store(true, Ordering::SeqCst);
    let made = r.send(
        "POST",
        "/api/sessions",
        Some(&cookie),
        json!({ "agent": "codex", "folder": r.root, "prompt": "long job" }),
    );
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    let remove = |cookie: Option<&str>| {
        r.send(
            "POST",
            &format!("/api/sessions/{id}/remove"),
            cookie,
            json!({}),
        )
    };
    assert_eq!(remove(Some(&cookie)).status, 409);
    // Without a pairing nothing is removed.
    assert_eq!(remove(None).status, 401);
    r.runner.hold.store(false, Ordering::SeqCst);
    r.wait_idle(&cookie, &id);
    assert_eq!(remove(Some(&cookie)).status, 200);
    let state = json_of(&r.send("GET", "/api/state", Some(&cookie), Value::Null));
    assert_eq!(state["sessions"], json!([]));
    assert_eq!(remove(Some(&cookie)).status, 404);
}

#[test]
fn an_answer_keeps_what_the_agent_did_and_a_message_can_change_how_the_session_goes_on() {
    let r = rich();
    let start = |body: Value| r.send("POST", "/api/sessions", body);
    let refused =
        start(json!({ "agent": "codex", "folder": r.root, "prompt": "Go.", "effort": "--high" }));
    assert_eq!(refused.status, 400);
    let made = start(json!({
        "agent": "codex", "folder": r.root, "prompt": "Go.", "model": "gpt-a", "effort": "high",
    }));
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    let done = r.idle(&id);
    // The steps stay with the answer; the words it was writing last are the answer itself.
    assert_eq!(
        done["messages"][1]["steps"],
        json!([{ "kind": "tool", "text": "Bash cargo test" }])
    );
    let last = || r.runner.last.lock().unwrap().clone().unwrap();
    assert_eq!(last().model.as_deref(), Some("gpt-a"));
    assert_eq!(last().effort.as_deref(), Some("high"));
    assert!(!last().read_only);

    let state = json_of(&r.send("GET", "/api/state", json!(null)));
    let listed = &state["sessions"][0];
    assert_eq!(listed["model"], "gpt-a");
    assert_eq!(listed["effort"], "high");
    assert_eq!(listed["failed"], false);
    assert_eq!(listed["waiting"], false);
    assert!(state.get("models").is_none());

    // A message names another effort, no model and no file changes: the turn runs so.
    let more = |body: Value| r.send("POST", &format!("/api/sessions/{id}/messages"), body);
    let sent = more(json!({ "prompt": "More.", "model": "", "effort": "low", "readOnly": true }));
    assert_eq!(sent.status, 200);
    r.idle(&id);
    assert_eq!(last().model, None);
    assert_eq!(last().effort.as_deref(), Some("low"));
    assert!(last().read_only);
    // One that names nothing leaves the session as it was.
    assert_eq!(more(json!({ "prompt": "Again." })).status, 200);
    r.idle(&id);
    assert_eq!(last().effort.as_deref(), Some("low"));
    assert!(last().read_only);
    assert_eq!(more(json!({ "prompt": "No.", "model": "-rf" })).status, 400);
}

#[test]
fn a_session_runs_with_the_access_chosen_and_only_one_its_agent_offers() {
    let r = rich();
    let start = |agent: &str, access: &str| {
        r.send(
            "POST",
            "/api/sessions",
            json!({ "agent": agent, "folder": r.root, "prompt": "Go.", "access": access }),
        )
    };
    let state = json_of(&r.send("GET", "/api/state", json!(null)));
    assert_eq!(
        state["access"]["claude"],
        json!(["read", "ask", "edit", "auto", "full", "refuse"])
    );
    assert_eq!(
        state["access"]["codex"],
        json!(["read", "ask", "edit", "auto", "full"])
    );
    assert_eq!(start("codex", "refuse").status, 400);
    assert_eq!(start("codex", "everything").status, 400);
    assert!(r.runner.last.lock().unwrap().is_none());

    let made = start("codex", "full");
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    r.idle(&id);
    let last = || r.runner.last.lock().unwrap().clone().unwrap();
    assert_eq!(last().access, Some(relay_cli::delegate::Access::Full));
    assert!(!last().read_only);
    assert!(last().approval_dir.is_some());
    let state = json_of(&r.send("GET", "/api/state", json!(null)));
    assert_eq!(state["sessions"][0]["access"], "full");

    // A message may make the session read only, and then ask first.
    let more = |body: Value| r.send("POST", &format!("/api/sessions/{id}/messages"), body);
    assert_eq!(
        more(json!({ "prompt": "Look.", "access": "read" })).status,
        200
    );
    r.idle(&id);
    assert!(last().read_only);
    assert_eq!(last().access, None);
    assert!(last().approval_dir.is_none());
    assert_eq!(
        more(json!({ "prompt": "Fix.", "access": "ask" })).status,
        200
    );
    r.idle(&id);
    assert!(!last().read_only);
    assert_eq!(last().access, Some(relay_cli::delegate::Access::Ask));
    assert_eq!(
        more(json!({ "prompt": "No.", "access": "refuse" })).status,
        400
    );
}

#[test]
fn a_signed_out_account_is_signed_in_again_from_the_device_with_the_code_its_page_shows() {
    let r = rig(vec![AccountChoice {
        id: "acc-1".into(),
        name: "Personal".into(),
    }]);
    let cookie = r.paired();
    let post = |path: &str, cookie: Option<&str>, body: Value| r.send("POST", path, cookie, body);
    assert_eq!(
        post("/api/sign-in", None, json!({ "account": "Personal" })).status,
        401
    );
    assert_eq!(
        post("/api/sign-in", Some(&cookie), json!({ "account": "Work" })).status,
        403
    );

    // A turn that found the account signed out says so on its message.
    let made = post(
        "/api/sessions",
        Some(&cookie),
        json!({ "agent": "claude", "account": "Personal", "folder": r.root, "prompt": "Sign me out." }),
    );
    let id = json_of(&made)["id"].as_str().unwrap().to_string();
    let done = r.wait_idle(&cookie, &id);
    assert_eq!(done["messages"][1]["role"], "error");
    assert_eq!(done["messages"][1]["sign_in"], true);

    // The page to open; asked again while it waits, the same page.
    let started = json_of(&post(
        "/api/sign-in",
        Some(&cookie),
        json!({ "account": "Personal", "lang": "tr" }),
    ));
    assert_eq!(started["url"], "https://claude.ai/oauth/authorize?acc-1-1");
    let again = json_of(&post(
        "/api/sign-in",
        Some(&cookie),
        json!({ "account": "Personal", "lang": "tr" }),
    ));
    assert_eq!(again["url"], started["url"]);
    assert_eq!(
        *r.runner.sign_ins.lock().unwrap(),
        [("Personal".to_string(), "tr".to_string())]
    );

    let code = |code: &str| {
        post(
            "/api/sign-in/code",
            Some(&cookie),
            json!({ "account": "Personal", "code": code }),
        )
    };
    // What is not one printable word never reaches the CLI, and the sign-in still waits.
    assert_eq!(code("good#1\nmore").status, 400);
    assert_eq!(code("").status, 400);
    // A wrong code ends it: the CLI said no.
    let wrong = code("wrong");
    assert_eq!(wrong.status, 400);
    assert_eq!(json_of(&wrong)["error"], "Wrong code.");
    assert_eq!(code("good#1").status, 409);

    // A new sign-in, finished with the right code.
    let started = json_of(&post(
        "/api/sign-in",
        Some(&cookie),
        json!({ "account": "Personal" }),
    ));
    assert_eq!(started["url"], "https://claude.ai/oauth/authorize?acc-1-2");
    assert_eq!(r.runner.sign_ins.lock().unwrap()[1].1, "en");
    let finished = code("good#1");
    assert_eq!(finished.status, 200);
    assert_eq!(json_of(&finished)["message"], "Signed in.");

    // One left waiting too long has ended.
    post(
        "/api/sign-in",
        Some(&cookie),
        json!({ "account": "Personal" }),
    );
    r.now.fetch_add(10 * 60 * 1000, Ordering::SeqCst);
    assert_eq!(code("good#1").status, 409);
    let fresh = json_of(&post(
        "/api/sign-in",
        Some(&cookie),
        json!({ "account": "Personal" }),
    ));
    assert_eq!(fresh["url"], "https://claude.ai/oauth/authorize?acc-1-4");
}
