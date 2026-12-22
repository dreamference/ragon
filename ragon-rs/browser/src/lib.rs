//! Browser use for `ragon` (specs/DREAMFERENCE_RAGON_BROWSER_USE.md).

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod act_tools;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod attach;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod choice;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod carry;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod clean;
pub mod config;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod devtools;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod downloads;
pub mod elicit;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod ext_bridge;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod ext_broker;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod ext_pair;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod ext_tools;
pub mod mcp;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod mutations;
pub mod origins;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod policy;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod read_tools;
pub mod reverse;
pub mod reverse_node;
pub mod reverse_wire;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod scope;
pub mod snapshot;
pub mod tools;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod triggers;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod websocket;

#[cfg(unix)]
pub mod turn;

#[cfg(unix)]
pub use turn::CHANNEL_ENV;
