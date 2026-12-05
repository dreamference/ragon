//! `ragon browser serve`: the stdio MCP loop, one JSON-RPC message per line.

use crate::config::{BrowserConfig, system_requirements_file};
use crate::tools;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

#[cfg(unix)]
use crate::turn;

const PROTOCOL_VERSION: &str = "2025-03-26";

/// Runs the server on the process's stdin and stdout. Returns the exit code.
pub fn serve() -> i32 {
    match serve_stdio() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("ragon browser serve: {error}");
            1
        }
    }
}

fn serve_stdio() -> io::Result<()> {
    let home = ragon_airgapped::codex_home()
        .ok_or_else(|| io::Error::other("could not resolve CODEX_HOME"))?;
    let requirements = system_requirements_file();
    let enabled = || BrowserConfig::load(&home, &requirements).map(|config| config.enabled());
    enabled()?;
    run_with_feature(io::stdin().lock(), io::stdout().lock(), enabled)
}

/// `ragon browser …` from a shell. Returns the exit code.
pub fn run_cli(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("serve") => serve(),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Some("clear") if args.len() == 1 => {
            // Validate the configured path before resolving its components.
            let result = match std::env::var("CODEX_HOME") {
                Ok(home) if !home.is_empty() => crate::clean::clear_profile(home.as_ref()),
                _ => codex_utils_home_dir::find_codex_home()
                    .and_then(|home| crate::clean::clear_profile(home.as_path())),
            };
            match result {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("ragon browser clear: {error}");
                    1
                }
            }
        }
        #[cfg(unix)]
        Some("turn-ended") if args.len() == 2 => turn::run_hook(&args[1]),
        _ => {
            eprintln!("usage: ragon browser <serve|clear>");
            2
        }
    }
}

const SCOPE_REQUIRED: &str = "browser tools require a live Codex turn";

/// The protocol loop used by the browser process.
pub fn run(input: impl BufRead, output: impl Write) -> std::io::Result<()> {
    run_with_feature(input, output, || Ok(true))
}

fn run_with_feature(
    input: impl BufRead,
    output: impl Write,
    enabled: impl Fn() -> io::Result<bool>,
) -> io::Result<()> {
    #[cfg(unix)]
    return run_with_feature_and_dispatcher(
        input,
        output,
        std::env::var(turn::CHANNEL_ENV).ok(),
        enabled,
        |name, _arguments, _turn| format!("{name} is not implemented yet."),
    );

    #[cfg(not(unix))]
    run_messages(input, output, enabled, |_, _| SCOPE_REQUIRED.into())
}

/// Dispatches managed browser calls with an owned lifecycle independent of stdio.
#[cfg(unix)]
pub fn run_with_dispatcher(
    input: impl BufRead,
    output: impl Write,
    channel: Option<String>,
    dispatch: impl FnMut(&str, &Value, std::sync::Arc<turn::TurnLifecycle>) -> String,
) -> io::Result<()> {
    run_with_feature_and_dispatcher(input, output, channel, || Ok(true), dispatch)
}

#[cfg(unix)]
fn run_with_feature_and_dispatcher(
    input: impl BufRead,
    output: impl Write,
    channel: Option<String>,
    enabled: impl Fn() -> io::Result<bool>,
    mut dispatch: impl FnMut(&str, &Value, std::sync::Arc<turn::TurnLifecycle>) -> String,
) -> std::io::Result<()> {
    let mut turns = turn::Session::new(channel);
    run_messages(input, output, enabled, |name, params| {
        match turns.before_call(params) {
            Ok(turn) => dispatch(name, &params["arguments"], turn),
            Err(_) => SCOPE_REQUIRED.into(),
        }
    })
}

fn run_messages(
    input: impl BufRead,
    mut output: impl Write,
    enabled: impl Fn() -> io::Result<bool>,
    mut dispatch: impl FnMut(&str, &Value) -> String,
) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle_with(&message, &enabled, &mut dispatch),
            Err(_) => Some(
                json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}}),
            ),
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
    handle_with(message, &|| Ok(true), |_, _| SCOPE_REQUIRED.into())
}

fn handle_with(
    message: &Value,
    enabled: &impl Fn() -> io::Result<bool>,
    dispatch: impl FnOnce(&str, &Value) -> String,
) -> Option<Value> {
    let id = message.get("id")?.clone();
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let feature = if matches!(method, "tools/list" | "tools/call") {
        enabled()
    } else {
        Ok(true)
    };
    let result: Result<Value, Value> = match (method, feature) {
        (_, Err(_)) => {
            Err(json!({"code": -32603, "message": "could not read browser configuration"}))
        }
        ("tools/list", Ok(false)) => Ok(json!({"tools": []})),
        ("tools/call", Ok(false)) => {
            Err(json!({"code": -32602, "message": "browser use is disabled"}))
        }
        ("initialize", Ok(true)) => Ok(json!({
            "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "ragon-browser", "version": env!("CARGO_PKG_VERSION")},
        })),
        ("ping", Ok(true)) => Ok(json!({})),
        ("tools/list", Ok(true)) => {
            Ok(json!({"tools": tools::all().iter().map(tools::Tool::to_json).collect::<Vec<_>>()}))
        }
        ("tools/call", Ok(true)) => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if tools::all().iter().any(|t| t.name == name) {
                let text = dispatch(name, &params);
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
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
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
    fn an_unscoped_call_is_denied_and_an_unknown_tool_is_a_protocol_error() {
        let out = ask(&[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "browser_open", "arguments": {"url": "https://example.com"}}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "nope"}}),
        ]);
        assert_eq!(out[0]["result"]["isError"], true);
        assert_eq!(out[0]["result"]["content"][0]["text"], SCOPE_REQUIRED);
        assert!(
            out[1]["error"]["message"]
                .as_str()
                .unwrap()
                .contains("unknown tool")
        );
    }

    #[test]
    fn checks_feature_on_each_tool_request_and_fails_closed_on_reload_error() {
        let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "browser_open"}});
        let input = format!("{list}\n{list}\n{call}\n{list}\n");
        let states = std::cell::RefCell::new(
            [
                Ok(true),
                Ok(false),
                Ok(false),
                Err(io::Error::other("unreadable")),
            ]
            .into_iter(),
        );
        let mut output = Vec::new();
        run_with_feature(input.as_bytes(), &mut output, || {
            states.borrow_mut().next().unwrap()
        })
        .unwrap();
        let replies: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(replies[0]["result"]["tools"].as_array().unwrap().len(), 16);
        assert_eq!(replies[1]["result"]["tools"], json!([]));
        assert_eq!(replies[2]["error"]["message"], "browser use is disabled");
        assert_eq!(replies[3]["error"]["code"], -32603);
    }

    #[test]
    fn managed_requirements_disable_the_tools() {
        let home = tempfile::tempdir().unwrap();
        let user = home.path().join("config.toml");
        let requirements = home.path().join("requirements.toml");
        let input = br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        for (user_config, managed_config, count) in [
            (
                "[features]\nbrowser_use = true",
                "[feature_requirements]\nbrowser_use = false",
                0,
            ),
            (
                "[features]\nbrowser_use = true",
                "allow_browser_and_computer_use = false\n[features]\nbrowser_use = true",
                0,
            ),
            (
                "[features]\nbrowser_use = true",
                "allow_browser_and_computer_use = true\n[feature_requirements]\nbrowser_use = false",
                0,
            ),
            (
                "[features]\nbrowser_use = false",
                "allow_browser_and_computer_use = true",
                0,
            ),
            (
                "allow_browser_and_computer_use = false\n[feature_requirements]\nbrowser_use = false",
                "",
                16,
            ),
        ] {
            std::fs::write(&user, user_config).unwrap();
            std::fs::write(&requirements, managed_config).unwrap();
            let mut output = Vec::new();
            run_with_feature(&input[..], &mut output, || {
                BrowserConfig::load(home.path(), &requirements).map(|config| config.enabled())
            })
            .unwrap();
            let reply: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(reply["result"]["tools"].as_array().unwrap().len(), count);
        }
    }

    #[test]
    fn bad_json_is_a_parse_error() {
        let mut out = Vec::new();
        run("{nope\n".as_bytes(), &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("-32700"));
    }
}
