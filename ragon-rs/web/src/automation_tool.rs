//! Parsing, validation and formatting for the `codex_app.automation_update` dynamic tool
//! (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §1.3 rows 31–33, §3.3, §5, §6.3).
//!
//! Shared by `ragon web` and `ragon chat`; pure (no I/O).

use serde_json::{Map, Value, json};

pub const TOOL_NAMESPACE: &str = "codex_app";
pub const TOOL_NAME: &str = "automation_update";

const MAX_ID_LEN: usize = 128;
const MAX_STANDALONE_PROMPT_CHARS: usize = 32_000;
const HEARTBEAT_ENVELOPE_LIMIT: usize = 3_600;
const MAX_PROJECTS: usize = 10;

const FORBIDDEN_PERMISSION_KEYS: &[&str] = &[
    "sandbox",
    "sandboxMode",
    "sandbox_mode",
    "sandboxPolicy",
    "sandbox_policy",
    "approvalPolicy",
    "approval_policy",
    "permissions",
    "approvalsReviewer",
    "approvals_reviewer",
];

const KNOWN_ARG_KEYS: &[&str] = &[
    "mode",
    "id",
    "kind",
    "name",
    "prompt",
    "status",
    "rrule",
    "cwds",
    "cwd",
    "model",
    "reasoningEffort",
    "reasoning_effort",
    "executionEnvironment",
    "execution_environment",
    "targetThreadId",
    "target_thread_id",
    "destination",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateSummary {
    pub name: String,
    pub kind: String,
    pub status: String,
    pub rrule: String,
    pub prompt: String,
    pub cwds: Vec<String>,
    pub run_in: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateSummary {
    pub id: String,
    pub changed: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AutomationOp {
    View { id: Option<String> },
    Create { body: Value, summary: CreateSummary },
    Update { id: String, body: Value, summary: UpdateSummary },
    Delete { id: String },
}

/// Whether an `item/tool/call` names `codex_app.automation_update`.
pub fn is_automation_tool(namespace: Option<&str>, tool: &str) -> bool {
    tool == TOOL_NAME && matches!(namespace, None | Some(TOOL_NAMESPACE))
}

/// Builds a `DynamicToolCallResponse` JSON object (`{success, contentItems}`).
pub fn tool_reply(success: bool, text: impl Into<String>) -> Value {
    json!({
        "success": success,
        "contentItems": [{ "type": "inputText", "text": text.into() }]
    })
}

/// Validates an automation identifier (`[A-Za-z0-9_-]{1,128}`, not a route segment).
pub fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_ID_LEN {
        return Err("automation id must be 1 to 128 characters".to_string());
    }
    if matches!(id, "runs" | "reports") {
        return Err(format!("automation id `{id}` is reserved"));
    }
    if !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err("automation id may contain only ASCII letters, digits, '-' and '_'".to_string());
    }
    Ok(())
}

/// Checks RRULE syntax up front so invalid rules (including `BYDAY=MON`, #36225) fail with a clear
/// message naming the rule before any confirmation card or phone prompt is shown.
pub fn validate_rrule_syntax(raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("invalid RRULE ``: empty rule".to_string());
    }
    let lines: Vec<&str> = trimmed.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let rule_line = match lines.as_slice() {
        [single] => *single,
        [dtstart, rrule] if dtstart.starts_with("DTSTART") => *rrule,
        _ => return Err(format!("invalid RRULE `{raw}`: expected RRULE or DTSTART followed by RRULE")),
    };
    let body = rule_line.strip_prefix("RRULE:").unwrap_or(rule_line);
    if body.is_empty() {
        return Err(format!("invalid RRULE `{raw}`: missing FREQ"));
    }
    let mut saw_freq = false;
    for part in body.split(';') {
        if part.is_empty() {
            return Err(format!("invalid RRULE `{raw}`: empty rule part"));
        }
        let Some((key, val)) = part.split_once('=') else {
            return Err(format!("invalid RRULE `{raw}`: malformed part `{part}`"));
        };
        if val.is_empty() {
            return Err(format!("invalid RRULE `{raw}`: empty value for `{key}`"));
        }
        match key {
            "FREQ" => {
                if !matches!(val, "MINUTELY" | "HOURLY" | "DAILY" | "WEEKLY" | "MONTHLY" | "YEARLY") {
                    return Err(format!("invalid RRULE `{raw}`: unsupported FREQ `{val}`"));
                }
                saw_freq = true;
            }
            "INTERVAL" => {
                let Ok(n) = val.parse::<u32>() else {
                    return Err(format!("invalid RRULE `{raw}`: invalid INTERVAL `{val}`"));
                };
                if n == 0 {
                    return Err(format!("invalid RRULE `{raw}`: INTERVAL must be at least 1"));
                }
            }
            "COUNT" => {
                let Ok(n) = val.parse::<u32>() else {
                    return Err(format!("invalid RRULE `{raw}`: invalid COUNT `{val}`"));
                };
                if n == 0 {
                    return Err(format!("invalid RRULE `{raw}`: COUNT must be at least 1"));
                }
            }
            "UNTIL" => {
                if val.len() < 8 {
                    return Err(format!("invalid RRULE `{raw}`: invalid UNTIL `{val}`"));
                }
            }
            "WKST" => {
                if !matches!(val, "MO" | "TU" | "WE" | "TH" | "FR" | "SA" | "SU") {
                    return Err(format!("invalid RRULE `{raw}`: WKST `{val}` must be MO,TU,WE,TH,FR,SA,SU"));
                }
            }
            "BYDAY" => {
                for item in val.split(',') {
                    if item.len() < 2 {
                        return Err(format!("invalid RRULE `{raw}`: BYDAY `{item}` must use two-letter RFC 5545 weekdays (MO,TU,WE,TH,FR,SA,SU)"));
                    }
                    let (ord, day) = item.split_at(item.len() - 2);
                    if !matches!(day, "MO" | "TU" | "WE" | "TH" | "FR" | "SA" | "SU") {
                        return Err(format!("invalid RRULE `{raw}`: BYDAY `{item}` must use two-letter RFC 5545 weekdays (MO,TU,WE,TH,FR,SA,SU)"));
                    }
                    if !ord.is_empty() {
                        let Ok(n) = ord.parse::<i8>() else {
                            return Err(format!("invalid RRULE `{raw}`: BYDAY `{item}` must use two-letter RFC 5545 weekdays (MO,TU,WE,TH,FR,SA,SU)"));
                        };
                        if n == 0 || !(-53..=53).contains(&n) {
                            return Err(format!("invalid RRULE `{raw}`: BYDAY ordinal `{ord}` out of range"));
                        }
                    }
                }
            }
            "BYHOUR" | "BYMINUTE" | "BYSECOND" | "BYMONTH" | "BYMONTHDAY" | "BYSETPOS" => {
                for item in val.split(',') {
                    if item.parse::<i16>().is_err() {
                        return Err(format!("invalid RRULE `{raw}`: invalid `{key}` value `{item}`"));
                    }
                }
            }
            other => return Err(format!("invalid RRULE `{raw}`: unknown part `{other}`")),
        }
    }
    if !saw_freq {
        return Err(format!("invalid RRULE `{raw}`: missing FREQ"));
    }
    Ok(())
}

fn check_heartbeat_fit(id_hint: &str, prompt: &str) -> Result<(), String> {
    // Matches `validate_heartbeat_prompt`: envelope tags + id + worst-case 35-char ISO timestamp + prompt <= 3,600.
    let id_len = if id_hint.is_empty() { 32 } else { id_hint.chars().count() };
    let overhead = "<heartbeat>\n<automation_id></automation_id>\n<current_time_iso></current_time_iso>\n<instructions>\n\n</instructions>\n</heartbeat>".len()
        + id_len
        + 35;
    let prompt_units = prompt.chars().count() + prompt.lines().count();
    if overhead + prompt_units > HEARTBEAT_ENVELOPE_LIMIT {
        return Err(format!("heartbeat prompt exceeds the {HEARTBEAT_ENVELOPE_LIMIT}-character envelope limit"));
    }
    Ok(())
}

fn normalize_status(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "ACTIVE" => Ok("ACTIVE".to_string()),
        "PAUSED" => Ok("PAUSED".to_string()),
        _ => Err(format!("status must be ACTIVE or PAUSED, got `{raw}`")),
    }
}

fn normalize_effort(raw: &str) -> Result<String, String> {
    match raw.trim() {
        "none" | "low" | "medium" | "high" | "xhigh" => Ok(raw.trim().to_string()),
        _ => Err(format!("reasoningEffort must be one of none, low, medium, high, xhigh; got `{raw}`")),
    }
}

fn normalize_run_in(raw: &str) -> Result<String, String> {
    match raw.trim() {
        "local" | "worktree" => Ok(raw.trim().to_string()),
        _ => Err(format!("executionEnvironment must be local or worktree, got `{raw}`")),
    }
}

fn toml_compatible_json(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(_) | Value::Number(_) | Value::String(_) => true,
        Value::Array(items) => items.iter().all(toml_compatible_json),
        Value::Object(map) => map.values().all(toml_compatible_json),
    }
}

fn parse_cwds(object: &Map<String, Value>) -> Result<Option<Vec<String>>, String> {
    if let Some(cwds) = object.get("cwds") {
        let Some(arr) = cwds.as_array() else {
            return Err("cwds must be an array of directory strings".to_string());
        };
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let Some(path) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                return Err("cwds must contain non-empty directory strings".to_string());
            };
            out.push(path.to_string());
        }
        if out.len() > MAX_PROJECTS {
            return Err(format!("at most {MAX_PROJECTS} projects per automation"));
        }
        return Ok(Some(out));
    }
    if let Some(cwd) = object.get("cwd") {
        let Some(path) = cwd.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err("cwd must be a non-empty directory string".to_string());
        };
        return Ok(Some(vec![path.to_string()]));
    }
    Ok(None)
}

fn collect_extra(object: &Map<String, Value>) -> Map<String, Value> {
    let mut extra = Map::new();
    for (key, value) in object {
        if !KNOWN_ARG_KEYS.contains(&key.as_str()) && toml_compatible_json(value) {
            extra.insert(key.clone(), value.clone());
        }
    }
    extra
}

/// Parses and validates an `automation_update` call's arguments.
///
/// - `current_thread`: the thread the tool was called from (default `target_thread_id` for a new heartbeat).
/// - `default_cwd`: default project folder for a standalone `cron` create when `cwds` is omitted.
/// - `run_automation_id`: when `Some(id)`, enforces §5's self-only rule (an automation run may only update `id`).
pub fn parse_call(
    args: &Value,
    current_thread: Option<&str>,
    default_cwd: Option<&str>,
    run_automation_id: Option<&str>,
) -> Result<AutomationOp, String> {
    let Some(object) = args.as_object() else {
        return Err("automation_update arguments must be a JSON object".to_string());
    };
    for forbidden in FORBIDDEN_PERMISSION_KEYS {
        if object.contains_key(*forbidden) {
            return Err(format!("automation_update cannot change sandbox or approval permissions (`{forbidden}`)"));
        }
    }
    let Some(mode) = object.get("mode").and_then(Value::as_str) else {
        return Err("automation_update requires `mode` (view, create, update, or delete)".to_string());
    };
    match mode {
        "view" => {
            let id = match object.get("id") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.trim().is_empty() => None,
                Some(Value::String(s)) => {
                    validate_id(s.trim())?;
                    Some(s.trim().to_string())
                }
                Some(_) => return Err("id must be a string".to_string()),
            };
            Ok(AutomationOp::View { id })
        }
        "create" => {
            if run_automation_id.is_some() {
                return Err("an automation run can update only its own automation, never create another".to_string());
            }
            let custom_id = match object.get("id") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if !s.trim().is_empty() => {
                    validate_id(s.trim())?;
                    Some(s.trim().to_string())
                }
                Some(Value::String(_)) => None,
                Some(_) => return Err("id must be a string".to_string()),
            };
            let name = object
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "create requires a non-empty `name`".to_string())?
                .to_string();
            let prompt = object
                .get("prompt")
                .and_then(Value::as_str)
                .ok_or_else(|| "create requires `prompt`".to_string())?
                .to_string();
            if prompt.trim().is_empty() {
                return Err("create requires a non-empty `prompt`".to_string());
            }
            let rrule = object
                .get("rrule")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "create requires `rrule`".to_string())?
                .to_string();
            if rrule.lines().any(|line| line.trim().starts_with("DTSTART")) {
                return Err("create does not take DTSTART in `rrule`; supply the recurrence rule".to_string());
            }
            validate_rrule_syntax(&rrule)?;
            let destination = match object.get("destination") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if matches!(s.as_str(), "thread" | "local") => Some(s.clone()),
                Some(_) => return Err("destination must be thread or local".to_string()),
            };
            let explicit_target = object
                .get("targetThreadId")
                .or_else(|| object.get("target_thread_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let kind = match object.get("kind").and_then(Value::as_str) {
                Some("cron") => "cron",
                Some("heartbeat") => "heartbeat",
                Some(other) => return Err(format!("kind must be cron or heartbeat, got `{other}`")),
                None if destination.as_deref() == Some("thread") || explicit_target.is_some() => "heartbeat",
                None => "cron",
            };
            let status = match object.get("status") {
                None | Some(Value::Null) => "ACTIVE".to_string(),
                Some(Value::String(s)) => normalize_status(s)?,
                Some(_) => return Err("status must be ACTIVE or PAUSED".to_string()),
            };
            let cwds = match parse_cwds(object)? {
                Some(list) => list,
                None if kind == "cron" => default_cwd.filter(|c| !c.trim().is_empty()).map(|c| vec![c.to_string()]).unwrap_or_default(),
                None => Vec::new(),
            };
            let model = match object.get("model") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
                Some(Value::String(_)) => None,
                Some(_) => return Err("model must be a string".to_string()),
            };
            let reasoning_effort = match object.get("reasoningEffort").or_else(|| object.get("reasoning_effort")) {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(normalize_effort(s)?),
                Some(_) => return Err("reasoningEffort must be a string".to_string()),
            };
            let target_thread_id = if kind == "heartbeat" {
                let chosen = explicit_target.or_else(|| current_thread.filter(|t| !t.trim().is_empty()).map(str::to_string));
                let Some(chosen) = chosen else {
                    return Err("heartbeat automation requires `targetThreadId`".to_string());
                };
                check_heartbeat_fit(custom_id.as_deref().unwrap_or(""), &prompt)?;
                Some(chosen)
            } else {
                if prompt.chars().count() > MAX_STANDALONE_PROMPT_CHARS {
                    return Err(format!("standalone prompt exceeds {MAX_STANDALONE_PROMPT_CHARS} characters"));
                }
                explicit_target
            };
            let run_in = match object.get("executionEnvironment").or_else(|| object.get("execution_environment")) {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(normalize_run_in(s)?),
                Some(_) => return Err("executionEnvironment must be local or worktree".to_string()),
            };
            let mut extra = collect_extra(object);
            if let Some(ref env) = run_in {
                extra.insert("execution_environment".to_string(), Value::String(env.clone()));
            }
            let mut body = json!({
                "id": custom_id,
                "kind": kind,
                "name": name,
                "prompt": prompt,
                "status": status,
                "rrule": rrule,
                "cwds": cwds,
                "model": model,
                "reasoning_effort": reasoning_effort,
                "target_thread_id": target_thread_id,
                "destination": destination,
            });
            if !extra.is_empty() {
                body["extra"] = Value::Object(extra);
            }
            if let Some(ref env) = run_in {
                body["sidecar"] = json!({ "run_in": env });
            }
            Ok(AutomationOp::Create {
                body,
                summary: CreateSummary {
                    name,
                    kind: kind.to_string(),
                    status,
                    rrule,
                    prompt,
                    cwds,
                    run_in,
                },
            })
        }
        "update" => {
            let id = object
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "update requires `id`".to_string())?
                .to_string();
            validate_id(&id)?;
            if let Some(own) = run_automation_id
                && own != id
            {
                return Err(format!("an automation run can update only its own automation (`{own}`), not `{id}`"));
            }
            let mut patch = Map::new();
            let mut changed = Vec::new();
            if let Some(kind_val) = object.get("kind")
                && !kind_val.is_null()
            {
                let Some(k) = kind_val.as_str().filter(|k| matches!(*k, "cron" | "heartbeat")) else {
                    return Err("kind must be cron or heartbeat".to_string());
                };
                patch.insert("kind".to_string(), Value::String(k.to_string()));
                changed.push(format!("kind={k}"));
            }
            if let Some(name_val) = object.get("name")
                && !name_val.is_null()
            {
                let Some(n) = name_val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    return Err("name must be a non-empty string".to_string());
                };
                patch.insert("name".to_string(), Value::String(n.to_string()));
                changed.push(format!("name=\"{n}\""));
            }
            if let Some(prompt_val) = object.get("prompt")
                && !prompt_val.is_null()
            {
                let Some(p) = prompt_val.as_str().filter(|s| !s.trim().is_empty()) else {
                    return Err("prompt must be a non-empty string".to_string());
                };
                if p.chars().count() > MAX_STANDALONE_PROMPT_CHARS {
                    return Err(format!("prompt exceeds {MAX_STANDALONE_PROMPT_CHARS} characters"));
                }
                patch.insert("prompt".to_string(), Value::String(p.to_string()));
                changed.push("prompt".to_string());
            }
            if let Some(status_val) = object.get("status")
                && !status_val.is_null()
            {
                let Some(s) = status_val.as_str() else {
                    return Err("status must be ACTIVE or PAUSED".to_string());
                };
                let normalized = normalize_status(s)?;
                changed.push(format!("status={normalized}"));
                patch.insert("status".to_string(), Value::String(normalized));
            }
            if let Some(rrule_val) = object.get("rrule")
                && !rrule_val.is_null()
            {
                let Some(r) = rrule_val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    return Err("rrule must be a non-empty string".to_string());
                };
                validate_rrule_syntax(r)?;
                patch.insert("rrule".to_string(), Value::String(r.to_string()));
                changed.push(format!("rrule={r}"));
            }
            if let Some(cwds) = parse_cwds(object)? {
                changed.push(format!("cwds ({})", cwds.len()));
                patch.insert("cwds".to_string(), json!(cwds));
            }
            if let Some(model_val) = object.get("model")
                && !model_val.is_null()
            {
                let Some(m) = model_val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    return Err("model must be a non-empty string".to_string());
                };
                patch.insert("model".to_string(), Value::String(m.to_string()));
                changed.push(format!("model={m}"));
            }
            if let Some(effort_val) = object.get("reasoningEffort").or_else(|| object.get("reasoning_effort"))
                && !effort_val.is_null()
            {
                let Some(e) = effort_val.as_str() else {
                    return Err("reasoningEffort must be a string".to_string());
                };
                let normalized = normalize_effort(e)?;
                changed.push(format!("reasoning_effort={normalized}"));
                patch.insert("reasoning_effort".to_string(), Value::String(normalized));
            }
            if let Some(target_val) = object.get("targetThreadId").or_else(|| object.get("target_thread_id"))
                && !target_val.is_null()
            {
                let Some(t) = target_val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    return Err("targetThreadId must be a non-empty string".to_string());
                };
                patch.insert("target_thread_id".to_string(), Value::String(t.to_string()));
                changed.push("target_thread_id".to_string());
            }
            if let Some(dest_val) = object.get("destination")
                && !dest_val.is_null()
            {
                let Some(d) = dest_val.as_str().filter(|s| matches!(*s, "thread" | "local")) else {
                    return Err("destination must be thread or local".to_string());
                };
                patch.insert("destination".to_string(), Value::String(d.to_string()));
                changed.push(format!("destination={d}"));
            }
            let run_in = match object.get("executionEnvironment").or_else(|| object.get("execution_environment")) {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(normalize_run_in(s)?),
                Some(_) => return Err("executionEnvironment must be local or worktree".to_string()),
            };
            let mut extra = collect_extra(object);
            if let Some(ref env) = run_in {
                extra.insert("execution_environment".to_string(), Value::String(env.clone()));
                changed.push(format!("execution_environment={env}"));
            }
            if !extra.is_empty() {
                for key in extra.keys() {
                    if key != "execution_environment" {
                        changed.push(key.clone());
                    }
                }
                patch.insert("extra".to_string(), Value::Object(extra));
            }
            if let Some(ref env) = run_in {
                patch.insert("sidecar".to_string(), json!({ "run_in": env }));
            }
            Ok(AutomationOp::Update { id, body: Value::Object(patch), summary: UpdateSummary { id: object["id"].as_str().unwrap_or_default().trim().to_string(), changed } })
        }
        "delete" => {
            if run_automation_id.is_some() {
                return Err("an automation run cannot delete an automation".to_string());
            }
            let id = object
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "delete requires `id`".to_string())?
                .to_string();
            validate_id(&id)?;
            Ok(AutomationOp::Delete { id })
        }
        other => Err(format!("unknown automation_update mode `{other}`; expected view, create, update, or delete")),
    }
}

fn short(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

/// Formats the YES/NO question a phone bridge asks before any create, update or delete (§3.3, §5).
pub fn phone_question(op: &AutomationOp) -> Option<String> {
    match op {
        AutomationOp::View { .. } => None,
        AutomationOp::Create { summary, .. } => {
            let mut lines = vec![
                format!("Create scheduled automation \"{}\"?", short(&summary.name, 80)),
                format!("Schedule: {}", summary.rrule),
                format!("Status: {}", summary.status),
            ];
            if !summary.cwds.is_empty() {
                lines.push(format!("Projects: {}", summary.cwds.join(", ")));
            }
            lines.push(format!("Prompt: {}", short(summary.prompt.trim(), 300)));
            lines.push(String::new());
            lines.push("Reply YES or NO.".to_string());
            Some(lines.join("\n"))
        }
        AutomationOp::Update { id, summary, .. } => {
            let fields = if summary.changed.is_empty() {
                "no fields".to_string()
            } else {
                summary.changed.join(", ")
            };
            Some(format!("Update scheduled automation `{id}` ({fields})?\n\nReply YES or NO."))
        }
        AutomationOp::Delete { id } => Some(format!("Delete scheduled automation `{id}`?\n\nReply YES or NO.")),
    }
}

/// Formats `GET /api/automations`'s response for a `view` call.
pub fn format_view_response(list_body: &Value, filter_id: Option<&str>) -> Result<String, String> {
    let items = list_body
        .get("automations")
        .and_then(Value::as_array)
        .ok_or_else(|| "ragon web returned no automations list".to_string())?;
    if let Some(id) = filter_id {
        let found = items
            .iter()
            .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id))
            .ok_or_else(|| format!("not found: {id}"))?;
        return serde_json::to_string_pretty(found).map_err(|err| err.to_string());
    }
    serde_json::to_string_pretty(list_body).map_err(|err| err.to_string())
}

/// The `(method, path, body)` to send to `ragon web` for a confirmed mutation.
pub fn mutation_request(op: &AutomationOp) -> Option<(&'static str, String, Option<Value>)> {
    match op {
        AutomationOp::View { .. } => None,
        AutomationOp::Create { body, .. } => Some(("POST", "/api/automations".to_string(), Some(body.clone()))),
        AutomationOp::Update { id, body, .. } => Some(("PATCH", format!("/api/automations/{id}"), Some(body.clone()))),
        AutomationOp::Delete { id } => Some(("DELETE", format!("/api/automations/{id}"), None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_create_keeps_paused_custom_model_and_unknown_keys() {
        let op = parse_call(
            &json!({
                "mode": "create",
                "name": "Morning lint",
                "prompt": "Run lint checks.",
                "status": "PAUSED",
                "rrule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
                "model": "custom/qwen-local",
                "reasoningEffort": "high",
                "executionEnvironment": "worktree",
                "future_flag": "keep-me",
            }),
            Some("th-1"),
            Some("/work/repo"),
            None,
        )
        .unwrap();
        let AutomationOp::Create { body, summary } = &op else { panic!("expected Create") };
        assert_eq!(body["status"], "PAUSED");
        assert_eq!(body["model"], "custom/qwen-local");
        assert_eq!(body["reasoning_effort"], "high");
        assert_eq!(body["cwds"], json!(["/work/repo"]));
        assert_eq!(body["extra"]["execution_environment"], "worktree");
        assert_eq!(body["extra"]["future_flag"], "keep-me");
        assert_eq!(body["sidecar"]["run_in"], "worktree");
        assert_eq!(summary.status, "PAUSED");
        assert!(phone_question(&op).unwrap().contains("Reply YES or NO."));
    }

    #[test]
    fn update_omits_unset_keys_so_model_and_status_survive() {
        let op = parse_call(
            &json!({
                "mode": "update",
                "id": "morning-lint",
                "prompt": "Updated prompt.",
            }),
            None,
            None,
            None,
        )
        .unwrap();
        let AutomationOp::Update { id, body, .. } = op else { panic!("expected Update") };
        assert_eq!(id, "morning-lint");
        let map = body.as_object().unwrap();
        assert_eq!(map.get("prompt"), Some(&json!("Updated prompt.")));
        assert!(!map.contains_key("model"), "omitted model must not be overwritten");
        assert!(!map.contains_key("status"), "omitted status must not be overwritten");
    }

    #[test]
    fn refuses_three_letter_weekday_permission_keys_and_cross_automation_runs() {
        let bad_day = parse_call(
            &json!({
                "mode": "create",
                "name": "Bad weekday",
                "prompt": "Check.",
                "rrule": "RRULE:FREQ=WEEKLY;BYDAY=MON",
            }),
            None,
            None,
            None,
        )
        .unwrap_err();
        assert!(bad_day.contains("BYDAY=MON") && bad_day.contains("MO,TU,WE,TH,FR,SA,SU"), "{bad_day}");

        let perm = parse_call(
            &json!({
                "mode": "update",
                "id": "a1",
                "sandbox": "danger-full-access",
            }),
            None,
            None,
            None,
        )
        .unwrap_err();
        assert!(perm.contains("cannot change sandbox or approval permissions"), "{perm}");

        assert!(parse_call(
            &json!({ "mode": "create", "name": "Other", "prompt": "x", "rrule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" }),
            None,
            None,
            Some("own-id"),
        )
        .is_err());
        assert!(parse_call(&json!({ "mode": "update", "id": "other-id", "prompt": "x" }), None, None, Some("own-id")).is_err());
        assert!(parse_call(&json!({ "mode": "delete", "id": "own-id" }), None, None, Some("own-id")).is_err());
        assert!(parse_call(&json!({ "mode": "update", "id": "own-id", "prompt": "x" }), None, None, Some("own-id")).is_ok());
    }
}
