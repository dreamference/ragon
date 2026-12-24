//! A paired node serves only its primary, on a node without Python (FRONTDOOR R35, R36, R58, R59).
//!
//! The rule, the code and the sentence are the Linux node's (dreamference/node/node_primary_only.py
//! `NodePrimaryOnly.on`, dreamference/vllm_server/model_gate_service.py `PRIMARY_ONLY`): a node is
//! paired when it follows a primary and holds the certificate of its cluster. One that was paired
//! before 0.9.12 has no certificate and stays as it is until it gets one (R57).
//!
//! The pin and the certificate of an installed node are its service's own, and no other account may
//! read them. So the service says in a file of its state folder that every account may read
//! ([`FACT_FILE`]) whom it serves alone, and a program of another account asks [`published`].

use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use ragon_supervisor::json::{self, Value};
use ragon_supervisor::private_file;

use crate::cluster_certificate::{NODE_FILE, TRUST_FILE, directory};
use crate::primary_pin::{self, Pin, is_node_id};

pub const PRIMARY_ONLY_CODE: &str = "primary_only";
/// What another machine is told; `{primary}` is the primary's name.
pub const PRIMARY_ONLY: &str = "This machine is a node of a Ragon cluster and serves only its primary, {primary}. \
    Use {primary} instead: update Ragon on this computer, or set its address to that of {primary}.";
/// The public file in the service's state folder: `{"primary": "<node id>"}`, an empty id when the
/// pin does not say which, null while the node is not paired. It holds no secret; the node
/// announces the same id on the network.
pub const FACT_FILE: &str = "follows.json";
const FACT_KEY: &str = "primary";
/// The name of a primary whose pin holds no id, or cannot be read.
const UNNAMED: &str = "the primary";
const SHORT_ID: usize = 8;

/// Whether the node whose account's home is `home` holds a cluster certificate.
pub fn certified(home: &Path) -> bool {
    let folder = directory(home);
    [NODE_FILE, TRUST_FILE].iter().all(|name| folder.join(name).is_file())
}

/// The id of the primary this node serves alone, empty when its pin holds none, or why the pin does
/// not say; None while the node is not paired. Only a file that is missing means that: one that is
/// damaged or may not be read opens nothing.
pub fn primary(home: &Path) -> Option<Result<String, String>> {
    let pin = Pin::read(&primary_pin::path(home)).transpose()?;
    let folder = directory(home);
    let missing = |name: &str| match fs::metadata(folder.join(name)) {
        Ok(found) => !found.is_file(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    };
    let certified = ![NODE_FILE, TRUST_FILE].into_iter().any(missing);
    certified.then(|| pin.map(|pin| pin.primary))
}

/// The name of the primary this node serves alone; None while the node is not paired ([`primary`]).
pub fn paired(home: &Path) -> Option<String> {
    primary(home).map(|id| match id.unwrap_or_default().get(..SHORT_ID) {
        Some(short) => format!("node-{short}"),
        None => UNNAMED.to_string(),
    })
}

/// Held by the service while it changes the pairing and says so, and while it looks at the pairing
/// and says it: what a look found before a change is never said after it.
pub(crate) fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Says in `state` what is so now of the node whose account's home is `home`. Called in one's
/// [`turn`]. A paired node whose file cannot be replaced empties it: a damaged one closes too, and
/// it takes no space on the disk.
///
/// # Errors
/// As [`publish`].
pub(crate) fn tell(home: &Path, state: &Path) -> Result<(), String> {
    let primary = primary(home);
    publish(state, primary.as_ref()).inspect_err(|_| {
        if primary.is_some() {
            let _ = fs::File::create(state.join(FACT_FILE));
        }
    })
}

/// Says in the service's state folder `state` which primary the node serves alone: what [`primary`]
/// answered. It is written also while the node is not paired, so that a file that may not be read
/// never stands for that. A file that says it already is left alone.
///
/// # Errors
/// The file could not be written.
pub fn publish(state: &Path, primary: Option<&Result<String, String>>) -> Result<(), String> {
    let id = primary.map(|id| id.as_deref().unwrap_or_default());
    let text = object([(FACT_KEY, Value::opt_str(id))]).to_json();
    let file = state.join(FACT_FILE);
    if fs::read_to_string(&file).is_ok_and(|held| held == text) {
        return Ok(());
    }
    private_file::write_public(&file, text.as_bytes()).map_err(|error| format!("{} could not be written: {error}", file.display()))
}

/// [`primary`] of the node whose service has the state folder `state`, as the service said it last
/// ([`publish`]). Only a file that is missing, or that says so, means a node that is not paired.
pub fn published(state: &Path) -> Option<Result<String, String>> {
    let file = state.join(FACT_FILE);
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => return Some(Err(format!("{}, which names its primary, cannot be read: {error}", file.display()))),
    };
    let said = json::parse(&text).ok().and_then(|said| said.get(FACT_KEY).cloned());
    match said {
        Some(Value::Null) => None,
        Some(Value::String(id)) if id.is_empty() || is_node_id(&id) => Some(Ok(id)),
        _ => Some(Err(format!("{}, which names its primary, is damaged", file.display()))),
    }
}

/// The body of the refusal, in the shape both kinds of client show.
pub fn refusal(primary: &str) -> Value {
    let error = [
        ("message", Value::str(PRIMARY_ONLY.replace("{primary}", primary))),
        ("type", Value::str("permission_error")),
        ("code", Value::str(PRIMARY_ONLY_CODE)),
        ("param", Value::Null),
    ];
    object([("type", Value::str("error")), ("error", object(error))])
}

pub(crate) fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(fields.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

/// Whether a caller is on this machine: from loopback, or from the address it called.
pub fn own_machine(peer: IpAddr, local: IpAddr) -> bool {
    let (peer, local) = (peer.to_canonical(), local.to_canonical());
    peer.is_loopback() || peer == local
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caller_on_this_machine_is_told_from_every_other() {
        let own = |peer: &str, local: &str| own_machine(peer.parse().unwrap(), local.parse().unwrap());
        assert!(own("127.0.0.1", "127.0.0.1"));
        assert!(own("192.0.2.7", "192.0.2.7"), "this machine by its own address");
        assert!(own("::ffff:127.0.0.1", "::ffff:127.0.0.1"));
        assert!(!own("192.0.2.8", "192.0.2.7"));
        assert!(!own("192.0.2.8", "127.0.0.1"));
    }

    #[test]
    fn the_refusal_names_the_primary() {
        let text = refusal("node-22222222").to_json();
        assert_eq!(text.matches("node-22222222").count(), 3, "{text}");
        assert!(text.contains(r#""code":"primary_only""#) || text.contains(r#""code": "primary_only""#), "{text}");
        assert!(!text.contains("{primary}"));
    }
}
