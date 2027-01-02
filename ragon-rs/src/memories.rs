//! Codex's memories, on by default (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.14).
//!
//! Codex can remember useful facts from past conversations: a background pipeline summarises idle
//! threads, consolidates the summaries into `$CODEX_HOME/memories/` and hands `memory_summary.md`
//! to every new thread. It is a Codex feature, off unless `features.memories` is set. The launcher
//! sets it, with no patch, for every session someone reads (the TUI, `resume`, the app server
//! behind the app and the phone), unless the user set the key on the command line or in
//! `config.toml`:
//!
//! - `features.memories`, `memories.use_memories`, `memories.generate_memories`: on.
//! - `memories.dedicated_tools`: on, so the agent can list, read, search and save a memory in the
//!   middle of a conversation.
//! - `memories.extract_model` and `memories.consolidation_model`: the served model. Codex's
//!   built-in choices are vendor models that this node does not serve.
//!
//! Unattended callers get memories **off**: `ragon exec` and `ragon review` (Night Shift, the SWE
//! harness, the egress audit, scripted runs) must never see facts from other tasks, and a
//! benchmark task must not leave any behind. A caller that wants them says so with
//! [`ENV`]`=1`; `ragon_memories = false` in the Dreamference config file or [`ENV`]`=0` turns
//! them off everywhere. Memories live in `$CODEX_HOME/memories`, so they belong to the home of the
//! account that runs the session and never cross to another.

use std::ffi::OsString;
use std::path::Path;

use crate::compaction;

/// The environment variable that switches memories on or off for one process.
pub const ENV: &str = "DREAMFERENCE_RAGON_MEMORIES";

/// The setting in the Dreamference config file.
pub const SETTING: &str = "ragon_memories";

/// The marker (in `$CODEX_HOME`) that the first-start line has been shown.
pub const NOTICE_MARKER: &str = ".memories-notice-shown";

/// The first-start line.
pub const NOTICE: &str = "Memories are on: Ragon remembers useful facts from past conversations, on this machine only. Settings › Memories to turn off or delete.";

const FEATURE_KEY: &str = "features.memories";

/// Whether memories are on for this launch: [`ENV`], then [`SETTING`], then on for a session
/// someone reads and off for a one-shot `exec` or `review`.
pub fn enabled(env: Option<&str>, settings: &toml::Table, one_shot: bool) -> bool {
    if let Some(value) = env.map(str::trim).filter(|value| !value.is_empty()) {
        return matches!(value.to_lowercase().as_str(), "1" | "true" | "yes" | "on");
    }
    match settings.get(SETTING).and_then(toml::Value::as_bool) {
        Some(false) => false,
        Some(true) => true,
        None => !one_shot,
    }
}

/// For this launch: reads [`ENV`], the settings and `config.toml`, then [`with_memories`]. Returns
/// the arguments and whether memories are on (a key the user set to false counts as off).
pub fn prepare(args: Vec<OsString>, codex_home: &Path, model_id: &str, one_shot: bool, app_server: bool) -> (Vec<OsString>, bool) {
    let on = enabled(std::env::var(ENV).ok().as_deref(), &compaction::dreamference_settings(), one_shot);
    let config = std::fs::read_to_string(codex_home.join("config.toml")).unwrap_or_default();
    let args = with_memory_defaults(args, &config, model_id, on, app_server);
    let active = compaction::value_at(&args, &config, FEATURE_KEY).is_none_or(|value| value == "true");
    (args, active)
}

/// Puts the `-c` assignments in front of the arguments, each unless the command line or
/// `config.toml` (`config`) already sets it. Off, only `features.memories=false` goes in, so a
/// `true` the user left in `config.toml` does not reach a one-shot caller.
pub fn with_memories(args: Vec<OsString>, config: &str, model_id: &str, on: bool) -> Vec<OsString> {
    with_memory_defaults(args, config, model_id, on, false)
}

fn with_memory_defaults(
    args: Vec<OsString>,
    config: &str,
    model_id: &str,
    on: bool,
    app_server: bool,
) -> Vec<OsString> {
    let mut args = args;
    let set = |args: Vec<OsString>, key: &str, value: toml::Value| {
        if compaction::value_at(&args, config, key).is_some() { args } else { compaction::with_assignment(args, key, value) }
    };
    if !on {
        // A `true` in `config.toml` stays the user's own, except for a caller that must not see
        // memories: it is overridden on the command line only when that caller said nothing.
        return set(args, FEATURE_KEY, toml::Value::Boolean(false));
    }
    if app_server {
        // The app-server reloads writable config after a Settings change. The config
        // loader installs this as a packaged default, below the file and explicit flags.
        args = compaction::with_assignment(args, "ragon_app_server_memory_default", toml::Value::Boolean(true));
    } else {
        args = set(args, FEATURE_KEY, toml::Value::Boolean(true));
        for key in ["memories.use_memories", "memories.generate_memories"] {
            args = set(args, key, toml::Value::Boolean(true));
        }
    }
    args = set(args, "memories.dedicated_tools", toml::Value::Boolean(true));
    if !model_id.is_empty() {
        for key in ["memories.extract_model", "memories.consolidation_model"] {
            args = set(args, key, toml::Value::String(model_id.to_string()));
        }
    }
    args
}

/// The first-start line, once per home: true when [`NOTICE_MARKER`] was absent (and is now written).
pub fn first_start(codex_home: &Path) -> bool {
    let marker = codex_home.join(NOTICE_MARKER);
    if marker.exists() {
        return false;
    }
    std::fs::write(marker, "").is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    fn text(args: &[OsString]) -> String {
        args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn reading_sessions_get_the_keys_and_the_served_model() {
        let out = text(&with_memories(args(&["ragon"]), "", "org/model-27b", true));
        for key in ["features.memories=true", "memories.use_memories=true", "memories.generate_memories=true", "memories.dedicated_tools=true"] {
            assert!(out.contains(key), "{key} in {out}");
        }
        assert!(out.contains("memories.extract_model=\"org/model-27b\""));
        assert!(out.contains("memories.consolidation_model=\"org/model-27b\""));
    }

    #[test]
    fn what_the_user_set_is_left_alone() {
        let config = "[features]\nmemories = false\n[memories]\nextract_model = \"mine\"\n";
        let out = text(&with_memories(args(&["ragon", "-c", "memories.dedicated_tools=false"]), config, "m", true));
        assert!(!out.contains("features.memories="));
        assert!(!out.contains("extract_model"));
        assert_eq!(out.matches("dedicated_tools").count(), 1);
        assert!(out.contains("memories.use_memories=true"));
        assert!(out.contains("memories.consolidation_model=\"m\""));
    }

    #[test]
    fn one_shot_callers_are_off_on_the_command_line() {
        let out = text(&with_memories(args(&["ragon", "exec", "x"]), "[features]\nmemories = true\n", "m", false));
        // config.toml's true is the user's own choice and stays; the default is off.
        assert!(!out.contains("features.memories="));
        let out = text(&with_memories(args(&["ragon", "exec", "x"]), "", "m", false));
        assert!(out.contains("features.memories=false"));
        assert!(!out.contains("extract_model"));
        let out = text(&with_memories(args(&["ragon", "exec", "-c", "features.memories=false", "x"]), "[features]\nmemories = true\n", "m", false));
        assert_eq!(out.matches("features.memories").count(), 1);
    }

    #[test]
    fn the_switch_order_is_env_then_setting_then_default() {
        let none = toml::Table::new();
        let off: toml::Table = "ragon_memories = false".parse().unwrap();
        let on: toml::Table = "ragon_memories = true".parse().unwrap();
        assert!(enabled(None, &none, false));
        assert!(!enabled(None, &none, true));
        assert!(enabled(Some("1"), &none, true));
        assert!(!enabled(Some("0"), &none, false));
        assert!(!enabled(None, &off, false));
        assert!(enabled(None, &on, true));
        assert!(enabled(Some(""), &none, false));
    }

    #[test]
    fn the_notice_shows_once_per_home() {
        let dir = std::env::temp_dir().join(format!("ragon-memories-notice-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(first_start(&dir));
        assert!(!first_start(&dir));
        std::fs::remove_dir_all(&dir).ok();
    }
}
