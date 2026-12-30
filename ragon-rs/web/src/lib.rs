//! `ragon web`: the Ragon UI in a browser (specs/DREAMFERENCE_RAGON_ASK.md §4).
//!
//! The server owns no agent of its own. Each tab opens a connection to the user's `ragon
//! app-server` over its Unix socket, and everything the page sends passes the bridge policy
//! (`policy.json`, shared with the desktop app and held to the cases in `vectors/`). Every request
//! needs a credential, loopback included, and nothing a sandboxed command can read is one; the LAN
//! is served only on an advertised node. It calls
//! nothing on any network: its outbound connections are the app-server's socket, for the
//! microphone, the speech-to-text service on loopback (sidecars.rs), and the node's own forge on
//! loopback: for `/forge/` (forge.rs) and the phone's repository work (chat_repos.rs); the only processes it starts
//! are `ragon app-server`, `ragon prompt show --composed`, for a phone bridge's image, the offline
//! text reader (ocr.rs), to open a cited document, `ragon docs locate` (documents.rs), for a phone's Night Shift task, `ragon night add` (night_phone.rs), and `git`
//! for the phone's repository work (chat_repos.rs). As a Telegram Mini App it is the same page, reached over the
//! user's own HTTPS front, never through Telegram (telegram_app.rs).

pub mod access_i18n;
pub mod accounts_forward;
pub mod admin;
pub mod anonymity;
pub mod apps_connect;
pub mod approvals;
pub mod app_server;
pub mod app_session;
pub mod ask;
pub mod ask_client;
pub mod account;
pub mod ask_files;
pub mod assets;
pub mod auth;
pub use ragon_automations_sched::host::is_owner_home;
pub mod automation_tool;
pub mod automations;
pub mod bound_sign_in;
pub mod chat_repos;
pub mod chat_settings;
pub mod desk_path;
pub mod desk_phone;
pub mod cli;
pub mod devices;
pub mod documents;
#[cfg(unix)]
pub mod door;
pub mod enterprise;
pub mod invite;
mod kept_sign_ins;
pub mod forge;
pub mod ide_bridge;
pub mod monitor_status;
pub mod night_phone;
pub mod node_sidecars;
pub mod node_tls;
pub mod phone;
pub mod phone_browser;
mod phone_history;
pub mod phone_hosts;
pub mod phone_push;
pub mod limits;
pub mod ocr;
pub mod old_servers;
pub mod page_process;
pub mod policy;
pub mod public;
pub mod public_cert;
mod public_restart;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code, reason = "the rule is tested everywhere, used on Windows"))]
mod windows_access;
pub mod public_wiring;
pub mod public_names;
pub mod primary_only;
pub mod project_folders;
pub mod prompts;
pub mod public_journal;
pub mod public_limits;
pub mod public_log;
pub mod public_serve;
pub mod public_session;
pub mod public_signin;
pub mod public_front;
pub mod qr;
pub mod relay;
pub mod repo_limits;
pub mod server;
pub mod sidecars;
pub mod sync_hub;
pub mod sync_live;
pub mod sync_store;
pub mod telegram_app;
pub mod tls;
pub mod usage;
pub mod views;
pub mod web_login;

pub use cli::Environment;
pub use cli::RunnerGate;
pub use cli::RunnerReadyCheck;
pub use cli::remove_service;
pub use cli::run_cli;
pub use cli::run_cli_with_runner_gate;

/// Parses an unsigned decimal from external text: ASCII digits only. `str::parse` takes a leading `+`, which
/// request, header, URL and chat text must not (`+12` is malformed there).
pub fn ascii_uint<T: std::str::FromStr>(text: &str) -> Option<T> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Parses a decimal that may be negative (`-5`) from external text: an optional `-`, then ASCII digits; never `+`.
pub fn ascii_int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Parses an unsigned hexadecimal number from external text: ASCII hex digits only (`from_str_radix` takes a `+`).
pub fn ascii_hex_u64(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(text, 16).ok()
}

#[cfg(test)]
mod ascii_number_tests {
    use super::{ascii_hex_u64, ascii_int, ascii_uint};

    #[test]
    fn a_sign_a_space_or_a_non_ascii_digit_is_refused() {
        assert_eq!(ascii_uint::<u16>("8080"), Some(8080));
        for bad in ["+12", " 12", "12 ", "-1", "\u{661}", "", "1\u{661}"] {
            assert_eq!(ascii_uint::<u64>(bad), None, "{bad:?}");
        }
        assert_eq!(ascii_int("-5"), Some(-5));
        for bad in ["+5", "-", "- 5", "\u{661}", ""] {
            assert_eq!(ascii_int(bad), None, "{bad:?}");
        }
        assert_eq!(ascii_hex_u64("fF"), Some(255));
        for bad in ["+F", " f", "\u{661}", "", "-f"] {
            assert_eq!(ascii_hex_u64(bad), None, "{bad:?}");
        }
    }
}
