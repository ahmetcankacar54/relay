//! `relay __approver`: the MCP server a remote Claude Code turn asks for permission through
//! (`--permission-prompt-tool`). It leaves each question in the turn's folder, where `relay
//! remote` shows it to the owner's device, and waits there for the answer.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::CommandRun;
use crate::delegate::{APPROVAL_DIR_ENV, APPROVAL_TOOL};
use crate::errors::CliResult;
use crate::io::exit;
use crate::mcp::{Tools, serve};

/// How long a question waits for the owner before the answer is no.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(600);
/// How much of a tool's input the question shows.
const DETAIL: usize = 1500;

pub struct Approver {
    pub dir: Option<PathBuf>,
    pub timeout: Duration,
}

fn deny(message: &str) -> Value {
    Value::String(json!({ "behavior": "deny", "message": message }).to_string())
}

/// What the tool wants to do, in words the owner can judge: a command as it is, anything else
/// as its input.
fn detail(input: &Value) -> String {
    let text = match input.get("command").and_then(Value::as_str) {
        Some(command) => command.to_string(),
        None => serde_json::to_string_pretty(input).unwrap_or_default(),
    };
    text.chars().take(DETAIL).collect()
}

impl Tools for Approver {
    fn list(&self) -> Vec<Value> {
        vec![json!({
            "name": APPROVAL_TOOL,
            "description": "Asks the owner of this computer whether a tool may run.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tool_name": { "type": "string" },
                    "input": { "type": "object" },
                    "tool_use_id": { "type": "string" },
                },
                "required": ["tool_name", "input"],
            },
        })]
    }

    fn call(&self, name: &str, arguments: &Value) -> Result<Value, String> {
        if name != APPROVAL_TOOL {
            return Err(format!("No tool called {name}."));
        }
        let Some(dir) = self.dir.as_ref().filter(|d| d.is_dir()) else {
            return Ok(deny("Nobody can be asked for this permission."));
        };
        let ask = uuid::Uuid::new_v4().simple().to_string();
        let (request, decision) = (
            dir.join(format!("{ask}.request.json")),
            dir.join(format!("{ask}.decision")),
        );
        let question = json!({
            "tool": arguments.get("tool_name").and_then(Value::as_str).unwrap_or_default(),
            "detail": detail(&arguments["input"]),
        });
        if std::fs::write(&request, question.to_string()).is_err() {
            return Ok(deny("The question could not be asked."));
        }
        let deadline = Instant::now() + self.timeout;
        let answer = loop {
            if let Ok(text) = std::fs::read_to_string(&decision) {
                break Some(text);
            }
            // The turn ended or was stopped: its folder is gone.
            if Instant::now() >= deadline || !dir.is_dir() {
                break None;
            }
            std::thread::sleep(Duration::from_millis(250));
        };
        let _ = std::fs::remove_file(&request);
        let _ = std::fs::remove_file(&decision);
        Ok(match answer.as_deref().map(str::trim) {
            Some("allow") => Value::String(json!({ "behavior": "allow" }).to_string()),
            Some(_) => deny("The owner said no from their device."),
            None => deny("The owner did not answer in time."),
        })
    }
}

pub fn approver(run: &CommandRun<'_>) -> CliResult<i32> {
    let tools = Approver {
        dir: run.io.var(APPROVAL_DIR_ENV).map(PathBuf::from),
        timeout: ANSWER_TIMEOUT,
    };
    let write = |line: &str| run.io.out(line);
    serve(std::io::stdin().lock(), &write, &tools);
    Ok(exit::OK)
}
