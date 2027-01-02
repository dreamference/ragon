//! Shared bridge sign-in wait text and durable notification reservations.
//!
//! The bridge supplies the status code from the server and checks the live pairing,
//! conversation privacy, and sender permissions. This crate never accepts message
//! content at its storage boundary and never contacts a messenger.

mod lines;
mod store;

use serde::{Deserialize, Serialize};

pub use lines::{back_line, wait_line};
pub use store::{Pairing, Recovery, WaitStore};

/// A wait reason supplied by the bridge status route.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitCode {
    SignInAfterUpdate,
    SignInAfterReset,
    SignInEnded,
}

/// The line for an allowed group question or an older bridge without an account-bound key.
pub const GENERIC_LINE: &str = "I cannot answer at the moment.";
