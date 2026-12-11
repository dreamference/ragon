//! `ragon chat`: Ragon from a phone messenger (specs/DREAMFERENCE_RAGON_CHAT.md).
//!
//! One bridge, four adapters (the KakaoTalk adapter, `kakao`, answers the hooks listener's requests). The Matrix adapter talks to the user's own homeserver on this machine
//! (private: reached from the phone over Tailscale); the Telegram adapter long-polls Telegram's Bot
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
pub mod groups;
pub mod hub;
pub mod kakao;
pub mod limits;
pub mod lines;
pub mod matrix;
pub mod msglog;
mod private_file;
pub mod render;
pub mod repo_notice;
pub mod store;
pub mod telegram;
pub mod wechat_ilink;

pub use cli::Environment;
pub use cli::check_primary_role;
pub use cli::is_bridge_command;
pub use cli::run_cli;
pub use cli::run_cli_with_browse;

/// Read one JSON response without allowing an absent or inaccurate length to bypass the limit.
pub(crate) async fn bounded_json(mut response: reqwest::Response) -> Result<serde_json::Value, &'static str> {
    const MAX_BYTES: usize = 1024 * 1024;
    if response.content_length().is_some_and(|len| len > MAX_BYTES as u64) {
        return Err("response too large");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "incomplete response")? {
        if chunk.len() > MAX_BYTES - bytes.len() { return Err("response too large") }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid JSON response")
}
