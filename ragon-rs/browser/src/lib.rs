//! Browser use for `ragon` (specs/DREAMFERENCE_RAGON_BROWSER_USE.md): a stdio MCP server.
//! This is the skeleton: it lists the tools of §4.2 with their annotations and answers every
//! call with a not-implemented error. Later rows fill in the browser behind each tool.

pub mod mcp;
pub mod tools;

#[cfg(unix)]
pub mod turn;

#[cfg(unix)]
pub use turn::CHANNEL_ENV;
