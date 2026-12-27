//! The network of the Windows sandbox's offline account (tracker #2824).
//!
//! All sessions, all `CODEX_HOME`s and all users of a PC share one offline account, and its firewall
//! rules and network filters are the account's, not a command's. A setup that opens a proxy's port or
//! local binding therefore opened it for an air-gapped command that was still running too.
//!
//! What the filters are is written down once for the machine, where only an administrator can write
//! (`Machine::read`). A setup that opens the network while a command of the offline account runs is
//! refused, and says which program it waits for. An air-gapped command that starts makes sure of a
//! closed network: when the machine's record says anything else, it drops its home's setup marker, so
//! that the setup runs again and closes the network before the command starts.
//!
//! The two cannot pass each other. The setup writes "changing" and then looks for a starting command;
//! the command says that it is starting (`Machine` `starting`) and then reads the record. One of them
//! always sees the other. The command keeps saying so until its runner is a process of the account,
//! which the setup, run by an administrator, finds in the machine's process list.
//!
//! Not told apart: an offline command that is not air-gapped holds the network closed as well, since
//! nothing at hand says which kind a process is.

use std::io;
use std::path::Path;

use serde::Deserialize;
use serde::Serialize;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::Starting;
#[cfg(windows)]
pub use windows::forget;
#[cfg(windows)]
pub use windows::passwords_made;
#[cfg(windows)]
pub use windows::recorded;
#[cfg(windows)]
pub use windows::setup_begins;
#[cfg(windows)]
pub use windows::setup_done;
#[cfg(windows)]
pub use windows::start_airgapped;

/// What the offline account may reach on this machine.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Network {
    pub proxy_ports: Vec<u16>,
    pub allow_local_binding: bool,
}

impl Network {
    /// Whether nothing on this machine can be reached.
    pub fn closed(&self) -> bool {
        self.proxy_ports.is_empty() && !self.allow_local_binding
    }
}

/// The record while a setup is at work; one that never finished leaves it.
const CHANGING: &str = "changing";

/// A process of the offline account.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Running {
    pub name: String,
    pub pid: u32,
}

/// What a setup asks this machine. An answer that cannot be had is an error, never a "no".
pub trait Machine {
    /// The record as it was written, or `None` where there is none.
    fn read(&self) -> io::Result<Option<String>>;
    fn write(&self, record: &str) -> io::Result<()>;
    /// Whether an air-gapped command is starting just now.
    fn starting(&self) -> io::Result<bool>;
    /// The processes of the offline account.
    fn running(&self) -> io::Result<Vec<Running>>;
}

/// What the last setup on this machine wrote down. A part that is not known is `None`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Recorded {
    /// The network it left; `None` too while another setup is at work.
    pub network: Option<Network>,
    /// The [`digest`] of the passwords file it made.
    pub passwords: Option<String>,
}

/// The SHA-256 of a file's text, in hexadecimal digits.
pub fn digest(text: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(text).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What a record says; `None` for one that says nothing certain.
fn network(record: Option<&str>) -> Option<Network> {
    serde_json::from_str(record?).ok()
}

/// Before a setup touches the offline account's network. Refuses to open it for a running command.
/// The caller holds the machine's setup lock until after [`done`].
pub fn begins(machine: &impl Machine, wanted: &Network) -> io::Result<()> {
    let record = machine.read()?;
    let before = network(record.as_deref());
    if wanted.closed() {
        // Filters that are closed already stay closed throughout.
        return if before.is_some_and(|now| now.closed()) { Ok(()) } else { machine.write(CHANGING) };
    }
    machine.write(CHANGING)?;
    // An air-gapped command does not start on an open network, so none can be running on one.
    if before.as_ref().is_some_and(|now| !now.closed()) {
        return Ok(());
    }
    let refused = match machine.starting() {
        Ok(true) => Some("an air-gapped command is just starting".to_string()),
        Ok(false) => match machine.running() {
            Ok(running) => running.first().map(|first| {
                let more = match running.len() - 1 {
                    0 => String::new(),
                    more => format!(" and {more} more"),
                };
                format!("a sandboxed command without network is still running: {} (process {}){more}", first.name, first.pid)
            }),
            Err(err) => Some(format!("whether a sandboxed command still runs cannot be told: {err}")),
        },
        Err(err) => Some(format!("whether an air-gapped command is starting cannot be told: {err}")),
    };
    let Some(why) = refused else { return Ok(()) };
    // The filters are as they were. Where even this cannot be written, "changing" stays, and the next
    // air-gapped command has them set again.
    if let Some(before) = before {
        let _ = done(machine, &before);
    }
    Err(io::Error::other(format!(
        "the sandbox's network was not opened: {why}. All sandboxed commands on this PC share one network \
         setting, and that command would get the proxy or local connections too. Let it finish or end it, then try again."
    )))
}

/// After the filters are in place: writes down what they are.
pub fn done(machine: &impl Machine, network: &Network) -> io::Result<()> {
    machine.write(&serde_json::to_string(network)?)
}

/// For an air-gapped command that has said it is starting. When the machine's network is not known to
/// be closed, the home's setup marker goes, and the setup that must then run closes it.
pub fn ensure_closed(record: io::Result<Option<String>>, marker: &Path) -> io::Result<()> {
    if matches!(&record, Ok(record) if network(record.as_deref()).is_some_and(|now| now.closed())) {
        return Ok(());
    }
    match std::fs::remove_file(marker) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(io::Error::new(
            err.kind(),
            format!("the air-gapped command was not started: the sandbox's network may be open, and its setup cannot be renewed: {}: {err}", marker.display()),
        )),
        _ => Ok(()),
    }
}
