//! The simulated user's browser, its seeded sessions and the DevTools message recorder (`BU34`,
//! specs/DREAMFERENCE_RAGON_BROWSER_USE.md §8.2). Shared by `BU35` (the injection suite) and
//! `BU36` (the gate run) through `mod support;`.
//!
//! - [`ws`]: just enough of RFC 6455 to play a browser's DevTools socket, and a tiny client.
//! - [`recorder`]: every DevTools request `ragon-browser` sends, in order, and the assertions.
//! - [`sites`]: the four signed-in loopback sites, the outside origin and the user tabs, with
//!   session cookies enforced and every request logged.
//! - [`mcp_client`]: the MCP client and turn owner that drive `ragon-browser`'s dispatcher.
//! - [`user_browser`]: the consent gate, the recording proxy and the deterministic stand-in
//!   browser (or a real Chromium behind the same proxy).
#![allow(dead_code)]

pub mod mcp_client;
pub mod recorder;
pub mod sites;
pub mod user_browser;
pub mod ws;

/// What the profile is seeded with; the same file `tests/browser_sites/` is checked against.
pub const MANIFEST: &str = include_str!("seed_manifest.json");
