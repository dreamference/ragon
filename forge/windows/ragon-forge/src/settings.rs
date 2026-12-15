//! The forge's constants and folders on a native node.
//!
//! The constants are the Linux nodes' (dreamference/forge/forge_settings.py); a test in
//! tests/test_forge_native.py keeps them equal. On Windows everything lives under
//! `%ProgramData%\Ragon\forge`, closed to ordinary users (owner answer Q20): `data` (Forgejo's work
//! path: repositories, the SQLite database, `custom/conf/app.ini`), `secrets` (passwords and
//! tokens, as `~/.config/dreamference/forge` on Linux), `dumps` (the latest backup set) and
//! `state.json` (the role). `RAGON_FORGE_ROOT` names another root (tests, drills).

use std::path::{Path, PathBuf};

/// The Forgejo release every node runs (the Linux image's tag; forge/windows/forgejo/forge.pin).
pub const FORGE_VERSION: &str = "15.0.11";
/// Where clients reach the forge: HTTP (UI, API, git) and Forgejo's own SSH server (Q21).
pub const HTTP_PORT: u16 = 3200;
pub const SSH_PORT: u16 = 2222;
/// `ragon web`'s port and path: the forge's pages link under it (ROOT_URL).
pub const WEB_PORT: u16 = 3100;
pub const WEB_PATH: &str = "/forge/";
/// The memory share the framework restarts the forge above (the registry's 1 GiB, Q29).
pub const MEMORY_SHARE_MIB: u64 = 1024;
/// The forge's own mDNS service, beside the node's.
pub const SERVICE_TYPE: &str = "_ragon-forge._tcp";
pub const ROLE_RECORD: &str = "record";
pub const ROLE_MIRROR: &str = "mirror";
pub const ARTEFACT_DAYS_RECORD: u32 = 7;
pub const ARTEFACT_DAYS_MIRROR: u32 = 14;
/// Relative to the data folder, as on Linux.
pub const APP_INI_RELATIVE: &str = "custom/conf/app.ini";
pub const DATABASE_RELATIVE: &str = "data/forgejo.db";
pub const REPOSITORIES_RELATIVE: &str = "git/repositories";

/// The forge's folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    /// The node's forge root: `RAGON_FORGE_ROOT`, else `%ProgramData%\Ragon\forge` on Windows and
    /// `~/.local/share/dreamference/forge-native` elsewhere.
    pub fn from_env() -> Paths {
        if let Some(root) = std::env::var_os("RAGON_FORGE_ROOT").filter(|v| !v.is_empty()) {
            return Paths { root: PathBuf::from(root) };
        }
        let root = if cfg!(windows) {
            let base =
                std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
            base.join("Ragon").join("forge")
        } else {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
            home.join(".local/share/dreamference/forge-native")
        };
        Paths { root }
    }

    pub fn at(root: impl AsRef<Path>) -> Paths {
        Paths { root: root.as_ref().to_path_buf() }
    }

    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }

    pub fn app_ini(&self) -> PathBuf {
        self.data().join(APP_INI_RELATIVE)
    }

    pub fn database(&self) -> PathBuf {
        self.data().join(DATABASE_RELATIVE)
    }

    pub fn repositories(&self) -> PathBuf {
        self.data().join(REPOSITORIES_RELATIVE)
    }

    pub fn secrets(&self) -> PathBuf {
        self.root.join("secrets")
    }

    pub fn dumps(&self) -> PathBuf {
        self.root.join("dumps")
    }

    pub fn state(&self) -> PathBuf {
        self.root.join("state.json")
    }

    /// The forge binary and its git, beside `ragon-forge` in the sidecar archive (Q41):
    /// `<install>\forge\forgejo.exe`, `<install>\forge\git\cmd`, `<install>\forge\bin`.
    pub fn install_dir() -> PathBuf {
        if let Some(dir) = std::env::var_os("RAGON_FORGE_INSTALL").filter(|v| !v.is_empty()) {
            return PathBuf::from(dir);
        }
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|p| p.join("forge")))
            .unwrap_or_else(|| PathBuf::from("forge"))
    }
}

/// A path as Forgejo's `app.ini` takes it: forward slashes on every platform.
pub fn ini_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Creates the forge's folders. `serve` runs this under the node's account and changes no ACL:
/// on Windows that account holds Modify on the root, not the right to change permissions, and
/// the folders inherit the root's ACL that the elevated installer set (`make_private`).
/// Elsewhere the root is also made 0700, which its owner may always do.
pub fn make_folders(paths: &Paths) -> std::io::Result<()> {
    for dir in [paths.data(), paths.secrets(), paths.dumps()] {
        std::fs::create_dir_all(dir)?;
    }
    #[cfg(unix)]
    close_to_others(&paths.root, "")?;
    Ok(())
}

/// The installer's step, run elevated once (`ragon-forge secure --account A`): the folders, then
/// the root closed to everyone but SYSTEM, the Administrators and `account` (Q20, Q28). On
/// Windows the inheritance is cut and `account` (the node's service account, `NT SERVICE\...`)
/// gets Modify (`icacls`); elsewhere the root is 0700 and `account` is not used.
pub fn make_private(paths: &Paths, account: &str) -> std::io::Result<()> {
    for dir in [paths.data(), paths.secrets(), paths.dumps()] {
        std::fs::create_dir_all(dir)?;
    }
    close_to_others(&paths.root, account)
}

#[cfg(unix)]
fn close_to_others(root: &Path, _account: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))
}

/// The `icacls` arguments that close `root` to everyone but SYSTEM, the Administrators and
/// `account` (Modify), with the inherited entries removed.
pub fn acl_args(root: &Path, account: &str) -> Result<Vec<String>, String> {
    let account = account.trim();
    if account.is_empty() || account.ends_with('$') {
        return Err("name the node's service account (for example NT SERVICE\\ragon-node)".into());
    }
    Ok(vec![
        root.to_string_lossy().into_owned(),
        "/inheritance:r".into(),
        "/grant:r".into(),
        "*S-1-5-18:(OI)(CI)F".into(),
        "/grant:r".into(),
        "*S-1-5-32-544:(OI)(CI)F".into(),
        "/grant:r".into(),
        format!("{account}:(OI)(CI)M"),
    ])
}

#[cfg(windows)]
fn close_to_others(root: &Path, account: &str) -> std::io::Result<()> {
    let args = acl_args(root, account).map_err(std::io::Error::other)?;
    let out = std::process::Command::new("icacls").args(&args).output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("icacls refused: {}", String::from_utf8_lossy(&out.stderr).trim())))
    }
}

/// Writes `text` to `path` through a staging file that is flushed first, mode 0600 where modes
/// exist: an empty file after a power cut would read as no secrets.
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let staging = path.with_extension(format!("tmp{}", std::process::id()));
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&staging)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&staging, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folders_hang_off_the_root() {
        let p = Paths::at("/r");
        assert_eq!(p.app_ini(), PathBuf::from("/r/data/custom/conf/app.ini"));
        assert_eq!(p.database(), PathBuf::from("/r/data/data/forgejo.db"));
        assert_eq!(p.repositories(), PathBuf::from("/r/data/git/repositories"));
        assert_eq!(p.dumps(), PathBuf::from("/r/dumps"));
    }

    #[test]
    fn ini_paths_use_forward_slashes() {
        assert_eq!(ini_path(Path::new(r"C:\ProgramData\Ragon\forge\data")), "C:/ProgramData/Ragon/forge/data");
    }

    #[cfg(unix)]
    #[test]
    fn the_root_is_closed_to_others() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path().join("forge"));
        make_private(&paths, "").unwrap();
        let mode = std::fs::metadata(&paths.root).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert!(paths.secrets().is_dir() && paths.dumps().is_dir() && paths.data().is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_0600_and_replace_atomically() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a/secret");
        write_private(&file, "one").unwrap();
        write_private(&file, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "two");
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(dir.path().join("a")).unwrap().count(), 1);
    }

    #[test]
    fn the_installer_grants_the_service_account_modify_and_serve_changes_no_acl() {
        let args = acl_args(Path::new("C:/ProgramData/Ragon/forge"), "NT SERVICE\\ragon-node").unwrap();
        assert_eq!(args.last().unwrap(), "NT SERVICE\\ragon-node:(OI)(CI)M");
        assert!(args.contains(&"/inheritance:r".to_string()));
        assert!(acl_args(Path::new("x"), " ").is_err() && acl_args(Path::new("x"), "BOX$").is_err());
        let serve = include_str!("serve.rs");
        assert!(!serve.contains("make_private") && !serve.contains("icacls"));
    }
}
