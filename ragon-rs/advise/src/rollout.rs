//! The session's rollout (Codex's JSONL), reduced to what the gate and the packet need.
use serde_json::Value;
use std::fs::File;
use std::io::Read;
use std::path::Path;

const MAX_TRANSCRIPT_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) enum ReadError {
    Unavailable,
    TooLarge,
}

/// Keep the entire rollout or skip the hook. A partial rollout would renumber the item indices
/// in persisted gate state and could omit user messages or command results.
pub(crate) fn read(path: &Path) -> Result<String, ReadError> {
    let metadata = path.metadata().map_err(|_| ReadError::Unavailable)?;
    if !metadata.is_file() {
        return Err(ReadError::Unavailable);
    }
    if metadata.len() > MAX_TRANSCRIPT_BYTES {
        return Err(ReadError::TooLarge);
    }
    let mut bytes = Vec::new();
    // The rollout may grow between the metadata check and the read.
    File::open(path)
        .and_then(|file| file.take(MAX_TRANSCRIPT_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| ReadError::Unavailable)?;
    if bytes.len() as u64 > MAX_TRANSCRIPT_BYTES {
        return Err(ReadError::TooLarge);
    }
    String::from_utf8(bytes).map_err(|_| ReadError::Unavailable)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    User(String),
    Assistant(String),
    /// A shell command and its output once it has one.
    Command { id: String, command: String, output: Option<String> },
    /// An `apply_patch` call's text.
    Patch { text: String },
}

impl Item {
    /// The exit code in a command's output (`Process exited with code N`).
    pub fn exit_code(&self) -> Option<i64> {
        const MARKER: &str = "Process exited with code ";
        let Item::Command { output: Some(output), .. } = self else { return None };
        let rest = &output[output.find(MARKER)? + MARKER.len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
        digits.parse().ok()
    }

    pub fn failed(&self) -> bool {
        self.exit_code().is_some_and(|code| code != 0)
    }

    pub fn is_test_command(&self) -> bool {
        let Item::Command { command, .. } = self else { return false };
        ["pytest", "cargo test", "npm test", "go test", "jest", "vitest", "unittest", "ctest", "make test", "tox"]
            .iter()
            .any(|word| command.contains(word))
    }

    /// What identifies "the same command": its text, whitespace folded.
    pub fn key(&self) -> Option<String> {
        let Item::Command { command, .. } = self else { return None };
        Some(command.split_whitespace().collect::<Vec<_>>().join(" "))
    }
}

fn message_text(payload: &Value) -> String {
    match &payload["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

pub fn parse(rollout: &str) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    for line in rollout.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else { continue };
        let payload = &record["payload"];
        match record["type"].as_str() {
            Some("response_item") => {}
            Some("event_msg") => {
                end_command(&mut items, payload);
                continue;
            }
            _ => continue,
        }
        let id = payload["call_id"].as_str().unwrap_or_default().to_string();
        match payload["type"].as_str() {
            Some("message") => {
                let text = message_text(payload);
                match payload["role"].as_str() {
                    Some("user") if !text.trim().is_empty() => items.push(Item::User(text)),
                    Some("assistant") if !text.trim().is_empty() => items.push(Item::Assistant(text)),
                    _ => {}
                }
            }
            Some("function_call") => {
                let arguments: Value =
                    payload["arguments"].as_str().and_then(|t| serde_json::from_str(t).ok()).unwrap_or(Value::Null);
                let command = match (&arguments["cmd"], &arguments["command"]) {
                    (Value::String(text), _) | (_, Value::String(text)) => text.clone(),
                    (_, Value::Array(words)) => {
                        words.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")
                    }
                    _ => continue,
                };
                items.push(Item::Command { id, command, output: None });
            }
            Some("custom_tool_call") => {
                let text = payload["input"].as_str().unwrap_or_default().to_string();
                if payload["name"].as_str() == Some("apply_patch") {
                    items.push(Item::Patch { text });
                } else {
                    items.push(Item::Command { id, command: text, output: None });
                }
            }
            Some("function_call_output" | "custom_tool_call_output") => {
                let text = match &payload["output"] {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                for item in items.iter_mut().rev() {
                    if let Item::Command { id: call, output, .. } = item
                        && *call == id
                    {
                        *output = Some(text);
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    items
}

/// Gives a command its result from the record Codex writes as the command ends (`item_completed`). The
/// output for the model is written only after the command's own PostToolUse hook, so during that hook
/// this record alone says how the command ended.
fn end_command(items: &mut [Item], payload: &Value) {
    let done = &payload["item"];
    let (Some("item_completed"), Some("CommandExecution")) = (payload["type"].as_str(), done["type"].as_str()) else { return };
    let (Some(id), Some(code)) = (done["id"].as_str(), done["exit_code"].as_i64()) else { return };
    for item in items.iter_mut().rev() {
        if let Item::Command { id: call, output, .. } = item
            && *call == id
        {
            let text = done["aggregated_output"].as_str().unwrap_or_default();
            output.get_or_insert_with(|| format!("Process exited with code {code}\nOutput:\n{text}"));
            break;
        }
    }
}

/// Index of the turn's first item: the last user message (0 when there is none).
pub fn turn_start(items: &[Item]) -> usize {
    items.iter().rposition(|item| matches!(item, Item::User(_))).unwrap_or(0)
}
