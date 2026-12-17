//! `relay __approver`: the MCP server a remote Claude Code turn asks for permission through
//! (`--permission-prompt-tool`). It leaves each question in the turn's folder, where `relay
//! remote` shows it to the owner's device, and waits there for the answer.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use crate::CommandRun;
use crate::approval::{ANSWER_TIMEOUT, ask};
use crate::delegate::{APPROVAL_DIR_ENV, APPROVAL_TOOL};
use crate::errors::CliResult;
use crate::io::exit;
use crate::mcp::{Tools, serve};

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
    match input.get("command").and_then(Value::as_str) {
        Some(command) => command.to_string(),
        None => serde_json::to_string_pretty(input).unwrap_or_default(),
    }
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
        let tool = arguments
            .get("tool_name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let answer = ask(
            dir,
            tool,
            &detail(&arguments["input"]),
            self.timeout,
            &|| false,
        );
        Ok(match answer {
            Some(true) => Value::String(json!({ "behavior": "allow" }).to_string()),
            Some(false) => deny("The owner said no from their device."),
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
