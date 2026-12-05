//! The node's model-server supervisor (see Cargo.toml). `core` is platform-neutral and is the
//! module the Mac node reuses; `footprint`, `job_socket` and `seatbelt` cover Mac node jobs;
//! `windows_job` and `windows_service` are Windows only.

pub mod cli;
pub mod core;
#[cfg(unix)]
pub mod footprint;
pub mod job_cli;
pub mod job_exec;
pub mod job_runner;
#[cfg(unix)]
pub mod job_socket;
pub mod jobs;
pub mod json;
pub mod probe;
pub mod process;
pub mod seatbelt;
#[cfg(windows)]
pub mod windows_job;
#[cfg(windows)]
pub mod windows_service;
