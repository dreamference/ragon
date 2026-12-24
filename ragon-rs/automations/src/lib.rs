//! `ragon-automations`: scheduled automations, phase 1 of
//! `specs/DREAMFERENCE_RAGON_AUTOMATIONS.md`.
//!
//! The upstream `automation.toml` model (unknown keys kept, format-preserving edits), Ragon's
//! sidecar, run records, the store and the RFC 5545 RRULE engine. The public API is the
//! agreed interface `ragon-rs-automations@1` (`contracts/ragon-rs-automations/v1/`).

mod definition;
mod engine;
mod report_index;

pub use definition::*;
pub use report_index::ReportPage;
