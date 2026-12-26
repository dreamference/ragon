//! A paired node serves only its primary, on a node without Python (FRONTDOOR R35, R36, R58, R59).
//!
//! The rule, the code and the sentence are the Linux node's (dreamference/node/node_primary_only.py
//! `NodePrimaryOnly.on`, dreamference/vllm_server/model_gate_service.py `PRIMARY_ONLY`): a node is
//! paired when it follows a primary and holds the certificate of its cluster. One that was paired
//! before 0.9.12 has no certificate and stays as it is until it gets one (R57).
//!
//! The pin and the certificate of an installed node are its service's own, and no other account may
//! read them. So the service says in a file that every account may read ([`FACT_FILE`]) whom it
//! serves alone, and a program of another account asks [`published`].

use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

pub use ragon_supervisor::followed_primary::{FACT_FILE, LOOKUP, Places, Said, said};
use ragon_supervisor::followed_primary::{FACT_KEY, said_in};
use ragon_supervisor::json::Value;
use ragon_supervisor::private_file;

use crate::cluster_certificate::{NODE_FILE, TRUST_FILE, directory};
use crate::primary_pin::{self, Pin};

pub const PRIMARY_ONLY_CODE: &str = "primary_only";
/// What another machine is told; `{primary}` is the primary's name.
pub const PRIMARY_ONLY: &str = "This machine is a node of a Ragon cluster and serves only its primary, {primary}. \
    Use {primary} instead: update Ragon on this computer, or set its address to that of {primary}.";

/// Whether every account of this machine may go through all folders down to `folder`. Windows lets
/// everybody pass by default, so only the file's own list counts there.
fn every_account_reaches(folder: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let passes = |at: &Path| fs::metadata(at).is_ok_and(|found| found.permissions().mode() & 0o001 != 0);
        folder.canonicalize().is_ok_and(|folder| folder.ancestors().all(passes))
    }
    #[cfg(not(unix))]
    {
        let _ = folder;
        true
    }
}
/// The name of a primary whose pin holds no id, or cannot be read.
const UNNAMED: &str = "the primary";
const SHORT_ID: usize = 8;

/// Whether the node whose account's home is `home` holds a cluster certificate.
pub fn certified(home: &Path) -> bool {
    let folder = directory(home);
    [NODE_FILE, TRUST_FILE].iter().all(|name| folder.join(name).is_file())
}

/// A pairing closed this machine until it explicitly leaves. A read error cannot reopen it.
pub fn pairing_kept(home: &Path) -> bool {
    match fs::metadata(directory(home).join("paired")) {
        Ok(_) => true,
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

/// The id of the primary this node serves alone, empty when its pin holds none, or why the pin does
/// not say; None while the node is not paired. Only a file that is missing means that: one that is
/// damaged or may not be read opens nothing.
pub fn primary(home: &Path) -> Option<Result<String, String>> {
    let pin = Pin::read(&primary_pin::path(home)).transpose();
    if pairing_kept(home) {
        return Some(pin.map_or_else(|| Ok(String::new()), |result| result.map(|pin| pin.primary)));
    }
    let pin = pin?;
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

/// Says in `places` what is so now of the node whose account's home is `home`. Called in one's
/// [`turn`]. A paired node whose file cannot be replaced empties it: a damaged one closes too, and
/// it takes no space on the disk.
///
/// # Errors
/// As [`publish`].
pub(crate) fn tell(home: &Path, places: &Places) -> Result<(), String> {
    let primary = primary(home);
    publish(places, primary.as_ref()).inspect_err(|_| {
        if primary.is_some() {
            places.files().filter(|file| matches!(said_in(file), Said::Nobody | Said::Nothing)).for_each(|file| drop(fs::File::create(file)));
        }
    })
}

/// Says in `places` which primary the node serves alone: what [`primary`] answered. It is written
/// also while the node is not paired, so that a file that may not be read never stands for that. A
/// file that says it already is left alone.
///
/// # Errors
/// The state folder's file could not be written, or the other one could not while some account needs
/// it because it cannot reach the state folder.
pub fn publish(places: &Places, primary: Option<&Result<String, String>>) -> Result<(), String> {
    let id = primary.map(|id| id.as_deref().unwrap_or_default());
    let text = object([(FACT_KEY, Value::opt_str(id))]).to_json();
    let write = |folder: &Path| {
        let file = folder.join(FACT_FILE);
        if fs::read_to_string(&file).is_ok_and(|held| held == text) {
            return Ok(());
        }
        private_file::write_public(&file, text.as_bytes()).map_err(|error| format!("{} could not be written: {error}", file.display()))
    };
    let common = places.common.as_deref().map_or(Ok(()), write);
    write(&places.state)?;
    if every_account_reaches(&places.state) { Ok(()) } else { common }
}

/// [`primary`] of the node whose service says it in `places` ([`said`]). A service that has said nothing
/// is taken for one of a node that is not paired; who may not guess asks [`said`].
pub fn published(places: &Places) -> Option<Result<String, String>> {
    match said(places) {
        Said::Primary(id) => Some(Ok(id)),
        Said::Nobody | Said::Nothing => None,
        Said::Unreadable(reason) => Some(Err(reason)),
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

    /// Tracker #1744: a Mac whose `ragon update` replaced the client and not the node. Another account
    /// does not reach the service's folder, and the old service wrote nothing beside the node's id.
    #[cfg(unix)]
    #[test]
    fn a_mac_whose_service_is_older_than_the_client_follows_nobody() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = std::env::temp_dir().join(format!("ragon-older-service-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (state, common, prefix) = (root.join("node"), root.join("common"), root.join("lib"));
        for folder in [&state, &common, &prefix.join("bin")] {
            fs::create_dir_all(folder).unwrap();
        }
        let places = Places { state: state.clone(), common: Some(common.clone()), program: None };
        let reads = |places: &Places, mode| {
            fs::set_permissions(&state, fs::Permissions::from_mode(mode)).unwrap();
            let (closed, said) = (fs::read_dir(&state).is_err(), said(places));
            fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
            // An administrator reaches every folder.
            (closed || mode != 0).then_some(said)
        };
        let run = places.clone().run_by(&prefix.join("bin/ragon"));
        assert_eq!(reads(&run, 0o700), Some(Said::Nothing), "nothing says which release it is");
        for (release, nobody) in [("0.9.11", true), ("0.9.12", false)] {
            let _ = fs::remove_file(prefix.join("engine"));
            symlink(format!("engine-{release}"), prefix.join("engine")).unwrap();
            assert_eq!(reads(&run, 0o700) == Some(Said::Nobody), nobody, "{release}");
            assert!(reads(&run, 0).is_none_or(|said| (said == Said::Nobody) == nobody), "{release}, out of reach");
            assert_ne!(reads(&places, 0o700), Some(Said::Nobody), "its program is not known");
        }
        // One that was paired and went back to the older release still says whom it follows.
        symlink("engine-0.9.11", root.join("again")).unwrap();
        fs::rename(root.join("again"), prefix.join("engine")).unwrap();
        publish(&run, Some(&Ok("node-7c1e0c7a".into()))).unwrap();
        for mode in [0o700, 0] {
            assert!(reads(&run, mode).is_none_or(|said| said == Said::Primary("node-7c1e0c7a".into())), "{mode:o}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_refusal_names_the_primary() {
        let text = refusal("node-22222222").to_json();
        assert_eq!(text.matches("node-22222222").count(), 3, "{text}");
        assert!(text.contains(r#""code":"primary_only""#) || text.contains(r#""code": "primary_only""#), "{text}");
        assert!(!text.contains("{primary}"));
    }
}
