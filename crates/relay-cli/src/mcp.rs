//! The Model Context Protocol side of `relay mcp`: newline-delimited JSON-RPC on stdin and
//! stdout, with tools only. What the tools do lives behind [`Tools`].

use std::collections::HashMap;
use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::CLI_VERSION;

/// The revision answered when the client asks for one this server does not know.
pub const PROTOCOL: &str = "2025-06-18";
const KNOWN_PROTOCOLS: &[&str] = &["2024-11-05", "2025-03-26", PROTOCOL];

/// The tools a server offers.
pub trait Tools: Send + Sync {
    /// Each tool as `tools/list` gives it: `name`, `description`, `inputSchema`.
    fn list(&self) -> Vec<Value>;
    /// Runs a tool. `Err` is a message for the calling agent, not a protocol error.
    fn call(&self, name: &str, arguments: &Value) -> Result<Value, String>;
    /// As [`Tools::call`], for a call the client may cancel: `cancel` is set once it does, and
    /// the tool should then stop what it started. Its answer is not sent.
    fn call_cancellable(
        &self,
        name: &str,
        arguments: &Value,
        cancel: Arc<AtomicBool>,
    ) -> Result<Value, String> {
        let _ = cancel;
        self.call(name, arguments)
    }
    /// When to use the tools, for the client to tell its model.
    fn instructions(&self) -> Option<String> {
        None
    }
    /// The client went away: stop whatever is still running.
    fn shutdown(&self) {}
}

fn result(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_result(outcome: Result<Value, String>) -> Value {
    match outcome {
        // A tool that answers with a string is given back as that text alone.
        Ok(Value::String(text)) => {
            json!({ "content": [{ "type": "text", "text": text }], "isError": false })
        }
        Ok(value) => {
            let text = serde_json::to_string_pretty(&value).unwrap_or_default();
            let mut out =
                json!({ "content": [{ "type": "text", "text": text }], "isError": false });
            if value.is_object() {
                out["structuredContent"] = value;
            }
            out
        }
        Err(message) => {
            json!({ "content": [{ "type": "text", "text": message }], "isError": true })
        }
    }
}

/// The answer to one message; `None` for a notification or a reply to this server.
pub fn handle(message: &Value, tools: &dyn Tools) -> Option<Value> {
    answer(message, tools, Arc::new(AtomicBool::new(false)))
}

/// As [`handle`]; a tool call is given `cancel`.
fn answer(message: &Value, tools: &dyn Tools, cancel: Arc<AtomicBool>) -> Option<Value> {
    let method = message.get("method")?.as_str()?;
    let id = message.get("id").filter(|id| !id.is_null())?;
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .filter(|v| KNOWN_PROTOCOLS.contains(v))
                .unwrap_or(PROTOCOL);
            let mut hello = json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "relay", "version": CLI_VERSION },
            });
            if let Some(instructions) = tools.instructions() {
                hello["instructions"] = json!(instructions);
            }
            result(id, hello)
        }
        "ping" => result(id, json!({})),
        "tools/list" => result(id, json!({ "tools": tools.list() })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(error(id, -32602, "tools/call needs a tool name"));
            };
            let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
            result(
                id,
                tool_result(tools.call_cancellable(name, &arguments, cancel)),
            )
        }
        _ => error(id, -32601, &format!("Method not found: {method}")),
    })
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Serves until the reader ends. A tool call runs on its own thread, so a long one does not
/// hold up a ping or another call; every answer is one line through `write`.
///
/// A tool call the client cancels (`notifications/cancelled` naming it as `requestId`) is told
/// so through its cancel flag, and gets no answer, as the protocol asks.
pub fn serve(reader: impl BufRead, write: &(dyn Fn(&str) + Sync), tools: &dyn Tools) {
    // The tool calls still running, by their id as JSON text (`1` and `"1"` are two ids).
    let running: Mutex<HashMap<String, Arc<AtomicBool>>> = Mutex::new(HashMap::new());
    let running = &running;
    std::thread::scope(|scope| {
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            let message: Value = match serde_json::from_str(&line) {
                Ok(message) => message,
                Err(_) => {
                    write(&error(&Value::Null, -32700, "Parse error").to_string());
                    continue;
                }
            };
            match message.get("method").and_then(Value::as_str) {
                Some("tools/call") => {
                    let cancel = Arc::new(AtomicBool::new(false));
                    let key = message
                        .get("id")
                        .filter(|id| !id.is_null())
                        .map(Value::to_string);
                    if let Some(key) = &key {
                        lock(running).insert(key.clone(), Arc::clone(&cancel));
                    }
                    scope.spawn(move || {
                        let reply = answer(&message, tools, Arc::clone(&cancel));
                        if let Some(key) = &key {
                            let mut running = lock(running);
                            if running.get(key).is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                                running.remove(key);
                            }
                        }
                        if cancel.load(Ordering::SeqCst) {
                            return;
                        }
                        if let Some(reply) = reply {
                            write(&reply.to_string());
                        }
                    });
                }
                Some("notifications/cancelled") => {
                    let asked = message.pointer("/params/requestId").map(Value::to_string);
                    if let Some(cancel) = asked.and_then(|key| lock(running).get(&key).cloned()) {
                        cancel.store(true, Ordering::SeqCst);
                    }
                }
                _ => {
                    if let Some(reply) = handle(&message, tools) {
                        write(&reply.to_string());
                    }
                }
            }
        }
        tools.shutdown();
    });
}
