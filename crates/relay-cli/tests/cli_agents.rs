//! `relay __agents` as an agent's CLI runs it: a process of its own over stdin and stdout, with
//! the engine's side of its folder played here.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use relay_agents::calls::{self, Call, CallFolder, DIR_ENV, HOST_PID_ENV, Offer};
use serde_json::{Value, json};

struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Server {
    fn start(folder: &CallFolder) -> Server {
        let mut child = Command::new(env!("CARGO_BIN_EXE_relay"))
            .arg("__agents")
            .env(DIR_ENV, folder.path())
            .env(HOST_PID_ENV, std::process::id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Server {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }

    fn say(&mut self, message: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{message}").unwrap();
    }

    fn heard(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn ends(&mut self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.child.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        false
    }
}

fn next_call(folder: &CallFolder) -> (String, Call) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(call) = calls::arrived(folder.path()).calls.pop() {
            return (call.0, call.1.unwrap());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no call came");
}

#[test]
fn it_offers_what_the_engine_left_and_passes_calls_on() {
    let runs = tempfile::tempdir().unwrap();
    let folder = CallFolder::new(runs.path(), "one");
    let tools = vec![json!({ "name": "delegate", "inputSchema": { "type": "object" } })];
    let offer = Offer {
        instructions: "Others can work for you.".into(),
        tools: tools.clone(),
    };
    folder.offer(&offer).unwrap();
    let mut server = Server::start(&folder);
    server.say(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } }));
    assert_eq!(
        server.heard()["result"]["instructions"],
        "Others can work for you."
    );
    server.say(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    assert_eq!(server.heard()["result"]["tools"], json!(tools));

    let ask = |id: u32| json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": "delegate", "arguments": { "to": "codex" } } });
    server.say(ask(3));
    let (id, call) = next_call(&folder);
    assert_eq!(
        (call.tool.as_str(), &call.arguments["to"]),
        ("delegate", &json!("codex"))
    );
    calls::answer(folder.path(), &id, &Ok(json!({ "status": "finished" })));
    let answered = server.heard();
    assert_eq!(answered["id"], 3);
    assert_eq!(
        answered["result"]["structuredContent"]["status"],
        "finished"
    );

    // What the engine refuses is the agent's to read.
    server.say(ask(4));
    let (id, _) = next_call(&folder);
    calls::answer(folder.path(), &id, &Err("Not now.".into()));
    let refused = server.heard();
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(refused["result"]["content"][0]["text"], "Not now.");

    // A call its agent gives up is taken back.
    server.say(ask(5));
    let (id, _) = next_call(&folder);
    server.say(json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 5 } }));
    let deadline = Instant::now() + Duration::from_secs(5);
    while calls::arrived(folder.path()).cancelled != [id.clone()] {
        assert!(Instant::now() < deadline, "the cancel never came");
        std::thread::sleep(Duration::from_millis(5));
    }

    // It ends with its agent, also while a call waits.
    server.say(ask(6));
    next_call(&folder);
    drop(server.stdin.take());
    assert!(server.ends());
}

#[test]
fn without_an_engine_it_offers_nothing_and_answers_at_once() {
    let runs = tempfile::tempdir().unwrap();
    let folder = CallFolder::new(runs.path(), "one");
    let mut server = Server::start(&folder);
    drop(folder);
    server.say(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }));
    assert!(server.heard()["result"].get("instructions").is_none());
    server.say(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    assert_eq!(server.heard()["result"]["tools"], json!([]));
    server.say(json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "delegate" } }));
    assert_eq!(server.heard()["result"]["isError"], true);
    drop(server.stdin.take());
    assert!(server.ends());
}
