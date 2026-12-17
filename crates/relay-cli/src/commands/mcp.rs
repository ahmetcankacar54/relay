//! `relay mcp`: Relay's tools for a coding agent, over the Model Context Protocol on stdin and
//! stdout. `limits` reads what `relay usage` reads; `delegate` hands a task to Codex or
//! Antigravity through that vendor's own CLI.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::CommandRun;
use crate::args::parse_command;
use crate::delegate::{Delegates, Request};
use crate::errors::CliResult;
use crate::io::exit;
use crate::mcp::{Tools, serve};

/// The longest one `delegate_result` call waits before answering "running".
const MAX_WAIT: Duration = Duration::from_secs(600);

pub struct RelayTools<'a> {
    run: &'a CommandRun<'a>,
    delegates: Arc<Delegates>,
}

impl<'a> RelayTools<'a> {
    pub fn new(run: &'a CommandRun<'a>) -> RelayTools<'a> {
        RelayTools {
            run,
            delegates: Delegates::new(run.io.env.clone()),
        }
    }

    /// `relay usage --json`, read again on every call, and the Antigravity CLI's own account.
    fn limits(&self) -> Result<Value, String> {
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let mut io = self.run.io.clone();
        let sink = lines.clone();
        io.stdout = Arc::new(move |line: &str| {
            sink.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(line.to_string());
        });
        io.is_tty = false;
        let argv = ["usage".to_string(), "--json".to_string()];
        let parsed = parse_command(&argv).map_err(|e| e.message)?;
        let run = CommandRun {
            io: &io,
            deps: self.run.deps,
            parsed: &parsed,
            t: self.run.t,
            lang: self.run.lang,
            argv: &argv,
        };
        super::usage::usage(&run).map_err(|e| e.message())?;
        let text = lines.lock().unwrap_or_else(|e| e.into_inner()).join("\n");
        let accounts: Value =
            serde_json::from_str(&text).map_err(|_| "Relay's limits could not be read.")?;
        let mut out = Map::new();
        out.insert("accounts".into(), accounts);
        if let Some(rows) = self.delegates.antigravity_usage() {
            out.insert("antigravityCli".into(), rows);
        }
        Ok(Value::Object(out))
    }
}

impl Tools for RelayTools<'_> {
    fn list(&self) -> Vec<Value> {
        vec![
            json!({
                "name": "limits",
                "description": "Usage limits of every account saved in Relay (Claude and Codex: 5-hour and weekly percent used, with reset times) and the remaining quota of the account signed in to the Antigravity CLI. Read fresh on each call.",
                "inputSchema": { "type": "object", "properties": {} },
            }),
            json!({
                "name": "delegate",
                "description": "Hand one task to Codex or Antigravity through that vendor's own CLI, on the sign-in the CLI already has. The task text is passed on unchanged, so write it in plain language as a complete brief. Returns the delegate's answer, its session id (pass it as `resume` for a follow-up) and the files it produced. `ok` is false when the delegate was refused a permission or did not finish. Codex and Antigravity can generate images; Antigravity can watch a video with its sound when given the file's absolute path; neither generates video or audio.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "to": { "type": "string", "enum": ["codex", "antigravity"] },
                        "task": { "type": "string", "description": "The brief, in plain language." },
                        "cwd": { "type": "string", "description": "Absolute path of the folder the delegate works in." },
                        "out_dir": { "type": "string", "description": "Absolute path where produced files are gathered. Default: cwd." },
                        "resume": { "type": "string", "description": "A session id from an earlier result, to continue that conversation." },
                        "read_only": { "type": "boolean", "description": "The delegate may not change files (reviews, questions)." },
                        "images": { "type": "array", "items": { "type": "string" }, "description": "Absolute paths of images to attach (Codex only)." },
                        "timeout_seconds": { "type": "integer", "description": "Default 900, at most 3600." },
                        "background": { "type": "boolean", "description": "Return a job id at once; ask for the outcome with delegate_result." },
                    },
                    "required": ["to", "task", "cwd"],
                },
            }),
            json!({
                "name": "delegate_result",
                "description": "The outcome of a delegate job started with `background: true`. Waits up to `wait_seconds` (default 60, at most 600) and answers `running` when it has not finished.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "job": { "type": "string" },
                        "wait_seconds": { "type": "integer" },
                    },
                    "required": ["job"],
                },
            }),
        ]
    }

    fn call(&self, name: &str, arguments: &Value) -> Result<Value, String> {
        match name {
            "limits" => self.limits(),
            "delegate" => {
                let request = Request::from_arguments(arguments)?;
                if arguments.get("background").and_then(Value::as_bool) == Some(true) {
                    let job = self.delegates.start(request);
                    return Ok(json!({ "job": job, "status": "running" }));
                }
                Ok(self.delegates.run(&request))
            }
            "delegate_result" => {
                let job = arguments
                    .get("job")
                    .and_then(Value::as_str)
                    .ok_or("`job` is required.")?;
                let wait = arguments
                    .get("wait_seconds")
                    .and_then(Value::as_u64)
                    .map_or(Duration::from_secs(60), Duration::from_secs)
                    .min(MAX_WAIT);
                self.delegates.result(job, wait)
            }
            _ => Err(format!("Relay has no tool called {name}.")),
        }
    }

    fn shutdown(&self) {
        self.delegates.shutdown();
    }
}

pub fn mcp(run: &CommandRun<'_>) -> CliResult<i32> {
    let tools = RelayTools::new(run);
    let write = |line: &str| run.io.out(line);
    serve(std::io::stdin().lock(), &write, &tools);
    Ok(exit::OK)
}
