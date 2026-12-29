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
/// Windows nothing is inherited and `account` (the node's service account, `NT SERVICE\...`)
/// gets Modify; elsewhere the root is 0700 and `account` is not used.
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

/// Who has the root, and with which rights: SYSTEM and the Administrators all of them, `account` Modify.
/// An account is a name, or a SID with a star before it, as `icacls` takes both.
pub fn grants(account: &str) -> Result<[(String, u32); 3], String> {
    const FULL: u32 = 0x1f_01ff;
    const MODIFY: u32 = 0x13_01bf;
    let account = account.trim();
    if account.is_empty() || account.ends_with('$') {
        return Err("name the node's service account (for example NT SERVICE\\ragon-node)".into());
    }
    Ok([("*S-1-5-18".into(), FULL), ("*S-1-5-32-544".into(), FULL), (account.into(), MODIFY)])
}

/// Writes the access list of `root` in one step: the [`grants`], and nothing inherited (tracker #5334).
#[cfg(windows)]
fn close_to_others(root: &Path, account: &str) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{LocalFree, NO_ERROR};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSidToSidW, EXPLICIT_ACCESS_W, SE_FILE_OBJECT, SET_ACCESS, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_NAME,
        TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID, SUB_CONTAINERS_AND_OBJECTS_INHERIT,
    };

    /// What Windows hands out from its own heap.
    struct Local(*mut core::ffi::c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: owned, from an API that asks for LocalFree; null is allowed.
            unsafe { LocalFree(self.0) };
        }
    }
    let wide = |text: &std::ffi::OsStr| text.encode_wide().chain([0]).collect::<Vec<u16>>();
    let done = |code: u32| if code == NO_ERROR { Ok(()) } else { Err(std::io::Error::from_raw_os_error(code as i32)) };

    let mut entries = Vec::new();
    // What the entries point to, until the list is made.
    let (mut names, mut sids) = (Vec::new(), Vec::new());
    for (who, rights) in grants(account).map_err(std::io::Error::other)? {
        let mut name = wide(who.strip_prefix('*').unwrap_or(&who).as_ref());
        let (form, given) = if who.starts_with('*') {
            let mut sid: PSID = null_mut();
            // SAFETY: a terminated string and the place for the result.
            if unsafe { ConvertStringSidToSidW(name.as_ptr(), &mut sid) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            sids.push(Local(sid));
            (TRUSTEE_IS_SID, sid.cast())
        } else {
            (TRUSTEE_IS_NAME, name.as_mut_ptr())
        };
        names.push(name);
        entries.push(EXPLICIT_ACCESS_W {
            grfAccessPermissions: rights,
            grfAccessMode: SET_ACCESS,
            grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: null_mut(),
                MultipleTrusteeOperation: 0,
                TrusteeForm: form,
                TrusteeType: TRUSTEE_IS_UNKNOWN,
                ptstrName: given,
            },
        });
    }
    let mut list = null_mut();
    // SAFETY: the entries and what they point to live here; no older list goes in.
    done(unsafe { SetEntriesInAclW(entries.len() as u32, entries.as_ptr(), null_mut(), &mut list) })?;
    let list = Local(list.cast());
    let root = wide(root.as_os_str());
    // SAFETY: a terminated path and a list that lives throughout the call.
    done(unsafe {
        SetNamedSecurityInfoW(
            root.as_ptr().cast_mut(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            list.0.cast(),
            null_mut(),
        )
    })
}

/// The OS account currently running this process, in the form Forgejo's `IsRunUserMatchCurrentUser`
/// compares `RUN_USER` against (`os/user.Current().Username` in Go: `DOMAIN\account` from
/// `LookupAccountSidW` on Windows, `USER` elsewhere).
pub fn current_run_user() -> String {
    #[cfg(windows)]
    if let Some(user) = token_run_user() {
        return user;
    }
    #[cfg(windows)]
    if let (Ok(domain), Ok(user)) = (std::env::var("USERDOMAIN"), std::env::var("USERNAME"))
        && !domain.is_empty()
        && !user.is_empty()
    {
        return format!("{domain}\\{user}");
    }
    std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default()
}

#[cfg(windows)]
fn token_run_user() -> Option<String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, LookupAccountSidW, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: queries the current process token and looks up its user SID with bounded buffers.
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        struct Guard(HANDLE);
        impl Drop for Guard {
            fn drop(&mut self) {
                unsafe { CloseHandle(self.0) };
            }
        }
        let _guard = Guard(token);
        let mut needed: u32 = 0;
        let _ = GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        if GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), needed, &mut needed) == 0 {
            return None;
        }
        let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let (mut name_len, mut domain_len, mut kind): (u32, u32, SID_NAME_USE) = (0, 0, 0);
        let _ = LookupAccountSidW(
            ptr::null(),
            sid,
            ptr::null_mut(),
            &mut name_len,
            ptr::null_mut(),
            &mut domain_len,
            &mut kind,
        );
        if name_len == 0 {
            return None;
        }
        let mut name = vec![0u16; name_len as usize];
        let mut domain = vec![0u16; domain_len.max(1) as usize];
        if LookupAccountSidW(
            ptr::null(),
            sid,
            name.as_mut_ptr(),
            &mut name_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut kind,
        ) == 0
        {
            return None;
        }
        let name = String::from_utf16_lossy(&name[..name_len as usize]);
        let domain = String::from_utf16_lossy(&domain[..domain_len as usize]);
        if domain.is_empty() { Some(name) } else { Some(format!("{domain}\\{name}")) }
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
        let given = grants("NT SERVICE\\ragon-node").unwrap();
        let given: Vec<(&str, u32)> = given.iter().map(|(who, rights)| (who.as_str(), *rights)).collect();
        assert_eq!(given, [("*S-1-5-18", 0x1f_01ff), ("*S-1-5-32-544", 0x1f_01ff), ("NT SERVICE\\ragon-node", 0x13_01bf)]);
        assert!(grants(" ").is_err() && grants("BOX$").is_err());
        let serve = include_str!("serve.rs");
        assert!(!serve.contains("make_private") && !serve.contains("icacls") && !serve.contains("SecurityInfo"));
    }

    #[test]
    fn current_run_user_matches_the_platform_form() {
        let user = current_run_user();
        assert!(!user.is_empty());
        #[cfg(windows)]
        assert!(user.contains('\\'), "Windows run user must carry DOMAIN\\account: {user}");
    }
}
