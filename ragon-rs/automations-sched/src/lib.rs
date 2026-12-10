//! The automations scheduler: one loop, admission, catch-up and the HTTP API's handlers.
//!
//! - [`engine`]: the pure scheduler (`Scheduler::tick`), driven by a clock and a [`engine::Machine`].
//! - [`api`]: the `/api/automations/*` handlers, independent of the web framework.
//! - [`host`]: the real machine (benchmark and GPU locks, the model's health check, child runs).
//! - [`service`]: the launchd and Windows service definitions that keep the loop alive (AU-8).
//! - [`serve`]: the loop that `ragon web` and `ragon automations serve` run.

pub mod api;
pub mod engine;
pub mod host;
pub mod placing;
pub mod serve;
pub mod service;

pub use api::{Api, ApiResponse};
pub use engine::{Control, Machine, Scheduler, Settings, TickReport};
