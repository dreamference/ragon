//! The web home of a Windows node, `web` beside the service's state folder (`ProgramData\Ragon\web`):
//! `ragon web --node-home` runs in it, so Admin writes the node's air gap and role there. The service
//! and the parts it starts run as an account whose own profile holds neither (tracker #2985).

use std::path::{Path, PathBuf};

/// The web home of the node whose service keeps its state in `state_dir`.
pub fn web_home(state_dir: &Path) -> PathBuf {
    state_dir.parent().unwrap_or(state_dir).join("web")
}

/// Once, at the start of a Windows node's service: from here on the service and its parts read the
/// node's settings. `own_home` is the home folder of the account the service runs as.
pub fn enter(state_dir: &Path, own_home: Option<PathBuf>) {
    let _ = own_home;
    crate::telemetry::use_node_config(state_dir);
}

/// The variables every part of the node is started with, so that it reads what the service reads;
/// none before [`enter`], as on a Mac.
pub fn for_parts() -> Vec<(&'static str, PathBuf)> {
    Vec::new()
}
