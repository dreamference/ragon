//! The ports of a node without Python that follows a primary (`ragon_remote_node::node_doors`),
//! as its service starts them: what this node is and serves, and where it says what it opened.
//!
//! An installed Mac node's service runs as an account of its own and keeps the node's key,
//! certificate and pin itself: the paired account asks it over a socket
//! (`ragon_remote_node::node_account`). Any other service runs as the paired account and finds them
//! in its home.

use std::io::Write;
use std::path::{Path, PathBuf};

use ragon_remote_node::node_account::{NodeKeeper, SOCKET_NAME, administers};
use ragon_remote_node::link_report::{Identity, build_of};
use ragon_remote_node::node_doors::{NodeDoors, Ports};
use ragon_supervisor::cli::{Options, SUPERVISOR_LOG};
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

fn id_file(home: &Path) -> PathBuf {
    home.join(".config").join("dreamference").join("node-id")
}

/// The folder that stands for the account's home in the paths of the key, the certificate and the
/// pin. The home of the installed service is root's, and other accounts read the node's id there;
/// its state folder is its own.
fn kept_in<'a>(home: &'a Path, state: &'a Path) -> &'a Path {
    if home == Path::new(NODE_HOME) { state } else { home }
}

/// Takes the pairing's requests from the paired account, when this service has an account of its own.
pub fn keep_for_paired_account(home: &Path, opts: &Options) {
    let kept = kept_in(home, &opts.state_dir);
    if kept == home {
        return;
    }
    if let Err(error) = NodeKeeper::new(kept, &id_file(home), administers).open(&opts.state_dir.join(SOCKET_NAME)) {
        log_to(&opts.state_dir)(&format!("cluster: this node cannot be paired, its socket did not open: {error}"));
    }
}

/// The two ports of the node whose service runs with `opts` and whose account's home is `home`.
pub fn doors(home: &Path, opts: &Options) -> NodeDoors {
    let say = log_to(&opts.state_dir);
    NodeDoors::new(kept_in(home, &opts.state_dir), Ports::of(opts.port), identity(home, &opts.engine), Box::new(say))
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
    #[test]
    fn the_installed_service_keeps_the_key_in_its_own_folder() {
        use ragon_supervisor::macos_launchd::{NODE_HOME, STATE_DIR};
        use std::path::Path;
        let (service, person) = (Path::new(NODE_HOME), Path::new("/Users/ann"));
        assert_eq!(super::kept_in(service, Path::new(STATE_DIR)), Path::new(STATE_DIR));
        assert_eq!(super::kept_in(person, Path::new(STATE_DIR)), person);
        // A longer path is no address of a socket on macOS.
        assert!(Path::new(STATE_DIR).join(super::SOCKET_NAME).as_os_str().len() <= ragon_supervisor::job_socket::MAX_SOCKET_PATH_LEN);
    }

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
        super::keep_for_paired_account(Path::new(super::NODE_HOME), &opts);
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
