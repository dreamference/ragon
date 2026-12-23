//! The ports of a node without Python that follows a primary (`ragon_remote_node::node_doors`),
//! as its service starts them: what this node is and serves, and where it says what it opened.
//!
//! The service sees the certificate of its own account only: an engine that runs as another account
//! than the one that was paired stays as it is.

use std::io::Write;
use std::path::Path;

use ragon_remote_node::link_report::{Identity, build_of};
use ragon_remote_node::node_doors::{NodeDoors, Ports};
use ragon_supervisor::cli::{Options, SUPERVISOR_LOG};

/// What this node tells its primary about itself, from its account's home and its engine's command
/// line. The build is this release's own when the engine serves the model under its repository's
/// name: `install.sh` installs exactly the pinned revision.
pub fn identity(home: &Path, engine: &[String]) -> Identity {
    let pinned = crate::model_registry::ModelRegistry::bundled().ok().and_then(|registry| {
        let model = registry.model;
        model.pinned_revision.map(|revision| (model.hf_repo_id, revision))
    });
    let (repository, revision) = pinned.unwrap_or_default();
    let node_id = std::fs::read_to_string(home.join(".config").join("dreamference").join("node-id")).ok();
    Identity {
        node_id: node_id.map(|id| id.trim().to_string()).filter(|id| !id.is_empty()),
        version: crate::update::RAGON_VERSION.unwrap_or_default().to_string(),
        build: build_of(engine, (&repository, &revision)),
    }
}

/// The two ports of the node whose service runs with `opts` and whose account's home is `home`.
pub fn doors(home: &Path, opts: &Options) -> NodeDoors {
    let log = opts.state_dir.join(SUPERVISOR_LOG);
    let say = move |line: &str| {
        let _ = writeln!(std::io::stderr(), "server run: {line}");
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&log) {
            let _ = writeln!(file, "server run: {line}");
        }
    };
    NodeDoors::new(home, Ports::of(opts.port), identity(home, &opts.engine), Box::new(say))
}

#[cfg(test)]
mod tests {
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
