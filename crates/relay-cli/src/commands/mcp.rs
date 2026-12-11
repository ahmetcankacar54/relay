//! `relay mcp`: Relay's tools for a coding agent, over the Model Context Protocol on stdin and
//! stdout. `limits` reads what `relay usage` reads; `delegate` hands a task to Codex or
//! Antigravity through that vendor's own CLI.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::CommandRun;
use crate::args::parse_command;
use crate::delegate::{Delegates, Request};
use crate::errors::CliResult;
use crate::io::exit;
use crate::mcp::{Tools, serve};

use super::usage::{UsageReading, open_usage, usage_with};

/// The longest one `delegate_result` call waits before answering "running".
const MAX_WAIT: Duration = Duration::from_secs(600);

pub struct RelayTools<'a> {
    run: &'a CommandRun<'a>,
    delegates: Arc<Delegates>,
    /// The usage reader, opened by the first `limits` call and kept for the server's life.
    reading: Mutex<Option<Arc<UsageReading>>>,
}

impl<'a> RelayTools<'a> {
    pub fn new(run: &'a CommandRun<'a>) -> RelayTools<'a> {
        RelayTools {
            run,
            delegates: Delegates::new(run.io.env.clone()),
            reading: Mutex::new(None),
        }
    }

    /// The delegates this server runs.
    pub fn delegates(&self) -> &Arc<Delegates> {
        &self.delegates
    }

    /// `relay usage --json` and the Antigravity CLI's own account. One usage reader serves
    /// every call, so its spacing of reads per account, its backoff after a failure and a
    /// server's Retry-After hold between calls: a call too soon after another gets what was
    /// read last.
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
        let kept = self
            .reading
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let reading = match kept {
            Some(reading) => reading,
            None => {
                let opened = Arc::new(open_usage(&run).map_err(|e| e.message())?);
                let mut slot = self.reading.lock().unwrap_or_else(|e| e.into_inner());
                // Two first calls at once: the one kept first is the one both use.
                Arc::clone(slot.get_or_insert(opened))
            }
        };
        usage_with(&run, &reading).map_err(|e| e.message())?;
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
                "description": "Usage limits of every account saved in Relay (Claude and Codex: 5-hour and weekly percent used, with reset times) and the remaining quota of the account signed in to the Antigravity CLI. Each account is read at most once a minute; a call sooner gets the last reading.",
                "inputSchema": { "type": "object", "properties": {} },
            }),
            json!({
                "name": "delegate",
                "description": "Hand one task to Codex or Antigravity through that vendor's own CLI, on the sign-in the CLI already has. The task text is passed on unchanged, so write it in plain language as a complete brief. Returns the delegate's answer, its session id (pass it as `resume` for a follow-up) and the files it produced. `ok` is false when the delegate was refused a permission or did not finish; the session id is given then too when it is known. Codex and Antigravity can generate images; Antigravity can watch a video with its sound when given the file's absolute path; neither generates video or audio.",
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
        self.call_cancellable(name, arguments, Arc::new(AtomicBool::new(false)))
    }

    fn call_cancellable(
        &self,
        name: &str,
        arguments: &Value,
        cancel: Arc<AtomicBool>,
    ) -> Result<Value, String> {
        match name {
            "limits" => self.limits(),
            "delegate" => {
                let mut request = Request::from_arguments(arguments)?;
                if arguments.get("background").and_then(Value::as_bool) == Some(true) {
                    let job = self.delegates.start(request);
                    return Ok(json!({ "job": job, "status": "running" }));
                }
                // A delegate the client cancels is stopped.
                request.cancel = Some(cancel);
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
    // Claude Code ends a stdio server with SIGINT, then SIGTERM and SIGKILL within half a
    // second, and closes its input first only on Windows. Each delegate runs in a process
    // group of its own and would outlive this one: they are all ended here, at once, before
    // the server exits with the signal's code.
    let delegates = Arc::clone(tools.delegates());
    run.io.signal(Some(Arc::new(move |signal| {
        delegates.end_now();
        std::process::exit(128 + signal.number());
    })));
    let write = |line: &str| run.io.out(line);
    serve(std::io::stdin().lock(), &write, &tools);
    run.io.signal(None);
    Ok(exit::OK)
}
