//! The forge on a node that runs Forgejo natively (Windows first; macOS and Linux later).
//!
//! The Linux nodes run the forge in a container managed by `ragon-admin forge`
//! (dreamference/forge/). This crate is its native counterpart for what a node needs to serve the
//! same forge: the same `app.ini` ([`app_ini`]), the same backup sets ([`backup`]), the role rule
//! that keeps a second forge of record from appearing ([`role`]), and the wrapper the supervisor's
//! sidecar framework starts ([`serve`], described by ragon-rs/supervisor/sidecars/forge.json). The
//! framework runs and restarts it; the scheduled tasks ([`tasks`]) run `ragon-forge backup` and
//! `restore --check`.

pub mod anonymity;
pub mod app_ini;
pub mod backup;
pub mod forgejo;
pub mod role;
pub mod serve;
pub mod settings;
pub mod sqlite;
pub mod tasks;
