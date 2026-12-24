//! The computer on Windows (spec W2, W3, W10, tracker #197): the services of the service manager, and
//! what Windows says about memory, disk and locks. Everything reads as unknown, and nothing is done,
//! unless this runs as the system account, as the watchdog's own service does.
//!
//! Windows has no setting that spares one program when memory runs out. That is shown as unavailable,
//! and what needs it is skipped: the model is watched and never started. No cache is deleted, because
//! that cannot be done here without following a link. The rollback (#198) and a restart of the
//! computer are refused.

mod access;
#[cfg(windows)]
mod api;
#[cfg(windows)]
pub mod child;
#[cfg(windows)]
pub mod entry;
#[cfg(windows)]
pub mod install;
#[cfg(windows)]
mod machine;
#[cfg(windows)]
pub use machine::Windows;
mod scm;

/// Ragon's folder of kept versions in `C:\Program Files`, and the program in it.
const RESCUE: &str = r"Ragon-Generations\ragon-rescue.exe";
