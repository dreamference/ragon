//! The session's rollout (Codex's JSONL), reduced to what the gate and the packet need.
use crate::store::State;
use serde_json::Value;
use std::collections::BTreeMap;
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
    /// A message with the user role. The rollout does not say who wrote it, so its text decides.
    User(String),
    /// A message with the user role whose parts are told apart: what a person sent, and what Codex put in.
    Parts { task: String, context: String },
    Assistant(String),
    /// A shell command and its output once it has one.
    Command { id: String, command: String, output: Option<String> },
    /// An `apply_patch` call's text. `refused`: its recorded result says that it was not applied.
    Patch { id: String, text: String, refused: bool },
}

impl Item {
    pub fn exit_code(&self) -> Option<i64> {
        let Item::Command { output: Some(output), .. } = self else { return None };
        exit_code_in(output)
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

    /// What a person asked for in a message with the user role.
    pub(crate) fn task(&self) -> Option<&str> {
        match self {
            Item::User(text) => (!runtime_context(text)).then_some(text),
            Item::Parts { task, .. } => (!task.trim().is_empty()).then_some(task),
            _ => None,
        }
    }

    /// What Codex itself put into a message with the user role.
    pub(crate) fn context(&self) -> Option<&str> {
        match self {
            Item::User(text) => runtime_context(text).then_some(text),
            Item::Parts { context, .. } => (!context.trim().is_empty()).then_some(context),
            _ => None,
        }
    }

    pub(crate) fn is_task(&self) -> bool {
        self.task().is_some()
    }

    /// What identifies "the same command": its text, with the whitespace between its words folded.
    pub fn key(&self) -> Option<String> {
        let Item::Command { command, .. } = self else { return None };
        Some(fold_spaces(command).unwrap_or_else(|| command.split_whitespace().collect::<Vec<_>>().join(" ")))
    }
}

/// How Codex marks its own texts in messages with the user role: the start and the end of each, in lower case. A
/// record without the kinds of its parts is told by these alone. They are the forms Codex's own matcher knows, those
/// of its older builds among them; a warning has no fixed end. `<external_KEY>` ends with its own key.
const FRAGMENTS: &[(&str, &str)] = &[
    ("# agents.md instructions", "</instructions>"),
    ("<user_instructions>", "</user_instructions>"),
    ("<environment_context>", "</environment_context>"),
    (EXTERNAL, ""),
    ("<agent_message_board_notification>", "</agent_message_board_notification>"),
    ("<skill>", "</skill>"),
    ("<hook_prompt ", "</hook_prompt>"),
    ("<codex_hook_prompt ", "</codex_hook_prompt>"),
    ("<codex_hook_prompt>", "</codex_hook_prompt>"),
    ("<subagent_notification>", "</subagent_notification>"),
    ("<turn_aborted>", "</turn_aborted>"),
    ("<user_shell_command>", "</user_shell_command>"),
    ("<codex_internal_context ", "</codex_internal_context>"),
    ("<goal_context>", "</goal_context>"),
    ("<recommended_plugins>", "</recommended_plugins>"),
    ("warning: the maximum number of unified exec processes you can keep open is", ""),
    ("warning: apply_patch was requested via ", "use the apply_patch tool instead of exec_command."),
    ("warning: your account was flagged for potentially high-risk cyber activity", ""),
];
const EXTERNAL: &str = "<external_";

/// Whether a text is nothing but Codex's own fragments, so that prose which mentions a tag stays a task. A fragment
/// reaches to the last end mark: what it quotes may hold the same one.
fn runtime_context(text: &str) -> bool {
    let text = text.trim();
    if !text.starts_with(['<', '#', 'W', 'w']) {
        return false;
    }
    let text = text.to_ascii_lowercase();
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let Some((body, open, close)) =
            FRAGMENTS.iter().find_map(|&(open, close)| Some((rest.strip_prefix(open)?, open, close)))
        else {
            return false;
        };
        let after = if open == EXTERNAL {
            body.split_once('>').and_then(|(key, value)| value.rsplit_once(&format!("</external_{key}>")))
        } else {
            body.rsplit_once(close)
        };
        let Some((_, after)) = after else { return false };
        rest = after.trim();
    }
    true
}

/// Whether the kind that Codex recorded for a part of a message says that a person sent it. `None`: it does not say.
/// Codex gives a `user.` kind to what a person sends, and also to a person's edit of the goal, an answer to a
/// question and the saved instruction of an automation: each can be all that a turn is asked to do. A notice that
/// takes the place of an image or a sound it could not use stands for the person's part. Every other kind is one of
/// its own, `additional_content.KEY` for instance.
fn sent_by_a_person(kind: &str) -> Option<bool> {
    match kind {
        "" | "unknown" => None,
        "images.preparation_error" | "images.unsupported" | "audio.unsupported" => Some(true),
        kind => Some(kind.starts_with("user.")),
    }
}

/// A message with the user role: one item whatever its parts are, as saved states count the items.
fn user_message(payload: &Value) -> Option<Item> {
    let Some(parts) = payload["content"].as_array() else {
        let text = text_of(&payload["content"]);
        return (!text.trim().is_empty()).then_some(Item::User(text));
    };
    // The kinds stand in the order of all parts, also of those without a text.
    let kinds = payload["internal_chat_message_metadata_passthrough"]["content_item_kinds"].as_array();
    let kinds = kinds.filter(|kinds| kinds.len() <= parts.len());
    let (mut task, mut context, mut told) = (Vec::new(), Vec::new(), false);
    for (index, part) in parts.iter().enumerate() {
        let text = match part["type"].as_str() {
            Some("input_image") => "[image]",
            Some("input_audio") => "[audio]",
            _ => part["text"].as_str().unwrap_or_default(),
        };
        if text.trim().is_empty() {
            continue;
        }
        let sent = sent_by_a_person(kinds.and_then(|kinds| kinds.get(index)).and_then(Value::as_str).unwrap_or_default());
        told |= sent.is_some();
        if sent.unwrap_or_else(|| !runtime_context(text)) { task.push(text) } else { context.push(text) }
    }
    if task.is_empty() && context.is_empty() {
        return None;
    }
    let task = task.join("\n");
    Some(if told || !context.is_empty() { Item::Parts { task, context: context.join("\n") } } else { Item::User(task) })
}

/// `command` with each run of whitespace outside quotes as one space. `None` when a quote stays open.
fn fold_spaces(command: &str) -> Option<String> {
    let mut folded = String::with_capacity(command.len());
    let mut quote = None;
    let mut chars = command.trim().chars().peekable();
    while let Some(c) = chars.next() {
        if quote.is_none() && c.is_whitespace() {
            if !folded.ends_with(' ') {
                folded.push(' ');
            }
            continue;
        }
        folded.push(c);
        match quote {
            Some(open) if c == open => quote = None,
            None if c == '\'' || c == '"' => quote = Some(c),
            // The next quote is a character here, not an end or a start.
            Some('"') | None if c == '\\' => folded.extend(chars.next_if(|next| matches!(next, '\'' | '"' | '\\'))),
            _ => {}
        }
    }
    quote.is_none().then_some(folded)
}

/// Whether the recorded result of an `apply_patch` call says that the patch was applied.
fn applied(output: &str) -> bool {
    output.starts_with("Exit code: 0") || output.contains("Success. Updated the following files")
}

/// The exit code in a command's output (`Process exited with code N`), which Codex writes above what the
/// command printed.
fn exit_code_in(output: &str) -> Option<i64> {
    const MARKER: &str = "Process exited with code ";
    let head = output.split("Output:").next()?;
    let rest = &head[head.find(MARKER)? + MARKER.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
    digits.parse().ok()
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// What the rollout holds, and in which order its commands ended.
#[derive(Debug, Default)]
pub struct Rollout {
    pub items: Vec<Item>,
    /// Identity of the most recently recorded TurnStarted, even when it added no message.
    pub turn_id: Option<String>,
    /// The indices of the commands whose exit code is known, in the order they ended. Commands overlap,
    /// so this is not the order of their calls.
    pub ended: Vec<usize>,
    /// When the session began (`2026-12-19T12:00:00.000Z`), where Codex recorded it.
    pub began: Option<String>,
    /// When the command at an index was started, in milliseconds since 1970, where Codex recorded it.
    pub started_ms: BTreeMap<usize, u64>,
}

impl Rollout {
    /// The newest command with this call id.
    pub fn command(&self, id: &str) -> Option<usize> {
        self.items.iter().rposition(|item| matches!(item, Item::Command { id: call, .. } if call == id))
    }

    /// The commands that had ended when the one at `index` did, itself last.
    pub fn ended_by(&self, index: usize) -> Option<&[usize]> {
        let place = self.ended.iter().position(|ended| *ended == index)?;
        Some(&self.ended[..=place])
    }

    /// The one rule for what counts: a run that was started before the last answer about its command never
    /// counts for a later round, whatever happened in between (a pass, another command's answer, a new
    /// build). The place in the history does not tell for a command run inside code mode: it has none
    /// before it ends. So Codex's record of the start decides, and the place where there is none.
    pub fn follows(&self, index: usize, slot: &str, state: &State) -> bool {
        index >= state.commands.get(slot).map_or(0, |command| command.at)
            && self.started_ms.get(&index).is_none_or(|started| *started > state.answered_ms(slot))
    }

    /// Gives the command at `index` a result. One that says how the command ended is not replaced by one
    /// that does not (a call still running is answered before the command ends).
    fn set_output(&mut self, index: usize, text: String) {
        let Item::Command { output, .. } = &mut self.items[index] else { return };
        let known = output.as_deref().and_then(exit_code_in).is_some();
        let ends = exit_code_in(&text).is_some();
        if ends || !known {
            *output = Some(text);
        }
        if ends && !known {
            self.ended.push(index);
        }
    }

    /// Takes in the record Codex writes as a command ends (`item_completed`). During the command's own
    /// PostToolUse hook only this record says how it ended: the output for the model comes after the hook,
    /// and a command run inside code mode has no call or output of its own at all, so there the record is
    /// the command. The user's own `!` commands and commands that were not allowed to run are left out.
    fn end_command(&mut self, payload: &Value) {
        let done = &payload["item"];
        let (Some("item_completed"), Some("CommandExecution")) = (payload["type"].as_str(), done["type"].as_str()) else { return };
        let (Some(id), Some(code)) = (done["id"].as_str(), done["exit_code"].as_i64()) else { return };
        if done["source"] == "user_shell" || done["status"] == "declined" {
            return;
        }
        let index = match (self.command(id), shell_text(&done["command"])) {
            (Some(index), _) => index,
            (None, Some(command)) => {
                self.items.push(Item::Command { id: id.to_string(), command, output: None });
                self.items.len() - 1
            }
            (None, None) => return,
        };
        if let Some(started) = payload["started_at_ms"].as_u64() {
            self.started_ms.insert(index, started);
        }
        if self.items[index].exit_code().is_none() {
            let text = done["aggregated_output"].as_str().unwrap_or_default();
            self.set_output(index, format!("Process exited with code {code}\nOutput:\n{text}"));
        }
    }
}

/// The command a recorded argument list runs: the script handed to the shell, else all its words.
fn shell_text(command: &Value) -> Option<String> {
    let words: Vec<&str> = command.as_array()?.iter().map(Value::as_str).collect::<Option<_>>()?;
    match words.as_slice() {
        [] => None,
        [_, .., "-c" | "-lc" | "-Command" | "/c", script] => Some(script.to_string()),
        words => Some(words.join(" ")),
    }
}

pub fn parse(text: &str) -> Rollout {
    let mut rollout = Rollout::default();
    for line in text.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else { continue };
        let payload = &record["payload"];
        match record["type"].as_str() {
            Some("response_item") => {}
            Some("event_msg") => {
                if matches!(payload["type"].as_str(), Some("task_started" | "turn_started")) {
                    rollout.turn_id = payload["turn_id"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
                } else {
                    rollout.end_command(payload);
                }
                continue;
            }
            Some("session_meta") if rollout.began.is_none() => {
                rollout.began = record["timestamp"].as_str().map(str::to_string);
                continue;
            }
            _ => continue,
        }
        let id = payload["call_id"].as_str().unwrap_or_default().to_string();
        match payload["type"].as_str() {
            Some("message") => {
                match payload["role"].as_str() {
                    Some("user") => rollout.items.extend(user_message(payload)),
                    Some("assistant") => {
                        let text = text_of(&payload["content"]);
                        if !text.trim().is_empty() {
                            rollout.items.push(Item::Assistant(text));
                        }
                    }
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
                rollout.items.push(Item::Command { id, command, output: None });
            }
            Some("custom_tool_call") => {
                let text = payload["input"].as_str().unwrap_or_default().to_string();
                if payload["name"].as_str() == Some("apply_patch") {
                    rollout.items.push(Item::Patch { id, text, refused: false });
                } else {
                    rollout.items.push(Item::Command { id, command: text, output: None });
                }
            }
            Some("function_call_output" | "custom_tool_call_output") => {
                let text = match &payload["output"] {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                if let Some(index) = rollout.command(&id) {
                    rollout.set_output(index, text);
                } else if let Some(refused) = rollout.items.iter_mut().rev().find_map(|item| match item {
                    Item::Patch { id: patch, refused, .. } if *patch == id => Some(refused),
                    _ => None,
                }) {
                    let result = text_of(&payload["output"]);
                    *refused = !result.is_empty() && !applied(&result);
                }
            }
            _ => {}
        }
    }
    rollout
}

/// Index of the turn's first item: the last task (0 when there is none).
pub fn turn_start(items: &[Item]) -> usize {
    items.iter().rposition(Item::is_task).unwrap_or(0)
}

/// Legacy fallback when neither Stop nor the rollout identifies the turn. Replays with the same newest
/// message share a block. Without a turn marker a runtime refresh and an autonomous new turn cannot
/// be distinguished, so a new user-role message can get another review.
pub(crate) fn newest_message(items: &[Item]) -> usize {
    items.iter().rposition(|item| matches!(item, Item::User(_) | Item::Parts { .. })).unwrap_or(0)
}
