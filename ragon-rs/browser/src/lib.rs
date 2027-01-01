//! Browser use for `ragon` (specs/DREAMFERENCE_RAGON_BROWSER_USE.md).

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod act_tools;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub mod attach;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod choice;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod carry;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod clean;
pub mod config;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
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
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod guard;
#[cfg(target_os = "macos")]
mod managed_mac;
#[cfg(any(target_os = "macos", test))]
mod managed_mac_domain;
pub mod mcp;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod mutations;
pub mod origins;
pub mod phone;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod policy;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod read_tools;
pub mod reverse;
pub mod reverse_node;
pub mod reverse_wire;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub mod scope;
pub mod snapshot;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod status;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod summary;
pub mod tools;
pub mod unattended;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod triggers;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub mod websocket;
#[cfg(windows)]
mod windows_files;
#[cfg(any(windows, test))]
mod windows_policy;

#[cfg(unix)]
pub mod turn;

#[cfg(unix)]
pub use turn::CHANNEL_ENV;

/// Whether `ragon browser serve` on this machine can drive a browser. False where neither the clean browser nor an
/// attach is wired up (Windows until #1228): nothing may offer browser use to a person there.
pub const fn can_drive_browser() -> bool {
    cfg!(any(target_os = "linux", target_os = "macos"))
}
