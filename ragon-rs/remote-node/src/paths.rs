//! Where remote access keeps its files on each platform.
//!
//! - Linux and macOS: `~/.config/dreamference/remote`, exactly as the Python orchestration
//!   (dreamference/remote/remote_settings.py `RemoteSettings.folder`), with the control plane's
//!   files in its `server` folder, so a node set up by either reads the same state.
//! - Windows: the node's data folder (`ProgramData\Ragon`, or `RAGON_NODE_DIR` as the supervisor
//!   passes it, interface I2). The remote state (the CA, the tokens, the tunnel's key,
//!   `remote.json`) is in its `netbird` folder, the data folder of the `netbird` sidecar; the
//!   control plane's configuration, certificate and store are in its `netbird-server` folder, the
//!   data folder of the `netbird-server` sidecar, which the descriptor's `{data}` names.
//!
//! Both folders hold keys. On Windows they are closed to ordinary users like the forge's folder
//! (Q20): the installer's ACLs, not this crate's.

use std::path::{Path, PathBuf};

/// The sidecar ids (interface I1) whose data folders hold the remote state and the control plane.
pub const STATE_SIDECAR: &str = "netbird";
pub const SERVER_SIDECAR: &str = "netbird-server";

/// The two folders of remote access on a node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteDirs {
    /// The remote state: `remote.json`, the CA, the tokens, the tunnel's key and known hosts.
    pub state: PathBuf,
    /// The control plane's own folder: `config.yaml`, `tls.crt`, `tls.key` and the store, `data`.
    pub server: PathBuf,
}

impl RemoteDirs {
    /// The Linux and macOS layout under a home folder (the Python orchestration's).
    pub fn unix(home: &Path) -> RemoteDirs {
        let state = home.join(".config").join("dreamference").join("remote");
        RemoteDirs { server: state.join("server"), state }
    }

    /// The Windows layout under the node's data folder (`ProgramData\Ragon`).
    pub fn windows(node_dir: &Path) -> RemoteDirs {
        RemoteDirs { state: node_dir.join(STATE_SIDECAR), server: node_dir.join(SERVER_SIDECAR) }
    }

    /// This machine's layout, from the environment: `RAGON_NODE_DIR` (or `ProgramData\Ragon`) on
    /// Windows, `HOME` elsewhere. None when the variable it needs is missing.
    pub fn here() -> Option<RemoteDirs> {
        Self::from_env(cfg!(windows), |name| std::env::var_os(name).filter(|value| !value.is_empty()))
    }

    /// [`RemoteDirs::here`] with the platform and the environment given (for the tests).
    pub fn from_env(windows: bool, var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<RemoteDirs> {
        if windows {
            let node_dir = match var("RAGON_NODE_DIR") {
                Some(dir) => PathBuf::from(dir),
                None => PathBuf::from(var("ProgramData")?).join("Ragon"),
            };
            Some(Self::windows(&node_dir))
        } else {
            Some(Self::unix(Path::new(&var("HOME")?)))
        }
    }

    /// The control plane's configuration file.
    pub fn server_config(&self) -> PathBuf {
        self.server.join("config.yaml")
    }

    /// The control plane's certificate and key (the public one or the node CA's, spec §15).
    pub fn server_certificate(&self) -> PathBuf {
        self.server.join("tls.crt")
    }

    pub fn server_key(&self) -> PathBuf {
        self.server.join("tls.key")
    }

    /// The control plane's store (SQLite, its identity provider's, the geolocation files).
    pub fn server_data(&self) -> PathBuf {
        self.server.join("data")
    }

    /// The tunnel's own key and known-hosts file (spec §2: never the user's).
    pub fn tunnel_key(&self) -> PathBuf {
        self.state.join("tunnel_ed25519")
    }

    pub fn tunnel_known_hosts(&self) -> PathBuf {
        self.state.join("known_hosts")
    }

    /// The record of the setup (`remote.json`: the box's name, the overlay name; no address).
    pub fn record(&self) -> PathBuf {
        self.state.join("remote.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |name| pairs.iter().find(|(k, _)| k == name).map(|(_, v)| OsString::from(v))
    }

    #[test]
    fn linux_keeps_the_python_layout_so_either_side_reads_the_same_state() {
        let dirs = RemoteDirs::from_env(false, env(&[("HOME", "/srv/node-a")])).unwrap();
        assert_eq!(dirs.state, PathBuf::from("/srv/node-a/.config/dreamference/remote"));
        assert_eq!(dirs.server, PathBuf::from("/srv/node-a/.config/dreamference/remote/server"));
        assert_eq!(dirs.server_config(), PathBuf::from("/srv/node-a/.config/dreamference/remote/server/config.yaml"));
        assert_eq!(dirs.server_data(), PathBuf::from("/srv/node-a/.config/dreamference/remote/server/data"));
        assert_eq!(dirs.record(), PathBuf::from("/srv/node-a/.config/dreamference/remote/remote.json"));
    }

    #[test]
    fn windows_uses_the_sidecars_data_folders_under_the_node_folder() {
        let dirs = RemoteDirs::from_env(true, env(&[("RAGON_NODE_DIR", "/pd/Ragon"), ("ProgramData", "/other")])).unwrap();
        assert_eq!(dirs.state, Path::new("/pd/Ragon").join("netbird"));
        assert_eq!(dirs.server, Path::new("/pd/Ragon").join("netbird-server"));
        let fallback = RemoteDirs::from_env(true, env(&[("ProgramData", "/pd")])).unwrap();
        assert_eq!(fallback.state, Path::new("/pd").join("Ragon").join("netbird"));
    }

    #[test]
    fn a_missing_environment_gives_no_layout_rather_than_a_guess() {
        assert_eq!(RemoteDirs::from_env(false, env(&[])), None);
        assert_eq!(RemoteDirs::from_env(true, env(&[])), None);
    }

    #[test]
    fn an_empty_or_unset_variable_is_no_layout_and_the_key_files_sit_in_the_state_folder() {
        // `here` drops an empty value; from_env on its own must still not guess from a missing one.
        assert_eq!(RemoteDirs::from_env(true, env(&[("RAGON_NODE_DIR", "/pd/Ragon")])).unwrap().record(), Path::new("/pd/Ragon").join("netbird").join("remote.json"));
        assert_eq!(RemoteDirs::from_env(false, env(&[("RAGON_NODE_DIR", "/pd/Ragon")])), None, "Linux ignores the Windows variable");
        assert_eq!(RemoteDirs::from_env(true, env(&[("HOME", "/h")])), None, "Windows ignores HOME");
        for windows in [false, true] {
            let dirs = RemoteDirs::from_env(windows, env(&[("HOME", "/h"), ("RAGON_NODE_DIR", "/n")])).unwrap();
            assert_eq!(dirs.tunnel_key(), dirs.state.join("tunnel_ed25519"));
            assert_eq!(dirs.tunnel_known_hosts(), dirs.state.join("known_hosts"));
            assert_eq!(dirs.server_certificate(), dirs.server.join("tls.crt"));
            assert_eq!(dirs.server_key(), dirs.server.join("tls.key"));
            assert_ne!(dirs.state, dirs.server, "the key folder and the control plane's folder are two folders");
        }
    }
}
