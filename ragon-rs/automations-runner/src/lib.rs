//! The runner of Ragon scheduled automations (phase 3 of `specs/DREAMFERENCE_RAGON_AUTOMATIONS.md`).
//!
//! One run of one standalone (`cron`) automation, over the app-server protocol (§4.4):
//! - [`worktree`]: the working copy, a managed worktree or the project itself (step 2);
//! - [`limits`]: the process limits of the `systemd-run` scope (step 3);
//! - [`contain`]: the same limits where systemd does not hold them (a Mac, and Windows);
//! - [`appserver`]: the JSON-RPC client over the stdio of `ragon app-server` (step 4);
//! - [`permissions`]: upstream's unattended permissions, which the runner never computes (step 5);
//! - [`desk`]: the undo snapshot of a scheduled desk task (DK-6);
//! - [`env`]: the environment of the run (step 6);
//! - [`run`]: the run itself, its record and its findings (steps 7 and 8);
//! - [`turn_clock`]: the time limit of a turn, which a wait for the model does not use up;
//! - [`cli`]: `ragon automations run-one <run id>`.

mod browser_report;
pub mod appserver;
pub mod cli;
#[cfg(unix)]
pub mod contain;
#[cfg(windows)]
#[path = "contain_windows.rs"]
pub mod contain;
pub mod desk;
pub mod env;
pub mod limits;
pub mod permissions;
pub mod run;
pub mod turn_clock;
pub mod worktree;
