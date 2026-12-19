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
pub mod app_server;
pub mod ask;
pub mod ask_client;
pub mod account;
pub mod ask_files;
pub mod assets;
pub mod auth;
pub mod automation_tool;
pub mod automations;
pub mod chat_repos;
pub mod chat_settings;
pub mod desk_path;
pub mod desk_phone;
pub mod cli;
pub mod devices;
pub mod documents;
pub mod enterprise;
pub mod forge;
pub mod ide_bridge;
pub mod monitor_status;
pub mod night_phone;
pub mod node_sidecars;
pub mod node_tls;
pub mod limits;
pub mod ocr;
pub mod policy;
pub mod public;
pub mod public_cert;
mod public_restart;
pub mod public_wiring;
pub mod public_names;
pub mod prompts;
pub mod public_limits;
pub mod public_session;
pub mod public_signin;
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
pub mod web_login;

pub use cli::Environment;
pub use cli::RunnerGate;
pub use cli::RunnerReadyCheck;
pub use cli::run_cli;
pub use cli::run_cli_with_runner_gate;
