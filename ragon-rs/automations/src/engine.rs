//! The implementation behind the public API of `ragon-automations` (`ragon-rs-automations@1`):
//! the file model, the sidecar, run records, the store and the RRULE engine.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Weekday};
use jiff::Timestamp;
use jiff::civil::{Date as JiffDate, DateTime as JiffDateTime, Time as JiffTime};
use jiff::tz::{Offset as JiffOffset, TimeZone as JiffTimeZone};
use toml_edit::{Array, DocumentMut, Item, Value as TomlEditValue};

use crate::definition::{
    AutomationCreate, AutomationError, AutomationFile, AutomationInfo, AutomationKind,
    AutomationPatch, AutomationStatus, AutomationStore, ByDayRule, HEARTBEAT_ENVELOPE_LIMIT,
    LoadedAutomation, MAX_ID_LEN, MAX_MAX_MINUTES, MAX_PROJECTS_PER_AUTOMATION,
    MAX_STANDALONE_PROMPT_CHARS, MEMORY_WARN_BYTES, MIN_MAX_MINUTES, NO_FINDINGS_SENTINEL, NO_IDENTITY,
    ParsedRrule, RUN_RETENTION_DAYS, Result, RruleFreq, RruleWeekday, RunRecord, RunState, SCHEMA_VERSION,
    SchedulerState, Sidecar, TRASH_RETENTION_DAYS, UnreadRun,
};

const KNOWN_FILE_KEYS: &[&str] = &[
    "version",
    "id",
    "kind",
    "name",
    "prompt",
    "status",
    "rrule",
    "cwds",
    "model",
    "reasoning_effort",
    "target_thread_id",
    "destination",
    "created_at",
    "updated_at",
    "resumed_at",
];

pub(crate) fn validate_automation_id(id: &str) -> Result<()> {
    if id.is_empty() {
        return Err(AutomationError::InvalidId(
            "id must not be empty".to_owned(),
        ));
    }
    if id.len() > MAX_ID_LEN {
        return Err(AutomationError::InvalidId(format!(
            "id exceeds {MAX_ID_LEN} characters"
        )));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(AutomationError::InvalidId(format!(
            "id '{id}' must contain only [A-Za-z0-9_-]"
        )));
    }
    Ok(())
}

pub(crate) fn make_automation_id(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 121 {
            break;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        slug.push_str("automation");
    }
    let suffix = rand::random::<u32>() & 0x00ff_ffff;
    format!("{slug}-{suffix:06x}")
}

pub(crate) fn make_run_id(now_ms: i64) -> String {
    let suffix = rand::random::<u32>() & 0x00ff_ffff;
    let stamp = now_ms.max(0);
    format!("run-{stamp}-{suffix:06x}")
}

pub(crate) fn format_heartbeat_envelope(
    automation_id: &str,
    current_time_iso: &str,
    instructions: &str,
) -> Result<String> {
    validate_automation_id(automation_id)?;
    if current_time_iso.is_empty()
        || current_time_iso.len() > 64
        || !current_time_iso
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'T' | b'Z' | b':' | b'.' | b'+' | b'-'))
    {
        return Err(AutomationError::Validation(
            "invalid heartbeat timestamp".to_owned(),
        ));
    }
    let envelope = format!(
        "<heartbeat>\n  <automation_id>{automation_id}</automation_id>\n  <current_time_iso>{current_time_iso}</current_time_iso>\n  <instructions>\n{instructions}\n  </instructions>\n</heartbeat>\n"
    );
    let cost = envelope
        .len()
        .saturating_add(envelope.lines().count().saturating_mul(6))
        .saturating_add(64);
    if cost > HEARTBEAT_ENVELOPE_LIMIT {
        return Err(AutomationError::Validation(format!(
            "heartbeat envelope size {cost} exceeds limit {HEARTBEAT_ENVELOPE_LIMIT}"
        )));
    }
    Ok(envelope)
}

pub(crate) fn validate_heartbeat_prompt(automation_id: &str, instructions: &str) -> Result<()> {
    let _ = format_heartbeat_envelope(
        automation_id,
        "2026-12-31T23:59:59.999999999+00:00",
        instructions,
    )?;
    Ok(())
}

pub(crate) fn format_automation_info(info: &AutomationInfo<'_>) -> String {
    let mut text = format!(
        "automation_id: {}\nname: {}\nrun_id: {}\nscheduled_time: {}\nmemory_md: {}\nif there is nothing to report, end with {}",
        info.automation_id,
        info.name,
        info.run_id,
        info.scheduled_time_iso,
        info.memory_path.display(),
        NO_FINDINGS_SENTINEL,
    );
    if info.memory_bytes > MEMORY_WARN_BYTES {
        text.push_str("\nwarning: memory.md exceeds 64 KiB; shorten memory.md on this run");
    }
    text
}

pub(crate) fn has_findings(worktree_changed: bool, final_message: &str) -> bool {
    if worktree_changed {
        return true;
    }
    let trimmed = final_message.trim();
    if trimmed.is_empty() {
        return false;
    }
    let last_line = trimmed.lines().next_back().unwrap_or("").trim();
    last_line != NO_FINDINGS_SENTINEL
}

fn normalize_new_rrule(rrule: &str) -> String {
    let trimmed = rrule.trim();
    if let Some(rest) = trimmed
        .strip_prefix("RRULE:")
        .or_else(|| trimmed.strip_prefix("rrule:"))
    {
        format!("RRULE:{}", rest.trim())
    } else {
        format!("RRULE:{trimmed}")
    }
}

fn preserve_rrule_prefix(existing: &str, updated: &str) -> String {
    let existing_has_prefix =
        existing.trim_start().starts_with("RRULE:") || existing.trim_start().starts_with("rrule:");
    let bare = updated
        .trim()
        .strip_prefix("RRULE:")
        .or_else(|| updated.trim().strip_prefix("rrule:"))
        .unwrap_or(updated.trim())
        .trim();
    if existing_has_prefix {
        format!("RRULE:{bare}")
    } else {
        bare.to_owned()
    }
}

pub(crate) fn file_new(input: AutomationCreate, now_ms: i64) -> Result<AutomationFile> {
    let id = match input.id {
        Some(explicit) => explicit,
        None => make_automation_id(&input.name),
    };
    let rrule = normalize_new_rrule(&input.rrule);
    let mut file = AutomationFile {
        version: SCHEMA_VERSION,
        id,
        kind: input.kind,
        name: input.name,
        prompt: input.prompt,
        status: input.status,
        rrule,
        cwds: input.cwds,
        model: input.model,
        reasoning_effort: input.reasoning_effort,
        target_thread_id: input.target_thread_id,
        destination: input.destination,
        created_at: now_ms,
        updated_at: now_ms,
        resumed_at: None,
        extra: input.extra,
        raw_toml: None,
    };
    file.validate()?;
    let rendered = render_fresh_doc(&file)?;
    file.raw_toml = Some(rendered);
    Ok(file)
}

pub(crate) fn file_parse(raw: &str, strict: bool) -> Result<AutomationFile> {
    let table: toml::Table =
        toml::from_str(raw).map_err(|err| AutomationError::TomlParse(err.to_string()))?;

    let version_i64 = match table.get("version") {
        Some(v) => v
            .as_integer()
            .ok_or_else(|| AutomationError::TomlParse("version must be an integer".to_owned()))?,
        None => i64::from(SCHEMA_VERSION),
    };
    let version = u32::try_from(version_i64)
        .map_err(|_| AutomationError::TomlParse("version must be non-negative".to_owned()))?;

    let id = req_str(&table, "id")?;
    let kind_str = req_str(&table, "kind")?;
    let kind = match kind_str.as_str() {
        "cron" => AutomationKind::Cron,
        "heartbeat" => AutomationKind::Heartbeat,
        other => {
            return Err(AutomationError::Validation(format!(
                "unknown automation kind '{other}'"
            )));
        }
    };
    let name = req_str(&table, "name")?;
    let prompt = req_str(&table, "prompt")?;
    let status_str = req_str(&table, "status")?;
    let status = match status_str.as_str() {
        "ACTIVE" => AutomationStatus::Active,
        "PAUSED" => AutomationStatus::Paused,
        other => {
            return Err(AutomationError::Validation(format!(
                "unknown automation status '{other}'"
            )));
        }
    };
    let rrule = req_str(&table, "rrule")?;
    let cwds = match table.get("cwds") {
        Some(val) => {
            let arr = val
                .as_array()
                .ok_or_else(|| AutomationError::TomlParse("cwds must be an array".to_owned()))?;
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str().ok_or_else(|| {
                    AutomationError::TomlParse("cwds entries must be strings".to_owned())
                })?;
                out.push(s.to_owned());
            }
            out
        }
        None => Vec::new(),
    };
    let model = opt_str(&table, "model")?;
    let reasoning_effort = opt_str(&table, "reasoning_effort")?;
    let target_thread_id = opt_str(&table, "target_thread_id")?;
    let destination = opt_str(&table, "destination")?;
    let created_at = req_int(&table, "created_at")?;
    let updated_at = match table.get("updated_at") {
        Some(v) => v.as_integer().ok_or_else(|| {
            AutomationError::TomlParse("updated_at must be an integer".to_owned())
        })?,
        None => created_at,
    };

    let resumed_at = table
        .get("resumed_at")
        .map(|v| {
            v.as_integer().ok_or_else(|| {
                AutomationError::TomlParse("resumed_at must be an integer".to_owned())
            })
        })
        .transpose()?;

    let mut extra = BTreeMap::new();
    for (k, v) in table {
        if !KNOWN_FILE_KEYS.contains(&k.as_str()) {
            extra.insert(k, v);
        }
    }

    let file = AutomationFile {
        version,
        id,
        kind,
        name,
        prompt,
        status,
        rrule,
        cwds,
        model,
        reasoning_effort,
        target_thread_id,
        destination,
        created_at,
        updated_at,
        resumed_at,
        extra,
        raw_toml: Some(raw.to_owned()),
    };
    if strict {
        file.validate()?;
    }
    Ok(file)
}

fn req_str(table: &toml::Table, key: &str) -> Result<String> {
    table
        .get(key)
        .ok_or_else(|| AutomationError::TomlParse(format!("missing required key '{key}'")))?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| AutomationError::TomlParse(format!("key '{key}' must be a string")))
}

fn opt_str(table: &toml::Table, key: &str) -> Result<Option<String>> {
    match table.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_str()
            .map(|s| Some(s.to_owned()))
            .ok_or_else(|| AutomationError::TomlParse(format!("key '{key}' must be a string"))),
    }
}

fn req_int(table: &toml::Table, key: &str) -> Result<i64> {
    table
        .get(key)
        .ok_or_else(|| AutomationError::TomlParse(format!("missing required key '{key}'")))?
        .as_integer()
        .ok_or_else(|| AutomationError::TomlParse(format!("key '{key}' must be an integer")))
}

pub(crate) fn file_validate(file: &AutomationFile) -> Result<()> {
    if file.version != SCHEMA_VERSION {
        return Err(AutomationError::Validation(format!(
            "unsupported automation version {}",
            file.version
        )));
    }
    validate_automation_id(&file.id)?;
    if file.name.trim().is_empty() {
        return Err(AutomationError::Validation(
            "name must not be empty".to_owned(),
        ));
    }
    if file.cwds.len() > MAX_PROJECTS_PER_AUTOMATION {
        return Err(AutomationError::Validation(format!(
            "cwds has {} entries, maximum is {MAX_PROJECTS_PER_AUTOMATION}",
            file.cwds.len()
        )));
    }
    if file.cwds.iter().any(|c| c.trim().is_empty()) {
        return Err(AutomationError::Validation(
            "cwds must not contain empty paths".to_owned(),
        ));
    }
    let _ = parse_rrule(&file.rrule)?;

    match file.kind {
        AutomationKind::Cron => {
            let chars = file.prompt.chars().count();
            if chars > MAX_STANDALONE_PROMPT_CHARS {
                return Err(AutomationError::Validation(format!(
                    "standalone prompt length {chars} exceeds {MAX_STANDALONE_PROMPT_CHARS} characters"
                )));
            }
        }
        AutomationKind::Heartbeat => {
            let Some(tid) = &file.target_thread_id else {
                return Err(AutomationError::Validation(
                    "heartbeat automation requires target_thread_id".to_owned(),
                ));
            };
            if tid.trim().is_empty() {
                return Err(AutomationError::Validation(
                    "heartbeat target_thread_id must not be empty".to_owned(),
                ));
            }
            if tid != tid.trim()
                || tid.len() > MAX_ID_LEN
                || tid.contains(['/', '\\'])
                || matches!(tid.as_str(), "." | "..")
                || tid.contains("://")
                || tid.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err(AutomationError::Validation(format!(
                    "invalid heartbeat target_thread_id '{tid}'"
                )));
            }
            if let Some(dest) = &file.destination
                && dest != "thread"
            {
                return Err(AutomationError::Validation(format!(
                    "heartbeat destination must be 'thread', got '{dest}'"
                )));
            }
            validate_heartbeat_prompt(&file.id, &file.prompt)?;
        }
    }
    Ok(())
}

pub(crate) fn file_apply_patch(
    file: &mut AutomationFile,
    patch: &AutomationPatch,
    now_ms: i64,
) -> Result<()> {
    let base = match &file.raw_toml {
        Some(s) => s.clone(),
        None => render_fresh_doc(file)?,
    };
    let mut doc: DocumentMut = base
        .parse()
        .map_err(|err: toml_edit::TomlError| AutomationError::TomlParse(err.to_string()))?;

    let mut next = file.clone();

    if let Some(kind) = patch.kind {
        next.kind = kind;
        set_value_preserving_decor(&mut doc, "kind", TomlEditValue::from(kind.as_str()));
    }
    if let Some(name) = &patch.name {
        next.name.clone_from(name);
        set_value_preserving_decor(&mut doc, "name", TomlEditValue::from(name.as_str()));
    }
    if let Some(prompt) = &patch.prompt {
        next.prompt.clone_from(prompt);
        set_value_preserving_decor(&mut doc, "prompt", TomlEditValue::from(prompt.as_str()));
    }
    if let Some(status) = patch.status {
        next.status = status;
        set_value_preserving_decor(&mut doc, "status", TomlEditValue::from(status.as_str()));
        if file.status == AutomationStatus::Paused && status == AutomationStatus::Active {
            next.resumed_at = Some(now_ms);
            set_value_preserving_decor(&mut doc, "resumed_at", TomlEditValue::from(now_ms));
        }
    }
    if let Some(rrule) = &patch.rrule {
        let adjusted = preserve_rrule_prefix(&file.rrule, rrule);
        set_value_preserving_decor(&mut doc, "rrule", TomlEditValue::from(adjusted.as_str()));
        next.rrule = adjusted;
    }
    if let Some(cwds) = &patch.cwds {
        next.cwds.clone_from(cwds);
        let mut arr = Array::new();
        for c in cwds {
            arr.push(c.as_str());
        }
        set_value_preserving_decor(&mut doc, "cwds", TomlEditValue::Array(arr));
    }
    if let Some(model_opt) = &patch.model {
        next.model.clone_from(model_opt);
        set_or_remove_str(&mut doc, "model", model_opt.as_deref());
    }
    if let Some(effort_opt) = &patch.reasoning_effort {
        next.reasoning_effort.clone_from(effort_opt);
        set_or_remove_str(&mut doc, "reasoning_effort", effort_opt.as_deref());
    }
    if let Some(tid_opt) = &patch.target_thread_id {
        next.target_thread_id.clone_from(tid_opt);
        set_or_remove_str(&mut doc, "target_thread_id", tid_opt.as_deref());
    }
    if let Some(dest_opt) = &patch.destination {
        next.destination.clone_from(dest_opt);
        set_or_remove_str(&mut doc, "destination", dest_opt.as_deref());
    }
    for (k, v) in &patch.extra {
        if !KNOWN_FILE_KEYS.contains(&k.as_str()) {
            next.extra.insert(k.clone(), v.clone());
            let item = toml_value_to_edit_item(v)?;
            set_item_preserving_decor(&mut doc, k, item);
        }
    }

    next.updated_at = now_ms;
    set_value_preserving_decor(&mut doc, "updated_at", TomlEditValue::from(now_ms));

    next.validate()?;
    next.raw_toml = Some(doc.to_string());
    *file = next;
    Ok(())
}

fn set_or_remove_str(doc: &mut DocumentMut, key: &str, val: Option<&str>) {
    match val {
        Some(s) => set_value_preserving_decor(doc, key, TomlEditValue::from(s)),
        None => {
            doc.remove(key);
        }
    }
}

fn set_value_preserving_decor(doc: &mut DocumentMut, key: &str, mut val: TomlEditValue) {
    if let Some(Item::Value(existing)) = doc.get_mut(key) {
        let prefix = existing.decor().prefix().cloned();
        let suffix = existing.decor().suffix().cloned();
        if let Some(p) = prefix {
            val.decor_mut().set_prefix(p);
        }
        if let Some(s) = suffix {
            val.decor_mut().set_suffix(s);
        }
        *existing = val;
    } else {
        doc.insert(key, Item::Value(val));
    }
}

fn set_item_preserving_decor(doc: &mut DocumentMut, key: &str, item: Item) {
    match item {
        Item::Value(v) => set_value_preserving_decor(doc, key, v),
        other => {
            doc.insert(key, other);
        }
    }
}

fn toml_value_to_edit_item(val: &toml::Value) -> Result<Item> {
    let mut wrapper = toml::Table::new();
    wrapper.insert("v".to_owned(), val.clone());
    let serialized =
        toml::to_string(&wrapper).map_err(|e| AutomationError::TomlParse(e.to_string()))?;
    let parsed: DocumentMut = serialized
        .parse()
        .map_err(|e: toml_edit::TomlError| AutomationError::TomlParse(e.to_string()))?;
    parsed
        .get("v")
        .cloned()
        .ok_or_else(|| AutomationError::TomlParse("failed to encode extra TOML value".to_owned()))
}

fn render_fresh_doc(file: &AutomationFile) -> Result<String> {
    let mut doc = DocumentMut::new();
    doc.insert("version", toml_edit::value(i64::from(file.version)));
    doc.insert("id", toml_edit::value(file.id.as_str()));
    doc.insert("kind", toml_edit::value(file.kind.as_str()));
    doc.insert("name", toml_edit::value(file.name.as_str()));
    doc.insert("prompt", toml_edit::value(file.prompt.as_str()));
    doc.insert("status", toml_edit::value(file.status.as_str()));
    doc.insert("rrule", toml_edit::value(file.rrule.as_str()));
    let mut cwds = Array::new();
    for c in &file.cwds {
        cwds.push(c.as_str());
    }
    doc.insert("cwds", Item::Value(TomlEditValue::Array(cwds)));
    if let Some(m) = &file.model {
        doc.insert("model", toml_edit::value(m.as_str()));
    }
    if let Some(e) = &file.reasoning_effort {
        doc.insert("reasoning_effort", toml_edit::value(e.as_str()));
    }
    if let Some(tid) = &file.target_thread_id {
        doc.insert("target_thread_id", toml_edit::value(tid.as_str()));
    }
    if let Some(dest) = &file.destination {
        doc.insert("destination", toml_edit::value(dest.as_str()));
    }
    doc.insert("created_at", toml_edit::value(file.created_at));
    doc.insert("updated_at", toml_edit::value(file.updated_at));
    if let Some(resumed_at) = file.resumed_at {
        doc.insert("resumed_at", toml_edit::value(resumed_at));
    }
    for (k, v) in &file.extra {
        if !KNOWN_FILE_KEYS.contains(&k.as_str()) {
            doc.insert(k, toml_value_to_edit_item(v)?);
        }
    }
    Ok(doc.to_string())
}

pub(crate) fn file_to_toml_string(file: &AutomationFile) -> Result<String> {
    let Some(base) = &file.raw_toml else {
        return render_fresh_doc(file);
    };
    let mut doc: DocumentMut = match base.parse() {
        Ok(d) => d,
        Err(_) => return render_fresh_doc(file),
    };
    let Ok(orig) = file_parse(base, false) else {
        return render_fresh_doc(file);
    };

    if file.version != orig.version {
        set_value_preserving_decor(
            &mut doc,
            "version",
            TomlEditValue::from(i64::from(file.version)),
        );
    }
    if file.id != orig.id {
        set_value_preserving_decor(&mut doc, "id", TomlEditValue::from(file.id.as_str()));
    }
    if file.kind != orig.kind {
        set_value_preserving_decor(&mut doc, "kind", TomlEditValue::from(file.kind.as_str()));
    }
    if file.name != orig.name {
        set_value_preserving_decor(&mut doc, "name", TomlEditValue::from(file.name.as_str()));
    }
    if file.prompt != orig.prompt {
        set_value_preserving_decor(
            &mut doc,
            "prompt",
            TomlEditValue::from(file.prompt.as_str()),
        );
    }
    if file.status != orig.status {
        set_value_preserving_decor(
            &mut doc,
            "status",
            TomlEditValue::from(file.status.as_str()),
        );
    }
    if file.rrule != orig.rrule {
        set_value_preserving_decor(&mut doc, "rrule", TomlEditValue::from(file.rrule.as_str()));
    }
    if file.cwds != orig.cwds {
        let mut arr = Array::new();
        for c in &file.cwds {
            arr.push(c.as_str());
        }
        set_value_preserving_decor(&mut doc, "cwds", TomlEditValue::Array(arr));
    }
    if file.model != orig.model {
        set_or_remove_str(&mut doc, "model", file.model.as_deref());
    }
    if file.reasoning_effort != orig.reasoning_effort {
        set_or_remove_str(
            &mut doc,
            "reasoning_effort",
            file.reasoning_effort.as_deref(),
        );
    }
    if file.target_thread_id != orig.target_thread_id {
        set_or_remove_str(
            &mut doc,
            "target_thread_id",
            file.target_thread_id.as_deref(),
        );
    }
    if file.destination != orig.destination {
        set_or_remove_str(&mut doc, "destination", file.destination.as_deref());
    }
    if file.created_at != orig.created_at {
        set_value_preserving_decor(&mut doc, "created_at", TomlEditValue::from(file.created_at));
    }
    if file.updated_at != orig.updated_at {
        set_value_preserving_decor(&mut doc, "updated_at", TomlEditValue::from(file.updated_at));
    }
    if file.resumed_at != orig.resumed_at {
        if let Some(resumed_at) = file.resumed_at {
            set_value_preserving_decor(&mut doc, "resumed_at", TomlEditValue::from(resumed_at));
        } else {
            doc.remove("resumed_at");
        }
    }
    for k in orig.extra.keys() {
        if !KNOWN_FILE_KEYS.contains(&k.as_str()) && !file.extra.contains_key(k) {
            doc.remove(k);
        }
    }
    for (k, v) in &file.extra {
        if !KNOWN_FILE_KEYS.contains(&k.as_str()) && orig.extra.get(k) != Some(v) {
            let item = toml_value_to_edit_item(v)?;
            set_item_preserving_decor(&mut doc, k, item);
        }
    }
    Ok(doc.to_string())
}

pub(crate) fn sidecar_parse(raw: &str) -> Result<Sidecar> {
    let sidecar: Sidecar =
        toml::from_str(raw).map_err(|e| AutomationError::TomlParse(e.to_string()))?;
    sidecar.validate()?;
    Ok(sidecar)
}

pub(crate) fn sidecar_validate(sidecar: &Sidecar) -> Result<()> {
    if let Some(minutes) = sidecar.max_minutes
        && !(MIN_MAX_MINUTES..=MAX_MAX_MINUTES).contains(&minutes)
    {
        return Err(AutomationError::Validation(format!(
            "max_minutes must be in {MIN_MAX_MINUTES}..={MAX_MAX_MINUTES}, got {minutes}"
        )));
    }
    if let Some(hours) = sidecar.catch_up_hours
        && hours == 0
    {
        return Err(AutomationError::Validation(
            "catch_up_hours must be >= 1".to_owned(),
        ));
    }
    if let Some(best_of) = sidecar.best_of
        && best_of == 0
    {
        return Err(AutomationError::Validation(
            "best_of must be >= 1".to_owned(),
        ));
    }
    if let Some(window_end) = &sidecar.window_end {
        parse_hhmm(window_end).ok_or_else(|| {
            AutomationError::Validation(format!(
                "window_end must be HH:MM (00:00..=23:59), got '{window_end}'"
            ))
        })?;
    }
    if let Some(anchor) = &sidecar.anchor {
        parse_anchor_spec(anchor)?;
    }
    if let Some(last_queued) = &sidecar.last_queued {
        parse_iso_date(last_queued).ok_or_else(|| {
            AutomationError::Validation(format!(
                "last_queued must be YYYY-MM-DD, got '{last_queued}'"
            ))
        })?;
    }
    Ok(())
}

enum AnchorSpec {
    LocalDate(NaiveDate),
    InstantMs(i64),
}

fn parse_hhmm(raw: &str) -> Option<(u8, u8)> {
    let (h_str, m_str) = raw.split_once(':')?;
    if h_str.len() != 2
        || m_str.len() != 2
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hour: u8 = h_str.parse().ok()?;
    let minute: u8 = m_str.parse().ok()?;
    (hour <= 23 && minute <= 59).then_some((hour, minute))
}

fn parse_iso_date(raw: &str) -> Option<NaiveDate> {
    if raw.len() != 10 {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if !bytes[0..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()
}

fn parse_anchor_spec(raw: &str) -> Result<AnchorSpec> {
    let trimmed = raw.trim();
    if let Some(date) = parse_iso_date(trimmed) {
        return Ok(AnchorSpec::LocalDate(date));
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Ok(AnchorSpec::InstantMs(dt.timestamp_millis()));
    }
    Err(AutomationError::Validation(format!(
        "anchor must be YYYY-MM-DD or RFC 3339 timestamp, got '{raw}'"
    )))
}

pub(crate) fn resolve_anchor_ms(sidecar: &Sidecar, tz: &str, created_at_ms: i64) -> Result<i64> {
    if let Some(raw) = &sidecar.anchor {
        match parse_anchor_spec(raw)? {
            AnchorSpec::InstantMs(ms) => return Ok(ms),
            AnchorSpec::LocalDate(date) => {
                let zone = resolve_timezone(tz)?;
                let midnight = date.and_hms_opt(0, 0, 0).ok_or_else(|| {
                    AutomationError::InvalidRrule("anchor midnight out of range".to_owned())
                })?;
                return local_to_millis(&zone, midnight).ok_or_else(|| {
                    AutomationError::InvalidRrule(format!("anchor date '{raw}' out of range"))
                });
            }
        }
    }
    if sidecar.is_night() {
        return Ok(created_at_ms.div_euclid(60_000) * 60_000);
    }
    Ok(created_at_ms)
}

pub(crate) fn local_date_iso(ts_ms: i64, tz: &str) -> Result<String> {
    let zone = resolve_timezone(tz)?;
    let ts = Timestamp::from_millisecond(ts_ms)
        .map_err(|_| AutomationError::InvalidRrule("timestamp out of range".to_owned()))?;
    let civil = zone.to_datetime(ts);
    Ok(format!(
        "{:04}-{:02}-{:02}",
        civil.year(),
        i8::from(civil.month()),
        civil.day()
    ))
}

pub(crate) fn sidecar_to_toml_string(sidecar: &Sidecar) -> Result<String> {
    sidecar.validate()?;
    toml::to_string(sidecar).map_err(|e| AutomationError::TomlParse(e.to_string()))
}

// --------------------------------------------------------------------------- RRULE & due times

pub(crate) fn parse_rrule(rrule: &str) -> Result<ParsedRrule> {
    let trimmed = rrule.trim();
    if trimmed.is_empty() {
        return Err(AutomationError::InvalidRrule(
            "empty RRULE string".to_owned(),
        ));
    }
    let (had_prefix, body) = if let Some(rest) = trimmed.strip_prefix("RRULE:") {
        (true, rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix("rrule:") {
        (true, rest.trim())
    } else {
        (false, trimmed)
    };
    if body.is_empty() {
        return Err(AutomationError::InvalidRrule("empty RRULE body".to_owned()));
    }

    let mut freq: Option<RruleFreq> = None;
    let mut interval: u32 = 1;
    let mut count: Option<u32> = None;
    let mut until_ms: Option<i64> = None;
    let mut wkst = RruleWeekday::Mo;
    let mut by_second = Vec::new();
    let mut by_minute = Vec::new();
    let mut by_hour = Vec::new();
    let mut by_day = Vec::new();
    let mut by_month_day = Vec::new();
    let mut by_month = Vec::new();
    let mut by_set_pos = Vec::new();
    let mut rounded_bysecond = false;
    let mut seen_keys = Vec::new();

    for part in body.split(';') {
        if part.is_empty() {
            return Err(AutomationError::InvalidRrule(
                "empty RRULE component".to_owned(),
            ));
        }
        let Some((raw_key, raw_val)) = part.split_once('=') else {
            return Err(AutomationError::InvalidRrule(format!(
                "missing '=' in RRULE component '{part}'"
            )));
        };
        let key = raw_key.trim().to_ascii_uppercase();
        let val = raw_val.trim();
        if val.is_empty() {
            return Err(AutomationError::InvalidRrule(format!(
                "empty value for RRULE key '{key}'"
            )));
        }
        if seen_keys.contains(&key) {
            return Err(AutomationError::InvalidRrule(format!(
                "duplicate RRULE key '{key}'"
            )));
        }
        seen_keys.push(key.clone());

        match key.as_str() {
            "FREQ" => {
                freq = Some(match val.to_ascii_uppercase().as_str() {
                    "MINUTELY" => RruleFreq::Minutely,
                    "HOURLY" => RruleFreq::Hourly,
                    "DAILY" => RruleFreq::Daily,
                    "WEEKLY" => RruleFreq::Weekly,
                    "MONTHLY" => RruleFreq::Monthly,
                    "YEARLY" => RruleFreq::Yearly,
                    other => {
                        return Err(AutomationError::InvalidRrule(format!(
                            "unsupported FREQ '{other}'"
                        )));
                    }
                });
            }
            "INTERVAL" => {
                let parsed: u32 = val.parse().map_err(|_| {
                    AutomationError::InvalidRrule(format!("invalid INTERVAL '{val}'"))
                })?;
                if parsed == 0 {
                    return Err(AutomationError::InvalidRrule(
                        "INTERVAL=0 is invalid; must be >= 1".to_owned(),
                    ));
                }
                interval = parsed;
            }
            "COUNT" => {
                let parsed: u32 = val
                    .parse()
                    .map_err(|_| AutomationError::InvalidRrule(format!("invalid COUNT '{val}'")))?;
                if parsed == 0 {
                    return Err(AutomationError::InvalidRrule(
                        "COUNT must be >= 1".to_owned(),
                    ));
                }
                count = Some(parsed);
            }
            "UNTIL" => {
                until_ms = Some(parse_until_utc(val)?);
            }
            "BYSECOND" => {
                for tok in val.split(',') {
                    let s: u8 = tok.parse().map_err(|_| {
                        AutomationError::InvalidRrule(format!("invalid BYSECOND '{tok}'"))
                    })?;
                    if s > 59 {
                        return Err(AutomationError::InvalidRrule(format!(
                            "BYSECOND {s} out of range 0..=59"
                        )));
                    }
                    if s != 0 {
                        rounded_bysecond = true;
                    }
                    if !by_second.contains(&0) {
                        by_second.push(0);
                    }
                }
            }
            "BYMINUTE" => {
                for tok in val.split(',') {
                    let m: u8 = tok.parse().map_err(|_| {
                        AutomationError::InvalidRrule(format!("invalid BYMINUTE '{tok}'"))
                    })?;
                    if m > 59 {
                        return Err(AutomationError::InvalidRrule(format!(
                            "BYMINUTE {m} out of range 0..=59"
                        )));
                    }
                    by_minute.push(m);
                }
                by_minute.sort_unstable();
                by_minute.dedup();
            }
            "BYHOUR" => {
                for tok in val.split(',') {
                    let h: u8 = tok.parse().map_err(|_| {
                        AutomationError::InvalidRrule(format!("invalid BYHOUR '{tok}'"))
                    })?;
                    if h > 23 {
                        return Err(AutomationError::InvalidRrule(format!(
                            "BYHOUR {h} out of range 0..=23"
                        )));
                    }
                    by_hour.push(h);
                }
                by_hour.sort_unstable();
                by_hour.dedup();
            }
            "BYDAY" => {
                for tok in val.split(',') {
                    by_day.push(parse_byday_token(tok)?);
                }
            }
            "BYMONTHDAY" => {
                for tok in val.split(',') {
                    let d: i8 = tok.parse().map_err(|_| {
                        AutomationError::InvalidRrule(format!("invalid BYMONTHDAY '{tok}'"))
                    })?;
                    if d == 0 || !(-31..=31).contains(&d) {
                        return Err(AutomationError::InvalidRrule(format!(
                            "BYMONTHDAY {d} out of range"
                        )));
                    }
                    by_month_day.push(d);
                }
            }
            "BYMONTH" => {
                for tok in val.split(',') {
                    let m: u8 = tok.parse().map_err(|_| {
                        AutomationError::InvalidRrule(format!("invalid BYMONTH '{tok}'"))
                    })?;
                    if !(1..=12).contains(&m) {
                        return Err(AutomationError::InvalidRrule(format!(
                            "BYMONTH {m} out of range 1..=12"
                        )));
                    }
                    by_month.push(m);
                }
                by_month.sort_unstable();
                by_month.dedup();
            }
            "BYSETPOS" => {
                for tok in val.split(',') {
                    let p: i16 = tok.parse().map_err(|_| {
                        AutomationError::InvalidRrule(format!("invalid BYSETPOS '{tok}'"))
                    })?;
                    if p == 0 || !(-366..=366).contains(&p) {
                        return Err(AutomationError::InvalidRrule(format!(
                            "BYSETPOS {p} out of range"
                        )));
                    }
                    by_set_pos.push(p);
                }
            }
            "WKST" => {
                let b = parse_byday_token(val)?;
                if b.ordinal.is_some() {
                    return Err(AutomationError::InvalidRrule(format!(
                        "WKST '{val}' must not carry an ordinal"
                    )));
                }
                wkst = b.weekday;
            }
            other => {
                return Err(AutomationError::InvalidRrule(format!(
                    "unknown RRULE part '{other}'"
                )));
            }
        }
    }

    let Some(freq) = freq else {
        return Err(AutomationError::InvalidRrule(
            "RRULE missing required FREQ=".to_owned(),
        ));
    };
    if count.is_some() && until_ms.is_some() {
        return Err(AutomationError::InvalidRrule(
            "COUNT and UNTIL must not both appear in an RRULE".to_owned(),
        ));
    }
    if !matches!(freq, RruleFreq::Monthly | RruleFreq::Yearly)
        && by_day.iter().any(|b| b.ordinal.is_some())
    {
        return Err(AutomationError::InvalidRrule(
            "BYDAY numeric ordinals are only valid with FREQ=MONTHLY or FREQ=YEARLY".to_owned(),
        ));
    }
    if freq == RruleFreq::Weekly && !by_month_day.is_empty() {
        return Err(AutomationError::InvalidRrule(
            "BYMONTHDAY is not valid with FREQ=WEEKLY".to_owned(),
        ));
    }

    Ok(ParsedRrule {
        freq,
        interval,
        count,
        until_ms,
        wkst,
        by_second,
        by_minute,
        by_hour,
        by_day,
        by_month_day,
        by_month,
        by_set_pos,
        had_prefix,
        rounded_bysecond,
    })
}

fn parse_byday_token(tok: &str) -> Result<ByDayRule> {
    let trimmed = tok.trim();
    if trimmed.len() < 2 || !trimmed.is_ascii() {
        return Err(AutomationError::InvalidRrule(format!(
            "invalid BYDAY value '{tok}': expected MO, TU, WE, TH, FR, SA, or SU"
        )));
    }
    let up = trimmed.to_ascii_uppercase();
    let split_at = up.len() - 2;
    let (ord_part, wd_part) = up.split_at(split_at);
    let weekday = match wd_part {
        "MO" => RruleWeekday::Mo,
        "TU" => RruleWeekday::Tu,
        "WE" => RruleWeekday::We,
        "TH" => RruleWeekday::Th,
        "FR" => RruleWeekday::Fr,
        "SA" => RruleWeekday::Sa,
        "SU" => RruleWeekday::Su,
        _ => {
            return Err(AutomationError::InvalidRrule(format!(
                "invalid BYDAY value '{tok}': expected two-letter weekday MO..SU"
            )));
        }
    };
    let ordinal = if ord_part.is_empty() {
        None
    } else {
        let n: i8 = ord_part.parse().map_err(|_| {
            AutomationError::InvalidRrule(format!(
                "invalid BYDAY value '{tok}': expected optional ordinal plus MO..SU"
            ))
        })?;
        if n == 0 || !(-53..=53).contains(&n) {
            return Err(AutomationError::InvalidRrule(format!(
                "BYDAY ordinal {n} out of range in '{tok}'"
            )));
        }
        Some(n)
    };
    Ok(ByDayRule { ordinal, weekday })
}

fn parse_until_utc(val: &str) -> Result<i64> {
    let up = val.to_ascii_uppercase();
    if up.len() == 8 {
        let date = NaiveDate::parse_from_str(&up, "%Y%m%d")
            .map_err(|_| AutomationError::InvalidRrule(format!("invalid UNTIL '{val}'")))?;
        let dt = date
            .and_hms_opt(23, 59, 59)
            .ok_or_else(|| AutomationError::InvalidRrule("invalid UNTIL time".to_owned()))?;
        return Ok(dt.and_utc().timestamp_millis());
    }
    let stripped = up.strip_suffix('Z').unwrap_or(&up);
    let dt = NaiveDateTime::parse_from_str(stripped, "%Y%m%dT%H%M%S")
        .map_err(|_| AutomationError::InvalidRrule(format!("invalid UNTIL '{val}'")))?;
    Ok(dt.and_utc().timestamp_millis())
}

fn resolve_timezone(tz: &str) -> Result<JiffTimeZone> {
    let trimmed = tz.trim();
    if trimmed.is_empty() || !trimmed.is_ascii() {
        return Err(AutomationError::InvalidRrule(format!(
            "invalid timezone '{tz}'"
        )));
    }
    if matches!(trimmed, "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "Z") {
        return Ok(JiffTimeZone::UTC);
    }
    if (trimmed.starts_with('+') || trimmed.starts_with('-')) && trimmed.len() == 6 {
        let sign = if trimmed.starts_with('-') { -1 } else { 1 };
        if !trimmed[1..3].bytes().all(|b| b.is_ascii_digit())
            || !trimmed[4..6].bytes().all(|b| b.is_ascii_digit())
        {
            return Err(AutomationError::InvalidRrule(format!(
                "invalid timezone offset '{tz}'"
            )));
        }
        let hours: i32 = trimmed[1..3]
            .parse()
            .map_err(|_| AutomationError::InvalidRrule(format!("invalid timezone '{tz}'")))?;
        let mins: i32 = trimmed[4..6]
            .parse()
            .map_err(|_| AutomationError::InvalidRrule(format!("invalid timezone '{tz}'")))?;
        if &trimmed[3..4] == ":" && hours <= 23 && mins <= 59 {
            let secs = sign * (hours * 3600 + mins * 60);
            let offset = JiffOffset::from_seconds(secs)
                .map_err(|_| AutomationError::InvalidRrule(format!("invalid timezone '{tz}'")))?;
            return Ok(JiffTimeZone::fixed(offset));
        }
        return Err(AutomationError::InvalidRrule(format!(
            "invalid timezone offset '{tz}'"
        )));
    }
    JiffTimeZone::get(trimmed)
        .map_err(|_| AutomationError::InvalidRrule(format!("unknown IANA timezone '{tz}'")))
}

fn to_chrono_weekday(wd: RruleWeekday) -> Weekday {
    match wd {
        RruleWeekday::Mo => Weekday::Mon,
        RruleWeekday::Tu => Weekday::Tue,
        RruleWeekday::We => Weekday::Wed,
        RruleWeekday::Th => Weekday::Thu,
        RruleWeekday::Fr => Weekday::Fri,
        RruleWeekday::Sa => Weekday::Sat,
        RruleWeekday::Su => Weekday::Sun,
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let Some(next_first) = NaiveDate::from_ymd_opt(ny, nm, 1) else {
        return 30;
    };
    let Some(last) = next_first.pred_opt() else {
        return 30;
    };
    last.day()
}

pub(crate) fn next_occurrences(
    rrule: &str,
    tz: &str,
    anchor_ms: i64,
    after_ms: i64,
    limit: usize,
    min_interval_minutes: Option<u32>,
) -> Result<Vec<i64>> {
    let parsed = parse_rrule(rrule)?;
    let zone = resolve_timezone(tz)?;
    if limit == 0 {
        return Ok(Vec::new());
    }
    generate_occurrences(
        &parsed,
        &zone,
        anchor_ms,
        after_ms,
        None,
        limit,
        min_interval_minutes,
    )
}

const MAX_CIVIL_YEAR: i32 = 9_999;
const MAX_TIMESTAMP_MS: i64 = 253_402_300_799_999; // 9999-12-31T23:59:59.999Z
const DUE_BETWEEN_MAX_RESULTS: usize = 1_000_000;

pub(crate) fn due_between(
    rrule: &str,
    tz: &str,
    anchor_ms: i64,
    after_ms: i64,
    up_to_ms: i64,
    min_interval_minutes: Option<u32>,
) -> Result<Vec<i64>> {
    let parsed = parse_rrule(rrule)?;
    let zone = resolve_timezone(tz)?;
    if up_to_ms <= after_ms {
        return Ok(Vec::new());
    }
    generate_occurrences(
        &parsed,
        &zone,
        anchor_ms,
        after_ms,
        Some(up_to_ms),
        DUE_BETWEEN_MAX_RESULTS,
        min_interval_minutes,
    )
}

fn generate_occurrences(
    rule: &ParsedRrule,
    zone: &JiffTimeZone,
    anchor_ms: i64,
    after_ms: i64,
    up_to_ms: Option<i64>,
    limit: usize,
    min_interval_minutes: Option<u32>,
) -> Result<Vec<i64>> {
    let anchor_ts = Timestamp::from_millisecond(anchor_ms)
        .map_err(|_| AutomationError::InvalidRrule("anchor_ms out of range".to_owned()))?;
    let anchor_civil = zone.to_datetime(anchor_ts);
    let anchor_date = NaiveDate::from_ymd_opt(
        i32::from(anchor_civil.year()),
        u32::try_from(anchor_civil.month()).unwrap_or(1),
        u32::try_from(anchor_civil.day()).unwrap_or(1),
    )
    .ok_or_else(|| AutomationError::InvalidRrule("anchor date out of range".to_owned()))?;
    let anchor_time = NaiveTime::from_hms_opt(
        u32::try_from(anchor_civil.hour()).unwrap_or(0),
        u32::try_from(anchor_civil.minute()).unwrap_or(0),
        u32::try_from(anchor_civil.second()).unwrap_or(0),
    )
    .ok_or_else(|| AutomationError::InvalidRrule("anchor time out of range".to_owned()))?;
    let anchor_naive = NaiveDateTime::new(anchor_date, anchor_time);

    let default_hour = u8::try_from(anchor_naive.hour()).unwrap_or(0);
    let default_minute = u8::try_from(anchor_naive.minute()).unwrap_or(0);
    let default_second = if rule.by_second.is_empty() && !rule.rounded_bysecond {
        u8::try_from(anchor_naive.second()).unwrap_or(0)
    } else {
        0
    };

    let hours: Vec<u8> = if rule.by_hour.is_empty() {
        vec![default_hour]
    } else {
        rule.by_hour.clone()
    };
    let minutes: Vec<u8> = if rule.by_minute.is_empty() {
        vec![default_minute]
    } else {
        rule.by_minute.clone()
    };

    let mut results = Vec::new();
    // A cell: a path that jumps over occurrences adds them to the count itself.
    let emitted_total = std::cell::Cell::new(0_u32);
    let mut last_seen_ms: Option<i64> = None;
    let mut last_occurrence_ms: Option<i64> = None;
    let floor_ms: Option<i64> = min_interval_minutes.map(|m| i64::from(m.max(1)) * 60_000);
    let skip_target_ms = after_ms.saturating_sub(floor_ms.unwrap_or(0));

    let mut accept = |candidate_ms: i64| -> ControlFlow {
        if candidate_ms < anchor_ms {
            return ControlFlow::Continue;
        }
        if last_seen_ms.is_some_and(|prev| candidate_ms <= prev) {
            return ControlFlow::Continue;
        }
        last_seen_ms = Some(candidate_ms);
        if let (Some(min_gap), Some(prev_occ)) = (floor_ms, last_occurrence_ms)
            && candidate_ms.saturating_sub(prev_occ) < min_gap
        {
            return ControlFlow::Continue;
        }
        if let Some(until) = rule.until_ms
            && candidate_ms > until
        {
            return ControlFlow::Stop;
        }
        last_occurrence_ms = Some(candidate_ms);
        emitted_total.set(emitted_total.get().saturating_add(1));
        if let Some(max_count) = rule.count
            && emitted_total.get() > max_count
        {
            return ControlFlow::Stop;
        }
        if let Some(ceiling) = up_to_ms
            && candidate_ms > ceiling
        {
            return ControlFlow::Stop;
        }
        if candidate_ms > after_ms {
            results.push(candidate_ms);
            if results.len() >= limit {
                return ControlFlow::Stop;
            }
        }
        if let Some(max_count) = rule.count
            && emitted_total.get() == max_count
        {
            return ControlFlow::Stop;
        }
        ControlFlow::Continue
    };

    match rule.freq {
        RruleFreq::Minutely => {
            let has_by_filters = !rule.by_minute.is_empty()
                || !rule.by_hour.is_empty()
                || !rule.by_day.is_empty()
                || !rule.by_month_day.is_empty()
                || !rule.by_month.is_empty()
                || !rule.by_set_pos.is_empty();
            if !has_by_filters {
                let eff_interval = match min_interval_minutes {
                    Some(floor) => rule.interval.max(floor.max(1)),
                    None => rule.interval,
                };
                let step_ms = i64::from(eff_interval) * 60_000;
                let base_ms = if rule.rounded_bysecond || !rule.by_second.is_empty() {
                    anchor_ms.div_euclid(60_000) * 60_000
                } else {
                    anchor_ms
                };
                let mut cur = if after_ms > base_ms {
                    let jumps = after_ms.saturating_sub(base_ms).div_euclid(step_ms);
                    // The grid points jumped over count towards COUNT; one that rounding put
                    // before the anchor is no occurrence.
                    let before_anchor = i64::from(jumps > 0 && base_ms < anchor_ms);
                    emitted_total.set(u32::try_from(jumps - before_anchor).unwrap_or(u32::MAX));
                    base_ms.saturating_add(jumps.saturating_mul(step_ms))
                } else {
                    base_ms
                };
                let max_iters = limit.saturating_add(32).min(2_000_000);
                for _ in 0..max_iters {
                    if cur > MAX_TIMESTAMP_MS || accept(cur) == ControlFlow::Stop {
                        break;
                    }
                    let Some(next_cur) = cur.checked_add(step_ms) else {
                        break;
                    };
                    cur = next_cur;
                }
            } else {
                let step_mins = i64::from(rule.interval);
                let base_min = anchor_naive
                    .date()
                    .and_hms_opt(
                        anchor_naive.hour(),
                        anchor_naive.minute(),
                        u32::from(default_second),
                    )
                    .unwrap_or(anchor_naive);
                let base_date = base_min.date();
                let step_at_least_floor =
                    floor_ms.is_none_or(|fl| step_mins.saturating_mul(60_000) >= fl);
                let start_day_idx: i64 =
                    if rule.count.is_none() && step_at_least_floor && skip_target_ms > anchor_ms {
                        skip_target_ms
                            .saturating_sub(anchor_ms)
                            .div_euclid(86_400_000)
                            .saturating_sub(2)
                            .max(0)
                    } else {
                        0
                    };
                let all_hours: Vec<u8> = if rule.by_hour.is_empty() {
                    (0..=23).collect()
                } else {
                    rule.by_hour.clone()
                };
                let all_minutes: Vec<u8> = if rule.by_minute.is_empty() {
                    (0..=59).collect()
                } else {
                    rule.by_minute.clone()
                };
                for day_idx in (start_day_idx..).take(3_000_000) {
                    let Some(day_delta) = Duration::try_days(day_idx) else {
                        break;
                    };
                    let Some(date) = base_date.checked_add_signed(day_delta) else {
                        break;
                    };
                    if date.year() > MAX_CIVIL_YEAR {
                        break;
                    }
                    if !matches_filters(date, rule) {
                        continue;
                    }
                    for &h in &all_hours {
                        for &m in &all_minutes {
                            let Some(t) = NaiveTime::from_hms_opt(
                                u32::from(h),
                                u32::from(m),
                                u32::from(default_second),
                            ) else {
                                continue;
                            };
                            let slot = date.and_time(t);
                            let diff_mins = slot.signed_duration_since(base_min).num_minutes();
                            if diff_mins < 0 || diff_mins.rem_euclid(step_mins) != 0 {
                                continue;
                            }
                            if let Some(ts) = local_to_millis(zone, slot) {
                                for picked in apply_set_pos(&[ts], &rule.by_set_pos) {
                                    if accept(picked) == ControlFlow::Stop {
                                        return Ok(results);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        RruleFreq::Hourly => {
            // BYMINUTE expansion starts each selected minute at :00.
            let second = if rule.by_minute.is_empty() {
                default_second
            } else {
                0
            };
            let step_hours = i64::from(rule.interval);
            let base_hour = anchor_naive
                .date()
                .and_hms_opt(anchor_naive.hour(), 0, 0)
                .unwrap_or(anchor_naive);
            let step_at_least_floor =
                floor_ms.is_none_or(|fl| step_hours.saturating_mul(3_600_000) >= fl);
            let start_idx: i64 =
                if rule.count.is_none() && step_at_least_floor && skip_target_ms > anchor_ms {
                    let diff_h = skip_target_ms
                        .saturating_sub(anchor_ms)
                        .div_euclid(3_600_000);
                    (diff_h.div_euclid(step_hours)).saturating_sub(2).max(0)
                } else {
                    0
                };
            for idx in (start_idx..).take(2_000_000) {
                let Some(total_h) = idx.checked_mul(step_hours) else {
                    break;
                };
                let Some(delta) = Duration::try_hours(total_h) else {
                    break;
                };
                let Some(slot_date) = base_hour.checked_add_signed(delta) else {
                    break;
                };
                if slot_date.year() > MAX_CIVIL_YEAR {
                    break;
                }
                let h_u8 = u8::try_from(slot_date.hour()).unwrap_or(0);
                if matches_filters(slot_date.date(), rule)
                    && (rule.by_hour.is_empty() || rule.by_hour.contains(&h_u8))
                {
                    let mut candidates = Vec::new();
                    for &m in &minutes {
                        if let Some(dt) = slot_date.date().and_hms_opt(
                            slot_date.hour(),
                            u32::from(m),
                            u32::from(second),
                        ) && let Some(ts) = local_to_millis(zone, dt)
                        {
                            candidates.push(ts);
                        }
                    }
                    candidates.sort_unstable();
                    candidates.dedup();
                    for ts in apply_set_pos(&candidates, &rule.by_set_pos) {
                        if accept(ts) == ControlFlow::Stop {
                            return Ok(results);
                        }
                    }
                }
            }
        }
        RruleFreq::Daily => {
            let step_days = i64::from(rule.interval);
            let base_date = anchor_naive.date();
            let step_at_least_floor =
                floor_ms.is_none_or(|fl| step_days.saturating_mul(86_400_000) >= fl);
            let start_idx: i64 =
                if rule.count.is_none() && step_at_least_floor && skip_target_ms > anchor_ms {
                    let diff_d = skip_target_ms
                        .saturating_sub(anchor_ms)
                        .div_euclid(86_400_000);
                    (diff_d.div_euclid(step_days)).saturating_sub(2).max(0)
                } else {
                    0
                };
            for idx in (start_idx..).take(3_000_000) {
                let Some(total_d) = idx.checked_mul(step_days) else {
                    break;
                };
                let Some(delta) = Duration::try_days(total_d) else {
                    break;
                };
                let Some(date) = base_date.checked_add_signed(delta) else {
                    break;
                };
                if date.year() > MAX_CIVIL_YEAR {
                    break;
                }
                if matches_filters(date, rule) {
                    let mut candidates = Vec::new();
                    for &h in &hours {
                        for &m in &minutes {
                            if let Some(t) = NaiveTime::from_hms_opt(
                                u32::from(h),
                                u32::from(m),
                                u32::from(default_second),
                            ) && let Some(ts) = local_to_millis(zone, date.and_time(t))
                            {
                                candidates.push(ts);
                            }
                        }
                    }
                    candidates.sort_unstable();
                    candidates.dedup();
                    for ts in apply_set_pos(&candidates, &rule.by_set_pos) {
                        if accept(ts) == ControlFlow::Stop {
                            return Ok(results);
                        }
                    }
                }
            }
        }
        RruleFreq::Weekly => {
            let target_days: Vec<Weekday> = if rule.by_day.is_empty() {
                vec![anchor_naive.weekday()]
            } else {
                rule.by_day
                    .iter()
                    .map(|d| to_chrono_weekday(d.weekday))
                    .collect()
            };
            let wkst_mon_offset = to_chrono_weekday(rule.wkst).num_days_from_monday();
            let anchor_mon_offset = anchor_naive.weekday().num_days_from_monday();
            let days_from_wkst = i64::from((anchor_mon_offset + 7 - wkst_mon_offset) % 7);
            let Some(back_delta) = Duration::try_days(days_from_wkst) else {
                return Ok(results);
            };
            let Some(week_start) = anchor_naive.date().checked_sub_signed(back_delta) else {
                return Ok(results);
            };
            let step_weeks = i64::from(rule.interval);
            let step_at_least_floor =
                floor_ms.is_none_or(|fl| step_weeks.saturating_mul(7 * 86_400_000) >= fl);
            let start_idx: i64 =
                if rule.count.is_none() && step_at_least_floor && skip_target_ms > anchor_ms {
                    let diff_w = skip_target_ms
                        .saturating_sub(anchor_ms)
                        .div_euclid(7 * 86_400_000);
                    (diff_w.div_euclid(step_weeks)).saturating_sub(2).max(0)
                } else {
                    0
                };
            for idx in (start_idx..).take(500_000) {
                let Some(total_d) = idx.checked_mul(step_weeks).and_then(|w| w.checked_mul(7))
                else {
                    break;
                };
                let Some(delta) = Duration::try_days(total_d) else {
                    break;
                };
                let Some(w_start) = week_start.checked_add_signed(delta) else {
                    break;
                };
                if w_start.year() > MAX_CIVIL_YEAR {
                    break;
                }
                let mut candidates = Vec::new();
                for offset_d in 0..7_i64 {
                    let Some(off_delta) = Duration::try_days(offset_d) else {
                        break;
                    };
                    let Some(d) = w_start.checked_add_signed(off_delta) else {
                        break;
                    };
                    if d.year() > MAX_CIVIL_YEAR {
                        break;
                    }
                    if target_days.contains(&d.weekday())
                        && (rule.by_month.is_empty()
                            || rule
                                .by_month
                                .contains(&u8::try_from(d.month()).unwrap_or(0)))
                    {
                        for &h in &hours {
                            for &m in &minutes {
                                if let Some(t) = NaiveTime::from_hms_opt(
                                    u32::from(h),
                                    u32::from(m),
                                    u32::from(default_second),
                                ) && let Some(ts) = local_to_millis(zone, d.and_time(t))
                                {
                                    candidates.push(ts);
                                }
                            }
                        }
                    }
                }
                candidates.sort_unstable();
                candidates.dedup();
                for ts in apply_set_pos(&candidates, &rule.by_set_pos) {
                    if accept(ts) == ControlFlow::Stop {
                        return Ok(results);
                    }
                }
            }
        }
        RruleFreq::Monthly => {
            let anchor_ym =
                i64::from(anchor_naive.year()) * 12 + i64::from(anchor_naive.month() - 1);
            let step_months = i64::from(rule.interval);
            for idx in 0..120_000_i64 {
                let Some(ym) = idx
                    .checked_mul(step_months)
                    .and_then(|d| anchor_ym.checked_add(d))
                else {
                    break;
                };
                let year_i64 = ym.div_euclid(12);
                if year_i64 > i64::from(MAX_CIVIL_YEAR) {
                    break;
                }
                let Ok(year) = i32::try_from(year_i64) else {
                    break;
                };
                let month = u32::try_from(ym.rem_euclid(12) + 1).unwrap_or(1);
                if rule.by_month.is_empty()
                    || rule.by_month.contains(&u8::try_from(month).unwrap_or(0))
                {
                    let dates = monthly_dates(year, month, anchor_naive.day(), rule);
                    let mut candidates = Vec::new();
                    for d in dates {
                        for &h in &hours {
                            for &m in &minutes {
                                if let Some(t) = NaiveTime::from_hms_opt(
                                    u32::from(h),
                                    u32::from(m),
                                    u32::from(default_second),
                                ) && let Some(ts) = local_to_millis(zone, d.and_time(t))
                                {
                                    candidates.push(ts);
                                }
                            }
                        }
                    }
                    candidates.sort_unstable();
                    candidates.dedup();
                    for ts in apply_set_pos(&candidates, &rule.by_set_pos) {
                        if accept(ts) == ControlFlow::Stop {
                            return Ok(results);
                        }
                    }
                }
            }
        }
        RruleFreq::Yearly => {
            let base_year = i64::from(anchor_naive.year());
            let step_years = i64::from(rule.interval);
            for idx in 0..10_000_i64 {
                let Some(year_i64) = idx
                    .checked_mul(step_years)
                    .and_then(|d| base_year.checked_add(d))
                else {
                    break;
                };
                if year_i64 > i64::from(MAX_CIVIL_YEAR) {
                    break;
                }
                let Ok(year) = i32::try_from(year_i64) else {
                    break;
                };
                let dates = yearly_dates(year, anchor_naive.month(), anchor_naive.day(), rule);
                let mut candidates = Vec::new();
                for d in dates {
                    for &h in &hours {
                        for &m in &minutes {
                            if let Some(t) = NaiveTime::from_hms_opt(
                                u32::from(h),
                                u32::from(m),
                                u32::from(default_second),
                            ) && let Some(ts) = local_to_millis(zone, d.and_time(t))
                            {
                                candidates.push(ts);
                            }
                        }
                    }
                }
                candidates.sort_unstable();
                candidates.dedup();
                for ts in apply_set_pos(&candidates, &rule.by_set_pos) {
                    if accept(ts) == ControlFlow::Stop {
                        return Ok(results);
                    }
                }
            }
        }
    }

    Ok(results)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ControlFlow {
    Continue,
    Stop,
}

/// Resolves a civil local datetime in `zone` using RFC 5545 / Temporal `Compatible`
/// disambiguation: spring-forward gaps advance by the gap length (e.g. 02:30 -> 03:30),
/// and fall-back folds select the first occurrence once.
fn local_to_millis(zone: &JiffTimeZone, naive: NaiveDateTime) -> Option<i64> {
    let year = i16::try_from(naive.year()).ok()?;
    let month = i8::try_from(naive.month()).ok()?;
    let day = i8::try_from(naive.day()).ok()?;
    let hour = i8::try_from(naive.hour()).ok()?;
    let minute = i8::try_from(naive.minute()).ok()?;
    let second = i8::try_from(naive.second()).ok()?;
    let jdate = JiffDate::new(year, month, day).ok()?;
    let jtime = JiffTime::new(hour, minute, second, 0).ok()?;
    let jdt = JiffDateTime::from_parts(jdate, jtime);
    zone.to_zoned(jdt)
        .ok()
        .map(|z| z.timestamp().as_millisecond())
}

fn matches_filters(date: NaiveDate, rule: &ParsedRrule) -> bool {
    if !rule.by_month.is_empty()
        && !rule
            .by_month
            .contains(&u8::try_from(date.month()).unwrap_or(0))
    {
        return false;
    }
    if !rule.by_month_day.is_empty() {
        let dim = i32::try_from(days_in_month(date.year(), date.month())).unwrap_or(30);
        let day = i32::try_from(date.day()).unwrap_or(1);
        let ok = rule.by_month_day.iter().any(|&md| {
            if md > 0 {
                day == i32::from(md)
            } else {
                day == dim + 1 + i32::from(md)
            }
        });
        if !ok {
            return false;
        }
    }
    if !rule.by_day.is_empty() {
        let wd = date.weekday();
        if !rule
            .by_day
            .iter()
            .any(|b| to_chrono_weekday(b.weekday) == wd)
        {
            return false;
        }
    }
    true
}

fn monthly_dates(year: i32, month: u32, default_day: u32, rule: &ParsedRrule) -> Vec<NaiveDate> {
    let dim = days_in_month(year, month);
    let mut dates = Vec::new();

    let weekdays = (!rule.by_day.is_empty()).then(|| {
        let days: Vec<NaiveDate> = (1..=dim).filter_map(|d| NaiveDate::from_ymd_opt(year, month, d)).collect();
        picked_weekdays(&days, rule)
    });

    if !rule.by_month_day.is_empty() {
        for &md in &rule.by_month_day {
            let resolved = if md > 0 {
                u32::try_from(md).ok()
            } else {
                let target = i32::try_from(dim).unwrap_or(30) + 1 + i32::from(md);
                u32::try_from(target).ok()
            };
            if let Some(d) = resolved
                && (1..=dim).contains(&d)
                && let Some(nd) = NaiveDate::from_ymd_opt(year, month, d)
            {
                dates.push(nd);
            }
        }
        dates.sort_unstable();
        dates.dedup();
        if let Some(weekdays) = weekdays {
            dates.retain(|d| weekdays.contains(d));
        }
        return dates;
    }

    if let Some(weekdays) = weekdays {
        return weekdays;
    }
    if default_day <= dim
        && let Some(nd) = NaiveDate::from_ymd_opt(year, month, default_day)
    {
        dates.push(nd);
    }
    dates
}

/// The `BYDAY` days of one period (a month or a year) given by its days in order: every such
/// weekday, or with a number the one counted from the start or the end of that period.
fn picked_weekdays(period: &[NaiveDate], rule: &ParsedRrule) -> Vec<NaiveDate> {
    let mut dates = Vec::new();
    for b in &rule.by_day {
        let matching: Vec<NaiveDate> = period
            .iter()
            .copied()
            .filter(|d| d.weekday() == to_chrono_weekday(b.weekday))
            .collect();
        match b.ordinal {
            None => dates.extend(matching),
            Some(ord) if ord > 0 => {
                if let Ok(idx) = usize::try_from(ord - 1)
                    && let Some(&picked) = matching.get(idx)
                {
                    dates.push(picked);
                }
            }
            Some(ord) => {
                let rev = usize::try_from(-ord).unwrap_or(0);
                if rev >= 1
                    && rev <= matching.len()
                    && let Some(&picked) = matching.get(matching.len() - rev)
                {
                    dates.push(picked);
                }
            }
        }
    }
    dates.sort_unstable();
    dates.dedup();
    dates
}

/// Every day of the year, in order.
fn year_days(year: i32) -> Vec<NaiveDate> {
    let Some(jan1) = NaiveDate::from_ymd_opt(year, 1, 1) else {
        return Vec::new();
    };
    let days_in_year: u32 = if days_in_month(year, 2) == 29 { 366 } else { 365 };
    (0..days_in_year).map(|off| jan1 + Duration::days(i64::from(off))).collect()
}

fn yearly_dates(
    year: i32,
    default_month: u32,
    default_day: u32,
    rule: &ParsedRrule,
) -> Vec<NaiveDate> {
    if !rule.by_month.is_empty() {
        let mut dates = Vec::new();
        for &mo in &rule.by_month {
            dates.extend(monthly_dates(year, u32::from(mo), default_day, rule));
        }
        dates.sort_unstable();
        dates.dedup();
        return dates;
    }
    if !rule.by_month_day.is_empty() {
        // RFC 5545: BYMONTHDAY without BYMONTH expands over every month of the year, and a
        // numbered weekday then counts within the year.
        let month_days = ParsedRrule { by_day: Vec::new(), ..rule.clone() };
        let mut dates = Vec::new();
        for mo in 1..=12 {
            dates.extend(monthly_dates(year, mo, default_day, &month_days));
        }
        dates.sort_unstable();
        dates.dedup();
        if !rule.by_day.is_empty() {
            let weekdays = picked_weekdays(&year_days(year), rule);
            dates.retain(|d| weekdays.contains(d));
        }
        return dates;
    }
    if !rule.by_day.is_empty() {
        return picked_weekdays(&year_days(year), rule);
    }
    NaiveDate::from_ymd_opt(year, default_month, default_day)
        .into_iter()
        .collect()
}

fn apply_set_pos(candidates: &[i64], by_set_pos: &[i16]) -> Vec<i64> {
    if by_set_pos.is_empty() || candidates.is_empty() {
        return candidates.to_vec();
    }
    let len = candidates.len();
    let mut picked = Vec::new();
    for &pos in by_set_pos {
        let idx_opt = if pos > 0 {
            usize::try_from(pos - 1).ok().filter(|&i| i < len)
        } else {
            usize::try_from(-pos)
                .ok()
                .and_then(|back| len.checked_sub(back))
        };
        if let Some(i) = idx_opt {
            picked.push(candidates[i]);
        }
    }
    picked.sort_unstable();
    picked.dedup();
    picked
}

// --------------------------------------------------------------------------- Store

pub(crate) fn store_new(codex_home: PathBuf) -> AutomationStore {
    AutomationStore { codex_home }
}

/// The store's lock, held until it is dropped; the system frees it when the process dies.
pub(crate) struct FileLock {
    file: fs::File,
}

#[cfg(feature = "test-lock-hook")]
type LockHook = Box<dyn FnOnce(&fs::File)>;

#[cfg(feature = "test-lock-hook")]
thread_local! {
    static BEFORE_LOCK: std::cell::RefCell<Option<LockHook>> = std::cell::RefCell::new(None);
}

impl AutomationStore {
    /// Runs once on this thread, after opening the next writer lock and before acquiring it.
    #[cfg(feature = "test-lock-hook")]
    #[doc(hidden)]
    pub fn before_next_lock_for_test(hook: impl FnOnce(&fs::File) + 'static) {
        BEFORE_LOCK.with(|slot| {
            assert!(slot.borrow_mut().replace(Box::new(hook)).is_none());
        });
    }

    fn open_lock_file(&self) -> Result<fs::File> {
        let lock_path = self.lock_path();
        if let Some(parent) = lock_path.parent() {
            create_private_dir_all(parent)?;
        }
        let mut open = OpenOptions::new();
        open.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600);
        }
        Ok(open.open(&lock_path)?)
    }

    pub(crate) fn acquire_lock(&self) -> Result<FileLock> {
        let file = self.open_lock_file()?;
        #[cfg(feature = "test-lock-hook")]
        if let Some(hook) = BEFORE_LOCK.with(|slot| slot.borrow_mut().take()) {
            hook(&file);
        }
        file.lock()?;
        Ok(FileLock { file })
    }

    /// Reads a settled store snapshot if no writer holds the lock.
    pub fn try_read_locked<T>(&self, read: impl FnOnce() -> T) -> Option<T> {
        let file = self.open_lock_file().ok()?;
        file.try_lock_shared().ok()?;
        let _lock = FileLock { file };
        Some(read())
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        // Unlocked before the close: a child between its fork and its exec still has a copy open.
        let _ = self.file.unlock();
    }
}

fn create_private_dir_all(path: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let Some(parent) = path.parent() else {
        return Err(AutomationError::Io(format!(
            "path '{}' has no parent directory",
            path.display()
        )));
    };
    create_private_dir_all(parent)?;
    let nonce = rand::random::<u64>();
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let tmp_path = parent.join(format!(".{file_name}.{nonce:016x}.tmp"));
    let mut open = OpenOptions::new();
    open.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    let mut f = open.open(&tmp_path)?;
    if let Err(err) = f.write_all(bytes).and_then(|()| f.sync_all()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AutomationError::Io(err.to_string()));
    }
    drop(f);
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AutomationError::Io(err.to_string()));
    }
    Ok(())
}

pub(crate) fn store_list(store: &AutomationStore) -> Result<Vec<LoadedAutomation>> {
    let root = store.automations_root();
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut ids = Vec::new();
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        if entry.path().is_dir()
            && let Some(name) = entry.file_name().to_str()
        {
            ids.push(name.to_owned());
        }
    }
    ids.sort();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if store.automation_toml_path(&id).exists() {
            out.push(load_entry_unvalidated_id(store, &id).unwrap_or_else(|err| {
                LoadedAutomation {
                    id: id.clone(),
                    file: None,
                    sidecar: Sidecar::default(),
                    validation_error: Some(err.to_string()),
                }
            }));
        }
    }
    Ok(out)
}

pub(crate) fn store_load(store: &AutomationStore, id: &str) -> Result<LoadedAutomation> {
    validate_automation_id(id)?;
    let toml_path = store.automation_toml_path(id);
    if !toml_path.is_file() {
        return Err(AutomationError::NotFound(format!("automation '{id}'")));
    }
    load_entry_unvalidated_id(store, id)
}

/// The sidecar of `id`: the defaults when there is none, an error when it cannot be read.
fn read_sidecar(store: &AutomationStore, id: &str) -> Result<Sidecar> {
    match fs::read_to_string(store.sidecar_toml_path(id)) {
        Ok(raw) => Sidecar::parse(&raw),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Sidecar::default()),
        Err(err) => Err(err.into()),
    }
}

/// An unreadable sidecar leaves the owner and the settings unknown, so nothing is written or moved.
/// Call it with the store's lock held.
fn refuse_broken_sidecar(store: &AutomationStore, id: &str) -> Result<()> {
    read_sidecar(store, id).map(|_| ()).map_err(|err| {
        AutomationError::Validation(format!("ragon.toml is invalid; fix the file first: {err}"))
    })
}

fn load_entry_unvalidated_id(store: &AutomationStore, id: &str) -> Result<LoadedAutomation> {
    let toml_path = store.automation_toml_path(id);
    let raw = fs::read_to_string(&toml_path)?;

    let (sidecar, sidecar_err) = match read_sidecar(store, id) {
        Ok(sc) => (sc, None),
        Err(e) => (Sidecar::default(), Some(e.to_string())),
    };

    match AutomationFile::parse_lenient(&raw) {
        Ok(file) => {
            let mut err = file.validate().err().map(|e| e.to_string());
            if err.is_none() && file.id != id {
                err = Some(format!(
                    "folder id '{id}' does not match file id '{}'",
                    file.id
                ));
            }
            if err.is_none() {
                err = sidecar_err;
            }
            Ok(LoadedAutomation {
                id: id.to_owned(),
                file: Some(file),
                sidecar,
                validation_error: err,
            })
        }
        Err(parse_err) => Ok(LoadedAutomation {
            id: id.to_owned(),
            file: None,
            sidecar,
            validation_error: Some(parse_err.to_string()),
        }),
    }
}

pub(crate) fn store_create(
    store: &AutomationStore,
    file: &AutomationFile,
    sidecar: Option<&Sidecar>,
) -> Result<LoadedAutomation> {
    file.validate()?;
    if let Some(sc) = sidecar {
        sc.validate()?;
    }
    let _lock = store.acquire_lock()?;
    let toml_path = store.automation_toml_path(&file.id);
    if toml_path.exists() {
        return Err(AutomationError::Validation(format!(
            "automation '{}' already exists",
            file.id
        )));
    }
    let rendered = file.to_toml_string()?;
    if let Some(sc) = sidecar {
        let sc_text = sc.to_toml_string()?;
        atomic_write(&store.sidecar_toml_path(&file.id), sc_text.as_bytes())?;
    }
    atomic_write(&toml_path, rendered.as_bytes())?;
    store_load(store, &file.id)
}

pub(crate) fn store_save_file(store: &AutomationStore, file: &AutomationFile) -> Result<()> {
    file.validate()?;
    let _lock = store.acquire_lock()?;
    let path = store.automation_toml_path(&file.id);
    // Not written back after the automation was removed (moved to the trash) meanwhile.
    if !path.is_file() {
        return Err(AutomationError::NotFound(format!(
            "automation '{}'",
            file.id
        )));
    }
    refuse_broken_sidecar(store, &file.id)?;
    let mut file = file.clone();
    if let Ok(previous) = AutomationFile::parse_lenient(&fs::read_to_string(&path)?) {
        file.resumed_at = if previous.status == AutomationStatus::Paused
            && file.status == AutomationStatus::Active
        {
            Some(file.updated_at)
        } else {
            previous.resumed_at
        };
    }
    let rendered = file.to_toml_string()?;
    atomic_write(&path, rendered.as_bytes())
}

pub(crate) fn store_update(
    store: &AutomationStore,
    id: &str,
    patch: &AutomationPatch,
    sidecar: Option<&Sidecar>,
    now_ms: i64,
) -> Result<LoadedAutomation> {
    validate_automation_id(id)?;
    if let Some(sc) = sidecar {
        sc.validate()?;
    }
    let _lock = store.acquire_lock()?;
    let toml_path = store.automation_toml_path(id);
    if !toml_path.is_file() {
        return Err(AutomationError::NotFound(format!("automation '{id}'")));
    }
    refuse_broken_sidecar(store, id)?;
    let raw = fs::read_to_string(&toml_path)?;
    let mut file = AutomationFile::parse_lenient(&raw)?;
    file.apply_patch(patch, now_ms)?;
    let rendered = file.to_toml_string()?;
    atomic_write(&toml_path, rendered.as_bytes())?;
    if let Some(sc) = sidecar {
        write_sidecar(store, id, sc)?;
    }
    load_entry_unvalidated_id(store, id)
}

pub(crate) fn store_save_sidecar(
    store: &AutomationStore,
    id: &str,
    sidecar: &Sidecar,
) -> Result<()> {
    validate_automation_id(id)?;
    sidecar.validate()?;
    let _lock = store.acquire_lock()?;
    if !store.automation_toml_path(id).is_file() {
        return Err(AutomationError::NotFound(format!("automation '{id}'")));
    }
    refuse_broken_sidecar(store, id)?;
    write_sidecar(store, id, sidecar)
}

/// Writes the sidecar of an automation that is there. A writer that read it before the machine's first
/// identity took it over still names [`NO_IDENTITY`]: the entry keeps its owner of now. Call it with
/// the store's lock held.
fn write_sidecar(store: &AutomationStore, id: &str, sidecar: &Sidecar) -> Result<()> {
    let mut sidecar = sidecar.clone();
    if sidecar.node.as_deref() == Some(NO_IDENTITY)
        && let Some(owner) = read_sidecar(store, id)?.node
    {
        sidecar.node = Some(owner);
    }
    let text = sidecar.to_toml_string()?;
    atomic_write(&store.sidecar_toml_path(id), text.as_bytes())
}

pub(crate) fn store_replace_owner(
    store: &AutomationStore,
    from: &str,
    to: &str,
    only: Option<&[String]>,
) -> Result<Vec<String>> {
    let _lock = store.acquire_lock()?;
    let mut unread = Vec::new();
    let entries = match fs::read_dir(store.automations_root()) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(unread),
        Err(err) => return Err(err.into()),
    };
    for entry in entries {
        let Ok(id) = entry?.file_name().into_string() else {
            continue;
        };
        if only.is_some_and(|only| !only.contains(&id))
            || matches!(store.automation_toml_path(&id).try_exists(), Ok(false))
        {
            continue;
        }
        match read_sidecar(store, &id) {
            Ok(mut sidecar) if sidecar.node.as_deref() == Some(from) => {
                sidecar.node = Some(to.to_owned());
                let text = sidecar.to_toml_string()?;
                atomic_write(&store.sidecar_toml_path(&id), text.as_bytes())?;
            }
            Ok(_) => {}
            Err(_) => unread.push(id),
        }
    }
    unread.sort();
    Ok(unread)
}

pub(crate) fn store_ensure_memory_file(store: &AutomationStore, id: &str) -> Result<PathBuf> {
    validate_automation_id(id)?;
    let path = store.memory_md_path(id);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() => return Ok(path),
        Ok(_) => {
            return Err(AutomationError::Validation(format!(
                "memory file of '{id}' is not a regular file"
            )));
        }
        Err(_) => {}
    }
    {
        if let Some(parent) = path.parent() {
            create_private_dir_all(parent)?;
        }
        let mut open = OpenOptions::new();
        open.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600);
        }
        let _ = open.open(&path)?;
    }
    Ok(path)
}

pub(crate) fn store_remove_to_trash(
    store: &AutomationStore,
    id: &str,
    now_ms: i64,
) -> Result<PathBuf> {
    remove_to_trash(store, id, now_ms, |from, to| fs::rename(from, to))
}

/// `rename` moves the two folders; a test passes one that fails.
fn remove_to_trash(
    store: &AutomationStore,
    id: &str,
    now_ms: i64,
    rename: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<PathBuf> {
    validate_automation_id(id)?;
    let _lock = store.acquire_lock()?;
    let up_dir = store.automation_dir(id);
    let sc_dir = store.sidecar_dir(id);
    if !up_dir.exists() && !sc_dir.exists() {
        return Err(AutomationError::NotFound(format!("automation '{id}'")));
    }
    refuse_broken_sidecar(store, id)?;
    // Admission writes a Starting record under the same lock before it starts a runner.
    let active = store_list_runs(store, Some(id), None)?.iter().any(|run| {
        matches!(run.state, RunState::Starting | RunState::Running | RunState::NeedsApproval)
    });
    if active {
        return Err(AutomationError::Conflict(format!(
            "automation '{id}' has a run in progress; wait for it to finish before deleting it"
        )));
    }
    let trash_root = store.trash_dir();
    let mut dest = trash_root.join(format!("{id}-{now_ms}"));
    if dest.exists() {
        let nonce = rand::random::<u32>() & 0x00ff_ffff;
        dest = trash_root.join(format!("{id}-{now_ms}-{nonce:06x}"));
    }
    create_private_dir_all(&dest)?;
    atomic_write(&dest.join(".trashed_at"), now_ms.to_string().as_bytes())?;
    let moved = up_dir.exists();
    if moved {
        rename(&up_dir, &dest.join("automations"))?;
    }
    if sc_dir.exists()
        && let Err(err) = rename(&sc_dir, &dest.join("ragon-automations"))
    {
        // Put the first folder back so a retry finds the automation where it was.
        // Where that fails too, the trash folder holds the only copy of the definition: it stays.
        if !moved || rename(&dest.join("automations"), &up_dir).is_ok() {
            let _ = fs::remove_dir_all(&dest);
        }
        return Err(AutomationError::Io(err.to_string()));
    }
    Ok(dest)
}

/// Whether the trash entry `name` under `trash` is the deleted automation `id`'s own:
/// `<id>-<ms>` or `<id>-<ms>-<nonce>`, with the stamp [`store_remove_to_trash`] wrote into
/// `.trashed_at`; an entry without that file has a stamp of at least twelve digits.
fn is_trash_of(trash: &Path, name: &str, id: &str) -> bool {
    let Some(rest) = name.strip_prefix(id).and_then(|rest| rest.strip_prefix('-')) else {
        return false;
    };
    let (stamp, nonce) = rest.split_once('-').map_or((rest, None), |(stamp, nonce)| (stamp, Some(nonce)));
    if nonce.is_some_and(|nonce| nonce.len() != 6 || !nonce.bytes().all(|b| b.is_ascii_hexdigit())) {
        return false;
    }
    match fs::read_to_string(trash.join(name).join(".trashed_at")) {
        Ok(written) => written.trim() == stamp,
        Err(_) => stamp.len() >= 12 && stamp.bytes().all(|b| b.is_ascii_digit()),
    }
}

pub(crate) fn store_prune_trash(store: &AutomationStore, now_ms: i64) -> Result<usize> {
    let cutoff_ms = now_ms - i64::from(TRASH_RETENTION_DAYS) * 86_400_000;
    let _lock = store.acquire_lock()?;
    let trash_root = store.trash_dir();
    if !trash_root.is_dir() {
        return Ok(0);
    }
    let mut removed = 0_usize;
    for entry in fs::read_dir(&trash_root)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let stamp_opt = fs::read_to_string(path.join(".trashed_at"))
            .ok()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .or_else(|| {
                // `<id>-<ms>` or `<id>-<ms>-<nonce>`: the stamp is the last segment of at least
                // twelve digits; a foreign name such as `foo-2020` carries none.
                path.file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|s| {
                        s.rsplit('-')
                            .find(|seg| seg.len() >= 12 && seg.bytes().all(|b| b.is_ascii_digit()))
                    })
                    .and_then(|tail| tail.parse::<i64>().ok())
            });
        if let Some(trashed_ms) = stamp_opt
            && trashed_ms < cutoff_ms
            && fs::remove_dir_all(&path).is_ok()
        {
            removed += 1;
        }
    }
    Ok(removed)
}

pub(crate) fn store_import_from_upstream(
    store: &AutomationStore,
    upstream_codex_home: &Path,
    now_ms: i64,
) -> Result<Vec<String>> {
    let src_root = upstream_codex_home.join("automations");
    if !src_root.is_dir() {
        return Ok(Vec::new());
    }
    let _lock = store.acquire_lock()?;
    let mut candidates = Vec::new();
    for entry in fs::read_dir(&src_root)? {
        let entry = entry?;
        if entry.file_type().is_ok_and(|t| t.is_dir())
            && let Some(name) = entry.file_name().to_str()
        {
            candidates.push(name.to_owned());
        }
    }
    candidates.sort();
    let trashed: Vec<String> = fs::read_dir(store.trash_dir())
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().to_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();

    let mut imported = Vec::new();
    for id in candidates {
        if validate_automation_id(&id).is_err() {
            continue;
        }
        let src_toml = src_root.join(&id).join("automation.toml");
        let src_is_plain = fs::symlink_metadata(&src_toml)
            .map(|m| m.file_type().is_file())
            .unwrap_or(false);
        if !src_is_plain {
            continue;
        }
        // An automation the user deleted (it sits in the trash) is not imported again.
        if trashed.iter().any(|name| is_trash_of(&store.trash_dir(), name, &id)) {
            continue;
        }
        let dst_toml = store.automation_toml_path(&id);
        if dst_toml.exists() {
            continue;
        }
        let raw = fs::read_to_string(&src_toml)?;
        let Ok(mut doc) = raw.parse::<DocumentMut>() else {
            continue;
        };
        set_value_preserving_decor(
            &mut doc,
            "status",
            TomlEditValue::from(AutomationStatus::Paused.as_str()),
        );
        set_value_preserving_decor(&mut doc, "updated_at", TomlEditValue::from(now_ms));
        let rendered = doc.to_string();

        // Memory first, so a failure leaves no automation that a later import would skip; a
        // symlinked memory file is not followed.
        let src_mem = src_root.join(&id).join("memory.md");
        let src_is_plain = fs::symlink_metadata(&src_mem)
            .map(|m| m.file_type().is_file())
            .unwrap_or(false);
        if src_is_plain {
            let mem_bytes = fs::read(&src_mem)?;
            atomic_write(&store.memory_md_path(&id), &mem_bytes)?;
        }
        atomic_write(&dst_toml, rendered.as_bytes())?;
        imported.push(id);
    }
    Ok(imported)
}

pub(crate) fn store_save_run(store: &AutomationStore, record: &RunRecord) -> Result<()> {
    validate_automation_id(&record.automation_id)?;
    validate_automation_id(&record.run_id)?;
    let _lock = store.acquire_lock()?;
    let stored = stored_run(store, record);
    let mut record = record.clone();
    if let Some(stored) = &stored {
        record.pinned = stored.pinned;
    }
    write_run(store, &record, stored.as_ref())
}

pub(crate) fn store_edit_run<E>(
    store: &AutomationStore,
    edit: impl FnOnce() -> std::result::Result<RunRecord, E>,
) -> Result<std::result::Result<RunRecord, E>> {
    let _lock = store.acquire_lock()?;
    let record = match edit() {
        Ok(record) => record,
        Err(refusal) => return Ok(Err(refusal)),
    };
    validate_automation_id(&record.automation_id)?;
    validate_automation_id(&record.run_id)?;
    write_run(store, &record, stored_run(store, &record).as_ref())?;
    Ok(Ok(record))
}

pub(crate) fn store_finish_quiet_run(
    store: &AutomationStore,
    record: &mut RunRecord,
    cleanup: impl FnOnce(&mut RunRecord),
) -> Result<()> {
    validate_automation_id(&record.automation_id)?;
    validate_automation_id(&record.run_id)?;
    let _lock = store.acquire_lock()?;
    let stored = store_load_run(store, &record.automation_id, &record.run_id)?;
    record.pinned = stored.pinned;
    record.read = stored.read;
    if !record.pinned {
        cleanup(record);
    }
    write_run(store, record, Some(&stored))
}

pub(crate) fn store_update_ended_run(
    store: &AutomationStore,
    automation_id: &str,
    run_id: &str,
    change: impl FnOnce(&mut RunRecord) -> bool,
) -> Result<()> {
    validate_automation_id(automation_id)?;
    validate_automation_id(run_id)?;
    let _lock = store.acquire_lock()?;
    let stored = store_load_run(store, automation_id, run_id)?;
    let mut record = stored.clone();
    use crate::definition::RunState;
    let active = matches!(record.state, RunState::Starting | RunState::Running | RunState::NeedsApproval);
    if record.pinned || active || !change(&mut record) {
        return Ok(());
    }
    write_run(store, &record, Some(&stored))
}

/// The record as it is on disk now; call it with the store's lock held.
fn stored_run(store: &AutomationStore, record: &RunRecord) -> Option<RunRecord> {
    let path = store.run_record_path(&record.automation_id, &record.run_id);
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Writes the record, with the store's lock held. Whose a turn is stays as `stored` has it: a copy
/// read before a claim does not undo the claim, nor bring back one that was taken back.
fn write_run(
    store: &AutomationStore,
    record: &RunRecord,
    stored: Option<&RunRecord>,
) -> Result<()> {
    // A run that outlives its automation (moved to the trash meanwhile) is not written back:
    // that would recreate a sidecar folder outside the trash.
    if !store.automation_dir(&record.automation_id).exists()
        && !store.sidecar_dir(&record.automation_id).exists()
    {
        return Err(AutomationError::NotFound(format!(
            "automation '{}'",
            record.automation_id
        )));
    }
    let mut record = record.clone();
    if let Some(stored) = stored {
        record.turn_id = record.turn_id.or_else(|| stored.turn_id.clone());
        record.person_turns = stored.person_turns.clone();
    }
    let on_disk = stored.cloned().or_else(|| stored_run(store, &record));
    let bytes = crate::report_index::record_bytes(store, &mut record, on_disk.as_ref())?;
    atomic_write(
        &store.run_record_path(&record.automation_id, &record.run_id),
        &bytes,
    )
}

pub(crate) fn store_claim_turn(
    store: &AutomationStore,
    record: &mut RunRecord,
    turn_id: &str,
) -> Result<bool> {
    validate_automation_id(&record.automation_id)?;
    validate_automation_id(&record.run_id)?;
    let _lock = store.acquire_lock()?;
    let stored = stored_run(store, record);
    if stored
        .as_ref()
        .is_some_and(|run| run.person_turns.contains_key(turn_id))
    {
        return Ok(false);
    }
    let mut claimed = record.clone();
    if let Some(stored) = &stored {
        claimed.pinned = stored.pinned;
    }
    claimed.turn_id = Some(turn_id.to_owned());
    write_run(store, &claimed, stored.as_ref())?;
    *record = claimed;
    Ok(true)
}

pub(crate) fn store_give_turn_to_person(
    store: &AutomationStore,
    runs: &[(&str, &str)],
    turn_id: &str,
    token: &str,
    deliver: impl FnOnce() -> bool,
) -> Result<bool> {
    for (automation_id, run_id) in runs {
        validate_automation_id(automation_id)?;
        validate_automation_id(run_id)?;
    }
    let _lock = store.acquire_lock()?;
    let mut written = Vec::new();
    let mut claim = || -> Result<bool> {
        for &(automation_id, run_id) in runs {
            let mut run = store_load_run(store, automation_id, run_id)?;
            match run.turn_id.as_deref() {
                Some(owned) if owned == turn_id => return Ok(false),
                Some(_) => continue,
                None => {}
            }
            let before = run
                .person_turns
                .insert(turn_id.to_owned(), token.to_owned());
            write_run(store, &run, None)?;
            if before.is_none() {
                written.push((automation_id, run_id));
            }
        }
        Ok(true)
    };
    let claimed = claim();
    if matches!(claimed, Ok(true)) && deliver() {
        return Ok(true);
    }
    for (automation_id, run_id) in written {
        let mut run = store_load_run(store, automation_id, run_id)?;
        // Where a file system has no locks, another client may have taken the claim.
        if run.person_turns.get(turn_id).is_some_and(|own| own == token) {
            run.person_turns.remove(turn_id);
            write_run(store, &run, None)?;
        }
    }
    claimed.map(|_| false)
}

/// True when a stored run record names the folder and file it was found in,
/// and both ids are well formed: a record that says otherwise was edited.
pub(crate) fn run_record_matches(rec: &RunRecord, automation_id: &str, file_stem: &str) -> bool {
    validate_automation_id(&rec.run_id).is_ok()
        && validate_automation_id(&rec.automation_id).is_ok()
        && rec.run_id == file_stem
        && rec.automation_id == automation_id
}

pub(crate) fn store_load_run(
    store: &AutomationStore,
    automation_id: &str,
    run_id: &str,
) -> Result<RunRecord> {
    validate_automation_id(automation_id)?;
    validate_automation_id(run_id)?;
    let path = store.run_record_path(automation_id, run_id);
    if !path.is_file() {
        return Err(AutomationError::NotFound(format!(
            "run '{run_id}' for automation '{automation_id}'"
        )));
    }
    let bytes = fs::read(&path)?;
    let rec: RunRecord =
        serde_json::from_slice(&bytes).map_err(|e| AutomationError::Json(e.to_string()))?;
    if !run_record_matches(&rec, automation_id, run_id) {
        return Err(AutomationError::NotFound(format!(
            "run '{run_id}' for automation '{automation_id}'"
        )));
    }
    Ok(rec)
}

pub(crate) fn store_find_run(store: &AutomationStore, run_id: &str) -> Result<RunRecord> {
    validate_automation_id(run_id)?;
    let root = store.sidecars_root();
    if root.is_dir() {
        let mut ids = Vec::new();
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            if entry.path().is_dir()
                && let Some(name) = entry.file_name().to_str()
            {
                ids.push(name.to_owned());
            }
        }
        ids.sort();
        for id in ids {
            let candidate = store.run_record_path(&id, run_id);
            if candidate.is_file() {
                let bytes = fs::read(&candidate)?;
                let rec: RunRecord = serde_json::from_slice(&bytes)
                    .map_err(|e| AutomationError::Json(e.to_string()))?;
                if run_record_matches(&rec, &id, run_id) {
                    return Ok(rec);
                }
            }
        }
    }
    Err(AutomationError::NotFound(format!("run '{run_id}'")))
}

pub(crate) fn store_list_runs(
    store: &AutomationStore,
    automation_id: Option<&str>,
    after_ms: Option<i64>,
) -> Result<Vec<RunRecord>> {
    Ok(store_list_runs_and_unread(store, automation_id, after_ms)?.0)
}

pub(crate) fn store_list_runs_and_unread(
    store: &AutomationStore,
    automation_id: Option<&str>,
    after_ms: Option<i64>,
) -> Result<(Vec<RunRecord>, Vec<UnreadRun>)> {
    let mut ids = Vec::new();
    if let Some(id) = automation_id {
        validate_automation_id(id)?;
        ids.push(id.to_owned());
    } else {
        let root = store.sidecars_root();
        if root.is_dir() {
            for entry in fs::read_dir(&root)? {
                let entry = entry?;
                if entry.path().is_dir()
                    && let Some(name) = entry.file_name().to_str()
                {
                    ids.push(name.to_owned());
                }
            }
        }
    }
    ids.sort();

    let mut records = Vec::new();
    let mut unread = Vec::new();
    for id in ids {
        let runs_dir = store.runs_dir(&id);
        if !runs_dir.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&runs_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            // One unreadable or foreign record must not hide every other run.
            let stem = path.file_stem().and_then(|e| e.to_str()).unwrap_or("");
            let read = fs::read(&path).map_err(AutomationError::from).and_then(|bytes| {
                serde_json::from_slice::<RunRecord>(&bytes).map_err(|e| AutomationError::Json(e.to_string()))
            });
            let rec = match read {
                Ok(rec) => rec,
                Err(error) => {
                    unread.push(UnreadRun { automation_id: id.clone(), run_id: stem.to_owned(), error });
                    continue;
                }
            };
            if !run_record_matches(&rec, &id, stem) {
                continue;
            }
            if let Some(floor) = after_ms {
                let stamp = rec
                    .ended_at_ms
                    .or(rec.started_at_ms)
                    .unwrap_or(rec.scheduled_at_ms);
                if stamp <= floor {
                    continue;
                }
            }
            records.push(rec);
        }
    }
    records.sort_by(|a, b| {
        a.scheduled_at_ms
            .cmp(&b.scheduled_at_ms)
            .then_with(|| a.run_id.cmp(&b.run_id))
    });
    Ok((records, unread))
}

pub(crate) fn store_prune_runs(store: &AutomationStore, now_ms: i64) -> Result<usize> {
    let cutoff_ms = now_ms - i64::from(RUN_RETENTION_DAYS) * 86_400_000;
    let _lock = store.acquire_lock()?;
    let root = store.sidecars_root();
    if !root.is_dir() {
        return Ok(0);
    }
    let mut removed = 0_usize;
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let runs_dir = entry.path().join("runs");
        if !runs_dir.is_dir() {
            continue;
        }
        for run_entry in fs::read_dir(&runs_dir)? {
            let run_entry = run_entry?;
            let path = run_entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let bytes = fs::read(&path)?;
            let Ok(rec) = serde_json::from_slice::<RunRecord>(&bytes) else {
                continue;
            };
            let worktrees = rec.worktree.iter().chain(
                rec.earlier_attempts.iter().filter_map(|attempt| attempt.worktree.as_ref()),
            );
            if rec.pinned || worktrees.into_iter().any(|path| {
                !matches!(fs::symlink_metadata(path), Err(err) if err.kind() == std::io::ErrorKind::NotFound)
            }) {
                continue;
            }
            let stamp = rec
                .ended_at_ms
                .or(rec.started_at_ms)
                .unwrap_or(rec.scheduled_at_ms);
            if stamp < cutoff_ms {
                fs::remove_file(&path)?;
                removed += 1;
            }
        }
    }
    // A damaged index stops the messengers, not the clean-up.
    let _ = crate::report_index::prune(store, cutoff_ms);
    Ok(removed)
}

pub(crate) fn store_load_scheduler_state(store: &AutomationStore) -> Result<SchedulerState> {
    let path = store.scheduler_state_path();
    if !path.is_file() {
        return Ok(SchedulerState::default());
    }
    let bytes = fs::read(&path)?;
    serde_json::from_slice(&bytes).map_err(|e| AutomationError::Json(e.to_string()))
}

pub(crate) fn store_save_scheduler_state(
    store: &AutomationStore,
    state: &SchedulerState,
) -> Result<()> {
    let _lock = store.acquire_lock()?;
    let bytes =
        serde_json::to_vec_pretty(state).map_err(|e| AutomationError::Json(e.to_string()))?;
    atomic_write(&store.scheduler_state_path(), &bytes)
}

#[cfg(test)]
mod trash_tests {
    use super::*;

    // Bug #6849.
    #[test]
    fn a_delete_that_cannot_put_the_definition_back_keeps_it_in_the_trash() {
        let dir = tempfile::tempdir().unwrap();
        let store = AutomationStore::new(dir.path());
        fs::create_dir_all(store.automation_dir("a")).unwrap();
        fs::create_dir_all(store.sidecar_dir("a")).unwrap();
        fs::write(store.automation_toml_path("a"), "only copy").unwrap();
        let calls = std::cell::Cell::new(0);
        let outcome = remove_to_trash(&store, "a", 1, |from, to| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                return fs::rename(from, to);
            }
            Err(std::io::Error::other("injected"))
        });
        assert!(outcome.is_err());
        let kept = store.trash_dir().join("a-1/automations/automation.toml");
        assert_eq!(
            fs::read_to_string(kept).ok().as_deref(),
            Some("only copy"),
            "the definition is gone"
        );
    }
}
