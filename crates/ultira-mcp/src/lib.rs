//! Ultira as an MCP server for AI agents.
//!
//! `ultira mcp` speaks the Model Context Protocol over stdio (newline-delimited JSON-RPC 2.0)
//! and forwards every tool call to the running Ultira app over a private Unix socket
//! ([`socket_path`]). The app answers from its live state — tickets, pull requests, agents,
//! projects — with the connections it already has, so agents need no credentials of their own
//! and add no extra load on Jira or Bitbucket.
//!
//! The broker protocol on the socket is one JSON line each way:
//! `{"tool": "<name>", "args": {…}}` → `{"ok": <text>}` or `{"error": "<message>"}`.
//! `ultira hook` asks the app about Claude Code's permission prompts the same way ([`hook`]).

pub mod hook;
mod tools;

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

pub use tools::{TOOLS, Tool};

/// How long the app may take to answer a tool call (a ticket's PR lookup asks every provider).
/// The client waits a bit longer, so an answer that arrives in time is never reported as lost.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(90);

/// Protocol versions this server understands, newest first.
const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Ultira is the developer's dashboard for Jira tickets, Bitbucket/GitHub pull requests, local \
projects and running AI agents. Use it to read the ticket you are working on (get_ticket), see its pull requests and \
their review/build state, and to comment or move the ticket when asked. The pinned ticket (current_context) is what \
the developer is working on right now.";

/// Where the running app listens (`ULTIRA_MCP_SOCKET` overrides it, for tests).
pub fn socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("ULTIRA_MCP_SOCKET") {
        return PathBuf::from(path);
    }
    dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("ultira/mcp.sock")
}

/// Answers tool calls: the app over the socket in production, a stub in tests.
pub trait Backend {
    fn call(&self, tool: &str, args: &Value) -> Result<String, String>;
}

/// Forwards tool calls to the running app.
pub struct SocketBackend {
    pub path: PathBuf,
}

impl Backend for SocketBackend {
    fn call(&self, tool: &str, args: &Value) -> Result<String, String> {
        ask(&self.path, tool, args, ANSWER_TIMEOUT + Duration::from_secs(15))
    }
}

/// One call on the socket, waiting up to `wait` for the answer.
#[cfg(unix)]
fn ask(path: &Path, tool: &str, args: &Value, wait: Duration) -> Result<String, String> {
    use std::os::unix::net::UnixStream;
    let mut stream = UnixStream::connect(path).map_err(|_| "Ultira isn't running. Open Ultira.app and try again.".to_string())?;
    stream.set_read_timeout(Some(wait)).ok();
    let mut line = json!({ "tool": tool, "args": args }).to_string();
    line.push('\n');
    stream.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).map_err(|e| format!("no answer from Ultira: {e}"))?;
    decode_reply(&reply)
}

#[cfg(not(unix))]
fn ask(_path: &Path, _tool: &str, _args: &Value, _wait: Duration) -> Result<String, String> {
    Err("The Ultira MCP bridge needs Unix sockets (macOS/Linux)".into())
}

/// Parses a broker reply line.
pub fn decode_reply(line: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(line.trim()).map_err(|e| format!("bad answer from Ultira: {e}"))?;
    match (&v["ok"], v["error"].as_str()) {
        (_, Some(err)) => Err(err.to_string()),
        (Value::String(text), _) => Ok(text.clone()),
        (Value::Null, _) => Err("empty answer from Ultira".into()),
        (other, _) => Ok(other.to_string()),
    }
}

/// Encodes a broker reply line (used by the app).
pub fn encode_reply(result: &Result<String, String>) -> String {
    let v = match result {
        Ok(text) => json!({ "ok": text }),
        Err(err) => json!({ "error": err }),
    };
    format!("{v}\n")
}

/// Handles one JSON-RPC message; `None` for notifications (nothing to send back).
pub fn handle(message: &Value, backend: &dyn Backend) -> Option<Value> {
    let id = message.get("id").cloned()?;
    let method = message["method"].as_str().unwrap_or_default();
    let params = &message["params"];
    let result = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let version = PROTOCOL_VERSIONS.iter().find(|v| **v == asked).copied().unwrap_or(PROTOCOL_VERSIONS[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "ultira", "title": "Ultira", "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS,
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": TOOLS.iter().map(Tool::describe).collect::<Vec<_>>() })),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            match TOOLS.iter().find(|t| t.name == name) {
                None => Err((-32602, format!("Unknown tool: {name}"))),
                Some(tool) => {
                    let args = if params["arguments"].is_object() { params["arguments"].clone() } else { json!({}) };
                    let missing: Vec<&str> = tool.required.iter().copied().filter(|r| args[*r].is_null()).collect();
                    // Tool failures are results the model can read, not protocol errors.
                    let outcome = if missing.is_empty() { backend.call(name, &args) } else { Err(format!("Missing argument(s): {}", missing.join(", "))) };
                    Ok(match outcome {
                        Ok(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
                        Err(err) => json!({ "content": [{ "type": "text", "text": err }], "isError": true }),
                    })
                }
            }
        }
        other => Err((-32601, format!("Method not found: {other}"))),
    };
    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    })
}

/// Runs the stdio server until stdin closes.
pub fn serve_stdio(backend: &dyn Backend) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => {
                let replies: Vec<Value> = batch.iter().filter_map(|m| handle(m, backend)).collect();
                (!replies.is_empty()).then(|| Value::Array(replies))
            }
            Ok(message) => handle(&message, backend),
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("Parse error: {e}") } })),
        };
        if let Some(reply) = reply {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    impl Backend for Echo {
        fn call(&self, tool: &str, args: &Value) -> Result<String, String> {
            if tool == "get_ticket" && args["key"] == "BAD-1" { Err("no such ticket".into()) } else { Ok(format!("{tool}:{args}")) }
        }
    }

    fn rpc(method: &str, params: Value) -> Value {
        handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }), &Echo).unwrap()
    }

    #[test]
    fn initialize_negotiates_version() {
        assert_eq!(rpc("initialize", json!({ "protocolVersion": "2025-03-26" }))["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(rpc("initialize", json!({ "protocolVersion": "1999-01-01" }))["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    }

    #[test]
    fn notifications_get_no_reply() {
        assert!(handle(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), &Echo).is_none());
    }

    #[test]
    fn lists_tools_with_schemas() {
        let tools = rpc("tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone();
        assert_eq!(tools.len(), TOOLS.len());
        assert!(tools.iter().all(|t| t["inputSchema"]["type"] == "object" && t["description"].is_string()));
    }

    #[test]
    fn calls_forward_and_errors_are_results() {
        let ok = rpc("tools/call", json!({ "name": "get_ticket", "arguments": { "key": "ABC-1" } }));
        assert_eq!(ok["result"]["isError"], false);
        assert_eq!(ok["result"]["content"][0]["text"], "get_ticket:{\"key\":\"ABC-1\"}");
        let failed = rpc("tools/call", json!({ "name": "get_ticket", "arguments": { "key": "BAD-1" } }));
        assert_eq!(failed["result"]["isError"], true);
        let missing = rpc("tools/call", json!({ "name": "get_ticket", "arguments": {} }));
        assert!(missing["result"]["content"][0]["text"].as_str().unwrap().contains("key"));
        assert_eq!(rpc("tools/call", json!({ "name": "nope" }))["error"]["code"], -32602);
        assert_eq!(rpc("nope/nope", json!({}))["error"]["code"], -32601);
    }

    #[test]
    fn broker_replies_round_trip() {
        assert_eq!(decode_reply(&encode_reply(&Ok("hi".into()))), Ok("hi".into()));
        assert_eq!(decode_reply(&encode_reply(&Err("down".into()))), Err("down".into()));
    }
}
