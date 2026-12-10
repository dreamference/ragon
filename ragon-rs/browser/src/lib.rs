//! Browser use for `ragon` (specs/DREAMFERENCE_RAGON_BROWSER_USE.md).

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod act_tools;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub mod attach;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod choice;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod clean;
pub mod config;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub mod devtools;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod downloads;
pub mod elicit;
pub mod mcp;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod mutations;
pub mod origins;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod policy;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod read_tools;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub mod scope;
pub mod snapshot;
pub mod tools;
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
