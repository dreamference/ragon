//! The web home of a Windows node, `web` beside the service's state folder (`ProgramData\Ragon\web`):
//! `ragon web --node-home` runs in it, so Admin writes the node's air gap and role there. The service
//! and the parts it starts run as an account whose own profile holds neither (tracker #2985).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The web home and the home folder of the service's own account, once [`enter`]ed.
static ENTERED: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();

/// The web home of the node whose service keeps its state in `state_dir`.
pub fn web_home(state_dir: &Path) -> PathBuf {
    state_dir.parent().unwrap_or(state_dir).join("web")
}

/// Once, at the start of a Windows node's service: from here on the service and its parts read the
/// node's settings. `own_home` is the home folder of the account the service runs as.
pub fn enter(state_dir: &Path, own_home: Option<PathBuf>) {
    let web = web_home(state_dir);
    crate::telemetry::use_node_config(state_dir);
    let _ = ENTERED.set((web.clone(), own_home.unwrap_or(web)));
}

/// The variables that make `dir` the home folder of a process and `home` what `HOME` names. On Windows
/// `USERPROFILE` is the home folder, and where `HOME` names another one the air gap set there holds too,
/// the strictest of both (`ragon_airgapped::with_old_home`).
pub fn environment(dir: &Path, home: &Path, windows: bool) -> Vec<(&'static str, PathBuf)> {
    let mut variables = vec![("HOME", home.to_path_buf()), ("CODEX_HOME", dir.join(".ragon"))];
    if windows {
        variables.push(("USERPROFILE", dir.to_path_buf()));
    }
    variables
}

/// The variables every part of the node is started with, so that it reads what the service reads;
/// none before [`enter`], as on a Mac. `HOME` keeps naming the account's own profile: git and the like
/// find their files where they did, and a stricter air gap set there still holds.
pub fn for_parts() -> Vec<(&'static str, PathBuf)> {
    ENTERED.get().map_or_else(Vec::new, |(web, own)| environment(web, own, true))
}
