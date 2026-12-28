//! `ragon chat`: Ragon from a phone messenger (specs/DREAMFERENCE_RAGON_CHAT.md).
//!
//! One bridge, four adapters (the KakaoTalk adapter, `kakao`, answers the hooks listener's requests). The Matrix adapter talks to the user's own homeserver on this machine
//! (private: reached from the phone over the overlay); the Telegram adapter long-polls Telegram's Bot
//! API (less private: the user typed `yes` to that); the Discord adapter holds one outbound Gateway
//! connection (least private, specs/DREAMFERENCE_RAGON_DISCORD.md). All hand messages to the hub, which owns the
//! conversation model, and the hub reaches the agent only through `ragon web`, so every chat is an
//! Ask thread under the same bridge policy as a browser tab. The bridge opens no port, except the hooks listener (`hooks`, spec KAKAO_WECHAT §4) on the loopback
//! when `ragon-admin remote hooks on` has set it up.

pub mod agent;
pub mod attachments;
pub mod bindings;
pub mod blocks;
pub mod cli;
pub mod discord;
pub mod discord_gateway;
pub mod hooks;
pub mod grouplog;
pub mod groups;
pub mod hub;
pub mod kakao;
pub mod limits;
pub mod lines;
pub mod matrix;
mod matrix_node;
mod matrix_sidecar;
pub mod msglog;
mod offer;
pub mod relay;
pub mod relay_client;
pub mod render;
pub mod repo_notice;
pub mod sidecar;
pub mod store;
pub mod telegram;
pub mod wecom;
pub mod wechat_ilink;
pub mod wechat_media;

pub use cli::Environment;
pub use cli::SupervisedDirs;
pub use cli::check_primary_role;
pub use cli::check_primary_role_in;
pub use cli::is_bridge_command;
pub use cli::run_cli;
pub use cli::run_cli_supervised;
pub use cli::run_cli_with_browse;
pub use cli::run_cli_with_browse_supervised;

/// Adds the requested listener port while retaining the I/O error kind.
fn listener_error(port: u16, error: std::io::Error) -> std::io::Error {
    use std::io::ErrorKind;
    let occupied = error.kind() == ErrorKind::AddrInUse
        || (cfg!(windows) && error.kind() == ErrorKind::PermissionDenied);
    let reason = match (occupied, port) {
        (true, 0) => "No free port is left. Stop a program that holds a port, then start again.".into(),
        (true, _) => format!("port {port} is already in use. Stop the program that holds it, then start again ({error})."),
        (false, _) => format!("cannot listen on port {port}: {error}"),
    };
    std::io::Error::new(error.kind(), reason)
}
