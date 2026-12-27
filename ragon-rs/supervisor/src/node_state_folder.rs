//! The state folder of this machine's node, for whoever reads what its supervisor writes there
//! (`sidecars-state.json`). `--state-dir` gives it any name; `node` is only the usual one, and beside a
//! service with another folder it may be another service's (tracker #2182, #4320, #4392).
//! dreamference/chat/node_state_folder.py has the same rule; both run ../../vectors/node-state-folder.json.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::followed_primary::{Installed, installed_now};
use crate::installed_node::Unsure;
use crate::sidecar::STATE_DIR_VAR;

/// Names the folder with the node's data: that of the state folder.
pub const NODE_DIR_VAR: &str = "RAGON_NODE_DIR";
/// The state folder's name without `--state-dir`.
pub const USUAL: &str = "node";

fn folder(value: Option<OsString>) -> Option<PathBuf> {
    value.filter(|dir| !dir.is_empty()).map(PathBuf::from)
}

/// The state folder that the supervisor named to this program; one from before 0.9.12 names none.
pub fn named() -> Option<PathBuf> {
    folder(std::env::var_os(STATE_DIR_VAR))
}

/// The state folder of the node with its data in `root`: the one that is `named`, else that of the
/// installed service. `supervised`: the supervisor of that data started this program, so a service with
/// its folder elsewhere is another one. A person's command means the one service of the machine, wherever
/// its folder is.
///
/// # Errors
/// It is not known which service it is.
pub fn judge(root: &Path, named: Option<PathBuf>, supervised: bool, installed: impl FnOnce() -> Installed) -> Result<PathBuf, Unsure> {
    if let Some(state) = named {
        return Ok(state);
    }
    match installed() {
        Ok(Some(places)) if !supervised => Ok(places.state),
        installed => in_root(root, installed),
    }
}

/// The folder of the one `installed` service that is in `root`, whatever its name. Where all of them are
/// known and none is there, the supervisor is no installed service, and has the folder of the usual name.
///
/// # Errors
/// Two services are in `root`, or not all of them are known: one may be another's folder.
pub fn in_root(root: &Path, installed: Installed) -> Result<PathBuf, Unsure> {
    let (nodes, unsure) = match installed {
        Ok(places) => (places.into_iter().map(|places| places.state).collect(), None),
        Err(Unsure::Several { reason, nodes: Some(nodes) }) => {
            (nodes.iter().map(|node| node.state.clone()).collect::<Vec<_>>(), Some(Unsure::Several { reason, nodes: Some(nodes) }))
        }
        Err(unsure) => return Err(unsure),
    };
    let mut there = nodes.into_iter().filter(|state| state.parent() == Some(root));
    match (there.next(), there.next(), unsure) {
        (Some(_), Some(_), Some(unsure)) => Err(unsure),
        (Some(state), ..) => Ok(state),
        (None, ..) => Ok(root.join(USUAL)),
    }
}

/// That of this machine's node, for a command that a person or the node itself started.
///
/// # Errors
/// As [`judge`].
pub fn here() -> Result<PathBuf, Unsure> {
    let given = folder(std::env::var_os(NODE_DIR_VAR));
    let supervised = given.is_some();
    let usual = crate::cli::default_state_dir();
    let root = given.unwrap_or_else(|| usual.parent().unwrap_or(&usual).to_path_buf());
    judge(&root, named(), supervised, installed_now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::followed_primary::Places;
    use crate::installed_node::{Closed, Service, among_guarded};
    use crate::json::{self, Value};

    #[test]
    fn the_rule_of_the_python_side_and_this_one_are_the_same() {
        let vectors = json::parse(include_str!("../../vectors/node-state-folder.json")).unwrap();
        let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(String::from);
        let (root, rescue) = (PathBuf::from(text(&vectors, "root").unwrap()), text(&vectors, "rescue").unwrap());
        let cases = vectors.get("cases").and_then(Value::as_array).unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let services: Vec<Service> = case.get("services").and_then(Value::as_array).unwrap().iter().map(|service| {
                let [name, line] = &service.as_array().unwrap()[..] else { panic!("a name and a line") };
                let closed = || Closed { reason: "closed".into(), display: Err("closed".into()) };
                (name.as_str().unwrap().to_string(), line.as_str().map(String::from).ok_or_else(closed))
            }).collect();
            let installed = || among_guarded(&rescue, &services).map(|node| node.map(|node| Places::only(&node.state)));
            let named = folder(text(case, "named").map(OsString::from));
            let found = judge(&root, named, case.get("supervised").unwrap().truthy(), installed);
            assert_eq!(found.ok(), text(case, "folder").map(PathBuf::from), "{:?}", text(case, "name"));
        }
    }
}
