//! `relay __agents`: the MCP server through which a session's agent gives work to the other agents
//! on this computer. It offers what the sessions engine left in the thread's folder and passes
//! every call on to it ([`crate::calls`]).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use crate::CommandRun;
use crate::calls::{self, Call, DIR_ENV, HOST_PID_ENV};
use crate::errors::CliResult;
use crate::io::{env_get, exit};
use crate::mcp::{Tools, serve};

use super::approver::host_gone;

struct Agents {
    dir: PathBuf,
    /// The process that answers the calls.
    host_pid: Option<u32>,
    /// The client is gone.
    closed: AtomicBool,
}

impl Tools for Agents {
    fn list(&self) -> Vec<Value> {
        calls::offered(&self.dir).tools
    }

    fn instructions(&self) -> Option<String> {
        Some(calls::offered(&self.dir).instructions).filter(|text| !text.is_empty())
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
        let call = Call {
            tool: name.to_owned(),
            arguments: arguments.clone(),
        };
        calls::call(&self.dir, &call, &cancel, &|| {
            self.closed.load(Ordering::SeqCst) || self.host_pid.is_some_and(host_gone)
        })
    }

    fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

pub fn agents(run: &CommandRun<'_>) -> CliResult<i32> {
    let env = &run.io.env;
    let tools = Agents {
        dir: env_get(env, DIR_ENV).map(PathBuf::from).unwrap_or_default(),
        host_pid: env_get(env, HOST_PID_ENV).and_then(|pid| pid.trim().parse().ok()),
        closed: AtomicBool::new(false),
    };
    let write = |line: &str| run.io.out(line);
    serve(std::io::stdin().lock(), &write, &tools);
    Ok(exit::OK)
}
