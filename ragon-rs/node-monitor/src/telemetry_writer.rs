//! The local telemetry writer of a Linux node (specs/DREAMFERENCE_OBSERVABILITY.md O1). A Mac or a Windows
//! node runs it in its supervisor; a Linux node has none, and this monitor is its service that always
//! runs. It only stores: nothing here starts an exporter.

use ragon_log::telemetry::{self, Writer};
use std::path::PathBuf;

/// The writer, running exactly while `[features] telemetry` is on.
pub struct TelemetryWriter {
    /// The config file and the writer's directory; `None` for an account without a home.
    place: Option<(PathBuf, PathBuf)>,
    writer: Option<Writer>,
    /// The last failure said, so that it is said once.
    failure: Option<String>,
}

impl TelemetryWriter {
    /// For the config and the diagnostics directory of the account this process runs as.
    pub fn of_the_user() -> TelemetryWriter {
        TelemetryWriter {
            place: telemetry::default_config().zip(telemetry::default_dir()),
            writer: None,
            failure: None,
        }
    }

    /// Reads the switch and follows it. One that cannot start, or ended, is tried again at the next call.
    pub fn follow_switch(&mut self) {
        let Some((config, dir)) = &self.place else {
            return;
        };
        let on = telemetry::enabled_in(config);
        if on && self.writer.as_ref().is_some_and(Writer::running) {
            return;
        }
        // One whose thread ended still holds its lock and endpoints until it is dropped.
        if self.writer.take().is_some() && !on {
            eprintln!("telemetry: off");
        }
        match Writer::start(on, dir) {
            Ok(writer) => {
                self.writer = writer;
                self.failure = None;
                if on {
                    eprintln!("telemetry: on, stored on this machine");
                }
            }
            Err(e) => {
                if self.failure.as_ref() != Some(&e) {
                    eprintln!("telemetry: not started: {e}");
                }
                self.failure = Some(e);
            }
        }
    }
}
