//! What `index.json` holds.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use crate::ERASE_MS;

/// The layout this build reads and writes. A file of another one is refused, never rewritten.
pub(crate) const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Index {
    pub version: u32,
    /// The next session's number. It only grows, so a deleted session's number stays its own.
    pub next: u32,
    pub sessions: BTreeMap<u32, Session>,
    pub views: BTreeMap<String, ViewState>,
    pub approvals: Vec<Approval>,
    pub next_turn: u64,
    /// The results not every messenger was told yet, by number.
    pub notes: Vec<(u64, Note)>,
    pub next_note: u64,
    pub next_event: u64,
    /// How far each source of notes was read, by the source's name.
    pub cursors: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Session {
    pub name: String,
    /// When it was last used, and from which messenger.
    pub used: u64,
    pub used_by: String,
    /// The app-server's thread, once one was started for it.
    pub thread: Option<String>,
    /// How many messages its history holds; notes do not count.
    pub messages: u64,
    /// How many bytes of its history file count.
    pub bytes: u64,
    pub running: Option<Running>,
    pub files: Vec<String>,
    /// When its erasure began, while one is under way.
    pub erasing: Option<u64>,
}

impl Session {
    /// Whether an erasure is under way. One that stopped in the middle no longer counts after a while.
    pub(crate) fn erased_at(&self, now: u64) -> bool {
        self.erasing.is_some_and(|began| now.saturating_sub(began) < ERASE_MS)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Running {
    pub key: u64,
    pub view: String,
    pub messenger: String,
    /// The app-server's turn id, once the view that asked knows it.
    pub turn: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct ViewState {
    /// The chat a topic is in; for a chat, itself.
    pub base: String,
    pub messenger: String,
    /// A topic keeps the session it was made with.
    pub topic: bool,
    /// The session it shows; None: its next message starts one.
    pub selected: Option<u32>,
    /// When its person last wrote.
    pub active: u64,
    /// How many messages of each session it has seen.
    pub read: BTreeMap<u32, u64>,
    /// The last note it was given.
    pub noted: u64,
    /// What happened to it while its person was not writing, until its bridge took it.
    pub events: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Approval {
    pub id: String,
    pub session: u32,
    pub turn: u64,
    pub view: String,
    pub text: String,
    pub choices: Vec<String>,
    pub at: u64,
    /// The choice and the messenger it came from.
    pub answer: Option<(String, String)>,
    pub expired: bool,
}

/// A result that Coordinatr's history keeps and every private messenger is told once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    /// The source's own name for it.
    pub id: String,
    pub text: String,
    /// When it happened, not when it was delivered (milliseconds).
    pub at: u64,
}
