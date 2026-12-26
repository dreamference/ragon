//! Typed Admin REST v1 result projections from local `ragon-admin` envelopes.

use serde_json::{Map, Value, json};

fn fields_of(envelope: &Value) -> &Map<String, Value> {
    static EMPTY: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);
    envelope
        .get("fields")
        .and_then(Value::as_object)
        .unwrap_or(&EMPTY)
}

fn str_or_null(val: Option<&Value>) -> Value {
    match val.and_then(Value::as_str).filter(|s| !s.is_empty()) {
        Some(s) => Value::String(s.to_string()),
        None => Value::Null,
    }
}

fn int_or_null(val: Option<&Value>) -> Value {
    match val {
        Some(n) if n.is_i64() || n.is_u64() => n.clone(),
        Some(n) if n.is_f64() => json!(n.as_f64().unwrap_or(0.0) as i64),
        _ => Value::Null,
    }
}

fn num_or_null(val: Option<&Value>) -> Value {
    match val {
        Some(n) if n.is_number() => n.clone(),
        _ => Value::Null,
    }
}

fn scalar_val(val: &Value) -> Value {
    match val {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => val.clone(),
        other => Value::String(other.to_string()),
    }
}

fn dict_attrs(map: &Map<String, Value>) -> Vec<Value> {
    map.iter()
        .map(|(k, v)| json!({ "key": k, "value": scalar_val(v) }))
        .collect()
}

pub(super) fn entry_from_map(id: &str, map: &Map<String, Value>) -> Value {
    entry_obj(id, map)
}

pub(super) fn project_operation_started(
    action: &str,
    node: &str,
    run_body: &Value,
    now: u64,
    cancellable: bool,
) -> Value {
    let job = run_body
        .get("job")
        .or_else(|| run_body.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    json!({
        "id": job,
        "job": job,
        "ok": true,
        "node": node,
        "action": action,
        "state": "queued",
        "cancellable": cancellable,
        "submittedAt": super::audit::stamp(now),
        "startedAt": Value::Null,
        "endedAt": Value::Null,
        "result": Value::Null,
        "error": Value::Null,
        "children": [],
    })
}

fn entry_obj(id: &str, map: &Map<String, Value>) -> Value {
    json!({ "id": id, "attributes": dict_attrs(map) })
}

pub(super) fn audit_ndjson(run_body: &Value) -> String {
    let envelope = run_body.get("result").unwrap_or(run_body);
    let fields = fields_of(envelope);
    if let Some(s) = fields.get("ndjson").and_then(Value::as_str) {
        return s.to_string();
    }
    let raw = fields
        .get("items")
        .or_else(|| fields.get("lines"))
        .or_else(|| fields.get("events"))
        .and_then(Value::as_array);
    let mut out = String::new();
    if let Some(arr) = raw {
        for row in arr {
            if let Ok(line) = serde_json::to_string(row) {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }
    out
}

/// Checks whether a `super::run` body is projectable into `schema`, refusing unavailable
/// inventories (`certificatesUnavailable`, `regularKeysUnavailable`) and unwired CLI fallbacks
/// (`fields: {}` paired with captured `log` lines on typed non-Report/non-Outcome schemas).
pub(super) fn check_projectable(
    schema: &str,
    run_body: &Value,
) -> Result<(), (&'static str, String)> {
    let envelope = run_body.get("result").unwrap_or(run_body);
    let fields = fields_of(envelope);
    let summary = envelope
        .get("summary")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if schema == "Certificates"
        && fields
            .get("certificatesUnavailable")
            .and_then(Value::as_bool)
            == Some(true)
    {
        let msg = fields
            .get("certificatesReason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or(summary)
            .unwrap_or("Certificate inventory is unavailable for this node.")
            .to_string();
        return Err(("certificates_unavailable", msg));
    }
    if schema == "Keys"
        && (fields
            .get("regularKeysUnavailable")
            .and_then(Value::as_bool)
            == Some(true)
            || fields
                .get("keysUnavailable")
                .and_then(Value::as_bool)
                == Some(true))
    {
        let msg = summary
            .unwrap_or("API key inventory is unavailable for this node.")
            .to_string();
        return Err(("keys_unavailable", msg));
    }
    let has_empty_fields = envelope
        .get("fields")
        .and_then(Value::as_object)
        .is_some_and(Map::is_empty);
    if !matches!(schema, "Outcome" | "Report")
        && has_empty_fields
        && (envelope.get("log").is_some()
            || summary.is_some_and(|s| s.to_ascii_lowercase().contains("unavailable")))
    {
        let msg = summary
            .map(str::to_string)
            .unwrap_or_else(|| format!("This node's runner did not return structured {schema} fields."));
        return Err(("not_wired", msg));
    }
    Ok(())
}

/// Projects a successful `super::run` body (`{"ok": true, "result": envelope}`) into the declared
/// OpenAPI 3.1 schema for `operation`. Preserves `"result"` on `Outcome` so legacy/test readers
/// inspecting `result.once` continue working alongside top-level `Outcome` fields.
pub(super) fn project_success_body(
    schema: &str,
    action: &str,
    node: &str,
    run_body: &Value,
) -> Value {
    let envelope = run_body.get("result").unwrap_or(run_body);
    let fields = fields_of(envelope);
    let summary = envelope
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("");

    match schema {
        "Outcome" => {
            let changed = fields
                .get("changed")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| envelope.get("ok").and_then(Value::as_bool).unwrap_or(true));
            let mut out = json!({
                "summary": summary,
                "changed": changed,
                "result": envelope,
            });
            if let Some(req) = fields.get("restartRequired").and_then(Value::as_bool) {
                out["restartRequired"] = json!(req);
            }
            if let Some(once) = envelope
                .get("once")
                .and_then(Value::as_object)
                .filter(|m| !m.is_empty())
            {
                let clean: Map<String, Value> = once
                    .iter()
                    .map(|(k, v)| {
                        let s = v
                            .as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| v.to_string());
                        (k.clone(), Value::String(s))
                    })
                    .collect();
                out["once"] = Value::Object(clean);
            }
            out
        }
        "Server" => {
            let raw_h = fields
                .get("health")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let health = if matches!(raw_h, "ok" | "degraded" | "down" | "unknown") {
                raw_h
            } else {
                "unknown"
            };
            json!({
                "online": matches!(health, "ok" | "degraded"),
                "port": int_or_null(fields.get("port")),
                "sessions": int_or_null(fields.get("sessions")),
                "tokensPerSecond": num_or_null(fields.get("tokensPerSecond").or_else(|| fields.get("tokens_per_sec"))),
                "memoryAvailableBytes": int_or_null(fields.get("memoryAvailableBytes").or_else(|| fields.get("mem_available_bytes"))),
                "freePages": int_or_null(fields.get("freePages").or_else(|| fields.get("kv_pages_free"))),
                "totalPages": int_or_null(fields.get("totalPages").or_else(|| fields.get("kv_pages_total"))),
                "queueDepth": int_or_null(fields.get("queueDepth").or_else(|| fields.get("queue"))),
                "recentErrors": fields.get("recentErrors").and_then(Value::as_array).cloned().unwrap_or_default(),
                "health": health,
                "holders": fields.get("holders").and_then(Value::as_array).cloned().unwrap_or_default(),
            })
        }
        "PeerInfo" => json!({
            "node": str_or_null(fields.get("node")),
            "name": fields.get("name").and_then(Value::as_str).unwrap_or(""),
            "user": fields.get("user").and_then(Value::as_str).unwrap_or(""),
            "version": fields.get("version").and_then(Value::as_str).unwrap_or(""),
            "linger": fields.get("linger").and_then(Value::as_bool),
            "model_port": fields.get("model_port").and_then(Value::as_u64).unwrap_or(0),
            "model_probe_leaf": str_or_null(fields.get("model_probe_leaf")),
            "mem_available": int_or_null(fields.get("mem_available")),
            "mem_total": int_or_null(fields.get("mem_total")),
            "runner": str_or_null(fields.get("runner")),
            "follows": str_or_null(fields.get("follows")),
        }),
        "PeerNightStatus" => json!({
            "status": fields.get("status").and_then(Value::as_str).unwrap_or(""),
            "result": fields.get("result").filter(|result| result.is_object()).cloned().unwrap_or(Value::Null),
            "attempts": int_or_null(fields.get("attempts")),
        }),
        "PeerJobs" => {
            let items: Vec<Value> = fields
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_object).map(project_peer_job).collect())
                .unwrap_or_default();
            json!({ "items": items, "nextPageToken": Value::Null })
        }
        "Log" => {
            let raw = fields
                .get("items")
                .or_else(|| fields.get("events"))
                .or_else(|| fields.get("lines"))
                .or_else(|| {
                    (!envelope
                        .get("fields")
                        .and_then(Value::as_object)
                        .is_some_and(Map::is_empty))
                    .then(|| envelope.get("log"))
                    .flatten()
                })
                .and_then(Value::as_array);
            let items: Vec<Value> = raw
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .map(|(idx, v)| match v.as_object() {
                            Some(m) => json!({
                                "sequence": m.get("sequence").and_then(Value::as_u64).unwrap_or(idx as u64),
                                "time": m.get("time").and_then(Value::as_str).unwrap_or(""),
                                "text": m.get("text").or_else(|| m.get("line")).and_then(Value::as_str).unwrap_or(""),
                            }),
                            None => json!({
                                "sequence": idx,
                                "time": "",
                                "text": v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()),
                            }),
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({ "items": items, "nextPageToken": Value::Null })
        }
        "Nodes" => {
            let raw = fields
                .get("nodes")
                .or_else(|| fields.get("items"))
                .and_then(Value::as_array);
            let items: Vec<Value> = raw
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(|m| {
                            let id = m.get("id").and_then(Value::as_str).unwrap_or("");
                            let st = m.get("state").and_then(Value::as_str).unwrap_or("unknown");
                            let role = m.get("role").and_then(Value::as_str).unwrap_or("member");
                            json!({
                                "id": id,
                                "name": m.get("name").and_then(Value::as_str).unwrap_or(id),
                                "state": if matches!(st, "online" | "offline" | "unknown") { st } else { "unknown" },
                                "role": if role == "primary" { "primary" } else { "member" },
                                "hasSource": m.get("hasSource").and_then(Value::as_bool),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({ "items": items, "nextPageToken": Value::Null })
        }
        "Accounts" => project_accounts(fields),
        "RemovedAccounts" => project_removed_accounts(fields),
        "Limits" => project_limits(fields.get("fleetLimits").or_else(|| fields.get("fleet"))),
        "Invites" => {
            let items: Vec<Value> = fields
                .get("invites")
                .or_else(|| fields.get("items"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(|m| {
                            json!({
                                "id": m.get("id").or_else(|| m.get("invite")).and_then(Value::as_str).unwrap_or(""),
                                "role": m.get("role").and_then(Value::as_str).unwrap_or("user"),
                                "group": str_or_null(m.get("group")),
                                "note": str_or_null(m.get("note")),
                                "issuedBy": m.get("issuedBy").or_else(|| m.get("createdBy")).and_then(Value::as_str).unwrap_or(""),
                                "expiresAt": m.get("expiresAt").or_else(|| m.get("expires")).and_then(Value::as_str).unwrap_or(""),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({ "items": items, "nextPageToken": Value::Null })
        }
        "Groups" => {
            let items: Vec<Value> = fields
                .get("groups")
                .or_else(|| fields.get("items"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(|m| {
                            json!({
                                "name": m.get("name").or_else(|| m.get("group")).and_then(Value::as_str).unwrap_or(""),
                                "members": m.get("members").and_then(Value::as_array).cloned().unwrap_or_default(),
                                "limits": project_limits(m.get("limits").or(Some(&Value::Object(m.clone())))),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({ "items": items, "nextPageToken": Value::Null })
        }
        "Keys" => project_keys(fields),
        "Certificates" => {
            let items: Vec<Value> = fields
                .get("certificates")
                .or_else(|| fields.get("items"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(|m| {
                            json!({
                                "service": m.get("service").and_then(Value::as_str).unwrap_or(""),
                                "state": m.get("state").or_else(|| m.get("status")).and_then(Value::as_str).unwrap_or("unknown"),
                                "fingerprint": str_or_null(m.get("fingerprint")),
                                "expiresAt": str_or_null(m.get("expiresAt").or_else(|| m.get("notAfter"))),
                                "subjectAltNames": m.get("subjectAltNames").or_else(|| m.get("sans")).and_then(Value::as_array).cloned().unwrap_or_default(),
                                "evidence": m.get("evidence").or_else(|| m.get("source")).and_then(Value::as_str).unwrap_or(""),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({ "items": items, "nextPageToken": Value::Null })
        }
        "BackupStatus" => {
            let sched = fields.get("schedule").and_then(Value::as_object);
            let archives = project_backup_vec(fields);
            let last = fields
                .get("last")
                .and_then(Value::as_object)
                .map(|m| {
                    let mut proj = project_backup_obj(m);
                    if m.get("ok").and_then(Value::as_bool) != Some(false)
                        && !m.contains_key("verified")
                        && let Some(id) = proj.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())
                        && let Some(found) = archives
                            .iter()
                            .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
                    {
                        proj["verified"] = found["verified"].clone();
                        proj["needsPassphrase"] = found["needsPassphrase"].clone();
                    }
                    proj
                })
                .unwrap_or(Value::Null);
            let last_outcome = fields.get("last").and_then(Value::as_object).map_or(
                Value::Null,
                |m| {
                    json!({
                        "summary": m.get("message").and_then(Value::as_str).unwrap_or(summary),
                        "changed": m.get("ok").and_then(Value::as_bool).unwrap_or(true),
                    })
                },
            );
            json!({
                "destination": str_or_null(fields.get("destination")),
                "every": str_or_null(fields.get("every").or_else(|| sched.and_then(|s| s.get("every")))),
                "at": str_or_null(fields.get("at").or_else(|| sched.and_then(|s| s.get("at")))),
                "last": last,
                "nextRun": str_or_null(fields.get("nextRun").or_else(|| fields.get("next"))),
                "archives": archives,
                "fingerprint": str_or_null(fields.get("fingerprint")),
                "timezone": fields.get("timezone").and_then(Value::as_str).unwrap_or("UTC"),
                "lastOutcome": last_outcome,
            })
        }
        "Backups" => json!({
            "items": project_backup_vec(fields),
            "nextPageToken": Value::Null,
        }),
        "Choices" => {
            let items: Vec<Value> = fields
                .get("items")
                .or_else(|| fields.get("choices"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|v| match v.as_object() {
                            Some(m) => {
                                let id = m
                                    .get("id")
                                    .or_else(|| m.get("value"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                json!({
                                    "id": id,
                                    "label": m.get("label").and_then(Value::as_str).unwrap_or(id),
                                })
                            }
                            None => {
                                let s = v.as_str().unwrap_or("");
                                json!({ "id": s, "label": s })
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({ "items": items, "nextPageToken": Value::Null })
        }
        "ManualStep" => project_manual_step(fields, summary),
        "RootHelper" => project_root_helper(fields),
        "HostCheck" => {
            let checks: Vec<Value> = fields
                .get("checks")
                .or_else(|| fields.get("items"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .filter_map(|(i, v)| v.as_object().map(|m| (i, m)))
                        .map(|(i, m)| {
                            json!({
                                "id": m.get("id").or_else(|| m.get("name")).and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("check-{i}")),
                                "state": m.get("state").or_else(|| m.get("status")).and_then(Value::as_str).unwrap_or("unknown"),
                                "message": m.get("message").or_else(|| m.get("summary")).and_then(Value::as_str).unwrap_or(""),
                                "remedyAction": str_or_null(m.get("remedyAction").or_else(|| m.get("fixAction"))),
                                "manualStep": m.get("manualStep").and_then(Value::as_object).map(|ms| project_manual_step(ms, "Manual step")).unwrap_or(Value::Null),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let helper = fields
                .get("rootHelper")
                .or_else(|| fields.get("helper"))
                .and_then(Value::as_object)
                .map(project_root_helper)
                .unwrap_or_else(|| project_root_helper(&Map::new()));
            json!({ "items": checks, "helper": helper })
        }
        "Forge" => {
            let mirror = fields
                .get("githubMirror")
                .or_else(|| fields.get("mirror"))
                .and_then(Value::as_object)
                .map(|m| entry_obj("mirror", m))
                .unwrap_or(Value::Null);
            let repos: Vec<Value> = fields
                .get("repositories")
                .or_else(|| fields.get("repos"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .filter_map(|(i, v)| v.as_object().map(|m| (i, m)))
                        .map(|(i, m)| {
                            let id = m
                                .get("name")
                                .or_else(|| m.get("id"))
                                .and_then(Value::as_str)
                                .map(str::to_string)
                                .unwrap_or_else(|| i.to_string());
                            entry_obj(&id, m)
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "role": fields.get("role").and_then(Value::as_str).unwrap_or("none"),
                "enabled": fields.get("enabled").and_then(Value::as_bool).unwrap_or(false),
                "running": fields.get("running").and_then(Value::as_bool).unwrap_or(false),
                "mirror": mirror,
                "lastBackup": Value::Null,
                "repos": repos,
                "adminLink": str_or_null(fields.get("adminLink").or_else(|| fields.get("adminUrl"))),
                "linkUnavailableReason": str_or_null(fields.get("linkUnavailableReason").or_else(|| fields.get("linkRefused"))),
            })
        }
        "Storage" => {
            let items = fields
                .get("usage")
                .or_else(|| fields.get("kinds"))
                .and_then(Value::as_object)
                .map(dict_attrs)
                .unwrap_or_default();
            let budget = fields
                .get("budgetBytes")
                .and_then(Value::as_i64)
                .or_else(|| {
                    fields
                        .get("budgetGb")
                        .and_then(Value::as_f64)
                        .map(|g| (g * 1_000_000_000.0) as i64)
                });
            json!({
                "items": items,
                "budgetBytes": budget,
                "usedBytes": int_or_null(fields.get("usedBytes")),
            })
        }
        "Sidecar" => {
            let default_id = action.split('.').next().unwrap_or("");
            project_sidecar(fields, default_id)
        }
        "AirGap" => {
            let last_audit = fields
                .get("lastAudit")
                .and_then(Value::as_object)
                .map(|m| entry_obj("lastAudit", m))
                .unwrap_or(Value::Null);
            let items: Vec<Value> = fields
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(|m| project_sidecar(m, ""))
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "level": fields.get("level").and_then(Value::as_str).unwrap_or("off"),
                "configured": fields.get("configured").or_else(|| fields.get("level")).and_then(Value::as_str).unwrap_or("off"),
                "tier": fields.get("tier").and_then(Value::as_str).unwrap_or("user"),
                "overrideTier": str_or_null(fields.get("overrideTier").or_else(|| fields.get("override"))),
                "writable": fields.get("configWritable").or_else(|| fields.get("writable")).and_then(Value::as_bool).unwrap_or(false),
                "lastAudit": last_audit,
                "items": items,
            })
        }
        "Card" => {
            let nid = fields
                .get("nodeId")
                .and_then(Value::as_str)
                .unwrap_or(node);
            let up = fields.get("up").and_then(Value::as_bool).unwrap_or(true);
            let problems: Vec<Value> = fields
                .get("problems")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .filter_map(|(i, v)| v.as_object().map(|m| (i, m)))
                        .map(|(i, m)| {
                            let id = m
                                .get("kind")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                                .unwrap_or_else(|| i.to_string());
                            entry_obj(&id, m)
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "node": {
                    "id": nid,
                    "name": nid,
                    "state": if up { "online" } else { "offline" },
                    "role": "primary",
                    "hasSource": fields.get("hasSource").and_then(Value::as_bool),
                },
                "model": str_or_null(fields.get("model")),
                "health": if up && problems.is_empty() { "ok" } else { "degraded" },
                "version": fields.get("version").and_then(Value::as_str).unwrap_or(""),
                "memory": fields.get("memory").and_then(Value::as_object).map(dict_attrs).unwrap_or_default(),
                "metrics": [],
                "disk": fields.get("disk").and_then(Value::as_object).map(dict_attrs).unwrap_or_default(),
                "bridges": fields.get("bridges").and_then(Value::as_object).map(dict_attrs).unwrap_or_default(),
                "lastBackup": Value::Null,
                "tags": fields.get("tags").and_then(Value::as_array).cloned().unwrap_or_default(),
                "problems": problems,
                "paired": fields.get("paired").and_then(Value::as_bool).unwrap_or(true),
                "airgapped": fields.get("airgapped").and_then(Value::as_bool).unwrap_or(false),
                "platform": fields.get("platform").and_then(Value::as_str).unwrap_or("linux"),
                "gpu": fields.get("gpu").and_then(Value::as_object).map(dict_attrs).unwrap_or_default(),
                "certDaysLeft": int_or_null(fields.get("certDaysLeft")),
            })
        }
        "Metrics" => json!({
            "items": project_metric_samples(fields.get("series").or_else(|| fields.get("items"))),
            "nextPageToken": Value::Null,
        }),
        "Alerts" => {
            let items: Vec<Value> = fields
                .get("alerts")
                .or_else(|| fields.get("items"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .filter_map(|(i, v)| v.as_object().map(|m| (i, m)))
                        .map(|(i, m)| {
                            json!({
                                "id": m.get("id").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("alert-{i}")),
                                "kind": m.get("kind").and_then(Value::as_str).unwrap_or(""),
                                "node": m.get("node").and_then(Value::as_str).unwrap_or(node),
                                "message": m.get("message").and_then(Value::as_str).unwrap_or(""),
                                "detail": m.get("detail").and_then(Value::as_str).unwrap_or(""),
                                "fixAction": str_or_null(m.get("fixAction")),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({ "items": items, "nextPageToken": Value::Null })
        }
        "AuditEvents" => {
            let items: Vec<Value> = fields
                .get("events")
                .or_else(|| fields.get("items"))
                .or_else(|| fields.get("lines"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .filter_map(|(i, v)| v.as_object().map(|m| (i, m)))
                        .map(|(i, m)| {
                            json!({
                                "id": m.get("id").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("audit-{i}")),
                                "when": m.get("when").or_else(|| m.get("time")).and_then(Value::as_str).unwrap_or(""),
                                "who": m.get("who").or_else(|| m.get("user")).and_then(Value::as_str).unwrap_or(""),
                                "action": m.get("action").or_else(|| m.get("what")).and_then(Value::as_str).unwrap_or(""),
                                "node": m.get("node").and_then(Value::as_str).unwrap_or(node),
                                "result": m.get("result").and_then(Value::as_str).unwrap_or(""),
                                "via": m.get("via").and_then(Value::as_str).unwrap_or("page"),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({ "items": items, "nextPageToken": Value::Null })
        }
        "Switches" => {
            let items: Vec<Value> = fields
                .get("switches")
                .or_else(|| fields.get("items"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(|m| {
                            json!({
                                "name": m.get("name").and_then(Value::as_str).unwrap_or(""),
                                "on": m.get("on").and_then(Value::as_bool).unwrap_or(false),
                                "effect": m.get("effect").and_then(Value::as_str).unwrap_or(""),
                                "rollback": m.get("rollback").and_then(Value::as_str).unwrap_or(""),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({ "items": items, "nextPageToken": Value::Null })
        }
        "Energy" => {
            let qh = fields.get("quiet_hours").and_then(Value::as_object);
            json!({
                "samples": project_metric_samples(fields.get("series").or_else(|| fields.get("samples"))),
                "dailyWh": project_metric_samples(fields.get("energy_per_day").or_else(|| fields.get("dailyWh"))),
                "quietFrom": str_or_null(fields.get("quietFrom").or_else(|| qh.and_then(|q| q.get("from")))),
                "quietTo": str_or_null(fields.get("quietTo").or_else(|| qh.and_then(|q| q.get("to")))),
            })
        }
        _ => project_report(action, summary, fields, envelope),
    }
}

fn project_peer_job(row: &Map<String, Value>) -> Value {
    let command: Vec<Value> = row
        .get("command")
        .and_then(Value::as_array)
        .map(|words| words.iter().filter(|word| word.is_string()).cloned().collect())
        .unwrap_or_default();
    json!({
        "id": row.get("id").and_then(Value::as_str).unwrap_or(""),
        "status": row.get("status").and_then(Value::as_str).unwrap_or(""),
        "command": command,
        "branch": str_or_null(row.get("branch")),
        "submitted": str_or_null(row.get("submitted")),
        "finished": str_or_null(row.get("finished")),
        "exit_code": int_or_null(row.get("exit_code")),
        "note": str_or_null(row.get("note")),
        "fetched": str_or_null(row.get("fetched")),
        "out_files": int_or_null(row.get("out_files")),
        "prune_after": str_or_null(row.get("prune_after")),
    })
}

pub(super) fn project_report(
    action: &str,
    summary: &str,
    fields: &Map<String, Value>,
    envelope: &Value,
) -> Value {
    let mut items = Vec::new();
    if let Some(arr) = fields
        .get("items")
        .or_else(|| fields.get("rows"))
        .and_then(Value::as_array)
    {
        for (idx, row) in arr.iter().enumerate() {
            if let Some(m) = row.as_object() {
                let id = m
                    .get("id")
                    .or_else(|| m.get("name"))
                    .or_else(|| m.get("key"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("row-{idx}"));
                items.push(entry_obj(&id, m));
            } else {
                let mut m = Map::new();
                m.insert("value".into(), row.clone());
                items.push(entry_obj(&format!("row-{idx}"), &m));
            }
        }
    } else if !fields.is_empty() {
        let id = if action.is_empty() { "result" } else { action };
        items.push(entry_obj(id, fields));
    } else if let Some(lines) = envelope.get("log").and_then(Value::as_array) {
        for (idx, line) in lines.iter().enumerate() {
            let mut m = Map::new();
            m.insert("text".into(), scalar_val(line));
            items.push(entry_obj(&format!("line-{idx}"), &m));
        }
    }
    json!({
        "summary": summary,
        "items": items,
        "nextPageToken": Value::Null,
    })
}

fn project_limits(raw: Option<&Value>) -> Value {
    let map = raw.and_then(Value::as_object);
    json!({
        "sessions": int_or_null(map.and_then(|m| m.get("sessions"))),
        "tokensPerDay": int_or_null(map.and_then(|m| m.get("tokensPerDay"))),
    })
}

fn project_accounts(fields: &Map<String, Value>) -> Value {
    let items: Vec<Value> = fields
        .get("users")
        .or_else(|| fields.get("items"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .map(|u| {
                    let uname = u.get("username").and_then(Value::as_str).unwrap_or("");
                    let groups = match u.get("groups").and_then(Value::as_array) {
                        Some(g) => g.clone(),
                        None => u
                            .get("group")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(|g| vec![Value::String(g.to_string())])
                            .unwrap_or_default(),
                    };
                    let sessions: Vec<Value> = u
                        .get("sessions")
                        .and_then(Value::as_array)
                        .map(|s| {
                            s.iter()
                                .enumerate()
                                .filter_map(|(i, v)| v.as_object().map(|m| (i, m)))
                                .map(|(i, m)| {
                                    let id = m
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .map(str::to_string)
                                        .unwrap_or_else(|| i.to_string());
                                    entry_obj(&id, m)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    json!({
                        "id": u.get("id").and_then(Value::as_str).unwrap_or(uname),
                        "username": uname,
                        "role": u.get("role").and_then(Value::as_str).unwrap_or("user"),
                        "enabled": !u.get("disabled").and_then(Value::as_bool).unwrap_or(false),
                        "groups": groups,
                        "sessions": sessions,
                        "devices": [],
                        "limits": u.get("limits").and_then(Value::as_object).map(dict_attrs).unwrap_or_default(),
                        "createdAt": u.get("createdAt").or_else(|| u.get("created")).and_then(Value::as_str).unwrap_or(""),
                        "lastUse": str_or_null(u.get("lastUse")),
                        "effectiveLimits": project_limits(u.get("effectiveLimits")),
                        "channels": [],
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "items": items, "nextPageToken": Value::Null })
}

pub(super) fn project_removed_accounts(fields: &Map<String, Value>) -> Value {
    let items: Vec<Value> = fields
        .get("removed")
        .or_else(|| fields.get("items"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .map(|m| {
                    let name = m
                        .get("name")
                        .or_else(|| m.get("username"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    json!({
                        "id": m.get("id").and_then(Value::as_str).unwrap_or(name),
                        "name": name,
                        "removedAt": m.get("removedAt").or_else(|| m.get("removed")).and_then(Value::as_str).unwrap_or(""),
                        "keptUntil": m.get("keptUntil").and_then(Value::as_str).unwrap_or(""),
                        "hasChat": m.get("hasChat").and_then(Value::as_bool).unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "items": items, "nextPageToken": Value::Null })
}

pub(super) fn project_keys(fields: &Map<String, Value>) -> Value {
    let items: Vec<Value> = fields
        .get("keys")
        .or_else(|| fields.get("regularKeys"))
        .or_else(|| fields.get("items"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .map(|m| {
                    let status = m.get("status").and_then(Value::as_str).unwrap_or("");
                    let revocable = m
                        .get("revocable")
                        .and_then(Value::as_bool)
                        .unwrap_or(status != "revoked");
                    let last_use = match m.get("lastUse").or_else(|| m.get("last_use")) {
                        Some(Value::String(s)) if !s.is_empty() => Value::String(s.clone()),
                        Some(n) if n.is_number() => {
                            let secs = n.as_f64().unwrap_or(0.0).max(0.0) as u64;
                            if secs > 0 {
                                Value::String(super::audit::stamp(secs))
                            } else {
                                Value::Null
                            }
                        }
                        _ => Value::Null,
                    };
                    json!({
                        "id": m.get("id").or_else(|| m.get("selector")).or_else(|| m.get("keyId")).or_else(|| m.get("keyRef")).or_else(|| m.get("name")).and_then(Value::as_str).unwrap_or(""),
                        "name": m.get("name").and_then(Value::as_str).unwrap_or(""),
                        "owner": m.get("owner").or_else(|| m.get("username")).and_then(Value::as_str).unwrap_or(""),
                        "kind": m.get("kind").and_then(Value::as_str).unwrap_or("regular"),
                        "actions": m.get("actions").and_then(Value::as_array).cloned().unwrap_or_default(),
                        "lastUse": last_use,
                        "expiresAt": str_or_null(m.get("expiresAt").or_else(|| m.get("expires"))),
                        "revocable": revocable,
                        "scope": str_or_null(m.get("scope")),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "items": items, "nextPageToken": Value::Null })
}

fn project_backup_obj(m: &Map<String, Value>) -> Value {
    let raw_ok = m.get("ok").and_then(Value::as_bool);
    let state = m
        .get("state")
        .or_else(|| m.get("status"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(if raw_ok == Some(false) { "failed" } else { "ok" });
    let verified = if raw_ok == Some(false) || state == "failed" {
        false
    } else {
        m.get("verified").and_then(Value::as_bool).unwrap_or(false)
    };
    let needs_passphrase = m
        .get("needsPassphrase")
        .and_then(Value::as_bool)
        .unwrap_or(!verified);
    json!({
        "id": m.get("id").or_else(|| m.get("file")).or_else(|| m.get("name")).and_then(Value::as_str).unwrap_or(""),
        "createdAt": m.get("createdAt").or_else(|| m.get("at")).and_then(Value::as_str).unwrap_or(""),
        "state": state,
        "verified": verified,
        "needsPassphrase": needs_passphrase,
    })
}

pub(super) fn project_backup_vec(fields: &Map<String, Value>) -> Vec<Value> {
    fields
        .get("backups")
        .or_else(|| fields.get("archives"))
        .or_else(|| fields.get("items"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .map(project_backup_obj)
                .collect()
        })
        .unwrap_or_default()
}

fn project_manual_step(raw: &Map<String, Value>, fallback_reason: &str) -> Value {
    json!({
        "reason": raw.get("reason").and_then(Value::as_str).unwrap_or(fallback_reason),
        "command": raw.get("command").and_then(Value::as_str).unwrap_or(""),
        "requiresLocalOperator": raw.get("requiresLocalOperator").and_then(Value::as_bool).unwrap_or(true),
    })
}

fn project_root_helper(raw: &Map<String, Value>) -> Value {
    let manual = raw
        .get("manualStep")
        .and_then(Value::as_object)
        .map(|m| project_manual_step(m, "Manual root command"))
        .or_else(|| {
            raw.get("command")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|c| {
                    json!({
                        "reason": "Manual root command",
                        "command": c,
                        "requiresLocalOperator": true,
                    })
                })
        })
        .unwrap_or(Value::Null);
    json!({
        "installed": raw.get("installed").and_then(Value::as_bool).unwrap_or(false),
        "working": raw.get("works").or_else(|| raw.get("working")).and_then(Value::as_bool).unwrap_or(false),
        "verbs": raw.get("verbs").and_then(Value::as_array).cloned().unwrap_or_default(),
        "manualStep": manual,
    })
}

fn project_sidecar(raw: &Map<String, Value>, default_id: &str) -> Value {
    let settings = match raw.get("settings") {
        Some(Value::Object(m)) => dict_attrs(m),
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    json!({
        "id": raw.get("id").and_then(Value::as_str).unwrap_or(default_id),
        "state": raw.get("state").and_then(Value::as_str).unwrap_or("unknown"),
        "enabled": raw.get("enabled").and_then(Value::as_bool),
        "memoryBytes": int_or_null(raw.get("memoryBytes")),
        "settings": settings,
    })
}

fn project_metric_samples(raw: Option<&Value>) -> Vec<Value> {
    match raw {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_object)
            .map(|pt| {
                let at = pt
                    .get("at")
                    .or_else(|| pt.get("t"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mut rest = pt.clone();
                rest.remove("at");
                rest.remove("t");
                json!({ "at": at, "measurements": dict_attrs(&rest) })
            })
            .collect(),
        Some(Value::Object(map)) => {
            let mut out = Vec::new();
            for (kind, series) in map {
                if let Some(arr) = series.as_array() {
                    for pt in arr.iter().filter_map(Value::as_object) {
                        let at = pt
                            .get("at")
                            .or_else(|| pt.get("t"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        out.push(json!({
                            "at": at,
                            "measurements": [{ "key": kind, "value": scalar_val(pt.get("v").unwrap_or(&Value::Null)) }],
                        }));
                    }
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod projection_tests {
    use super::*;

    #[test]
    fn audit_ndjson_prefers_the_ready_text_then_items_lines_events() {
        let ready = json!({"result": {"fields": {"ndjson": "{\"a\":1}\n", "items": [{"b": 2}]}}});
        assert_eq!(audit_ndjson(&ready), "{\"a\":1}\n");
        for key in ["items", "lines", "events"] {
            let body = json!({"fields": {key: [{"n": 1}, {"n": 2}]}});
            assert_eq!(audit_ndjson(&body), "{\"n\":1}\n{\"n\":2}\n", "{key}");
        }
        let both = json!({"fields": {"lines": [{"l": 1}], "events": [{"e": 1}]}});
        assert_eq!(audit_ndjson(&both), "{\"l\":1}\n");
    }

    #[test]
    fn audit_ndjson_is_empty_without_rows() {
        assert_eq!(audit_ndjson(&json!({})), "");
        assert_eq!(audit_ndjson(&json!({"fields": {"items": "not a list"}})), "");
        assert_eq!(audit_ndjson(&json!({"result": {"fields": {"items": []}}})), "");
    }

    #[test]
    fn removed_accounts_reads_both_spellings_and_defaults_missing_fields() {
        let fields = json!({"removed": [
            {"id": "u1", "name": "ann", "removedAt": "t1", "keptUntil": "t2", "hasChat": true},
            {"username": "bob", "removed": "t3"},
            "not an object"
        ]});
        let out = project_removed_accounts(fields.as_object().unwrap());
        assert_eq!(out["nextPageToken"], Value::Null);
        assert_eq!(out["items"], json!([
            {"id": "u1", "name": "ann", "removedAt": "t1", "keptUntil": "t2", "hasChat": true},
            {"id": "bob", "name": "bob", "removedAt": "t3", "keptUntil": "", "hasChat": false},
        ]));
        let items = json!({"items": [{"name": "cy"}]});
        let out = project_removed_accounts(items.as_object().unwrap());
        assert_eq!(out["items"][0]["id"], "cy");
        assert_eq!(project_removed_accounts(&Map::new())["items"], json!([]));
    }

    #[test]
    fn operation_started_takes_job_or_id_and_starts_queued() {
        let a = project_operation_started("act", "n1", &json!({"job": "j1", "id": "i1"}), 5, true);
        assert_eq!((a["id"].as_str(), a["job"].as_str()), (Some("j1"), Some("j1")));
        assert_eq!(a["state"], "queued");
        assert_eq!(a["cancellable"], true);
        assert_eq!(a["node"], "n1");
        assert_eq!(a["action"], "act");
        let b = project_operation_started("act", "n1", &json!({"id": "i1"}), 5, false);
        assert_eq!(b["job"], "i1");
        assert_eq!(b["cancellable"], false);
        let c = project_operation_started("act", "n1", &json!({}), 5, false);
        assert_eq!(c["job"], "");
        assert!(c["startedAt"].is_null() && c["endedAt"].is_null());
    }
}
