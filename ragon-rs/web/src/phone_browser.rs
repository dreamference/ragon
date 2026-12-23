//! The browser tools for turns sent from a phone (specs/DREAMFERENCE_RAGON_BROWSER_USE.md §15.2
//! BR-8), behind `[features] remote_browser_approvals` in the Ragon home's `config.toml`.
//!
//! The shared app-server has no browser tools. With the switch on, the relay names the threads a
//! phone bridge opens in their `config`, and the launcher in the app-server gives those a browser
//! server of their own (`../../src/browser_turns.rs`). What that server asks goes to the bridge
//! alone: a page or another device that follows the thread neither sees the question nor answers.

use std::path::Path;

use serde_json::Map;
use serde_json::Value;

/// The managed browser's MCP server name.
pub const BROWSER_SERVER: &str = "ragon_browser";

/// Whether the user switched phone browsing on. The launcher and the browser server read the
/// machine's requirements as well, which can forbid it.
pub fn on(codex_home: &Path) -> bool {
    std::fs::read_to_string(codex_home.join("config.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|table| table.get("features")?.get("remote_browser_approvals")?.as_bool())
        .unwrap_or(false)
}

/// Names the thread that `message`, a bridge's request already vetted, opens as a phone's.
pub fn name_thread(message: &mut Value) {
    if !matches!(message.get("method").and_then(Value::as_str), Some("thread/start" | "thread/resume")) {
        return;
    }
    let Some(params) = message.get_mut("params").and_then(Value::as_object_mut) else { return };
    let config = params.entry("config").or_insert_with(|| Value::Object(Map::new()));
    if !config.is_object() {
        *config = Value::Object(Map::new());
    }
    config[ragon_airgapped::PHONE_BROWSER_CONFIG] = Value::Bool(true);
    // A phone's own chat runs at `never`, where the app-server refuses the browser's questions
    // itself. This policy asks nothing else either, but lets MCP servers ask; the bridge declines
    // what is not the browser's ([`asks_only_mcp`]).
    if config.get("approval_policy").and_then(Value::as_str) == Some("never") {
        config["approval_policy"] = serde_json::json!({ "granular": {
            "sandbox_approval": false, "rules": false, "skill_approval": false, "request_permissions": false, "mcp_elicitations": true } });
    }
}

/// Whether the app-server's answer to a thread's opening shows the policy [`name_thread`] set.
pub fn asks_only_mcp(opened: &Value) -> bool {
    let policy = opened.pointer("/approvalPolicy/granular");
    let says = |field: &str, expected: bool| policy.and_then(|policy| policy.get(field)?.as_bool()) == Some(expected);
    says("mcp_elicitations", true) && says("sandbox_approval", false) && says("rules", false)
}

/// Whether a server request is the managed browser asking, which only a bridge may hear.
pub fn is_question(method: &str, message: &Value) -> bool {
    method == "mcpServer/elicitation/request"
        && message.pointer("/params/serverName").and_then(Value::as_str) == Some(BROWSER_SERVER)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_an_explicit_switch_turns_it_on() {
        let home = tempfile::tempdir().unwrap();
        assert!(!on(home.path()), "no configuration");
        for (text, expected) in [
            ("", false),
            ("[features]\nremote_browser_approvals = false\n", false),
            ("[features]\nremote_browser_approvals = \"yes\"\n", false),
            ("[features]\nbridge_browser = true\n", false),
            ("not toml", false),
            ("[features]\nremote_browser_approvals = true\n", true),
        ] {
            std::fs::write(home.path().join("config.toml"), text).unwrap();
            assert_eq!(on(home.path()), expected, "{text}");
        }
    }

    #[test]
    fn a_threads_opening_is_named_and_keeps_its_other_settings() {
        let mut start = json!({"id": 1, "method": "thread/start", "params": {"cwd": "/q", "config": {"web_search": "live"}}});
        name_thread(&mut start);
        assert_eq!(start["params"], json!({"cwd": "/q", "config": {"web_search": "live", "ragon_phone_browser": true}}));
        let mut resume = json!({"id": 2, "method": "thread/resume", "params": {"threadId": "t"}});
        name_thread(&mut resume);
        assert_eq!(resume["params"]["config"], json!({"ragon_phone_browser": true}));
        // Only a chat that would ask nothing is changed, and to ask no more than what MCP servers ask.
        let policy = |before: Value| {
            let mut start = json!({"id": 1, "method": "thread/start", "params": {"config": {"approval_policy": before}}});
            name_thread(&mut start);
            start["params"]["config"]["approval_policy"].take()
        };
        assert_eq!(policy(json!("on-request")), "on-request");
        let asks = policy(json!("never"));
        assert!(asks_only_mcp(&json!({ "approvalPolicy": asks })), "{asks}");
        assert_eq!(asks["granular"].as_object().unwrap().values().filter(|value| **value == json!(true)).count(), 1, "{asks}");
        assert!(!asks_only_mcp(&json!({ "approvalPolicy": "never" })) && !asks_only_mcp(&json!({})));
        let turn = json!({"id": 3, "method": "turn/start", "params": {"threadId": "t"}});
        let mut same = turn.clone();
        name_thread(&mut same);
        assert_eq!(same, turn);
    }
}
