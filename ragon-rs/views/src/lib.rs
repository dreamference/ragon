//! One conversation on every messenger: the account's store (specs/DREAMFERENCE_RAGON_CHAT.md, "Views").
//!
//! A messenger is a view. Every account has one permanent session, Coordinatr, number 0, and a list
//! of others whose numbers never change and are never given again. This crate keeps the list, what
//! each view shows, the history, the turn that runs, the approvals, the files and the notes. It
//! opens no connection: `ragon web` calls it and knows who asks.
//!
//! In the account's folder:
//!
//! - `index.json`: everything but the messages, replaced as a whole on each change;
//! - `history/<number>.jsonl`: one message a line. The index holds how many bytes count, so a line
//!   whose index was never written is cut off by the next one.
//!
//! An index that cannot be read is an error and stays as it is: an empty list in its place would
//! give old numbers to new sessions.

mod files;
mod index;
mod store;

pub use index::Note;
pub use store::Context;
pub use store::Erase;
pub use store::Refusal;
pub use store::Store;
pub use store::View;

/// The permanent session's number.
pub const HOME: u32 = 0;
/// The permanent session's name, which nobody can change.
pub const HOME_NAME: &str = "Coordinatr";
/// How long an approval waits for an answer before it is declined.
pub const APPROVAL_MS: u64 = 10 * 60 * 1000;
/// How long an erasure may take before the session is open again. Longer than the web service gives
/// the app-server to delete the thread.
pub const ERASE_MS: u64 = 60 * 1000;
