//! The Model Context Protocol side of `relay mcp`: newline-delimited JSON-RPC on stdin and
//! stdout, with tools only. What the tools do lives behind [`Tools`].

use std::io::BufRead;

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
    let method = message.get("method")?.as_str()?;
    let id = message.get("id").filter(|id| !id.is_null())?;
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .filter(|v| KNOWN_PROTOCOLS.contains(v))
                .unwrap_or(PROTOCOL);
            result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "relay", "version": CLI_VERSION },
                }),
            )
        }
        "ping" => result(id, json!({})),
        "tools/list" => result(id, json!({ "tools": tools.list() })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(error(id, -32602, "tools/call needs a tool name"));
            };
            let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
            result(id, tool_result(tools.call(name, &arguments)))
        }
        _ => error(id, -32601, &format!("Method not found: {method}")),
    })
}

/// Serves until the reader ends. A tool call runs on its own thread, so a long one does not
/// hold up a ping or another call; every answer is one line through `write`.
pub fn serve(reader: impl BufRead, write: &(dyn Fn(&str) + Sync), tools: &dyn Tools) {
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
            if message.get("method").and_then(Value::as_str) == Some("tools/call") {
                scope.spawn(move || {
                    if let Some(answer) = handle(&message, tools) {
                        write(&answer.to_string());
                    }
                });
            } else if let Some(answer) = handle(&message, tools) {
                write(&answer.to_string());
            }
        }
        tools.shutdown();
    });
}
