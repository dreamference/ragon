//! The node's model-server supervisor (see Cargo.toml). `core` is platform-neutral and shared by
//! the Windows and Mac nodes; `windows_job` and `windows_service` are Windows only, `macos_guard`
//! macOS only. `macos_launchd` and `macos_power` are pure (the LaunchDaemon plist, the `launchctl`
//! and `pmset` arguments) and compile everywhere, so their tests run on Linux.
//! `footprint`, `job_socket` (unix) and `seatbelt` cover the Mac node jobs.

pub mod advisor_answers;
pub mod advisor_stage;
pub mod advisor_pair;
pub mod beside;
pub mod beside_state;
pub mod canary;
pub mod cli;
#[cfg(unix)]
pub mod common_folder;
#[cfg(unix)]
pub mod held_folder;
pub mod confine;
pub mod core;
pub mod counters;
pub mod firewall;
pub mod fleet;
pub mod followed_primary;
pub mod host;
pub mod host_setup;
pub mod host_setup_mac;
pub mod host_setup_windows;
pub mod host_watch;
#[cfg(unix)]
pub mod footprint;
pub mod installed_node;
pub mod job_cli;
pub mod job_exec;
pub mod job_runner;
pub mod job_service;
#[cfg(unix)]
pub mod job_socket;
pub mod jobs;
pub mod json;
pub mod kept_rights;
pub mod line_word;
pub mod mac_chip;
pub mod mac_pictures;
#[cfg(target_os = "macos")]
pub mod macos_guard;
pub mod macos_launchd;
pub mod macos_power;
pub mod memory_setup;
#[cfg(windows)]
pub mod memory_setup_windows;
pub mod model_inbox;
pub mod named_pipe;
pub mod network_setup_windows;
pub mod node_home;
pub mod node_state_folder;
pub mod night_service;
pub mod private_file;
pub mod probe;
pub mod process;
pub mod public_service;
pub mod sidecar;
pub mod sidecar_log;
pub mod sidecar_run;
pub mod seatbelt;
pub mod service_profile;
pub mod start_guard;
#[cfg(unix)]
pub mod state_folder;
#[cfg(windows)]
pub mod state_renewal;
pub mod telemetry;
pub mod telemetry_export;
#[cfg(windows)]
pub mod windows_job;
#[cfg(windows)]
pub mod windows_service;
