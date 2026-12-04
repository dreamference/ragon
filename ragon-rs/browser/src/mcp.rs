//! `ragon browser serve`: the stdio MCP loop, one JSON-RPC message per line.

use crate::tools;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

#[cfg(unix)]
use crate::turn;

const PROTOCOL_VERSION: &str = "2025-03-26";

/// Runs the server on the process's stdin and stdout. Returns the exit code.
pub fn serve() -> i32 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    match run(stdin.lock(), stdout.lock()) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("ragon browser serve: {error}");
            1
        }
    }
}

/// `ragon browser …` from a shell. Returns the exit code.
pub fn run_cli(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("serve") => serve(),
        #[cfg(unix)]
        Some("turn-ended") if args.len() == 2 => turn::run_hook(&args[1]),
        _ => {
            eprintln!("usage: ragon browser serve");
            2
        }
    }
}

/// The protocol loop.
pub fn run(input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    #[cfg(unix)]
    let mut turns = turn::Session::new(std::env::var(turn::CHANNEL_ENV).ok());
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            #[cfg(unix)]
            Ok(message) => handle_with(&message, |params| turns.before_call(params)),
            #[cfg(not(unix))]
            Ok(message) => handle(&message),
            Err(_) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}})),
        };
        if let Some(reply) = reply {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// The reply to one message, or `None` for a notification.
pub fn handle(message: &Value) -> Option<Value> {
    handle_with(message, |_| Ok(()))
}

fn handle_with(
    message: &Value,
    before_call: impl FnOnce(&Value) -> std::io::Result<()>,
) -> Option<Value> {
    let id = message.get("id")?.clone();
    let method = message.get("method").and_then(Value::as_str).unwrap_or_default();
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let result: Result<Value, Value> = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "ragon-browser", "version": env!("CARGO_PKG_VERSION")},
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools::all().iter().map(tools::Tool::to_json).collect::<Vec<_>>()})),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
            if tools::all().iter().any(|t| t.name == name) {
                let text = match before_call(&params) {
                    Ok(()) => format!("{name} is not implemented yet."),
                    Err(error) => error.to_string(),
                };
                Ok(json!({"isError": true, "content": [{"type": "text", "text": text}]}))
            } else {
                Err(json!({"code": -32602, "message": format!("unknown tool: {name}")}))
            }
        }
        _ => Err(json!({"code": -32601, "message": format!("method not found: {method}")})),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(lines: &[Value]) -> Vec<Value> {
        let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let mut out = Vec::new();
        run(input.as_bytes(), &mut out).unwrap();
        String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn initialize_list_ping_and_notifications() {
        let out = ask(&[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "ping"}),
        ]);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0]["result"]["serverInfo"]["name"], "ragon-browser");
        assert_eq!(out[1]["result"]["tools"].as_array().unwrap().len(), 16);
    }

    #[test]
    fn a_call_is_a_not_implemented_error_and_an_unknown_tool_is_a_protocol_error() {
        let out = ask(&[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "browser_open", "arguments": {"url": "https://example.com"}}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "nope"}}),
        ]);
        assert_eq!(out[0]["result"]["isError"], true);
        assert!(out[1]["error"]["message"].as_str().unwrap().contains("unknown tool"));
    }

    #[test]
    fn bad_json_is_a_parse_error() {
        let mut out = Vec::new();
        run("{nope\n".as_bytes(), &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("-32700"));
    }
}
