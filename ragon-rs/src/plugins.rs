//! Codex plugins and the air gap (specs/DREAMFERENCE_RAGON_AIRGAPPED.md §14.12).
//!
//! Plugins are Codex's own extensions: marketplaces, `ragon plugin add`, `/plugins`, and a plugin's
//! skills, MCP servers, hooks and apps. They are allowed while `/airgapped` is off (the owner's
//! decision), from a local folder, a marketplace in a git repository, or the primary's shipped
//! plugin mirror (`chatgpt_base_url` points at the gate, which serves `/backend-api/ps/plugins/*`,
//! `/backend-api/plugins/featured` and `/ragon/v1/plugins.git/*`, S26 / V18). What stays closed at
//! every level is the upstream vendor's: the curated catalogue's startup sync from GitHub and any
//! featured-list request still aimed at `chatgpt.com` (patch 0015), and plugin sharing, which has
//! no target other than the vendor and is switched off in `config.toml` here ([`VENDOR_FEATURES`]).
//!
//! At a configured `on`:
//! - a session (the TUI, `exec`, the app server behind the desktop app and `ragon web`) starts with
//!   `features.plugins=false`: no installed plugin's skills, MCP servers, hooks or apps load, and
//!   `/plugins` is not offered;
//! - `ragon plugin add` and `ragon plugin marketplace add|upgrade` are refused before Codex parses
//!   them: `git` fetches a marketplace or a plugin in `ragon`'s own process, outside the command
//!   sandbox that takes the network away at `on`.
//!
//! A session switched to `on` later keeps the plugins it loaded until it is restarted: an MCP
//! server keeps the network it started with, as one the user configured does, while the commands a
//! plugin's skills run get no network, as every sandboxed command. `/airgapped` says so
//! ([`STATUS_LINE`]). The bridge in front of the app server (`ragon-rs/web/policy.json`) refuses
//! installs at `on` for the desktop app and `ragon web` and starts their threads without plugins.

use std::ffi::OsString;

use crate::airgapped::Level;

/// The overrides a session started at `on` gets: neither installed plugins nor the remote plugin
/// catalogue run.
pub const OFF_AT_ON: &str = "features.plugins=false";
pub const REMOTE_OFF_AT_ON: &str = "features.remote_plugin=false";

/// Codex's plugin features that only talk to the upstream vendor's backend: sharing a plugin
/// would publish to the vendor (`remote_plugin` is served by the primary's mirror, V18 / S26).
/// Always off, not only when absent, as `chatgpt_base_url` is: a privacy boundary, not a preference.
pub const VENDOR_FEATURES: [&str; 1] = ["plugin_sharing"];

/// The `-c` settings every session gets. The launcher closes the vendor's channels in the user's
/// `config.toml`, but Codex reads a trusted folder's `.codex/config.toml` above that file, and its
/// list of keys a project may not set leaves these out: the update check (api.github.com), a
/// terminal pet (art from OpenAI's CDN), feedback (`feedback/upload` posts an envelope to the
/// vendor's Sentry) and [`VENDOR_FEATURES`]. A setting on the command line sits above the
/// project's file. `chatgpt_base_url` and the realtime sideband URL need none: Codex refuses them
/// from a project, and `config.toml` points them at the gate.
///
/// The node's shared app-server (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §6.4, A7) gets these
/// too, as every `ragon app-server` does, and on its own command line also
/// [`SHARED_SERVER_FEATURES_OFF`] (`ragon-rs/web/src/app_server.rs` `SHARED_SETTINGS`).
pub fn vendor_settings() -> Vec<String> {
    ["check_for_update_on_startup=false", "tui.pet=\"disabled\"", "feedback.enabled=false"]
        .map(String::from)
        .into_iter()
        .chain(VENDOR_FEATURES.iter().map(|feature| format!("features.{feature}=false")))
        .collect()
}

/// The features the node's shared app-server starts with off, beside [`vendor_settings`]: realtime
/// conversation, whose server side would reach the vendor (V3, V17). Per-thread realtime routing
/// through the primary is 1.0; until then the shared server, which remote clients reach through
/// the front door, has none. The TUI keeps its own setting.
pub const SHARED_SERVER_FEATURES_OFF: [&str; 1] = ["realtime_conversation"];

/// What `/airgapped` adds at `on`.
pub const STATUS_LINE: &str = "Plugins: off in a session started at on; a session switched to on keeps the plugins it loaded (their MCP servers keep the network) until it is restarted.";

/// The `ragon plugin …` commands that fetch nothing: listing and removing.
const OFFLINE_FORMS: &[&[&str]] = &[&["list"], &["remove"], &["marketplace", "list"], &["marketplace", "remove"], &["help"]];

/// The words of a `ragon plugin …` command line after `plugin`, flags left out.
fn words(rest: &[String]) -> Vec<&str> {
    rest.iter().map(String::as_str).filter(|word| !word.starts_with('-')).collect()
}

/// Why a `ragon plugin …` command may not run at `level`, if it may not. `rest` is what follows
/// `plugin`. Anything but listing, removing and help fetches a marketplace or a plugin with `git`
/// in this process, which no sandbox holds, so at `on` it is refused, and a form a later Codex adds
/// is refused too until it is listed here.
pub fn install_refusal(rest: &[String], level: Level, source: &str) -> Option<String> {
    if level != Level::On || rest.iter().any(|arg| matches!(arg.as_str(), "--help" | "-h")) {
        return None;
    }
    let words = words(rest);
    if words.is_empty() || OFFLINE_FORMS.iter().any(|form| words.starts_with(form)) {
        return None;
    }
    Some(format!(
        "Plugins not changed: airgapped is on ({source}). Installing a plugin or adding or upgrading a marketplace fetches it with git from outside the sandbox, which is what takes the network away at on.\nTo install one, turn the air gap off first (ragon airgapped shows where on comes from), then run this again."
    ))
}

/// Whether the user turned plugins or remote plugins on for this run: `-c features.plugins=true`,
/// `-c features.remote_plugin=true`, or `--enable plugins` / `--enable remote_plugin`.
fn enabled_by_user(user_args: &[String]) -> bool {
    let user_args = crate::airgapped::options(user_args);
    let configured = crate::option_values(user_args, &["-c", "--config"]).any(|value| {
        value.split_once('=').is_some_and(|(key, value)| {
            matches!(key.trim(), "features.plugins" | "features.remote_plugin") && value.trim() == "true"
        })
    });
    configured
        || crate::option_values(user_args, &["--enable"])
            .any(|feature| matches!(feature, "plugins" | "remote_plugin"))
}

/// A session at `level`: at `on`, `features.plugins=false` and `features.remote_plugin=false` in
/// front of the user's arguments, and a refusal if they turned either on themselves.
pub fn with_level(args: Vec<OsString>, user_args: &[String], level: Level) -> Result<Vec<OsString>, String> {
    if level != Level::On {
        return Ok(args);
    }
    if enabled_by_user(user_args) {
        return Err("Plugins are off while airgapped is on: a plugin's MCP servers run outside the sandbox, with the network. Drop the plugins setting, or turn the air gap off first (ragon airgapped shows where on comes from).".to_string());
    }
    let mut args = args.into_iter();
    let mut out: Vec<OsString> = args.next().into_iter().collect();
    out.extend(["-c".into(), OFF_AT_ON.into(), "-c".into(), REMOTE_OFF_AT_ON.into()]);
    out.extend(args);
    Ok(out)
}

/// Switches the vendor-only plugin features off in `config.toml`'s `[features]` table.
pub fn close_vendor_features(features: &mut toml_edit::Table) {
    for key in VENDOR_FEATURES {
        features[key] = toml_edit::value(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn installs_are_refused_at_on_and_allowed_at_off() {
        for form in [&["add", "lint@acme"][..], &["marketplace", "add", "acme/plugins"], &["marketplace", "upgrade"], &["add", "--json", "x@y"], &["future-form"]] {
            let rest = strings(form);
            let reason = install_refusal(&rest, Level::On, "DREAMFERENCE_RAGON_AIRGAPPED").unwrap_or_else(|| panic!("{form:?}"));
            assert!(reason.starts_with("Plugins not changed: airgapped is on (DREAMFERENCE_RAGON_AIRGAPPED)."), "{reason}");
            assert!(reason.contains("turn the air gap off first"));
            assert_eq!(install_refusal(&rest, Level::Off, "default"), None, "{form:?}");
        }
    }

    #[test]
    fn listing_removing_and_help_run_at_on() {
        for form in [&["list"][..], &["remove", "lint@acme"], &["marketplace", "list"], &["marketplace", "remove", "acme"], &["--json", "list"], &["add", "--help"], &["help"], &[]] {
            assert_eq!(install_refusal(&strings(form), Level::On, "x"), None, "{form:?}");
        }
    }

    #[test]
    fn a_session_at_on_starts_without_plugins() {
        let args: Vec<OsString> = ["ragon", "exec", "hi"].iter().map(OsString::from).collect();
        let user = strings(&["exec", "hi"]);
        let out = with_level(args.clone(), &user, Level::On).unwrap();
        assert_eq!(
            out,
            ["ragon", "-c", OFF_AT_ON, "-c", REMOTE_OFF_AT_ON, "exec", "hi"]
                .iter()
                .map(OsString::from)
                .collect::<Vec<_>>()
        );
        assert_eq!(with_level(args, &user, Level::Off).unwrap().len(), 3, "nothing changes at off");
    }

    #[test]
    fn plugins_turned_on_by_the_user_are_refused_at_on_only() {
        for user in [
            &["-c", "features.plugins=true", "app-server"][..],
            &["--config=features.plugins = true"],
            &["--enable", "plugins"],
            &["--enable=plugins", "exec", "x"],
            &["-c", "features.remote_plugin=true", "app-server"],
            &["--enable", "remote_plugin"],
        ] {
            let user = strings(user);
            let args: Vec<OsString> = std::iter::once("ragon".to_string()).chain(user.iter().cloned()).map(OsString::from).collect();
            assert!(with_level(args.clone(), &user, Level::On).is_err(), "{user:?}");
            assert_eq!(with_level(args.clone(), &user, Level::Off).unwrap(), args);
        }
        let user = strings(&["-c", "features.plugins=false", "-c", "features.remote_plugin=false"]);
        assert!(with_level(vec![OsString::from("ragon")], &user, Level::On).is_ok());
    }

    #[test]
    fn every_session_shuts_the_vendor_channels_above_a_project_file() {
        let settings = vendor_settings();
        let mut merged = toml::Table::new();
        for setting in &settings {
            let parsed: toml::Table = toml::from_str(setting).unwrap();
            for (key, value) in parsed {
                match (merged.get_mut(&key), value) {
                    (Some(toml::Value::Table(table)), toml::Value::Table(more)) => table.extend(more),
                    (_, value) => {
                        merged.insert(key, value);
                    }
                }
            }
        }
        assert_eq!(merged["check_for_update_on_startup"].as_bool(), Some(false));
        assert_eq!(merged["tui"]["pet"].as_str(), Some("disabled"));
        assert_eq!(merged["feedback"]["enabled"].as_bool(), Some(false));
        for feature in VENDOR_FEATURES {
            assert_eq!(merged["features"][feature].as_bool(), Some(false), "{feature}");
        }
        // The keys and the value exist in this Codex.
        assert!(include_str!("../../config/src/config_toml.rs").contains("pub check_for_update_on_startup:"));
        assert!(include_str!("../../config/src/types.rs").contains("pub pet: Option<String>"));
        assert!(include_str!("../../tui/src/pets/mod.rs").contains("DISABLED_PET_ID: &str = \"disabled\""));
        // Root options, before the subcommand, so `exec` and `app-server` take them too.
        let args = crate::compat_tui::with_settings(
            vec![OsString::from("ragon"), OsString::from("app-server")],
            &settings,
        );
        assert_eq!(args[1], OsString::from("-c"));
        assert_eq!(args.last(), Some(&OsString::from("app-server")));
    }

    #[test]
    fn the_shared_server_settings_name_keys_this_codex_has() {
        // A7: feedback off for every session, realtime conversation off on the shared server.
        assert!(vendor_settings().contains(&"feedback.enabled=false".to_string()));
        assert!(include_str!("../../config/src/config_toml.rs").contains("pub feedback: Option<FeedbackConfigToml>"));
        assert!(include_str!("../../config/src/types.rs").contains("pub struct FeedbackConfigToml"));
        let features = include_str!("../../features/src/lib.rs");
        for key in SHARED_SERVER_FEATURES_OFF {
            assert!(features.contains(&format!("key: \"{key}\"")), "{key}");
        }
    }

    #[test]
    fn the_vendor_features_are_forced_off() {
        let mut doc: toml_edit::DocumentMut =
            "[features]\nremote_plugin = true\nplugin_sharing = true\ncode_mode = true\n"
                .parse()
                .unwrap();
        close_vendor_features(doc["features"].as_table_mut().unwrap());
        let parsed: toml::Value = toml::from_str(&doc.to_string()).unwrap();
        assert_eq!(
            parsed["features"]["remote_plugin"].as_bool(),
            Some(true),
            "remote_plugin is served by the primary's plugin mirror and is no longer forced off"
        );
        assert_eq!(parsed["features"]["plugin_sharing"].as_bool(), Some(false));
        assert_eq!(parsed["features"]["code_mode"].as_bool(), Some(true));
        // The keys exist in this Codex: a renamed one would be refused as unknown at start.
        let features = include_str!("../../features/src/lib.rs");
        for key in VENDOR_FEATURES.iter().chain(["plugins", "remote_plugin"].iter()) {
            assert!(features.contains(&format!("key: \"{key}\"")), "{key}");
        }
    }
}
