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

/// Host mode: the shell tool shows its command (and one more line when it runs in the background
/// or has a time limit); every other tool shows its whole input, since any field may matter.
fn host_detail(tool: &str, input: &Value) -> String {
    if tool == "Bash"
        && let Some(command) = input.get("command").and_then(Value::as_str)
    {
        let mut notes = Vec::new();
        if input.get("run_in_background").and_then(Value::as_bool) == Some(true) {
            notes.push("Runs in the background.".to_owned());
        }
        if let Some(timeout) = input.get("timeout").filter(|t| !t.is_null()) {
            notes.push(format!("Time limit: {timeout} ms."));
        }
        if notes.is_empty() {
            return command.to_string();
        }
        return format!("{command}\n{}", notes.join(" "));
    }
    serde_json::to_string_pretty(input).unwrap_or_default()
}

/// Whether the process `pid` is gone for sure. Where that cannot be asked cheaply, it never is.
fn host_gone(pid: u32) -> bool {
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
            let answer = ask_host(
                dir,
                tool,
                &host_detail(tool, &arguments["input"]),
                self.timeout,
                &host_left,
            );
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
    fn host_mode_shows_the_command_for_bash_and_the_whole_input_for_other_tools() {
        assert_eq!(
            host_detail(
                "Bash",
                &json!({ "command": "cargo test", "description": "Run tests" })
            ),
            "cargo test"
        );
        assert_eq!(
            host_detail(
                "Bash",
                &json!({ "command": "npm run dev", "run_in_background": true })
            ),
            "npm run dev\nRuns in the background."
        );
        assert_eq!(
            host_detail(
                "Bash",
                &json!({ "command": "sleep 5", "timeout": 600000, "run_in_background": true })
            ),
            "sleep 5\nRuns in the background. Time limit: 600000 ms."
        );
        assert_eq!(
            host_detail(
                "Bash",
                &json!({ "command": "ls", "run_in_background": false })
            ),
            "ls"
        );

        // Another tool with a `command` field shows every field, not only the command.
        let other = json!({ "command": "status", "server": "prod", "force": true });
        let shown = host_detail("mcp__deploy__run", &other);
        assert_eq!(shown, serde_json::to_string_pretty(&other).unwrap());
        assert!(shown.contains("\"server\": \"prod\""));
        assert!(shown.contains("\"force\": true"));

        // A shell call without a command string is shown whole as well.
        let odd = json!({ "cmd": "ls" });
        assert_eq!(
            host_detail("Bash", &odd),
            serde_json::to_string_pretty(&odd).unwrap()
        );

        // The old `relay remote` path is unchanged: a `command` field is shown alone.
        assert_eq!(detail(&other), "status");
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
