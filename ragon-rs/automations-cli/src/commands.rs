//! Execution of `ragon automations` subcommands (`list`, `show`, `add`, `edit`, `pause`, `resume`,
//! `run`, `rm`, `import`, `doctor`, `serve`, `run-one`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use chrono::{TimeZone, Utc};
use ragon_automations::{
    AutomationCreate, AutomationError, AutomationFile, AutomationKind, AutomationPatch,
    AutomationStatus, AutomationStore, DEFAULT_HEARTBEAT_FLOOR_MINUTES, LoadedAutomation,
    MAX_PROJECTS_PER_AUTOMATION, MAX_STANDALONE_PROMPT_CHARS, MEMORY_WARN_BYTES, NightRole,
    RunMode, Sidecar, next_due_time, next_occurrences,
    validate_automation_id,
};
use ragon_automations_sched::api::{MAX_ACTIVE_HEARTBEATS, MAX_ACTIVE_STANDALONE};
use serde_json::{Value, json};

use crate::args::{AddArgs, Command, PromptSource, USAGE, parse};
use crate::doctor::run_doctor;
use crate::remote::{ApiClient, WEB_PAIRING_SETUP, create_private_dir, write_private_file};
use crate::{Environment, Output};

pub fn dispatch(system: &str, raw_args: &[String], env: &Environment) -> Output {
    let cmd = match parse(raw_args) {
        Ok(cmd) => cmd,
        Err(msg) => {
            let suffix = if msg.ends_with('\n') { "" } else { "\n" };
            return Output::err(2, format!("{msg}{suffix}"));
        }
    };
    let store = AutomationStore::new(&env.codex_home);
    match cmd {
        Command::Help => Output::ok(USAGE),
        Command::List { json } => cmd_list(env, &store, json),
        Command::Show { id, json } => cmd_show(env, &store, &id, json),
        Command::Add(args) => cmd_add(system, env, &store, args),
        Command::Edit { id } => cmd_edit(system, env, &store, &id),
        Command::Pause { id, json } => cmd_set_status(system, env, &store, &id, AutomationStatus::Paused, json),
        Command::Resume { id, json } => cmd_set_status(system, env, &store, &id, AutomationStatus::Active, json),
        Command::Run { id, json } => cmd_run(env, &store, &id, json),
        Command::Rm { id, json } => cmd_rm(env, &store, &id, json),
        Command::Import { from, json } => cmd_import(system, env, &store, from.as_deref(), json),
        Command::Doctor { json } => run_doctor(env, &store, json),
        Command::Enable { dry_run } => crate::enable::run(env, dry_run),
        Command::Serve => cmd_serve(env),
        Command::RunOne { args } => cmd_run_one(env, &args),
    }
}

/// Why nothing on this machine runs a saved automation, or `None`. Windows admits a scheduler only
/// with the elevated sandbox, so there one has to run now.
fn not_run_here(system: &str, store: &AutomationStore) -> Option<&'static str> {
    (system == "windows" && !ragon_automations_sched::host::scheduler_runs(&store.sidecars_root()))
        .then_some(ragon_automations_sched::api::NOT_RUN_HERE)
}

fn format_ms_utc(ms: i64) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_else(|| ms.to_string())
}

fn min_floor_for(kind: AutomationKind) -> Option<u32> {
    (kind == AutomationKind::Heartbeat).then_some(DEFAULT_HEARTBEAT_FLOOR_MINUTES)
}

fn effective_next_due(
    env: &Environment,
    item: &LoadedAutomation,
    sched_due: &HashMap<String, Option<i64>>,
) -> Option<i64> {
    if let Some(Some(ts)) = sched_due.get(&item.id) {
        return Some(*ts);
    }
    let owner = item.sidecar.node.as_deref().unwrap_or(&env.machine);
    if owner != env.machine || !item.is_active() {
        return None;
    }
    let file = item.file.as_ref()?;
    next_due_time(
        &file.rrule,
        &env.timezone,
        file.created_at,
        env.now_ms,
        min_floor_for(file.kind),
    )
    .ok()
    .flatten()
}

fn view_json(
    env: &Environment,
    item: &LoadedAutomation,
    sched_due: &HashMap<String, Option<i64>>,
) -> Value {
    let owner = item.sidecar.node.clone().unwrap_or_else(|| env.machine.clone());
    let next_due = effective_next_due(env, item, sched_due);
    json!({
        "id": item.id,
        "file": item.file.as_ref().and_then(|f| serde_json::to_value(f).ok()),
        "sidecar": item.sidecar,
        "owner": owner,
        "foreign": owner != env.machine,
        "valid": item.is_valid(),
        "validation_error": item.validation_error,
        "next_due_ms": next_due,
    })
}

fn active_count_exceeded(
    env: &Environment,
    store: &AutomationStore,
    kind: AutomationKind,
    except_id: Option<&str>,
) -> Result<(), String> {
    let all = store.list().map_err(|err| err.to_string())?;
    let active = all
        .iter()
        .filter(|a| Some(a.id.as_str()) != except_id)
        .filter(|a| a.sidecar.node.as_deref().unwrap_or(&env.machine) == env.machine)
        .filter(|a| a.is_active() && a.file.as_ref().is_some_and(|f| f.kind == kind))
        .count();
    let limit = if kind == AutomationKind::Heartbeat {
        MAX_ACTIVE_HEARTBEATS
    } else {
        MAX_ACTIVE_STANDALONE
    };
    if active >= limit {
        return Err(format!("{limit} active {} automations on this machine is the limit", kind.as_str()));
    }
    Ok(())
}

fn validate_reserved_id(id: &str) -> Result<(), String> {
    if matches!(id, "runs" | "reports") {
        return Err(format!("invalid automation id `{id}`: reserved route name"));
    }
    validate_automation_id(id).map_err(|err| err.to_string())
}

fn api_error_msg(reply: &crate::remote::HttpReply) -> String {
    reply
        .body
        .get("error")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("HTTP {}", reply.status))
}

fn cmd_list(env: &Environment, store: &AutomationStore, json_out: bool) -> Output {
    let items = match store.list() {
        Ok(items) => items,
        Err(err) => return Output::err(1, format!("ragon automations list: {err}\n")),
    };
    let sched_due: HashMap<String, Option<i64>> = store
        .load_scheduler_state()
        .map(|s| s.next_due_ms.into_iter().collect())
        .unwrap_or_default();

    let mut views: Vec<Value> = items.iter().map(|a| view_json(env, a, &sched_due)).collect();

    let automatic = env.primary_api_url.is_none();
    let mut warning = None;
    let mut unavailable = Vec::new();
    let reply = match ApiClient::primary(env) {
        Ok(Some(mut client)) => match client.request("GET", "/api/automations", None) {
            Ok(reply) if automatic && matches!(reply.status, 401 | 403) => {
                warning = Some(WEB_PAIRING_SETUP.to_owned());
                None
            }
            Ok(reply) if reply.status == 200 => Some(reply),
            Ok(reply) => {
                warning = Some(format!("the primary did not list its automations: {}", api_error_msg(&reply)));
                None
            }
            Err(err) => {
                warning = Some(format!("the primary cannot be reached: {err}"));
                None
            }
        },
        Ok(None) => None,
        Err(err) => {
            warning = Some(err);
            None
        }
    };
    if let Some(reply) = &reply
        && let Some(remote_list) = reply.body.get("automations").and_then(Value::as_array)
    {
        // The computers whose automations the primary could not list.
        if let Some(owners) = reply.body.get("unavailable_owners").and_then(Value::as_array) {
            unavailable.extend(owners.iter().filter_map(Value::as_str));
        }
        if !unavailable.is_empty() {
            warning = Some(format!("the list is incomplete; not reachable: {}", unavailable.join(", ")));
        }
        for remote_item in remote_list {
            let Some(id) = remote_item.get("id").and_then(Value::as_str) else { continue };
            if views.iter().any(|v| v.get("id").and_then(Value::as_str) == Some(id)) {
                continue;
            }
            let mut merged = remote_item.clone();
            let owner = merged
                .get("owner")
                .and_then(Value::as_str)
                .unwrap_or("remote")
                .to_string();
            if let Some(obj) = merged.as_object_mut() {
                obj.insert("foreign".to_string(), json!(owner != env.machine));
            }
            views.push(merged);
        }
    }

    let listed = |stdout: String| Output {
        stdout,
        stderr: warning.as_ref().map(|message| format!("ragon automations list: {message}\n")).unwrap_or_default(),
        exit_code: 0,
    };
    if json_out {
        let mut payload = json!({
            "machine": env.machine,
            "automations": views,
        });
        if !unavailable.is_empty() {
            payload["unavailable_owners"] = json!(unavailable);
        }
        let rendered = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
        return listed(format!("{rendered}\n"));
    }

    if views.is_empty() {
        return listed("No automations.\n".into());
    }

    let mut out = String::new();
    for view in &views {
        let id = view.get("id").and_then(Value::as_str).unwrap_or("?");
        let valid = view.get("valid").and_then(Value::as_bool).unwrap_or(false);
        let foreign = view.get("foreign").and_then(Value::as_bool).unwrap_or(false);
        let owner = view.get("owner").and_then(Value::as_str).unwrap_or(&env.machine);
        let status = if !valid {
            "INVALID"
        } else {
            view.pointer("/file/status").and_then(Value::as_str).unwrap_or("UNKNOWN")
        };
        let name = view.pointer("/file/name").and_then(Value::as_str).unwrap_or("(unreadable)");
        let kind_badge = if view.pointer("/sidecar/kind").and_then(Value::as_str) == Some("night") {
            match view.pointer("/sidecar/role").and_then(Value::as_str) {
                Some("window") => " [night:window]",
                Some("template") => " [night:template]",
                _ => " [night]",
            }
        } else if view.pointer("/file/kind").and_then(Value::as_str) == Some("heartbeat") {
            " [heartbeat]"
        } else {
            ""
        };
        let owner_badge = if foreign { format!(" (owned by {owner})") } else { String::new() };
        let due_str = match view.get("next_due_ms").and_then(Value::as_i64) {
            Some(ms) => format!(" next={}", format_ms_utc(ms)),
            None => String::new(),
        };
        let err_str = if !valid {
            view.get("validation_error")
                .and_then(Value::as_str)
                .map(|e| format!(" error=\"{e}\""))
                .unwrap_or_default()
        } else {
            String::new()
        };
        out.push_str(&format!("{id}\t{status}{kind_badge}{owner_badge}\t{name}{due_str}{err_str}\n"));
    }
    listed(out)
}

fn cmd_show(env: &Environment, store: &AutomationStore, id: &str, json_out: bool) -> Output {
    if let Err(err) = validate_automation_id(id) {
        return Output::err(2, format!("ragon automations show: {err}\n"));
    }
    match store.load(id) {
        Ok(item) => render_local_show(env, store, &item, json_out),
        Err(AutomationError::NotFound(_)) => show_from_primary(env, id, json_out),
        Err(err) => Output::err(1, format!("ragon automations show: {err}\n")),
    }
}

/// An automation this computer does not hold: ask the primary, and say when it cannot be asked.
fn show_from_primary(env: &Environment, id: &str, json_out: bool) -> Output {
    let failed = |message: String| Output::err(1, format!("ragon automations show: {message}\n"));
    let not_found = || failed(format!("automation `{id}` not found"));
    let mut client = match ApiClient::primary(env) {
        Ok(Some(client)) => client,
        Ok(None) => return not_found(),
        Err(err) => return failed(err),
    };
    let reply = match client.request("GET", "/api/automations", None) {
        Ok(reply) => reply,
        Err(err) => return failed(format!("the primary cannot be reached: {err}")),
    };
    if reply.status != 200 {
        return failed(format!("the primary did not list its automations: {}", api_error_msg(&reply)));
    }
    reply
        .body
        .get("automations")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|v| v.get("id").and_then(Value::as_str) == Some(id)))
        .map_or_else(not_found, |found| render_remote_show(env, found, json_out))
}

fn render_local_show(
    env: &Environment,
    store: &AutomationStore,
    item: &LoadedAutomation,
    json_out: bool,
) -> Output {
    let sched_due: HashMap<String, Option<i64>> = store
        .load_scheduler_state()
        .map(|s| s.next_due_ms.into_iter().collect())
        .unwrap_or_default();
    let owner = item.sidecar.node.clone().unwrap_or_else(|| env.machine.clone());
    let foreign = owner != env.machine;
    let next_five = if item.is_valid() {
        item.file
            .as_ref()
            .and_then(|f| {
                next_occurrences(
                    &f.rrule,
                    &env.timezone,
                    f.created_at,
                    env.now_ms,
                    5,
                    min_floor_for(f.kind),
                )
                .ok()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let runs = store.list_runs(Some(&item.id), None).unwrap_or_default();
    let mem_path = store.memory_md_path(&item.id);
    let mem_bytes = std::fs::symlink_metadata(&mem_path)
        .ok()
        .filter(|m| m.file_type().is_file())
        .map(|m| m.len())
        .unwrap_or(0);

    if json_out {
        let mut base = view_json(env, item, &sched_due);
        if let Some(obj) = base.as_object_mut() {
            obj.insert("next_occurrences_ms".to_string(), json!(next_five));
            obj.insert("memory_bytes".to_string(), json!(mem_bytes));
            obj.insert("runs".to_string(), json!(runs));
        }
        let rendered = serde_json::to_string_pretty(&base).unwrap_or_else(|_| "{}".to_string());
        return Output::ok(format!("{rendered}\n"));
    }

    let mut out = String::new();
    out.push_str(&format!("ID: {}\n", item.id));
    if let Some(file) = &item.file {
        out.push_str(&format!("Name: {}\n", file.name));
        let status = if item.is_valid() { file.status.as_str() } else { "INVALID" };
        out.push_str(&format!("Status: {status}\n"));
        let kind_label = if item.sidecar.is_night() {
            match item.sidecar.role {
                Some(NightRole::Window) => "night (window)".to_string(),
                Some(NightRole::Template) => "night (template)".to_string(),
                None => "night".to_string(),
            }
        } else {
            file.kind.as_str().to_string()
        };
        out.push_str(&format!("Kind: {kind_label}\n"));
        if foreign {
            out.push_str(&format!("Owner: {owner} (owned by {owner})\n"));
        } else {
            out.push_str(&format!("Owner: {owner}\n"));
        }
        out.push_str(&format!("RRULE: {}\n", file.rrule));
        out.push_str(&format!(
            "Run in: {}\n",
            match resolve_effective_run_in(file, &item.sidecar) {
                RunMode::Worktree => "worktree",
                RunMode::Local => "local",
            }
        ));
        if !file.cwds.is_empty() {
            out.push_str(&format!("Projects: {}\n", file.cwds.join(", ")));
        }
        out.push_str(&format!("Model: {}\n", file.model.as_deref().unwrap_or("(default)")));
        out.push_str(&format!(
            "Effort: {}\n",
            file.reasoning_effort.as_deref().unwrap_or("(default)")
        ));
        out.push_str(&format!(
            "Settings: notify={:?}, catch_up={:?} ({}h), max_minutes={}\n",
            item.sidecar.effective_notify(),
            item.sidecar.effective_catch_up(),
            item.sidecar.effective_catch_up_hours(),
            item.sidecar.effective_max_minutes()
        ));
        if !next_five.is_empty() {
            let formatted: Vec<String> = next_five.iter().copied().map(format_ms_utc).collect();
            out.push_str(&format!("Next runs: {}\n", formatted.join(", ")));
        }
        if mem_bytes > MEMORY_WARN_BYTES {
            out.push_str(&format!(
                "Memory: {} ({mem_bytes} bytes; over {MEMORY_WARN_BYTES}-byte soft limit)\n",
                mem_path.display()
            ));
        }
        out.push_str(&format!("Prompt:\n{}\n", file.prompt));
    } else {
        out.push_str("Status: INVALID\n");
        if foreign {
            out.push_str(&format!("Owner: {owner} (owned by {owner})\n"));
        }
    }
    if let Some(err) = &item.validation_error {
        out.push_str(&format!("Validation error: {err}\n"));
    }
    if !runs.is_empty() {
        out.push_str(&format!("Recent runs ({}):\n", runs.len()));
        for run in runs.iter().rev().take(5) {
            let reason = run
                .skip_reason
                .as_deref()
                .or(run.error.as_deref())
                .map(|r| format!(" ({r})"))
                .unwrap_or_default();
            out.push_str(&format!(
                "  {}  {:?}  scheduled={}{reason}\n",
                run.run_id,
                run.state,
                format_ms_utc(run.scheduled_at_ms)
            ));
        }
    }
    Output::ok(out)
}

fn render_remote_show(env: &Environment, view: &Value, json_out: bool) -> Output {
    if json_out {
        let rendered = serde_json::to_string_pretty(view).unwrap_or_else(|_| "{}".to_string());
        return Output::ok(format!("{rendered}\n"));
    }
    let id = view.get("id").and_then(Value::as_str).unwrap_or("?");
    let name = view.pointer("/file/name").and_then(Value::as_str).unwrap_or("(unreadable)");
    let status = view.pointer("/file/status").and_then(Value::as_str).unwrap_or("UNKNOWN");
    let owner = view.get("owner").and_then(Value::as_str).unwrap_or(&env.machine);
    let rrule = view.pointer("/file/rrule").and_then(Value::as_str).unwrap_or("");
    let prompt = view.pointer("/file/prompt").and_then(Value::as_str).unwrap_or("");
    let mut out = format!("ID: {id}\nName: {name}\nStatus: {status}\n");
    if owner != env.machine {
        out.push_str(&format!("Owner: {owner} (owned by {owner})\n"));
    } else {
        out.push_str(&format!("Owner: {owner}\n"));
    }
    out.push_str(&format!("RRULE: {rrule}\nPrompt:\n{prompt}\n"));
    Output::ok(out)
}

fn resolve_effective_run_in(file: &AutomationFile, sidecar: &Sidecar) -> RunMode {
    if let Some(mode) = sidecar.run_in {
        return mode;
    }
    match file.extra.get("execution_environment").and_then(toml::Value::as_str) {
        Some("local") => RunMode::Local,
        _ => RunMode::Worktree,
    }
}

fn resolve_cwd_arg(base: &Path, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("project directory `--cwd` must not be empty".to_string());
    }
    let path = Path::new(trimmed);
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    };
    let canonical = std::fs::canonicalize(&abs).unwrap_or(abs);
    Ok(canonical.to_string_lossy().into_owned())
}

fn load_prompt_text(base: &Path, src: &PromptSource) -> Result<String, String> {
    let raw = match src {
        PromptSource::Inline(text) => text.clone(),
        PromptSource::File(path_str) => {
            let p = Path::new(path_str);
            let resolved = if p.is_absolute() { p.to_path_buf() } else { base.join(p) };
            std::fs::read_to_string(&resolved)
                .map_err(|err| format!("could not read prompt file `{}`: {err}", resolved.display()))?
        }
    };
    Ok(raw.strip_prefix('\u{feff}').unwrap_or(&raw).to_string())
}

fn cmd_add(system: &str, env: &Environment, store: &AutomationStore, args: AddArgs) -> Output {
    if let Some(id) = &args.id
        && let Err(err) = validate_reserved_id(id)
    {
        return Output::err(1, format!("ragon automations add: {err}\n"));
    }
    if args.cwds.len() > MAX_PROJECTS_PER_AUTOMATION {
        return Output::err(
            1,
            format!("ragon automations add: at most {MAX_PROJECTS_PER_AUTOMATION} projects per automation\n"),
        );
    }
    let mut resolved_cwds = Vec::with_capacity(args.cwds.len());
    for raw_cwd in &args.cwds {
        match resolve_cwd_arg(&env.cwd, raw_cwd) {
            Ok(dir) => resolved_cwds.push(dir),
            Err(err) => return Output::err(1, format!("ragon automations add: {err}\n")),
        }
    }
    let prompt = match load_prompt_text(&env.cwd, &args.prompt) {
        Ok(text) => text,
        Err(err) => return Output::err(1, format!("ragon automations add: {err}\n")),
    };
    if prompt.trim().is_empty() {
        return Output::err(1, "ragon automations add: prompt must not be empty\n");
    }
    if prompt.chars().count() > MAX_STANDALONE_PROMPT_CHARS {
        return Output::err(
            1,
            format!("ragon automations add: prompt exceeds {MAX_STANDALONE_PROMPT_CHARS} characters\n"),
        );
    }

    let status = if args.paused {
        AutomationStatus::Paused
    } else {
        AutomationStatus::Active
    };
    let exec_env_str = match args.run_in {
        RunMode::Worktree => "worktree",
        RunMode::Local => "local",
    };
    let mut extra = BTreeMap::new();
    extra.insert(
        "execution_environment".to_string(),
        toml::Value::String(exec_env_str.to_string()),
    );

    let create = AutomationCreate {
        id: args.id,
        kind: AutomationKind::Cron,
        name: args.name,
        prompt,
        status,
        rrule: args.rrule,
        cwds: resolved_cwds,
        model: args.model,
        reasoning_effort: args.effort,
        target_thread_id: None,
        destination: None,
        extra,
    };

    let owner = args.node.clone().unwrap_or_else(|| env.machine.clone());
    let sidecar = Sidecar {
        node: Some(owner.clone()),
        run_in: Some(args.run_in),
        catch_up: args.catch_up,
        catch_up_hours: args.catch_up_hours,
        notify: args.notify,
        max_minutes: args.max_minutes,
        ..Sidecar::default()
    };
    if let Err(err) = sidecar.validate() {
        return Output::err(1, format!("ragon automations add: {err}\n"));
    }

    // Validate file upfront so invalid RRULEs (e.g. BYDAY=MON, row 45) fail with a clear error
    // naming the rule whether target is local or remote.
    let file = match AutomationFile::new(create.clone(), env.now_ms) {
        Ok(f) => f,
        Err(err) => return Output::err(1, format!("ragon automations add: {err}\n")),
    };
    if let Err(err) = validate_reserved_id(&file.id) {
        return Output::err(1, format!("ragon automations add: {err}\n"));
    }

    // A node of a primary runs no automation; the primary refuses its other nodes itself.
    if owner == env.machine && let Some(primary) = ragon_automations_sched::host::primary_of_node(&env.home) {
        return Output::err(1, format!("ragon automations add: {}\n", ragon_automations_sched::host::node_refusal(&primary)));
    }

    // Foreign owner: forward to the primary's `/api/automations` (§3.3).
    if owner != env.machine {
        let mut client = match ApiClient::primary(env) {
            Ok(Some(c)) => c,
            Ok(None) => {
                return Output::err(
                    1,
                    format!(
                        "ragon automations add: automation is owned by `{owner}`, and no primary `/api/automations` URL is configured\n"
                    ),
                );
            }
            Err(err) => return Output::err(1, format!("ragon automations add: {err}\n")),
        };
        let mut body = serde_json::to_value(&create).unwrap_or_else(|_| json!({}));
        if let Some(obj) = body.as_object_mut() {
            obj.insert("sidecar".to_string(), serde_json::to_value(&sidecar).unwrap_or(Value::Null));
        }
        return match client.request_owner("POST", "", Some(&owner), Some(&body)) {
            Ok(reply) if (200..300).contains(&reply.status) => {
                let created = reply.body.get("automation").cloned().unwrap_or(reply.body);
                if args.json {
                    let rendered = serde_json::to_string_pretty(&created).unwrap_or_else(|_| "{}".to_string());
                    Output::ok(format!("{rendered}\n"))
                } else {
                    let created_id = created.get("id").and_then(Value::as_str).unwrap_or(&file.id);
                    Output::ok(format!("Created automation `{created_id}` ({}) on `{owner}`.\n", status.as_str()))
                }
            }
            Ok(reply) => Output::err(1, format!("ragon automations add: {}\n", api_error_msg(&reply))),
            Err(err) => Output::err(1, format!("ragon automations add: {err}\n")),
        };
    }

    if status == AutomationStatus::Active
        && let Err(err) = active_count_exceeded(env, store, AutomationKind::Cron, None)
    {
        return Output::err(1, format!("ragon automations add: {err}\n"));
    }

    if let Some(why) = not_run_here(system, store) {
        return Output::err(1, format!("ragon automations add: The automation was not saved. {why}\n"));
    }

    match store.create(&file, Some(&sidecar)) {
        Ok(created) => {
            if args.json {
                let sched_due = HashMap::new();
                let rendered = serde_json::to_string_pretty(&view_json(env, &created, &sched_due))
                    .unwrap_or_else(|_| "{}".to_string());
                Output::ok(format!("{rendered}\n"))
            } else {
                Output::ok(format!("Created automation `{}` ({}).\n", created.id, status.as_str()))
            }
        }
        Err(err) => Output::err(1, format!("ragon automations add: {err}\n")),
    }
}

fn validate_execution_environment_key(file: &AutomationFile) -> Result<Option<RunMode>, String> {
    let Some(val) = file.extra.get("execution_environment") else {
        return Ok(None);
    };
    match val.as_str() {
        Some("worktree") => Ok(Some(RunMode::Worktree)),
        Some("local") => Ok(Some(RunMode::Local)),
        Some(other) => Err(format!(
            "execution_environment must be \"worktree\" or \"local\" (got \"{other}\")"
        )),
        None => Err("execution_environment must be a string (\"worktree\" or \"local\")".to_string()),
    }
}

fn run_editor_on_temp(env: &Environment, initial_raw: &str) -> Result<String, String> {
    let Some((program, editor_args)) = env.editor.split_first() else {
        return Err("no editor configured ($VISUAL or $EDITOR)".to_string());
    };
    let tmp_root = env.codex_home.join("ragon-automations");
    create_private_dir(&tmp_root).map_err(|err| format!("could not prepare temporary directory: {err}"))?;
    let mut nonce = [0u8; 8];
    rand::Rng::fill(&mut rand::rng(), &mut nonce);
    let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let tmp_path = tmp_root.join(format!(".edit-{hex}.toml"));
    write_private_file(&tmp_path, initial_raw.as_bytes())
        .map_err(|err| format!("could not write temporary file: {err}"))?;

    let status_res = ragon_safegit::programs::given(program).and_then(|mut command| command.args(editor_args).arg(&tmp_path).status());
    let edited_res = std::fs::read_to_string(&tmp_path);
    let _ = std::fs::remove_file(&tmp_path);

    let status = status_res.map_err(|err| format!("could not start editor `{program}`: {err}"))?;
    if !status.success() {
        return Err(format!("editor `{program}` exited with {status}; automation left unchanged"));
    }
    let raw = edited_res.map_err(|err| format!("could not read edited file: {err}"))?;
    Ok(raw.strip_prefix('\u{feff}').unwrap_or(&raw).to_string())
}

fn cmd_edit(system: &str, env: &Environment, store: &AutomationStore, id: &str) -> Output {
    if let Err(err) = validate_automation_id(id) {
        return Output::err(2, format!("ragon automations edit: {err}\n"));
    }
    match store.load(id) {
        Ok(current) => {
            let owner = current.sidecar.node.as_deref().unwrap_or(&env.machine);
            if owner != env.machine {
                return edit_foreign(env, id, Some(owner));
            }
            let toml_path = store.automation_toml_path(id);
            if std::fs::symlink_metadata(&toml_path).is_ok_and(|m| m.file_type().is_symlink()) {
                return Output::err(
                    1,
                    format!("ragon automations edit: refusing to edit symlinked file `{}`\n", toml_path.display()),
                );
            }
            let original = match std::fs::read_to_string(&toml_path) {
                Ok(text) => text,
                Err(err) => return Output::err(1, format!("ragon automations edit: {err}\n")),
            };
            let edited = match run_editor_on_temp(env, &original) {
                Ok(text) => text,
                Err(err) => return Output::err(1, format!("ragon automations edit: {err}\n")),
            };
            if edited == original && current.is_valid() {
                return Output::ok(format!("No changes to `{id}`.\n"));
            }
            let mut parsed = match AutomationFile::parse(&edited) {
                Ok(file) => file,
                Err(err) => {
                    return Output::err(
                        1,
                        format!("ragon automations edit: validation failed ({err}); `{id}` left unchanged\n"),
                    );
                }
            };
            if parsed.id != id {
                return Output::err(
                    1,
                    format!(
                        "ragon automations edit: `id` cannot be changed from `{id}` to `{}`; `{id}` left unchanged\n",
                        parsed.id
                    ),
                );
            }
            let exec_mode = match validate_execution_environment_key(&parsed) {
                Ok(mode) => mode,
                Err(err) => {
                    return Output::err(
                        1,
                        format!("ragon automations edit: validation failed ({err}); `{id}` left unchanged\n"),
                    );
                }
            };
            let was_active = current.is_active();
            let kind_changed = current.file.as_ref().is_none_or(|f| f.kind != parsed.kind);
            if parsed.status == AutomationStatus::Active
                && !was_active
                && let Some(why) = not_run_here(system, store)
            {
                return Output::err(1, format!("ragon automations edit: the automation was not resumed. {why} `{id}` left unchanged\n"));
            }
            if parsed.status == AutomationStatus::Active
                && (!was_active || kind_changed)
                && let Err(err) = active_count_exceeded(env, store, parsed.kind, Some(id))
            {
                return Output::err(1, format!("ragon automations edit: {err}\n"));
            }
            if let Err(err) = parsed.apply_patch(&AutomationPatch::default(), env.now_ms) {
                return Output::err(1, format!("ragon automations edit: {err}\n"));
            }
            if let Err(err) = store.save_file(&parsed) {
                return Output::err(1, format!("ragon automations edit: {err}\n"));
            }
            if let Some(mode) = exec_mode
                && (current.sidecar.run_in.is_some_and(|existing| existing != mode)
                    || (current.sidecar.run_in.is_none() && mode == RunMode::Local))
            {
                let mut sc = current.sidecar.clone();
                sc.run_in = Some(mode);
                if let Err(err) = store.save_sidecar(id, &sc) {
                    return Output::err(1, format!("ragon automations edit: {err}\n"));
                }
            }
            Output::ok(format!("Updated automation `{id}` ({}).\n", parsed.status.as_str()))
        }
        Err(AutomationError::NotFound(_)) => edit_foreign(env, id, None),
        Err(err) => Output::err(1, format!("ragon automations edit: {err}\n")),
    }
}

fn edit_foreign(env: &Environment, id: &str, known_owner: Option<&str>) -> Output {
    if let Err(err) = validate_reserved_id(id) {
        return Output::err(1, format!("ragon automations edit: {err}\n"));
    }
    let mut client = match ApiClient::primary(env) {
        Ok(Some(c)) => c,
        Ok(None) => {
            let msg = if known_owner.is_some() {
                format!("automation `{id}` is owned by another machine, and no primary `/api/automations` URL is configured")
            } else {
                format!("automation `{id}` not found")
            };
            return Output::err(1, format!("ragon automations edit: {msg}\n"));
        }
        Err(err) => return Output::err(1, format!("ragon automations edit: {err}\n")),
    };

    let index = match client.request_index() {
        Ok(reply) if reply.status == 200 => reply.body,
        Ok(reply) => return Output::err(1, format!("ragon automations edit: {}\n", api_error_msg(&reply))),
        Err(err) => return Output::err(1, format!("ragon automations edit: {err}\n")),
    };
    let (owner, view) = match ragon_automations_sched::api::indexed_automation(&index, id) {
        Ok(entry) => entry,
        Err(err) => return Output::err(1, format!("ragon automations edit: {}\n", err.body["error"])),
    };
    if known_owner.is_some_and(|expected| expected != owner) {
        return Output::err(1, "ragon automations edit: automation ownership has changed\n");
    }
    let remote_file: AutomationFile = match serde_json::from_value(view["file"].clone()) {
        Ok(file) => file,
        Err(err) => return Output::err(1, format!("ragon automations edit: {err}\n")),
    };
    let initial_raw = match remote_file.to_toml_string() {
        Ok(s) => s,
        Err(err) => return Output::err(1, format!("ragon automations edit: {err}\n")),
    };
    let edited = match run_editor_on_temp(env, &initial_raw) {
        Ok(s) => s,
        Err(err) => return Output::err(1, format!("ragon automations edit: {err}\n")),
    };
    let parsed = match AutomationFile::parse(&edited) {
        Ok(f) => f,
        Err(err) => return Output::err(1, format!("ragon automations edit: validation failed ({err})\n")),
    };
    if parsed.id != id {
        return Output::err(1, format!("ragon automations edit: `id` cannot be changed from `{id}`\n"));
    }
    let exec_mode = match validate_execution_environment_key(&parsed) {
        Ok(m) => m,
        Err(err) => return Output::err(1, format!("ragon automations edit: validation failed ({err})\n")),
    };
    let patch = AutomationPatch {
        kind: Some(parsed.kind),
        name: Some(parsed.name),
        prompt: Some(parsed.prompt),
        status: Some(parsed.status),
        rrule: Some(parsed.rrule),
        cwds: Some(parsed.cwds),
        model: Some(parsed.model),
        reasoning_effort: Some(parsed.reasoning_effort),
        target_thread_id: Some(parsed.target_thread_id),
        destination: Some(parsed.destination),
        extra: parsed.extra,
    };
    let mut body = serde_json::to_value(&patch).unwrap_or_else(|_| json!({}));
    if let Some(mode) = exec_mode
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("sidecar".to_string(), json!({ "run_in": mode }));
    }
    match client.request_owner("PATCH", &format!("/{id}"), Some(owner), Some(&body)) {
        Ok(reply) if reply.status == 200 => Output::ok(format!("Updated automation `{id}`.\n")),
        Ok(reply) => Output::err(1, format!("ragon automations edit: {}\n", api_error_msg(&reply))),
        Err(err) => Output::err(1, format!("ragon automations edit: {err}\n")),
    }
}

fn cmd_set_status(
    system: &str,
    env: &Environment,
    store: &AutomationStore,
    id: &str,
    target: AutomationStatus,
    json_out: bool,
) -> Output {
    let verb = if target == AutomationStatus::Paused { "pause" } else { "resume" };
    if let Err(err) = validate_automation_id(id) {
        return Output::err(2, format!("ragon automations {verb}: {err}\n"));
    }
    match store.load(id) {
        Ok(current) => {
            let owner = current.sidecar.node.as_deref().unwrap_or(&env.machine);
            if owner != env.machine {
                return patch_remote_status(env, id, target, verb, Some(owner), json_out);
            }
            let Some(file) = current.file.as_ref() else {
                return Output::err(
                    1,
                    format!("ragon automations {verb}: automation `{id}` has an invalid file; fix it first\n"),
                );
            };
            if target == AutomationStatus::Active {
                if !current.is_valid() {
                    let reason = current.validation_error.as_deref().unwrap_or("invalid file");
                    return Output::err(
                        1,
                        format!("ragon automations resume: automation `{id}` is invalid ({reason})\n"),
                    );
                }
                if file.status != AutomationStatus::Active
                    && let Some(why) = not_run_here(system, store)
                {
                    return Output::err(1, format!("ragon automations resume: The automation was not resumed. {why}\n"));
                }
                if file.status != AutomationStatus::Active
                    && let Err(err) = active_count_exceeded(env, store, file.kind, Some(id))
                {
                    return Output::err(1, format!("ragon automations resume: {err}\n"));
                }
            }
            let patch = AutomationPatch { status: Some(target), ..AutomationPatch::default() };
            match store.update(id, &patch, None, env.now_ms) {
                Ok(updated) => {
                    if json_out {
                        let sched_due = HashMap::new();
                        let rendered = serde_json::to_string_pretty(&view_json(env, &updated, &sched_due))
                            .unwrap_or_else(|_| "{}".to_string());
                        Output::ok(format!("{rendered}\n"))
                    } else {
                        let past = if target == AutomationStatus::Paused { "Paused" } else { "Resumed" };
                        Output::ok(format!("{past} automation `{id}` ({}).\n", target.as_str()))
                    }
                }
                Err(err) => Output::err(1, format!("ragon automations {verb}: {err}\n")),
            }
        }
        Err(AutomationError::NotFound(_)) => patch_remote_status(env, id, target, verb, None, json_out),
        Err(err) => Output::err(1, format!("ragon automations {verb}: {err}\n")),
    }
}

fn patch_remote_status(
    env: &Environment,
    id: &str,
    target: AutomationStatus,
    verb: &str,
    known_owner: Option<&str>,
    json_out: bool,
) -> Output {
    if let Err(err) = validate_reserved_id(id) {
        return Output::err(1, format!("ragon automations {verb}: {err}\n"));
    }
    let mut client = match ApiClient::primary(env) {
        Ok(Some(c)) => c,
        Ok(None) => {
            let msg = match known_owner {
                Some(owner) => format!(
                    "automation `{id}` is owned by `{owner}`, and no primary `/api/automations` URL is configured"
                ),
                None => format!("automation `{id}` not found"),
            };
            return Output::err(1, format!("ragon automations {verb}: {msg}\n"));
        }
        Err(err) => return Output::err(1, format!("ragon automations {verb}: {err}\n")),
    };
    let body = json!({ "status": target });
    match client.request_owner("PATCH", &format!("/{id}"), known_owner, Some(&body)) {
        Ok(reply) if reply.status == 200 => {
            let updated = reply.body.get("automation").cloned().unwrap_or(reply.body);
            if json_out {
                let rendered = serde_json::to_string_pretty(&updated).unwrap_or_else(|_| "{}".to_string());
                Output::ok(format!("{rendered}\n"))
            } else {
                let past = if target == AutomationStatus::Paused { "Paused" } else { "Resumed" };
                Output::ok(format!("{past} automation `{id}` ({}).\n", target.as_str()))
            }
        }
        Ok(reply) => Output::err(1, format!("ragon automations {verb}: {}\n", api_error_msg(&reply))),
        Err(err) => Output::err(1, format!("ragon automations {verb}: {err}\n")),
    }
}

/// The `requirements.toml` that keeps automations off: the scheduler drops every request then.
fn turned_off_by(env: &Environment) -> Option<PathBuf> {
    let files = env.system_requirements_path.iter().cloned().chain([env.codex_home.join("requirements.toml")]);
    files.into_iter().find(|path| ragon_automations_sched::host::requirements_disable_automations(path))
}

fn cmd_run(env: &Environment, store: &AutomationStore, id: &str, json_out: bool) -> Output {
    if let Err(err) = validate_automation_id(id) {
        return Output::err(2, format!("ragon automations run: {err}\n"));
    }
    match store.load(id) {
        Ok(current) => {
            let owner = current.sidecar.node.as_deref().unwrap_or(&env.machine);
            if owner != env.machine {
                return trigger_remote_run(env, id, Some(owner), json_out);
            }
            if !current.is_valid() {
                let reason = current
                    .validation_error
                    .as_deref()
                    .unwrap_or("the automation file is invalid; fix the file first");
                return Output::err(1, format!("ragon automations run: {reason}\n"));
            }

            let mut client = match ApiClient::local_web(env) {
                Ok(client) => client,
                Err(err) => return render_run_result(id, json_out, Err(err)),
            };
            let result = client.request("POST", &format!("/api/automations/{id}/run"), Some(&json!({})));
            if result.is_err() && client.refused && let Some(path) = turned_off_by(env) {
                let path = path.display();
                return Output::err(1, format!("ragon automations run: automations are turned off by `{path}`\n"));
            }
            if result.is_err()
                && client.refused
                && let Some(left) = ragon_automations_sched::engine::leave_run_request(&env.codex_home, id, env.now_ms)
            {
                return match left {
                    Ok(run_id) if json_out => {
                        let receipt = json!({ "accepted": true, "run_id": run_id, "left_for_scheduler": true });
                        Output::ok(format!("{}\n", serde_json::to_string_pretty(&receipt).expect("JSON value")))
                    }
                    Ok(run_id) => Output::ok(format!(
                        "Left run `{run_id}` of automation `{id}` for the scheduler, which takes it within {} seconds.\n",
                        ragon_automations_sched::engine::MAX_SLEEP_MS / 1000
                    )),
                    Err(err) => Output::err(1, format!("ragon automations run: {err}\n")),
                };
            }
            render_run_result(id, json_out, result)
        }
        Err(AutomationError::NotFound(_)) => trigger_remote_run(env, id, None, json_out),
        Err(err) => Output::err(1, format!("ragon automations run: {err}\n")),
    }
}

fn trigger_remote_run(
    env: &Environment,
    id: &str,
    known_owner: Option<&str>,
    json_out: bool,
) -> Output {
    if let Err(err) = validate_reserved_id(id) {
        return Output::err(1, format!("ragon automations run: {err}\n"));
    }
    let mut client = match ApiClient::primary(env) {
        Ok(Some(c)) => c,
        Ok(None) => {
            let msg = match known_owner {
                Some(owner) => format!(
                    "automation `{id}` is owned by `{owner}`, and no primary `/api/automations` URL is configured"
                ),
                None => format!("automation `{id}` not found"),
            };
            return Output::err(1, format!("ragon automations run: {msg}\n"));
        }
        Err(err) => return Output::err(1, format!("ragon automations run: {err}\n")),
    };
    let result = client.request_owner("POST", &format!("/{id}/run"), known_owner, Some(&json!({})));
    render_run_result(id, json_out, result)
}

fn render_run_result(id: &str, json_out: bool, result: Result<crate::remote::HttpReply, String>) -> Output {
    let reply = match result {
        Ok(reply) => reply,
        Err(err) => return Output::err(1, format!("ragon automations run: {err}\n")),
    };
    if reply.status != 202 {
        return Output::err(1, format!("ragon automations run: {}\n", api_error_msg(&reply)));
    }
    let Some(run_id) = reply.body["run_id"].as_str().filter(|id| !id.is_empty())
        .filter(|_| reply.body["accepted"] == true)
    else {
        return Output::err(1, "ragon automations run: scheduler returned an incomplete admission receipt; check runs before retrying\n");
    };
    if json_out {
        Output::ok(format!("{}\n", serde_json::to_string_pretty(&reply.body).expect("JSON value")))
    } else {
        Output::ok(format!("Queued run `{run_id}` for automation `{id}`.\n"))
    }
}

fn cmd_rm(env: &Environment, store: &AutomationStore, id: &str, json_out: bool) -> Output {
    if let Err(err) = validate_automation_id(id) {
        return Output::err(2, format!("ragon automations rm: {err}\n"));
    }
    match store.load(id) {
        Ok(current) => {
            let owner = current.sidecar.node.as_deref().unwrap_or(&env.machine);
            if owner != env.machine {
                return delete_remote(env, id, Some(owner), json_out);
            }
            match store.remove_to_trash(id, env.now_ms) {
                Ok(trashed_path) => {
                    if json_out {
                        let payload = json!({
                            "deleted": id,
                            "trash_path": trashed_path.display().to_string(),
                        });
                        let rendered = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                        Output::ok(format!("{rendered}\n"))
                    } else {
                        Output::ok(format!("Moved automation `{id}` to trash ({}).\n", trashed_path.display()))
                    }
                }
                Err(err) => Output::err(1, format!("ragon automations rm: {err}\n")),
            }
        }
        Err(AutomationError::NotFound(_)) => delete_remote(env, id, None, json_out),
        Err(err) => Output::err(1, format!("ragon automations rm: {err}\n")),
    }
}

fn delete_remote(env: &Environment, id: &str, known_owner: Option<&str>, json_out: bool) -> Output {
    if let Err(err) = validate_reserved_id(id) {
        return Output::err(1, format!("ragon automations rm: {err}\n"));
    }
    let mut client = match ApiClient::primary(env) {
        Ok(Some(c)) => c,
        Ok(None) => {
            let msg = match known_owner {
                Some(owner) => format!(
                    "automation `{id}` is owned by `{owner}`, and no primary `/api/automations` URL is configured"
                ),
                None => format!("automation `{id}` not found"),
            };
            return Output::err(1, format!("ragon automations rm: {msg}\n"));
        }
        Err(err) => return Output::err(1, format!("ragon automations rm: {err}\n")),
    };
    match client.request_owner("DELETE", &format!("/{id}"), known_owner, None) {
        Ok(reply) if reply.status == 200 => {
            if json_out {
                let rendered = serde_json::to_string_pretty(&reply.body).unwrap_or_else(|_| "{}".to_string());
                Output::ok(format!("{rendered}\n"))
            } else {
                Output::ok(format!("Removed automation `{id}`.\n"))
            }
        }
        Ok(reply) => Output::err(1, format!("ragon automations rm: {}\n", api_error_msg(&reply))),
        Err(err) => Output::err(1, format!("ragon automations rm: {err}\n")),
    }
}

fn same_directory(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn entry_has_symlink(entry_dir: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(entry_dir) else { return true };
    if meta.file_type().is_symlink() {
        return true;
    }
    if meta.file_type().is_dir() {
        for leaf in ["automation.toml", "memory.md"] {
            if std::fs::symlink_metadata(entry_dir.join(leaf))
                .is_ok_and(|m| m.file_type().is_symlink())
            {
                return true;
            }
        }
    }
    false
}

fn import_skipping_symlinks(
    env: &Environment,
    store: &AutomationStore,
    src_root: &Path,
) -> Result<Vec<String>, String> {
    let tmp_base = env.codex_home.join("ragon-automations");
    create_private_dir(&tmp_base).map_err(|err| err.to_string())?;
    let mut nonce = [0u8; 8];
    rand::Rng::fill(&mut rand::rng(), &mut nonce);
    let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let stage_home = tmp_base.join(format!(".import-stage-{hex}"));
    let stage_auto = stage_home.join("automations");
    create_private_dir(&stage_auto).map_err(|err| err.to_string())?;

    let copy_res = (|| -> Result<Vec<String>, String> {
        let entries = std::fs::read_dir(src_root).map_err(|err| err.to_string())?;
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if !meta.file_type().is_dir() {
                continue;
            }
            let src_toml = path.join("automation.toml");
            let toml_plain = std::fs::symlink_metadata(&src_toml)
                .is_ok_and(|m| m.file_type().is_file());
            if !toml_plain {
                continue;
            }
            let dst_dir = stage_auto.join(entry.file_name());
            create_private_dir(&dst_dir).map_err(|err| err.to_string())?;
            let toml_bytes = std::fs::read(&src_toml).map_err(|err| err.to_string())?;
            write_private_file(&dst_dir.join("automation.toml"), &toml_bytes)
                .map_err(|err| err.to_string())?;

            let src_mem = path.join("memory.md");
            if std::fs::symlink_metadata(&src_mem).is_ok_and(|m| m.file_type().is_file()) {
                let mem_bytes = std::fs::read(&src_mem).map_err(|err| err.to_string())?;
                write_private_file(&dst_dir.join("memory.md"), &mem_bytes)
                    .map_err(|err| err.to_string())?;
            }
        }
        store
            .import_from_upstream(&stage_home, env.now_ms)
            .map_err(|err| err.to_string())
    })();

    let _ = std::fs::remove_dir_all(&stage_home);
    copy_res
}

fn cmd_import(system: &str, env: &Environment, store: &AutomationStore, from: Option<&str>, json_out: bool) -> Output {
    let upstream: PathBuf = match from {
        Some(raw) => {
            let p = Path::new(raw);
            if p.is_absolute() { p.to_path_buf() } else { env.cwd.join(p) }
        }
        None => env.upstream_codex_home.clone(),
    };
    if same_directory(&upstream, &env.codex_home) {
        return Output::err(
            1,
            "ragon automations import: source directory is the same as Ragon's CODEX_HOME\n",
        );
    }
    if let Some(why) = not_run_here(system, store) {
        return Output::err(1, format!("ragon automations import: Nothing was imported. {why}\n"));
    }

    // Never follow symlinks inside `~/.codex/automations`: refuse if `automations/` itself is a
    // symlink, and skip individual entries that are symlinks (or have symlinked `automation.toml` /
    // `memory.md`), staging clean entries when needed so the stand-in never follows a symlink either.
    let src_root = upstream.join("automations");
    if let Ok(meta) = std::fs::symlink_metadata(&src_root)
        && meta.file_type().is_symlink()
    {
        return Output::err(
            1,
            format!("ragon automations import: refusing symlinked automations folder `{}`\n", src_root.display()),
        );
    }

    // Only the default source may be absent; a folder the user named must hold the automations.
    if from.is_some() && !src_root.is_dir() {
        return Output::err(
            1,
            format!("ragon automations import: no automations folder at `{}`\n", src_root.display()),
        );
    }

    let mut has_symlink_entry = false;
    if let Ok(entries) = std::fs::read_dir(&src_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if entry_has_symlink(&path) {
                has_symlink_entry = true;
                break;
            }
        }
    }

    let imported = if has_symlink_entry {
        match import_skipping_symlinks(env, store, &src_root) {
            Ok(ids) => ids,
            Err(err) => return Output::err(1, format!("ragon automations import: {err}\n")),
        }
    } else {
        match store.import_from_upstream(&upstream, env.now_ms) {
            Ok(ids) => ids,
            Err(err) => return Output::err(1, format!("ragon automations import: {err}\n")),
        }
    };

    // Respect `execution_environment = "local"` when explicitly present on an imported file (row 27),
    // otherwise keep the default `worktree` mode (§9: "Default to worktree for imports").
    for id in &imported {
        if let Ok(loaded) = store.load(id)
            && let Some(file) = &loaded.file
            && file.extra.get("execution_environment").and_then(toml::Value::as_str) == Some("local")
        {
            let mut sc = loaded.sidecar.clone();
            sc.run_in = Some(RunMode::Local);
            if let Err(err) = store.save_sidecar(id, &sc) {
                return Output::err(1, format!("ragon automations import: {err}\n"));
            }
        }
    }

    if json_out {
        let payload = json!({
            "source": upstream.display().to_string(),
            "imported": imported,
            "status": "PAUSED",
        });
        let rendered = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
        return Output::ok(format!("{rendered}\n"));
    }

    if imported.is_empty() {
        Output::ok(format!("No new automations to import from `{}`.\n", src_root.display()))
    } else {
        Output::ok(format!(
            "Imported {} automation(s) as PAUSED: {}.\n",
            imported.len(),
            imported.join(", ")
        ))
    }
}

fn cmd_serve(env: &Environment) -> Output {
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(err) => return Output::err(1, format!("ragon automations serve: {err}\n")),
    };
    // The unit of `ragon automations enable` runs this: it must stop cleanly on the service
    // manager's SIGTERM, and fail loudly when the runner is missing.
    if ragon_automations_sched::service::wave2_enabled(&env.codex_home) {
        let served = ragon_automations_sched::serve::run_until_shutdown(env.codex_home.clone(), &env.home, None);
        return match runtime.block_on(served) {
            Ok(()) => Output::ok(""),
            Err(err) => Output::err(1, format!("ragon automations serve: {err}\n")),
        };
    }
    runtime.block_on(async {
        let settings = ragon_automations_sched::Settings::new(env.machine.clone(), env.timezone.clone());
        let machine = ragon_automations_sched::host::HostMachine::new(&env.home, &env.codex_home);
        let handle = ragon_automations_sched::serve::spawn(env.codex_home.clone(), settings, machine);
        let _ = tokio::signal::ctrl_c().await;
        handle.stop();
    });
    Output::ok("")
}

fn cmd_run_one(env: &Environment, args: &[String]) -> Output {
    let Some(runner) = env.find_runner() else {
        return Output::err(1, "ragon automations run-one: `ragon-automation-run-one` is not installed\n");
    };
    let (program, prefix) = runner.split_first().expect("non-empty runner argv");
    match ragon_safegit::programs::given(program).and_then(|mut command| command.args(prefix).args(args).status()) {
        Ok(status) => Output {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: status.code().unwrap_or(1),
        },
        Err(err) => Output::err(1, format!("ragon automations run-one: could not start `{program}`: {err}\n")),
    }
}
