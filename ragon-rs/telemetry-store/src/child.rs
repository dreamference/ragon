//! The owner's side: starts the store, watches it and stops it. No method waits for the child or for a
//! disk, so the watchdog's thread can call them, and none needs an async runtime.

use std::io;
use std::path::Path;
use std::process::ExitStatus;
use std::time::Duration;

/// Where the child is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Started, and has not said [`crate::READY`].
    Starting,
    Ready,
    /// Asked to stop, or ended by force, and not yet reaped.
    Stopping,
    /// Reaped: only now may another one be started.
    Ended(ExitStatus),
}

/// One store process. Dropping it ends the leash, so the store stops by itself.
pub struct Child {}

impl Child {
    /// Starts `program telemetry-store --dir DIR` and returns at once.
    pub fn spawn(_program: &Path, _dir: &Path) -> io::Result<Child> {
        todo!("the child")
    }

    /// Looks, and reaps a child that has ended. One that has had its grace is ended by force here.
    pub fn poll(&mut self) -> State {
        todo!("the child")
    }

    /// Asks a ready child to stop and gives it `grace`; one that is still starting is ended at once.
    /// Returns at once: go on with [`Child::poll`] until [`State::Ended`].
    pub fn stop(&mut self, _grace: Duration) {
        todo!("the child")
    }
}
