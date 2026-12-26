//! Where a Linux, a Mac and a Windows installation keep their parts (§3 of the spec).

use crate::files::at;
use crate::record::check_id;
use crate::{Layout, Old, RESERVE_BYTES, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The two folders that no version before this one knows.
#[derive(Clone, Debug)]
pub struct Folders {
    pub generations: PathBuf,
    pub state: PathBuf,
}

impl Folders {
    /// Spark and AMD Linux.
    pub fn linux() -> Self {
        Self {
            generations: "/usr/local/lib/ragon-generations".into(),
            state: "/var/lib/ragon-update".into(),
        }
    }

    pub fn mac() -> Self {
        Self {
            generations: "/usr/local/lib/ragon-generations".into(),
            state: "/Library/Application Support/Ragon Update".into(),
        }
    }

    /// From the values of `%ProgramFiles%` and `%ProgramData%`.
    pub fn windows(program_files: &Path, program_data: &Path) -> Self {
        Self {
            generations: program_files.join("Ragon-Generations"),
            state: program_data.join("Ragon-Update"),
        }
    }

    /// The folders of the machine this runs on.
    pub fn here() -> Result<Self> {
        if cfg!(target_os = "macos") {
            return Ok(Self::mac());
        }
        if cfg!(target_os = "linux") {
            return Ok(Self::linux());
        }
        if !cfg!(windows) {
            return Err("Update rollback works only on Linux, on a Mac and on Windows.".into());
        }
        let folder = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .ok_or_else(|| format!("%{name}% is not set"))
        };
        Ok(Self::windows(
            &folder("ProgramFiles")?,
            &folder("ProgramData")?,
        ))
    }

    /// The state folders that hold `file`: the machine's own, or one for each user with a client alone.
    pub(crate) fn installations(&self, file: &str) -> Result<Vec<PathBuf>> {
        let mut found = vec![self.state.clone()];
        match std::fs::read_dir(&self.state) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(at(&self.state, error)),
            Ok(items) => {
                for item in items {
                    found.push(item.map_err(|error| at(&self.state, error))?.path());
                }
            }
        }
        found.retain(|folder| std::fs::symlink_metadata(folder.join(file)).is_ok());
        found.sort();
        Ok(found)
    }

    /// The fixed path of `ragon-rescue`: one for the machine, beside the generations and in none of
    /// them, so no update moves it.
    pub fn rescue(&self) -> PathBuf {
        self.generations
            .join(format!("ragon-rescue{}", std::env::consts::EXE_SUFFIX))
    }
}

/// What the installers put on this machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    /// The folder of the client's programs.
    pub client: Option<PathBuf>,
    /// `Ragon.app`, or the folder of the Windows app.
    pub app: Option<PathBuf>,
    /// `/usr/local/lib/ragon`, or `%ProgramFiles%\Ragon`.
    pub node: Option<PathBuf>,
    /// The Python environment, which makes a Linux machine a node.
    pub venv: Option<PathBuf>,
    /// The id of the user a client-only install belongs to.
    pub user: Option<String>,
}

/// Where a kept version has the models of its sidecars. The supervisor looks there first
/// (`ragon_supervisor::sidecar::KEPT_MODELS`; the launcher's tests hold the two together).
pub const SIDECAR_MODELS: &str = "sidecar-models";
/// How the description of a sidecar names a model in the node's model store.
const MODEL: &str = "{models}/";

/// The models that the sidecars described in `folder` name, each a file or a folder of the model store.
/// The large models of the node are in that store too, and belong to no version.
pub fn sidecar_models(folder: &Path) -> Vec<String> {
    fn named(value: &serde_json::Value, found: &mut Vec<String>) {
        match value {
            serde_json::Value::String(text) => {
                let models = text.split(MODEL).skip(1);
                let first = models.filter_map(|path| path.split(['/', '\\']).next());
                found.extend(
                    first
                        .filter(|name| check_id(name).is_ok())
                        .map(String::from),
                );
            }
            serde_json::Value::Array(items) => items.iter().for_each(|item| named(item, found)),
            serde_json::Value::Object(items) => items.values().for_each(|item| named(item, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for item in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        // The supervisor starts no sidecar that it cannot read.
        let text = std::fs::read(item.path()).unwrap_or_default();
        named(
            &serde_json::from_slice(&text).unwrap_or_default(),
            &mut found,
        );
    }
    found.sort();
    found.dedup();
    found
}

pub(crate) const MIRROR: &str = "plugins-mirror.tar.zst";

impl Layout {
    /// Linux and a Mac.
    pub fn unix(folders: &Folders, installed: &Installed) -> Self {
        let node = |root: &Path| {
            // `engine` is a link to the folder of the installed engine.
            vec![
                Old::new(root.join("bin"), "node"),
                Old::new(root.join("engine"), "engine"),
            ]
        };
        Self::of(folders, installed, node)
    }

    pub fn windows(folders: &Folders, installed: &Installed) -> Self {
        let store = folders.state.with_file_name("Ragon").join("models");
        let node = |root: &Path| {
            let current = root.join("current");
            let models = sidecar_models(&current.join("bin").join("sidecars"));
            let mut parts = vec![
                Old::new(current, "node"),
                Old::new(root.join(MIRROR), "node-plugins-mirror.tar.zst"),
            ];
            parts.extend(models.iter().map(|name| {
                let kept = Path::new(SIDECAR_MODELS).join(name);
                Old::new(store.join(name), &kept.to_string_lossy())
            }));
            parts
        };
        Self::of(folders, installed, node)
    }

    fn of(folders: &Folders, installed: &Installed, node: impl FnOnce(&Path) -> Vec<Old>) -> Self {
        let is_node = installed.node.is_some() || installed.venv.is_some();
        let own = |folder: &Path| match &installed.user {
            Some(user) if !is_node => folder.join(user),
            _ => folder.to_path_buf(),
        };
        let state = own(&folders.state);
        let mut old = Vec::new();
        if let Some(client) = &installed.client {
            old.push(Old::new(client.clone(), "client"));
            // The updater puts the plugin mirror beside its folder.
            old.extend(
                client
                    .parent()
                    .map(|parent| Old::new(parent.join(MIRROR), MIRROR)),
            );
        }
        old.extend(installed.app.clone().map(|app| Old::new(app, "app")));
        old.extend(installed.node.as_deref().map(node).into_iter().flatten());
        old.extend(installed.venv.clone().map(|venv| Old::new(venv, "venv")));
        // One that cannot be looked at stays, and whoever needs it says so (tracker #1858).
        old.retain(|old| !matches!(old.path.try_exists(), Ok(false)));
        Self {
            generations: own(&folders.generations),
            install_lock: installed.client.as_ref().map_or_else(
                || state.join("install.lock"),
                |client| client.join(".install.lock"),
            ),
            state,
            reserve_bytes: RESERVE_BYTES,
            old,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Release;

    /// Tracker #1858: only a path that is not there is no part. One that cannot be looked at stays in the
    /// layout, so the set-up names it before its question.
    #[test]
    fn a_part_that_cannot_be_looked_at_is_not_left_out() {
        let root = tempfile::tempdir().unwrap();
        let folders = Folders {
            generations: root.path().join("generations"),
            state: root.path().join("state"),
        };
        let has_app = |app: PathBuf| {
            let installed = Installed {
                app: Some(app),
                ..Installed::default()
            };
            let layout = Layout::unix(&folders, &installed);
            let answer = Release::new("0.9.12").check_old(&layout);
            assert_eq!(answer.is_err(), !layout.old.is_empty(), "{answer:?}");
            !layout.old.is_empty()
        };
        assert!(!has_app(root.path().join("Ragon.app")), "it is not there");
        // No system can look at such a name.
        assert!(has_app(root.path().join("Ragon\0.app")));
        #[cfg(unix)]
        {
            let link = root.path().join("round");
            std::os::unix::fs::symlink(&link, &link).unwrap();
            assert!(has_app(link.join("Ragon.app")));
        }
    }
}
