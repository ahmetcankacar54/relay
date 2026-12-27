//! `relay __approver`: the MCP server a Claude Code turn asks for permission through
//! (`--permission-prompt-tool`). It leaves each question in the turn's folder—where either
//! `relay remote` or the sessions engine shows it to the owner—and waits there for the answer.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use crate::CommandRun;
use crate::approval::{ANSWER_TIMEOUT, Answer, ask, ask_host};
use crate::delegate::{APPROVAL_DIR_ENV, APPROVAL_HOST_PID_ENV, APPROVAL_TOOL, APPROVAL_WAIT_ENV};
use crate::errors::CliResult;
use crate::io::{Env, env_get, exit};
use crate::mcp::{Tools, serve};

pub struct Approver {
    pub dir: Option<PathBuf>,
    pub timeout: Duration,
    pub host_mode: bool,
    /// Host mode: the process that shows the questions. Once it is gone, nobody can answer.
    pub host_pid: Option<u32>,
}

impl Approver {
    /// Builds an approver from environment variables, falling back to `default_timeout` and legacy
    /// `relay remote` behaviour unless `RELAY_APPROVAL_WAIT_SECS` holds a positive whole number.
    pub fn from_env(env: &Env, default_timeout: Duration) -> Self {
        let dir = env_get(env, APPROVAL_DIR_ENV).map(PathBuf::from);
        let wait_secs = env_get(env, APPROVAL_WAIT_ENV)
            .and_then(|raw| raw.trim().parse::<u64>().ok().filter(|&secs| secs > 0));
        match wait_secs {
            Some(secs) => Self {
                dir,
                timeout: Duration::from_secs(secs),
                host_mode: true,
                host_pid: env_get(env, APPROVAL_HOST_PID_ENV)
                    .and_then(|raw| raw.trim().parse::<u32>().ok().filter(|&pid| pid > 0)),
            },
            None => Self {
                dir,
                timeout: default_timeout,
                host_mode: false,
                host_pid: None,
            },
        }
    }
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

/// Whether the process `pid` is gone for sure. Where that cannot be asked cheaply, it never is.
pub(super) fn host_gone(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        // SAFETY: signal 0 only checks that the process exists.
        if unsafe { libc::kill(pid, 0) } == 0 {
            return false;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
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
        if self.host_mode {
            let host_pid = self.host_pid;
            let host_left = move || host_pid.is_some_and(host_gone);
            // Host mode passes the tool's raw input on: the sessions engine decides what the
            // owner sees (text and diffs) and refuses what it cannot show whole.
            let input = serde_json::to_string(&arguments["input"]).unwrap_or_default();
            let answer = ask_host(dir, tool, &input, self.timeout, &host_left);
            return Ok(match answer {
                Some(Answer::Allow) => Value::String(json!({ "behavior": "allow" }).to_string()),
                Some(Answer::Deny) => deny("The owner said no."),
                Some(Answer::Unshown) => deny(
                    "Relay refused this without asking the owner: the action was empty or too long to show in full.",
                ),
                None if host_left() => deny("Relay is no longer running."),
                None => deny("The owner did not answer in time."),
            });
        }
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
    let tools = Approver::from_env(&run.io.env, ANSWER_TIMEOUT);
    let write = |line: &str| run.io.out(line);
    serve(std::io::stdin().lock(), &write, &tools);
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_path_shows_a_command_field_alone() {
        let other = json!({ "command": "status", "server": "prod", "force": true });
        assert_eq!(detail(&other), "status");
        let odd = json!({ "cmd": "ls" });
        assert_eq!(detail(&odd), serde_json::to_string_pretty(&odd).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_process_that_has_ended_is_gone() {
        assert!(!host_gone(std::process::id()));
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(host_gone(pid));
    }
}
