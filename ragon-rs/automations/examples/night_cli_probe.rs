//! Reads the Night Shift CLI test fixtures through the production automation store.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process;

use ragon_automations::{AutomationFile, AutomationStore, LoadedAutomation, Sidecar};
use serde_json::{Map, Value, json};

fn verify_entry(store: &AutomationStore, loaded: &LoadedAutomation) -> Result<Value, String> {
    if !loaded.is_valid() || !loaded.is_active() {
        return Err(format!(
            "automation '{}' invalid in AutomationStore: {:?}",
            loaded.id, loaded.validation_error
        ));
    }
    let file = loaded
        .file
        .as_ref()
        .ok_or_else(|| format!("automation '{}' has no parsed AutomationFile", loaded.id))?;
    let raw_file = fs::read_to_string(store.automation_toml_path(&loaded.id))
        .map_err(|e| format!("read automation.toml for '{}': {e}", loaded.id))?;
    let strict_file = AutomationFile::parse(&raw_file).map_err(|e| {
        format!(
            "strict AutomationFile::parse failed for '{}': {e}",
            loaded.id
        )
    })?;
    if !strict_file.extra.is_empty() || !file.extra.is_empty() {
        return Err(format!(
            "unknown automation.toml keys in '{}': {:?}",
            loaded.id,
            strict_file.extra.keys().collect::<Vec<_>>()
        ));
    }

    let sidecar_path = store.sidecar_toml_path(&loaded.id);
    let raw_sidecar = fs::read_to_string(&sidecar_path)
        .map_err(|e| format!("missing or unreadable ragon.toml for '{}': {e}", loaded.id))?;
    let parsed_sidecar = Sidecar::parse(&raw_sidecar)
        .map_err(|e| format!("Sidecar::parse failed for '{}': {e}", loaded.id))?;
    let disk_table: toml::Table = toml::from_str(&raw_sidecar)
        .map_err(|e| format!("raw ragon.toml table parse failed for '{}': {e}", loaded.id))?;
    let normalized_raw = parsed_sidecar
        .to_toml_string()
        .map_err(|e| format!("Sidecar::to_toml_string failed for '{}': {e}", loaded.id))?;
    let normalized_table: toml::Table = toml::from_str(&normalized_raw).map_err(|e| {
        format!(
            "normalized ragon.toml parse failed for '{}': {e}",
            loaded.id
        )
    })?;
    if disk_table != normalized_table {
        return Err(format!(
            "unparsed or mismatched ragon.toml keys in '{}': disk={disk_table:?} parsed={normalized_table:?}",
            loaded.id
        ));
    }

    Ok(json!({
        "file": file,
        "sidecar": loaded.sidecar,
    }))
}

fn run() -> Result<Value, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(home) = args.first() else {
        return Err("usage: automation-store-probe <codex_home> [id...]".to_owned());
    };
    let store = AutomationStore::new(PathBuf::from(home));
    let listed = store
        .list()
        .map_err(|e| format!("AutomationStore::list failed: {e}"))?;
    let listed_ids: Vec<String> = listed.iter().map(|item| item.id.clone()).collect();

    let targets: Vec<String> = if args.len() > 1 {
        args[1..].to_vec()
    } else {
        listed_ids.clone()
    };

    let mut loaded_map = Map::new();
    for id in &targets {
        let entry = store
            .load(id)
            .map_err(|e| format!("AutomationStore::load('{id}') failed: {e}"))?;
        loaded_map.insert(id.clone(), verify_entry(&store, &entry)?);
    }

    Ok(json!({
        "listed_ids": listed_ids,
        "loaded": loaded_map,
    }))
}

fn main() {
    match run() {
        Ok(payload) => println!("{payload}"),
        Err(err) => {
            eprintln!("{err}");
            process::exit(1);
        }
    }
}
