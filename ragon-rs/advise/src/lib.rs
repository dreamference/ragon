//! `ragon advise`: consults an advisor node from a Codex hook, never blocks a task beyond its
//! limit and never fails a session.
//!
//! Rulings of 2026-12-18 that win over the spec's SSD-read design: the automatic trigger is the same
//! failing command after two fix attempts (74), advice that was followed and still fails gets one more
//! round, then the user is told (78), the interactive wait limit is 3 minutes with a skip key (76),
//! a Night Shift task gets up to 20 minutes (77), there is no daily limit (46), and every call is
//! recorded locally as times and outcomes, never content (47, 89).

pub mod client;
pub mod gate;
pub mod hook;
mod lan;
pub mod packet;
mod related;
pub mod resolve;
pub mod rollout;
pub mod schema;
pub mod search;
pub mod setup;
pub mod store;
pub mod stream;
pub mod stub;
pub mod terminal;
mod untracked;

pub use lan::is_local_gate;
pub use hook::{Env, Event, Level, ask, git_output, press_skip, run_hook, run_hook_finding, session_skip_file, skip_file};
