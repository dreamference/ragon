//! The ports of a node without Python that follows a primary (`ragon_remote_node::node_doors`),
//! as its service starts them: what this node is and serves, and where it says what it opened.
//!
//! The installed service of a Mac or Windows node runs as an account of its own and keeps the
//! node's key, certificate and pin itself: the paired account asks it over a socket or a pipe
//! (`ragon_remote_node::node_account`). Any other `server run` is the paired account's and finds
//! them in its home.

use std::io::Write;
use std::path::{Path, PathBuf};

use ragon_remote_node::node_account::NodeKeeper;
#[cfg(unix)]
use ragon_remote_node::node_account::{SOCKET_NAME, administers};
use ragon_remote_node::link_report::{Identity, build_of};
use ragon_remote_node::node_doors::{NodeDoors, Ports};
use ragon_supervisor::cli::{Options, SUPERVISOR_LOG};
use ragon_remote_node::primary_only::Places;
use ragon_supervisor::macos_launchd::NODE_HOME;

/// What this node tells its primary about itself, from its account's home and its engine's command
/// line. The build is this release's own when the engine serves the model under its repository's
/// name: `install.sh` installs exactly the pinned revision.
pub fn identity(home: &Path, engine: &[String]) -> Identity {
    let pinned = crate::model_registry::ModelRegistry::bundled().ok().and_then(|registry| {
        let model = registry.model;
        model.pinned_revision.map(|revision| (model.hf_repo_id, revision))
    });
    let (repository, revision) = pinned.unwrap_or_default();
    let node_id = std::fs::read_to_string(id_file(home)).ok();
    Identity {
        node_id: node_id.map(|id| id.trim().to_string()).filter(|id| !id.is_empty()),
        version: crate::update::RAGON_VERSION.unwrap_or_default().to_string(),
        build: build_of(engine, (&repository, &revision)),
    }
}

/// The node's id: on Windows the machine's, whichever account asks.
fn id_file(home: &Path) -> PathBuf {
    if cfg!(windows)
        && let Some(file) = ragon_node_locator::node_id_file()
    {
        return file;
    }
    home.join(".config").join("dreamference").join("node-id")
}

/// The folder that stands for the account's home in the paths of the key, the certificate and the
/// pin. The home of a Mac's installed service is root's, and other accounts read the node's id
/// there; that of a Windows service is Windows' to make and to move. Its state folder is its own.
pub fn kept_in<'a>(home: &'a Path, opts: &'a Options) -> &'a Path {
    if opts.service || home == Path::new(NODE_HOME) { &opts.state_dir } else { home }
}

/// Where the service tells the other accounts whom the node follows. The common folder is a Mac's
/// LaunchDaemon's; no other service has one.
fn places(home: &Path, opts: &Options) -> Places {
    if home == Path::new(NODE_HOME) { Places::installed(&opts.state_dir) } else { Places::only(&opts.state_dir) }
}

/// Takes the pairing's requests from the paired account, when this service has an account of its own.
pub fn keep_for_paired_account(home: &Path, opts: &Options) {
    keep_and_tell(home, opts, places(home, opts));
}

/// [`keep_for_paired_account`] that tells the other accounts in `places`: a test's own, never the
/// folder of the node that is installed on the machine it runs on.
pub(crate) fn keep_and_tell(home: &Path, opts: &Options, places: Places) {
    let kept = kept_in(home, opts);
    if kept == home {
        return;
    }
    #[cfg(unix)]
    let opened = NodeKeeper::new(kept, &id_file(home), administers).told_in(places).open(&opts.state_dir.join(SOCKET_NAME));
    #[cfg(windows)]
    let opened = ragon_remote_node::node_account::paired_accounts()
        .and_then(|accounts| NodeKeeper::new(kept, &id_file(home)).told_in(places).open(&opts.name, &accounts));
    if let Err(error) = opened {
        log_to(&opts.state_dir)(&format!("cluster: this node cannot be paired, its socket did not open: {error}"));
    }
}

/// The two ports of the node whose service runs with `opts` and whose account's home is `home`. A
/// service with an account of its own also tells the others here whom the node follows.
pub fn doors(home: &Path, opts: &Options) -> NodeDoors {
    let (kept, say) = (kept_in(home, opts), log_to(&opts.state_dir));
    let doors = NodeDoors::new(kept, Ports::of(opts.port), identity(home, &opts.engine), Box::new(say));
    if kept == home { doors } else { doors.told_in(places(home, opts)) }
}

fn log_to(state: &Path) -> impl Fn(&str) + Send + use<> {
    let log = state.join(SUPERVISOR_LOG);
    move |line: &str| {
        let _ = writeln!(std::io::stderr(), "server run: {line}");
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&log) {
            let _ = writeln!(file, "server run: {line}");
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn the_installed_service_keeps_the_key_in_its_own_folder() {
        use ragon_supervisor::macos_launchd::{NODE_HOME, STATE_DIR};
        use std::path::Path;
        let run = |words: &[&str]| {
            let words = [&["run", "--state-dir", STATE_DIR], words, &["--", "/x/ragon-serve"]].concat();
            ragon_supervisor::cli::parse(&words.into_iter().map(String::from).collect::<Vec<_>>()).unwrap()
        };
        let (daemon, person) = (Path::new(NODE_HOME), Path::new("/x/home"));
        assert_eq!(super::kept_in(daemon, &run(&[])), Path::new(STATE_DIR));
        assert_eq!(super::kept_in(person, &run(&[])), person);
        // What Windows' service manager starts, whatever profile it gives the account.
        assert_eq!(super::kept_in(person, &run(&["--service"])), Path::new(STATE_DIR));
        // The others are told beside the node's id too, by the installed daemon alone.
        use ragon_remote_node::primary_only::Places;
        assert_eq!(super::places(daemon, &run(&[])), Places::installed(Path::new(STATE_DIR)));
        assert_eq!(super::places(person, &run(&["--service"])), Places::only(Path::new(STATE_DIR)));
        let common = Places::installed(Path::new(STATE_DIR)).common;
        assert_eq!(common, cfg!(target_os = "macos").then(|| daemon.join(".config/dreamference")));
        // A longer path is no address of a socket on macOS.
        assert!(Path::new(STATE_DIR).join(super::SOCKET_NAME).as_os_str().len() <= ragon_supervisor::job_socket::MAX_SOCKET_PATH_LEN);
    }

    /// The port decision of a Windows service: the engine keeps its port on the network until the
    /// service holds a pin and a certificate in its own folder, whatever is in the profile.
    #[test]
    fn a_service_moves_its_engine_once_its_own_folder_holds_pin_and_certificate() {
        use ragon_remote_node::cluster_certificate::{NODE_FILE, TRUST_FILE, directory};
        use ragon_remote_node::primary_pin;
        let root = std::env::temp_dir().join(format!("ragon-node-link-pin-{}", std::process::id()));
        let (profile, state) = (root.join("profile"), root.join("state"));
        std::fs::create_dir_all(&state).unwrap();
        let words = ["run", "--service", "--port", "8000", "--state-dir", state.to_str().unwrap(), "--", "/x/ragon-serve"];
        let opts = ragon_supervisor::cli::parse(&words.map(String::from)).unwrap();
        let pin = |home: &std::path::Path| {
            let file = primary_pin::path(home);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "-----BEGIN PUBLIC KEY-----\n").unwrap();
        };
        let certificate = |home: &std::path::Path| {
            let folder = directory(home);
            std::fs::create_dir_all(&folder).unwrap();
            for name in [NODE_FILE, TRUST_FILE] {
                std::fs::write(folder.join(name), "").unwrap();
            }
        };
        let doors = super::doors(&profile, &opts);
        assert_eq!(doors.engine_port(), None);
        pin(&profile);
        certificate(&profile);
        assert_eq!(doors.engine_port(), None, "the profile is not the service's folder");
        pin(&state);
        assert_eq!(doors.engine_port(), None, "the primary could not reach it without a certificate");
        certificate(&state);
        assert_eq!(doors.engine_port(), Some(18000));
        // After an update, or a restart, the service says it before it starts anything.
        use ragon_remote_node::primary_only::{Places, published};
        let said = || published(&Places::only(&state));
        assert_eq!(said(), None);
        drop(super::doors(&profile, &opts));
        assert_eq!(said(), Some(Ok(String::new())), "a pin that names no primary");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_paired_account_asks_the_installed_service_and_no_other() {
        use ragon_remote_node::node_account::ServiceNode;
        use std::path::Path;
        let state = Path::new("/tmp").join(format!("ragon-node-link-{}", std::process::id()));
        std::fs::create_dir_all(&state).unwrap();
        let words = ["run", "--state-dir", state.to_str().unwrap(), "--", "/x/ragon-serve"].map(String::from);
        let opts = ragon_supervisor::cli::parse(&words).unwrap();
        let ask = || ServiceNode::new(&state).serve("certificate-read", &mut std::io::empty(), &mut Vec::new(), &mut Vec::new());
        super::keep_for_paired_account(&state, &opts);
        assert_eq!(ask(), 1, "it runs as the paired account");
        super::keep_and_tell(Path::new(super::NODE_HOME), &opts, super::Places::only(&state));
        assert_eq!(ask(), 0);
        assert!(ragon_remote_node::cluster_certificate::directory(&state).join("node.key").is_file());
        std::fs::remove_dir_all(&state).unwrap();
    }

    #[test]
    fn a_node_names_the_build_this_release_installs() {
        let model = crate::model_registry::ModelRegistry::bundled().unwrap().model;
        let engine = ["env", "ragon-serve", "--model", "/x/model", "--served-model-name", crate::mac_engine::SERVED_MODEL];
        let engine: Vec<String> = engine.iter().map(|word| word.to_string()).collect();
        let home = std::env::temp_dir().join("ragon-node-link-no-home");
        let identity = super::identity(&home, &engine);
        assert_eq!(identity.build, Some(format!("{}@{}", model.hf_repo_id, model.pinned_revision.unwrap())));
        assert_eq!(identity.node_id, None);
    }
}
