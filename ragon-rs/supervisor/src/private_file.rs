//! A file only its owner can read: a key, or what decides whom this machine trusts. It is private
//! from the moment it exists (never written first and closed afterwards) and replaced in one
//! rename, so a reader sees the old text or the new one.
//!
//! Unix: mode 0600 in a folder of mode 0700. Windows: owned by the account that runs this process,
//! with an access list that names this account alone and inherits nothing. On a volume that keeps
//! no access lists (FAT, exFAT) nothing is written.
//!
//! [`write_public`] replaces a file in the same way that every account may read and only its owner
//! may change, whatever the folder grants.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static STAGED: AtomicU64 = AtomicU64::new(0);

/// Replaces `path` with `bytes`, readable by this account only; makes its folder when missing.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file's path"));
    };
    fs::create_dir_all(folder)?;
    close_folder(folder)?;
    replace(folder, name, bytes, create)
}

/// Replaces `path` with `bytes`, readable by every account of this machine. Its folder must exist
/// and stays as it is: an account that may not list it still reads the file by its path.
pub fn write_public(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file's path"));
    };
    replace(folder, name, bytes, create_public)
}

/// Replaces a Unix node advertisement. A new one is readable by other accounts;
/// existing files and their folders keep their permissions.
#[cfg(unix)]
pub fn write_settings(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file's path"));
    };
    let mode = match fs::metadata(path) {
        Ok(meta) => meta.permissions().mode() & 0o777,
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0o644,
        Err(error) => return Err(error),
    };
    replace(folder, name, bytes, |staging| {
        let file = create(staging)?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        Ok(file)
    })
}

fn replace(folder: &Path, name: &OsStr, bytes: &[u8], create: impl FnOnce(&Path) -> io::Result<fs::File>) -> io::Result<()> {
    let path = folder.join(name);
    let count = STAGED.fetch_add(1, Ordering::Relaxed);
    let staging = folder.join(format!(".{}.{}.{count}.tmp", name.to_string_lossy(), std::process::id()));
    let written = create(&staging).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file); // Windows renames no file that is open.
        fs::rename(&staging, &path)
    });
    if written.is_err() {
        let _ = fs::remove_file(&staging);
    }
    written
}

#[cfg(unix)]
fn close_folder(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))
}

/// Each file carries its own access list, so the folder keeps the profile's.
#[cfg(not(unix))]
fn close_folder(_folder: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn create(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
}

#[cfg(unix)]
fn create_public(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::PermissionsExt;
    let file = create(path)?;
    // Not by the mode at creation: the umask would take from it.
    file.set_permissions(fs::Permissions::from_mode(0o644))?;
    Ok(file)
}

/// The descriptor of a private file: `sid` owns it and has full control, nobody else is named and
/// nothing is inherited. The owner is named too: an administrator's files belong to the whole
/// Administrators group otherwise, and an owner may always change the access list.
pub fn sddl(sid: &str) -> String {
    format!("O:{sid}D:P(A;;FA;;;{sid})")
}

/// The descriptor of a public file: as [`sddl`], and SYSTEM and the administrators have full
/// control, everyone else reads.
pub fn public_sddl(sid: &str) -> String {
    format!("{}(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;WD)", sddl(sid))
}

#[cfg(windows)]
fn create(path: &Path) -> io::Result<fs::File> {
    create_as(path, sddl)
}

#[cfg(windows)]
fn create_public(path: &Path) -> io::Result<fs::File> {
    create_as(path, public_sddl)
}

/// Makes the file with the descriptor that `sddl` gives for this process's account.
#[cfg(windows)]
fn create_as(path: &Path, sddl: fn(&str) -> String) -> io::Result<fs::File> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows_sys::Win32::Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_READ_ATTRIBUTES, GetVolumeInformationByHandleW};

    const FILE_PERSISTENT_ACLS: u32 = 0x0000_0008;
    let sddl: Vec<u16> = sddl(&crate::windows_service::current_user_sid()?).encode_utf16().chain(Some(0)).collect();
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    if name[..name.len() - 1].contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the path holds a NUL"));
    }
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let mut flags = 0u32;
    // SAFETY: both strings end in a NUL; the descriptor is freed once, after CreateFileW copied it
    // into the new file; the returned handle is owned by the File made from it and by nothing else;
    // GetVolumeInformationByHandleW reads that open handle and writes `flags` only.
    let (file, asked) = unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let handle = CreateFileW(name.as_ptr(), GENERIC_WRITE | FILE_READ_ATTRIBUTES, 0, &attributes, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, 0);
        let made = if handle == INVALID_HANDLE_VALUE { Err(io::Error::last_os_error()) } else { Ok(fs::File::from_raw_handle(handle as _)) };
        LocalFree(descriptor as _);
        let file = made?;
        let asked = GetVolumeInformationByHandleW(
            file.as_raw_handle() as _,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut flags,
            std::ptr::null_mut(),
            0,
        ) != 0;
        (file, asked)
    };
    if asked && flags & FILE_PERSISTENT_ACLS != 0 {
        return Ok(file);
    }
    Err(io::Error::new(io::ErrorKind::Unsupported, format!("{} would not stay private: its volume keeps no access lists", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("ragon-private-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn a_file_is_replaced_whole_and_leaves_no_staging_file() {
        let folder = scratch("replace");
        let path = folder.join("in").join("key");
        write(&path, b"one").unwrap();
        write(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        // A folder stands where the file belongs: an error, and nothing of the key is left behind.
        let blocked = folder.join("in").join("blocked");
        fs::create_dir_all(blocked.join("x")).unwrap();
        assert!(write(&blocked, b"secret").is_err());
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);
        let _ = fs::remove_dir_all(&folder);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_reads_it() {
        use std::os::unix::fs::PermissionsExt;
        let folder = scratch("mode");
        let path = folder.join("key");
        write(&path, b"secret").unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&path), mode(&folder)), (0o600, 0o700));
        let _ = fs::remove_dir_all(&folder);
    }

    #[cfg(unix)]
    #[test]
    fn everyone_reads_a_public_file_and_its_folder_stays_as_it_is() {
        use std::os::unix::fs::PermissionsExt;
        let folder = scratch("public");
        assert!(write_public(&folder.join("fact"), b"one").is_err(), "it makes no folder");
        fs::create_dir_all(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        let path = folder.join("fact");
        write(&folder.join("in").join("key"), b"secret").unwrap();
        write_public(&path, b"one").unwrap();
        write_public(&path, b"two").unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&path), mode(&folder)), (0o644, 0o755));
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2, "no staging file is left");
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_public_file_names_who_changes_it_and_lets_everyone_read() {
        assert_eq!(public_sddl("S-1-5-80-1"), "O:S-1-5-80-1D:P(A;;FA;;;S-1-5-80-1)(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;WD)");
    }

    /// The access list Windows reports for the file, not the one asked for.
    #[cfg(windows)]
    #[test]
    fn only_the_owner_reads_it() {
        let folder = scratch("dacl");
        let path = folder.join("key");
        write(&path, b"old").unwrap();
        write(&path, b"secret").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"secret", "the owner still reads it");
        let script = "$a = Get-Acl -LiteralPath $env:RAGON_TEST_FILE; $s = [Security.Principal.SecurityIdentifier]; \
            $a.AreAccessRulesProtected; $a.GetOwner($s).Value; \
            $a.GetAccessRules($true, $true, $s) | ForEach-Object { \"$($_.IdentityReference.Value) $($_.AccessControlType) $($_.FileSystemRights)\" }";
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("RAGON_TEST_FILE", &path)
            // Of a newer PowerShell that started the tests: its modules do not load in this one (tracker #4228).
            .env_remove("PSModulePath")
            .output()
            .unwrap();
        let sid = crate::windows_service::current_user_sid().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = said.lines().map(str::trim).collect();
        assert_eq!(lines, ["True", sid.as_str(), format!("{sid} Allow FullControl").as_str()], "{}", String::from_utf8_lossy(&out.stderr));
        let _ = fs::remove_dir_all(&folder);
    }
}
