//! Where a Linux, a Mac and a Windows installation keep their parts (§3 of the spec).

use crate::files::at;
use crate::{Layout, Old, RESERVE_BYTES, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The two folders that no version before this one knows.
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

const MIRROR: &str = "plugins-mirror.tar.zst";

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
        let node = |root: &Path| {
            vec![
                Old::new(root.join("current"), "node"),
                Old::new(root.join(MIRROR), "node-plugins-mirror.tar.zst"),
            ]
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
        old.retain(|old| old.path.exists());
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
