//! Whom this machine follows, as the service of its installed node says it to every account.
//!
//! The service of a Mac or Windows node has an account of its own and keeps the pin itself, so no
//! person's home names the primary. It says in a file that every account may read ([`FACT_FILE`]) whom it
//! serves alone (`publish` in ragon_remote_node::primary_only). Every program that has to know the
//! primary asks [`service_primary`]: the launcher, and `ragon-search`, `ragon-automations` and
//! `ragon-automations-serve`, which a person or the system may start without it.
//!
//! It is in this crate because those small programs share it, and the crates above it bring a web
//! server or the certificates' cryptography.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::installed_node::{self, FoundNode, Unsure};
use crate::json::{self, Value};

/// The public file in the service's [`Places`]: `{"primary": "<node id>"}`, an empty id when the
/// pin does not say which, null while the node is not paired. It holds no secret; the node
/// announces the same id on the network.
pub const FACT_FILE: &str = crate::macos_launchd::FACT_FILE;
/// The one field of [`FACT_FILE`].
pub const FACT_KEY: &str = "primary";
/// How long a program may go by what it found out about which node is installed here.
pub const LOOKUP: Duration = Duration::from_secs(5);

/// Where the service says it ([`FACT_FILE`]). The first folder decides wherever an account reaches
/// it. The administrator may have put it below a folder that only the service enters; a reader
/// cannot tell what it says then, so the service says it in the second one too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Places {
    /// The service's state folder.
    pub state: PathBuf,
    /// A folder that every account reaches, where the system has one.
    pub common: Option<PathBuf>,
    /// The program that the service runs, when it is known.
    pub program: Option<PathBuf>,
}

impl Places {
    /// Those of the installed service with the state folder `state`.
    pub fn installed(state: &Path) -> Places {
        let common = cfg!(target_os = "macos").then(|| PathBuf::from(crate::macos_launchd::COMMON_DIR));
        Places { state: state.into(), common, program: None }
    }

    /// The state folder alone.
    pub fn only(state: &Path) -> Places {
        Places { state: state.into(), common: None, program: None }
    }

    /// The same, of a service that runs `program`.
    pub fn run_by(self, program: &Path) -> Places {
        Places { program: Some(program.into()), ..self }
    }

    /// Whether the service is one of a release that kept no pin and wrote no [`FACT_FILE`]: such a node
    /// follows nobody, and no pairing goes through its service. `ragon update` replaces the client first,
    /// so the new client may meet it, for good when the node's own update failed.
    fn never_paired(&self) -> bool {
        self.program.as_deref().and_then(release_of).is_some_and(|release| before(&release, FIRST_TO_SAY))
            && !pin_path(&self.state).exists()
    }

    /// Those of `node`, one of several on this machine: they all write the common folder's file, so it
    /// says nothing of this one.
    pub fn of_several(node: &FoundNode) -> Places {
        Places::only(&node.state).run_by(&node.program)
    }

    /// The files in which the service says it.
    pub fn files(&self) -> impl Iterator<Item = PathBuf> {
        [Some(&self.state), self.common.as_ref()].into_iter().flatten().map(|folder| folder.join(FACT_FILE))
    }
}

/// The first release whose service keeps the pin and writes [`FACT_FILE`], when it starts and before it
/// is paired.
const FIRST_TO_SAY: [u32; 3] = [0, 9, 12];

/// The release of an installed node that runs `program`, from what its installer left beside it for every
/// account: on a Mac the link `engine` to `engine-<release>`, on Windows the record `node-install`.
fn release_of(program: &Path) -> Option<String> {
    let folder = program.parent()?.parent()?;
    if let Ok(engine) = fs::read_link(folder.join("engine")) {
        return Some(engine.file_name()?.to_str()?.strip_prefix("engine-")?.to_string());
    }
    let record = fs::read_to_string(folder.parent()?.join("node-install")).ok()?;
    record.lines().find_map(|line| line.trim().strip_prefix("tag=")).map(|tag| tag.trim().trim_start_matches('v').to_string())
}

/// Whether `release` is older than `first`, whose candidates count as `first`. Not for one that is no
/// release's number.
fn before(release: &str, first: [u32; 3]) -> bool {
    let mut parts = release.split(['.', '-']).map(|part| part.parse::<u32>().ok());
    let mut next = || parts.next().flatten();
    matches!((next(), next(), next()), (Some(major), Some(minor), Some(patch)) if [major, minor, patch] < first)
}

/// The pin of a node's primary, in the settings of the account that keeps it.
pub const PIN_FILE: &str = "primary-jwt.pub.pem";
/// The longest node id.
pub const NODE_ID_MAX: usize = 64;

/// Where the pin of the account whose home is `home` is kept.
pub fn pin_path(home: &Path) -> PathBuf {
    home.join(".config").join("dreamference").join(PIN_FILE)
}

/// Whether `id` can be a node's id.
pub fn is_node_id(id: &str) -> bool {
    id.len() <= NODE_ID_MAX
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// What a node's service says of its pairing (`publish` in ragon_remote_node::primary_only), as one
/// read of its file finds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// The id of its primary; empty when the service itself cannot tell it.
    Primary(String),
    /// The node is not paired, or its service is of a release that could not be.
    Nobody,
    /// Nothing yet: the service was not started since it was installed or updated.
    Nothing,
    /// The file is damaged or out of this account's reach, for this reason.
    Unreadable(String),
}

/// What the service says in `places`, as it said it last:
///
/// - The state folder is reached: its file decides.
/// - The state folder is not reached, which says nothing about the node: the common folder's file
///   decides. When that one is missing too it is not known: the service writes it whether the node is
///   paired or not.
///
/// Where a file is missing and the service is of a release from before it, the node is not paired. A new
/// service that started in between was not paired either when the file was looked for.
///
/// Who asks decides from this answer alone, for a second look at the disk may find what the service
/// said in between.
pub fn said(places: &Places) -> Said {
    let file = places.state.join(FACT_FILE);
    let unreached = fs::symlink_metadata(&file).is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied);
    let Some(common) = places.common.as_ref().filter(|_| unreached) else {
        return match said_in(&file) {
            Said::Nothing if places.never_paired() => Said::Nobody,
            known => known,
        };
    };
    let common = common.join(FACT_FILE);
    let reason = match said_in(&common) {
        Said::Nothing if places.never_paired() => return Said::Nobody,
        Said::Nothing => format!("{} is missing", common.display()),
        Said::Unreadable(reason) => reason,
        known => return known,
    };
    Said::Unreadable(format!("this account cannot reach {}, and {reason}; run Ragon's installer for this node once more, it makes a folder that every account reaches", file.display()))
}

/// What one file says.
pub fn said_in(file: &Path) -> Said {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Said::Nothing,
        Err(error) => return Said::Unreadable(format!("{}, which names its primary, cannot be read: {error}", file.display())),
    };
    let said = json::parse(&text).ok().and_then(|said| said.get(FACT_KEY).cloned());
    match said {
        Some(Value::Null) => Said::Nobody,
        Some(Value::String(id)) if id.is_empty() || is_node_id(&id) => Said::Primary(id),
        _ => Said::Unreadable(format!("{}, which names its primary, is damaged", file.display())),
    }
}

/// Where the service of the installed node says whom it follows, when it has an account of its own;
/// None without one, or why it cannot be found out.
pub type Installed = Result<Option<Places>, Unsure>;

/// [`Installed`] of this machine, looked up again after [`LOOKUP`]: a node may be installed while this
/// program runs.
pub fn installed_now() -> Installed {
    static LAST: Mutex<Option<(Instant, Installed)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    match last.as_ref() {
        Some((at, found)) if at.elapsed() < LOOKUP => found.clone(),
        _ => {
            let found = installed_node::find().map(|node| node.map(|node| Places::installed(&node.state).run_by(&node.program)));
            *last = Some((Instant::now(), found.clone()));
            found
        }
    }
}

/// Those of a service that was installed without `--state-dir`.
pub fn usual_places() -> Places {
    Places::installed(&crate::cli::default_state_dir())
}

/// Whom this machine's installed node follows, as its service tells every account. None without such a
/// service. With one this machine is a node: `Some(None)` when it follows nobody, else its primary's id,
/// which is empty when it cannot be told, also by a service that has not said it yet, for it may hold a pin.
/// These are the locator's `ServiceSays`, which has two copies: hence a type of the standard library.
pub fn service_primary() -> Option<Option<String>> {
    service_primary_in(installed_now(), &usual_places())
}

/// [`service_primary`] of the node that is `installed`, with the `usual` places as in
/// [`usual_places`]. What the service says is read once, and that answer alone decides.
pub fn service_primary_in(installed: Installed, usual: &Places) -> Option<Option<String>> {
    let not_known = || Some(Some(String::new()));
    let certain = installed.is_ok();
    let places = match installed {
        Ok(places) => places?,
        Err(Unsure::Unread(_)) => usual.clone(),
        // This machine follows nobody only when each of them says so. Whom it follows is not known otherwise,
        // also when one names a primary: nothing says which of them is this machine's node.
        Err(Unsure::Several { nodes, .. }) => {
            return if each_says(nodes.as_deref(), |said| *said == Said::Nobody) { Some(None) } else { not_known() };
        }
    };
    match said(&places) {
        Said::Primary(id) => Some(Some(id)),
        Said::Nobody => Some(None),
        // When it cannot be found out whether there is a service, only the folder it left behind says so. This look
        // comes after the answer: a service that starts in between is not known, never one that follows nobody.
        Said::Nothing => (certain || places.state.exists()).then(|| Some(String::new())),
        Said::Unreadable(_) => not_known(),
    }
}

/// Whether every one of several `nodes` says what `counts`; not when some of them are not known.
pub fn each_says(nodes: Option<&[FoundNode]>, counts: impl Fn(&Said) -> bool) -> bool {
    nodes.is_some_and(|nodes| nodes.iter().all(|node| counts(&said(&Places::of_several(node)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_before_the_first_that_says_it_is_told_by_its_number() {
        for old in ["0.9.11", "0.9.9.2", "0.9.11-rc.2", "0.8.40"] {
            assert!(before(old, FIRST_TO_SAY), "{old}");
        }
        for not in ["0.9.12", "0.9.12-rc.1", "0.9.12.1", "0.10.0", "1.0.0", "", "source", "0.9", "0.x.1"] {
            assert!(!before(not, FIRST_TO_SAY), "{not}");
        }
    }
}
