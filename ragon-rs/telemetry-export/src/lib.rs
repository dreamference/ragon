//! Export to the admin's own collector (specs/DREAMFERENCE_OBSERVABILITY.md O6 and O7).
//!
//! One run is one export generation. It starts when the policy allows export, takes only records
//! made after that moment, and ends for good at the first sign that the policy may have changed:
//! the open connection is reset, the queue is dropped and the program leaves. The next run is a new
//! generation, so nothing from before it is ever sent.

pub mod export;
pub mod net;
pub mod otlp;
pub mod policy;
pub mod settings;
mod wire;

pub use wire::{Refusal, addresses};
