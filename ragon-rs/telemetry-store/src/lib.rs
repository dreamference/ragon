//! The local telemetry store (specs/DREAMFERENCE_OBSERVABILITY.md O1, §3): a receiver of OTLP JSON records
//! on private local endpoints, a bounded queue, and a writer of OTLP JSON-lines files.
//!
//! It is a process of its own, a child of the program that owns the switch, because a thread that waits
//! for a dead disk cannot be stopped and a process can. The contract with that program:
//!
//! - `telemetry-store --dir DIR`. It reads no `config.toml`: that it was started is the switch.
//! - The end of its standard input means "stop cleanly", and so does SIGTERM.
//! - On its standard output comes the line [`READY`] once every endpoint listens, and before anything is
//!   taken from a peer, stored or removed; then what was stored, as OTLP lines. What nobody takes in time is
//!   only stored.
//! - On its standard error comes one line for each fault.
//! - It ends with one of [`exit`].
//!
//! Each part has its own file: the receiver, [`Queue`], [`FileWriter`] and, on the owner's side, [`Child`]
//! and [`Keeper`]. The records and their encoding are those of [`ragon_log::telemetry`].

mod child;
mod counters;
mod endpoint;
mod files;
mod keeper;
mod queue;
mod receiver;
mod tell;

pub use child::{Child, State};
#[cfg(unix)]
#[doc(hidden)]
pub use endpoint::peer_allowed;
pub use files::FileWriter;
pub use keeper::{Keeper, WHILE_IT_STOPS};
pub use queue::{Batch, Full, Queue};
pub use ragon_log::telemetry::Limits;

use std::ffi::OsString;
use std::fmt::Display;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::LazyLock;
use tell::Teller;

/// The name of the hidden subcommand of the two host programs.
pub const COMMAND: &str = "telemetry-store";
/// The first line on the standard output: every endpoint listens.
pub const READY: &str = "ready";

/// How the store ends.
pub mod exit {
    /// A clean stop: what had arrived is stored.
    pub const STOPPED: i32 = 0;
    /// It was started with other arguments than the contract's.
    pub const USAGE: i32 = 2;
    /// Another store holds the folder.
    pub const LOCKED: i32 = 3;
    /// An endpoint cannot be had; none is left behind.
    pub const ENDPOINT: i32 = 4;
    /// The folder is not private, or its files cannot be opened.
    pub const FOLDER: i32 = 5;
}

/// What one life of the store is given.
#[derive(Clone, Debug)]
pub struct Config {
    /// The endpoints, the lock, the counters and, in `otlp/`, the records.
    pub dir: PathBuf,
    pub limits: Limits,
    /// Whether root may write to the `engine` endpoint: the engine of a Linux node is root in its container.
    /// Elsewhere it never may.
    pub engine_peer_root: bool,
}

/// The hidden subcommand after its name: `--dir DIR` and nothing else.
pub fn main(mut args: impl Iterator<Item = OsString>) -> i32 {
    let dir = match (args.next(), args.next(), args.next()) {
        (Some(flag), Some(dir), None) if flag == "--dir" => PathBuf::from(dir),
        _ => {
            fault("the arguments are --dir DIR");
            FAULTS.finish();
            return exit::USAGE;
        }
    };
    run(Config {
        dir,
        limits: Limits::default(),
        engine_peer_root: cfg!(target_os = "linux"),
    })
}

/// The child's whole life. Returns one of [`exit`]; the caller ends the process with it.
pub fn run(config: Config) -> i32 {
    run_on(config, io::stdin(), io::stdout())
}

/// [`run`] on other streams than the standard ones: `leash`, whose end stops the store, and `owner`, who is
/// told what the standard output would say.
pub fn run_on(
    config: Config,
    leash: impl Read + Send + 'static,
    owner: impl Write + Send + 'static,
) -> i32 {
    let code = receiver::serve(config, leash, owner);
    FAULTS.finish();
    code
}

/// The lines for the standard error: room for some that name two paths of 4 KiB.
static FAULTS: LazyLock<Teller> = LazyLock::new(|| Teller::new(io::stderr(), 32 * 1024));

/// One line for the owner. It may be gone or read nothing, and the store still runs and ends as it should.
fn fault(what: impl Display) {
    FAULTS.tell(format!("{COMMAND}: {what}"));
}
