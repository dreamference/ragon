//! What the store keeps.

use serde::Deserialize;
use serde::Serialize;

/// A result that Coordinatr's history keeps and every private messenger is told once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    /// The source's own name for it.
    pub id: String,
    pub text: String,
    /// When it happened, not when it was delivered (milliseconds).
    pub at: u64,
}
