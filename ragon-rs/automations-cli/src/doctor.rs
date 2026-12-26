//! `ragon automations doctor` (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §1.1 row 2, §3.1, §4.2
//! line 280, §4.5, §4.9, §4.10).
//!
//! Reports the age of the scheduler loop's last tick so a loop or task that never started is
//! immediately visible, together with feature requirements, invalid `automation.toml` files,
//! oversized `memory.md` files, missing project directories, airgapped state and admission locks.

use std::path::Path;

use ragon_automations::{AutomationStore, MEMORY_WARN_BYTES};
use ragon_automations_sched::host::{read_requirements_file, requirements_fault, requirements_switch_off};
use serde::Serialize;

use crate::{Environment, Output};

/// Beyond 6x `MAX_SLEEP_MS` (10 s in `ragon-automations-sched`), a running loop should have ticked.
pub const STALE_TICK_THRESHOLD_MS: i64 = 60_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InvalidEntry {
    pub id: String,
    pub error: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MemoryWarning {
    pub id: String,
    pub bytes: u64,
    pub limit_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MissingProject {
    pub id: String,
    pub cwd: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub machine: String,
    pub is_node: bool,
    pub timezone: String,
    pub codex_home: String,
    pub automations_enabled: bool,
    pub approval_never_allowed: bool,
    pub airgapped: bool,
    pub scheduler_lock_held: Option<bool>,
    pub last_tick_ms: Option<i64>,
    pub last_tick_age_ms: Option<i64>,
    pub last_tick_status: String,
    pub total_automations: usize,
    pub active_local: usize,
    pub paused_local: usize,
    pub foreign: usize,
    pub night: usize,
    pub invalid: Vec<InvalidEntry>,
    pub memory_warnings: Vec<MemoryWarning>,
    pub missing_projects: Vec<MissingProject>,
    pub benchmark_hold: Option<String>,
    pub runner_installed: bool,
    pub issues: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct ParsedRequirements {
    in_app_local_automation: Option<bool>,
    allows_never: bool,
    /// Why a requirements file could not be read; what it can restrict is then off.
    fault: Option<String>,
}

fn read_requirements(env: &Environment) -> ParsedRequirements {
    let mut disabled = false;
    let mut allows_never = true;
    let mut candidates = Vec::new();
    if let Some(sys) = &env.system_requirements_path {
        candidates.push(sys.clone());
    }
    candidates.push(env.codex_home.join("requirements.toml"));

    let fault = requirements_fault(candidates.iter().cloned());
    if fault.is_some() {
        disabled = true;
        allows_never = false;
    }

    for path in candidates {
        let Ok(Some(table)) = read_requirements_file(&path) else { continue };
        if requirements_switch_off(&path, "in_app_local_automation") {
            disabled = true;
        }
        if let Some(policies) = table.get("allowed_approval_policies").and_then(toml::Value::as_array) {
            let has_never = policies.iter().any(|v| v.as_str() == Some("never"));
            if !has_never {
                allows_never = false;
            }
        }
    }

    ParsedRequirements {
        in_app_local_automation: if disabled { Some(false) } else { None },
        allows_never,
        fault,
    }
}

pub fn format_age(age_ms: i64) -> String {
    let secs = (age_ms.max(0)) / 1_000;
    if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3_600 {
        format!("{}m {}s ago", secs / 60, secs % 60)
    } else if secs < 86_400 {
        format!("{}h {}m ago", secs / 3_600, (secs % 3_600) / 60)
    } else {
        format!("{}d {}h ago", secs / 86_400, (secs % 86_400) / 3_600)
    }
}

pub fn diagnose(env: &Environment, store: &AutomationStore) -> Result<DoctorReport, String> {
    let reqs = read_requirements(env);
    let automations_enabled = reqs.in_app_local_automation != Some(false);
    let is_node = env.home.join(".config/dreamference/node-id").is_file();

    let sched_state = store
        .load_scheduler_state()
        .map_err(|err| format!("could not read scheduler.json: {err}"))?;
    let last_tick_ms = sched_state.last_tick_ms;
    let last_tick_age_ms = last_tick_ms.map(|ts| (env.now_ms - ts).max(0));
    let scheduler_lock_held = ragon_automations_sched::host::lock_held(&store.lock_path());

    let entries = store.list().map_err(|err| format!("could not read automations store: {err}"))?;
    let mut active_local = 0usize;
    let mut paused_local = 0usize;
    let mut foreign = 0usize;
    let mut night = 0usize;
    let mut invalid = Vec::new();
    let mut memory_warnings = Vec::new();
    let mut missing_projects = Vec::new();

    for item in &entries {
        if item.sidecar.is_night() {
            night += 1;
        }
        let owner = item.sidecar.node.as_deref().unwrap_or(&env.machine);
        if owner != env.machine {
            foreign += 1;
        } else if !item.is_valid() {
            let reason = item
                .validation_error
                .clone()
                .unwrap_or_else(|| "invalid automation file".to_string());
            invalid.push(InvalidEntry { id: item.id.clone(), error: reason });
        } else if item.is_active() {
            active_local += 1;
            if let Some(file) = &item.file {
                for cwd in &file.cwds {
                    if !Path::new(cwd).is_dir() {
                        missing_projects.push(MissingProject { id: item.id.clone(), cwd: cwd.clone() });
                    }
                }
            }
        } else {
            paused_local += 1;
        }

        let mem_path = store.memory_md_path(&item.id);
        if let Ok(meta) = std::fs::symlink_metadata(&mem_path)
            && meta.file_type().is_file()
            && meta.len() > MEMORY_WARN_BYTES
        {
            memory_warnings.push(MemoryWarning {
                id: item.id.clone(),
                bytes: meta.len(),
                limit_bytes: MEMORY_WARN_BYTES,
            });
        }
    }

    let last_tick_status = match last_tick_age_ms {
        None => "never (scheduler has not recorded a tick)".to_string(),
        Some(age) if age > STALE_TICK_THRESHOLD_MS => format!("stale ({})", format_age(age)),
        Some(age) => format!("ok ({})", format_age(age)),
    };

    let benchmark_hold = ragon_automations_sched::host::benchmark_reason(
        &env.codex_home.join("night"),
        &env.home,
        ragon_automations_sched::service::wave2_enabled(&env.codex_home),
    );
    let runner_installed = env.find_runner().is_some();

    let mut issues = Vec::new();
    if let Some(fault) = &reqs.fault {
        issues.push(fault.clone());
    } else if !automations_enabled {
        issues.push("automations are disabled by requirements.toml ([features] in_app_local_automation = false)".to_string());
    }
    for bad in &invalid {
        issues.push(format!("invalid automation `{}`: {}", bad.id, bad.error));
    }
    for mp in &missing_projects {
        issues.push(format!("active automation `{}` references missing directory `{}`", mp.id, mp.cwd));
    }
    if automations_enabled && active_local > 0 {
        match last_tick_age_ms {
            None => issues.push(format!(
                "{active_local} active local automation(s), but the scheduler has never ticked"
            )),
            Some(age) if age > STALE_TICK_THRESHOLD_MS => issues.push(format!(
                "{active_local} active local automation(s), and the scheduler's last tick is stale ({})",
                format_age(age)
            )),
            Some(_) => {}
        }
    }

    let ok = issues.is_empty();
    Ok(DoctorReport {
        ok,
        machine: env.machine.clone(),
        is_node,
        timezone: env.timezone.clone(),
        codex_home: env.codex_home.display().to_string(),
        automations_enabled,
        approval_never_allowed: reqs.allows_never,
        airgapped: env.airgapped,
        scheduler_lock_held,
        last_tick_ms,
        last_tick_age_ms,
        last_tick_status,
        total_automations: entries.len(),
        active_local,
        paused_local,
        foreign,
        night,
        invalid,
        memory_warnings,
        missing_projects,
        benchmark_hold,
        runner_installed,
        issues,
    })
}

pub fn run_doctor(env: &Environment, store: &AutomationStore, json_out: bool) -> Output {
    let report = match diagnose(env, store) {
        Ok(report) => report,
        Err(err) => return Output::err(1, format!("ragon automations doctor: {err}\n")),
    };
    let exit_code = if report.ok { 0 } else { 1 };
    if json_out {
        let rendered = serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string());
        return Output { stdout: format!("{rendered}\n"), stderr: String::new(), exit_code };
    }

    let mut out = String::new();
    let role = if report.is_node { "node (ragon web)" } else { "client (ragon automations serve)" };
    out.push_str(&format!("Machine: {} ({role}, timezone {})\n", report.machine, report.timezone));
    out.push_str(&format!("Store: {}\n", report.codex_home));
    out.push_str(&format!(
        "Scheduler last tick: {}{}\n",
        report.last_tick_status,
        match report.scheduler_lock_held {
            Some(true) => " [lock held]",
            Some(false) => " [lock not held]",
            None => "",
        }
    ));
    out.push_str(&format!(
        "Feature gate (in_app_local_automation): {}\n",
        if report.automations_enabled { "enabled" } else { "disabled by requirements.toml" }
    ));
    if !report.approval_never_allowed {
        out.push_str("Approvals: requirements.toml forbids approval_policy = \"never\" (runs use fallback mode)\n");
    }
    out.push_str(&format!(
        "Airgapped: {}\n",
        if report.airgapped {
            "on (sandbox network off, full-access runs skipped, notifications off)"
        } else {
            "off"
        }
    ));
    out.push_str(&format!(
        "Automations: {} total ({} active, {} paused, {} foreign, {} invalid, {} night)\n",
        report.total_automations,
        report.active_local,
        report.paused_local,
        report.foreign,
        report.invalid.len(),
        report.night
    ));
    if let Some(hold) = &report.benchmark_hold {
        out.push_str(&format!("Admission hold: {hold}\n"));
    }
    for warn in &report.memory_warnings {
        out.push_str(&format!(
            "Warning: `{}` memory.md is {} bytes (over {} byte soft limit)\n",
            warn.id, warn.bytes, warn.limit_bytes
        ));
    }
    for issue in &report.issues {
        out.push_str(&format!("Issue: {issue}\n"));
    }
    Output { stdout: out, stderr: String::new(), exit_code }
}
