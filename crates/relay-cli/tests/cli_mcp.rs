//! `relay mcp`: the protocol answers, and delegates run through stand-in `agy` and `codex`
//! scripts that record how they were called.
#![cfg(unix)]

mod common;

use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Options, cli_fixture};
use relay_cli::CommandRun;
use relay_cli::args::parse_command;
use relay_cli::commands::mcp::RelayTools;
use relay_cli::delegate::{Agent, Delegates, Request};
use relay_cli::i18n::{T, pick_lang};
use relay_cli::io::Env;
use relay_cli::mcp::{Tools, handle, serve};
use serde_json::{Value, json};

struct Echo;

impl Tools for Echo {
    fn list(&self) -> Vec<Value> {
        vec![json!({ "name": "echo", "description": "", "inputSchema": { "type": "object" } })]
    }
    fn call(&self, name: &str, arguments: &Value) -> Result<Value, String> {
        match name {
            "echo" => Ok(json!({ "said": arguments["text"] })),
            _ => Err(format!("no tool {name}")),
        }
    }
}

/// A temp home with a `bin` folder of stand-in CLIs first on PATH.
struct Machine {
    _temp: tempfile::TempDir,
    home: PathBuf,
    work: PathBuf,
}

impl Machine {
    fn new() -> Machine {
        let temp = tempfile::Builder::new()
            .prefix("relay-mcp-")
            .tempdir()
            .unwrap();
        let home = temp.path().canonicalize().unwrap();
        let work = home.join("work");
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        Machine {
            _temp: temp,
            home,
            work,
        }
    }
    fn script(&self, name: &str, body: &str) {
        let file = self.home.join("bin").join(name);
        let log = self.home.join(format!("{name}.log"));
        let text = format!(
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> \"{log}\"; done\nprintf 'KEY=%s\\n' \"$ANTHROPIC_API_KEY\" >> \"{log}\"\n{body}\n",
            log = log.display()
        );
        std::fs::write(&file, text).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn log(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(self.home.join(format!("{name}.log")))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
    fn env(&self) -> Env {
        Env::from([
            ("HOME".to_string(), self.home.to_string_lossy().into_owned()),
            (
                "PATH".to_string(),
                format!("{}:/usr/bin:/bin", self.home.join("bin").display()),
            ),
            ("ANTHROPIC_API_KEY".to_string(), "caller-key".to_string()),
        ])
    }
    /// Only the stand-ins: never a CLI installed on the machine running the tests.
    fn delegates(&self) -> Arc<Delegates> {
        Delegates::with_fallback(self.env(), Vec::new())
    }
    fn request(&self, to: Agent, task: &str) -> Request {
        Request {
            to,
            task: task.to_string(),
            cwd: self.work.clone(),
            out: self.work.clone(),
            resume: None,
            read_only: false,
            timeout: Duration::from_secs(20),
            images: Vec::new(),
            cancel: None,
        }
    }
}

fn files(result: &Value) -> Vec<String> {
    result["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap().to_string())
        .collect()
}

fn name_of(path: &str) -> String {
    Path::new(path)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

#[test]
fn the_server_answers_initialize_lists_tools_and_ignores_notifications() {
    let init = handle(
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } }),
        &Echo,
    )
    .unwrap();
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], "relay");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    let unknown = handle(
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": { "protocolVersion": "1999-01-01" } }),
        &Echo,
    )
    .unwrap();
    assert_eq!(
        unknown["result"]["protocolVersion"],
        relay_cli::mcp::PROTOCOL
    );
    assert!(
        handle(
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            &Echo
        )
        .is_none()
    );
    let list = handle(
        &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
        &Echo,
    )
    .unwrap();
    assert_eq!(list["result"]["tools"][0]["name"], "echo");
    let missing = handle(
        &json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/list" }),
        &Echo,
    )
    .unwrap();
    assert_eq!(missing["error"]["code"], -32601);
}

#[test]
fn a_tool_call_answers_with_text_and_structured_content_and_a_failure_is_marked() {
    let input = [
        "not json",
        r#"{"jsonrpc":"2.0","id":"a","method":"tools/call","params":{"name":"echo","arguments":{"text":"hi"}}}"#,
        r#"{"jsonrpc":"2.0","id":"b","method":"tools/call","params":{"name":"nope"}}"#,
        "",
    ]
    .join("\n");
    let lines = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = lines.clone();
    let write = move |line: &str| {
        sink.lock()
            .unwrap()
            .push(serde_json::from_str(line).unwrap())
    };
    serve(Cursor::new(input), &write, &Echo);
    let answers = lines.lock().unwrap().clone();
    assert_eq!(answers.len(), 3);
    let by_id = |id: Value| answers.iter().find(|a| a["id"] == id).unwrap().clone();
    assert_eq!(by_id(Value::Null)["error"]["code"], -32700);
    let ok = by_id(json!("a"));
    assert_eq!(ok["result"]["isError"], false);
    assert_eq!(ok["result"]["structuredContent"]["said"], "hi");
    assert!(
        ok["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("hi")
    );
    let failed = by_id(json!("b"));
    assert_eq!(failed["result"]["isError"], true);
    assert_eq!(failed["result"]["content"][0]["text"], "no tool nope");
}

#[test]
fn antigravity_gets_the_task_unchanged_in_its_sandbox_and_its_image_is_gathered() {
    let m = Machine::new();
    let brain = m.home.join(".gemini/antigravity-cli/brain/conv-1");
    m.script(
        "agy",
        &format!(
            "mkdir -p \"{b}\" && printf 'jpgbytes' > \"{b}/kite.jpg\" && mkdir -p \"{b}/.system_generated\" && printf 'x' > \"{b}/.system_generated/log\"\necho '{{\"conversation_id\":\"conv-1\",\"status\":\"SUCCESS\",\"response\":\"Saved the kite.\"}}'",
            b = brain.display()
        ),
    );
    let task = "Draw a red kite.\nKeep it flat, \"no text\".";
    let result = m.delegates().run(&m.request(Agent::Antigravity, task));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["session"], "conv-1");
    assert_eq!(result["response"], "Saved the kite.");
    assert_eq!(
        files(&result),
        vec![m.work.join("kite.jpg").to_string_lossy().into_owned()]
    );
    assert_eq!(std::fs::read(m.work.join("kite.jpg")).unwrap(), b"jpgbytes");
    let log = m.log("agy").join("\n");
    assert!(
        log.starts_with(&format!("-p\n{task}\n--output-format\njson\n--sandbox\n")),
        "{log}"
    );
    assert!(!log.contains("--mode"), "{log}");
    assert!(!log.contains("dangerously"), "{log}");
    // The caller's API key does not reach the delegate.
    assert!(log.ends_with("KEY="), "{log}");
}

#[test]
fn a_refused_permission_is_reported_as_not_done_even_though_the_cli_exits_with_zero() {
    let m = Machine::new();
    m.script(
        "agy",
        "echo '{\"conversation_id\":\"conv-2\",\"status\":\"SUCCESS\",\"response\":\"\",\"denied_actions\":[{\"action\":\"command\",\"display_name\":\"Bash\"}]}'",
    );
    let mut request = m.request(Agent::Antigravity, "Review it.");
    request.read_only = true;
    request.resume = Some("conv-2".into());
    let result = m.delegates().run(&request);
    assert_eq!(result["ok"], false);
    assert_eq!(result["denied"][0]["action"], "command");
    let log = m.log("agy").join(" ");
    assert!(log.contains("--mode plan"), "{log}");
    assert!(log.contains("--conversation conv-2"), "{log}");
}

#[test]
fn codex_runs_in_its_workspace_sandbox_and_reports_the_last_message_and_new_files() {
    let m = Machine::new();
    // Writes the last message where -o says, an image in its own folder and a file in the cwd.
    let body = format!(
        "while [ $# -gt 0 ]; do [ \"$1\" = \"-o\" ] && last=\"$2\"; shift; done\nprintf 'Wrote slug.py.\\n' > \"$last\"\nprintf 'code' > slug.py\nmkdir -p \"{h}/.codex/generated_images/thread-9\" && printf 'pngbytes' > \"{h}/.codex/generated_images/thread-9/exec-1.png\"\necho '{{\"type\":\"thread.started\",\"thread_id\":\"thread-9\"}}'\necho '{{\"type\":\"turn.completed\"}}'",
        h = m.home.display()
    );
    m.script("codex", &body);
    let old = m.work.join("old.txt");
    std::fs::write(&old, "old").unwrap();
    let past = std::time::SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(past)
        .unwrap();
    let delegates = m.delegates();
    let result = delegates.run(&m.request(Agent::Codex, "Implement slugify."));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["session"], "thread-9");
    assert_eq!(result["response"], "Wrote slug.py.");
    let names: Vec<String> = files(&result).iter().map(|f| name_of(f)).collect();
    assert_eq!(names, vec!["exec-1.png", "slug.py"]);
    let log = m.log("codex").join(" ");
    assert!(
        log.starts_with(&format!(
            "exec -s workspace-write -C {} --skip-git-repo-check --json -o ",
            m.work.display()
        )),
        "{log}"
    );
    assert!(log.contains(" -- Implement slugify."), "{log}");

    std::fs::remove_file(m.home.join("codex.log")).unwrap();
    let mut follow_up = m.request(Agent::Codex, "Which file?");
    follow_up.resume = Some("thread-9".into());
    follow_up.read_only = true;
    let again = delegates.run(&follow_up);
    assert_eq!(again["session"], "thread-9");
    let log = m.log("codex").join(" ");
    assert!(
        log.starts_with(
            "exec resume thread-9 -c sandbox_mode=\"read-only\" --skip-git-repo-check --json -o "
        ),
        "{log}"
    );
}

#[test]
fn a_cli_that_fails_is_missing_or_runs_too_long_gives_an_error_not_a_result() {
    let m = Machine::new();
    let delegates = m.delegates();
    let missing = delegates.run(&m.request(Agent::Codex, "x"));
    assert_eq!(missing["ok"], false);
    assert!(missing["error"].as_str().unwrap().contains("codex"));

    m.script("codex", "echo 'not signed in' >&2\nexit 1");
    let failed = delegates.run(&m.request(Agent::Codex, "x"));
    assert_eq!(failed["ok"], false);
    assert_eq!(failed["error"], "not signed in");

    m.script("codex", "sleep 30");
    let mut late = m.request(Agent::Codex, "x");
    late.timeout = Duration::from_secs(0);
    let stopped = delegates.run(&late);
    assert_eq!(
        stopped["error"],
        "Stopped after 0 seconds without finishing."
    );

    m.script("agy", "sleep 30");
    let mut slow = m.request(Agent::Antigravity, "x");
    slow.timeout = Duration::from_secs(0);
    let started = std::time::Instant::now();
    let delegates = m.delegates();
    let waiter = {
        let delegates = delegates.clone();
        std::thread::spawn(move || delegates.run(&slow))
    };
    // The client going away stops a delegate that is still running.
    std::thread::sleep(Duration::from_millis(300));
    delegates.shutdown();
    let stopped = waiter.join().unwrap();
    assert_eq!(stopped["ok"], false);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_background_job_answers_running_and_then_its_result() {
    let m = Machine::new();
    m.script(
        "agy",
        "sleep 1\necho '{\"conversation_id\":\"conv-3\",\"status\":\"SUCCESS\",\"response\":\"done\"}'",
    );
    let delegates = m.delegates();
    let job = delegates.start(m.request(Agent::Antigravity, "x"));
    let early = delegates.result(&job, Duration::from_millis(0)).unwrap();
    assert_eq!(early["status"], "running");
    let done = delegates.result(&job, Duration::from_secs(15)).unwrap();
    assert_eq!(done["status"], "done");
    assert_eq!(done["result"]["response"], "done");
    assert!(delegates.result("nope", Duration::from_millis(0)).is_err());
}

#[test]
fn a_delegate_call_needs_a_known_agent_a_task_and_an_existing_absolute_folder() {
    let m = Machine::new();
    let cwd = m.work.to_string_lossy().into_owned();
    let bad = |arguments: Value| Request::from_arguments(&arguments).unwrap_err();
    assert!(bad(json!({ "to": "gemini", "task": "x", "cwd": cwd })).contains("`to`"));
    assert!(bad(json!({ "to": "codex", "task": " ", "cwd": cwd })).contains("`task`"));
    assert!(bad(json!({ "to": "codex", "task": "x", "cwd": "relative" })).contains("`cwd`"));
    assert!(
        bad(json!({ "to": "codex", "task": "x", "cwd": cwd, "out_dir": "out" }))
            .contains("`out_dir`")
    );
    // A session id or an image path is never read as a flag or as a way out of a folder.
    for resume in ["--last", "../../x", "-c", "a b"] {
        assert!(
            bad(json!({ "to": "codex", "task": "x", "cwd": cwd, "resume": resume }))
                .contains("`resume`")
        );
    }
    assert!(
        bad(json!({ "to": "codex", "task": "x", "cwd": cwd, "images": ["--oss"] }))
            .contains("`images`")
    );
    let resumed = Request::from_arguments(&json!({
        "to": "codex", "task": "x", "cwd": cwd, "resume": "01a24cf8-aba6-74b0-8b38-db4e20dbe437",
    }))
    .unwrap();
    assert_eq!(
        resumed.resume.as_deref(),
        Some("01a24cf8-aba6-74b0-8b38-db4e20dbe437")
    );
    let request = Request::from_arguments(&json!({
        "to": "antigravity", "task": "x", "cwd": cwd, "timeout_seconds": 999999, "read_only": true,
    }))
    .unwrap();
    assert_eq!(request.to, Agent::Antigravity);
    assert_eq!(request.out, m.work);
    assert_eq!(request.timeout, Duration::from_secs(3600));
    assert!(request.read_only);
}

#[test]
fn the_limits_tool_gives_relay_s_accounts_and_the_antigravity_cli_s_own_quota() {
    let m = Machine::new();
    m.script(
        "agy",
        "printf 'Gemini Models\\tWeekly Limit Remaining\\t96%%\\t2026-12-12T23:31:42Z\\nClaude and GPT models\\tFive Hour Limit Remaining\\tdisabled\\t\\n'",
    );
    let env = m.env();
    let f = cli_fixture(Options {
        env: vec![("HOME", env["HOME"].clone()), ("PATH", env["PATH"].clone())],
        ..Options::default()
    });
    let argv = ["mcp".to_string()];
    let parsed = parse_command(&argv).unwrap();
    let lang = pick_lang(None, &f.io.env);
    let run = CommandRun {
        io: &f.io,
        deps: &f.deps,
        parsed: &parsed,
        t: T(lang),
        lang,
        argv: &argv,
    };
    let tools = RelayTools::new(&run);
    let names: Vec<String> = tools
        .list()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, vec!["limits", "delegate", "delegate_result"]);
    let limits = tools.call("limits", &json!({})).unwrap();
    assert_eq!(limits["accounts"], json!([]));
    assert_eq!(
        limits["antigravityCli"],
        json!([
            { "group": "Gemini Models", "window": "Weekly Limit Remaining", "remaining": "96%", "resetsAt": "2026-12-12T23:31:42Z" },
            { "group": "Claude and GPT models", "window": "Five Hour Limit Remaining", "remaining": "disabled" },
        ])
    );
    // Nothing the tool read was printed to the server's own stdout.
    assert_eq!(f.out(), "");
    assert!(tools.call("switch", &json!({})).is_err());
}

#[test]
fn claude_gets_the_message_after_a_double_dash_so_a_leading_dash_is_not_an_option() {
    let m = Machine::new();
    m.script(
        "claude",
        "echo '{\"result\":\"ok then\",\"session_id\":\"sess-1\",\"is_error\":false}'",
    );
    let mut request = m.request(Agent::Claude, "--help me\n- and this");
    request.read_only = true;
    request.resume = Some("sess-0".into());
    let result = m
        .delegates()
        .claude(&m.home.join("bin/claude"), m.env(), &request);
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["session"], "sess-1");
    let log = m.log("claude").join("\n");
    assert!(
        log.starts_with("-p\n--output-format\njson\n--permission-mode\nplan\n--resume\nsess-0\n--\n--help me\n- and this\n"),
        "{log}"
    );
}

#[test]
fn stopping_a_task_ends_what_the_cli_started_too() {
    let m = Machine::new();
    // A wrapper whose child holds the output pipes, as the vendors' launchers do.
    m.script(
        "codex",
        &format!(
            "(sleep 30; echo late > \"{}\") &\nwait",
            m.home.join("late.txt").display()
        ),
    );
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut request = m.request(Agent::Codex, "x");
    request.cancel = Some(cancel.clone());
    let delegates = m.delegates();
    let started = std::time::Instant::now();
    let waiter = std::thread::spawn(move || delegates.run(&request));
    std::thread::sleep(Duration::from_millis(400));
    cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    let result = waiter.join().unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(result["error"], "Stopped before it finished.");
    let sleeping = std::process::Command::new("pgrep")
        .args([
            "-f",
            &format!("echo late > \"{}", m.home.join("late.txt").display()),
        ])
        .output()
        .unwrap();
    assert!(
        sleeping.stdout.is_empty(),
        "the wrapper's child is still running"
    );
}

#[test]
fn files_written_in_subfolders_are_reported_and_tool_folders_are_not() {
    let m = Machine::new();
    m.script(
        "codex",
        "while [ $# -gt 0 ]; do [ \"$1\" = \"-o\" ] && last=\"$2\"; shift; done\nprintf 'done\\n' > \"$last\"\nmkdir -p src/deep node_modules/x .cache && printf a > src/deep/new.rs && printf b > node_modules/x/i.js && printf c > .cache/t\necho '{\"type\":\"thread.started\",\"thread_id\":\"t1\"}'",
    );
    let result = m.delegates().run(&m.request(Agent::Codex, "x"));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(
        files(&result),
        vec![
            m.work
                .join("src/deep/new.rs")
                .to_string_lossy()
                .into_owned()
        ]
    );
}
