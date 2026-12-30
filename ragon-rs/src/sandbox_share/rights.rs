//! Whose another user's file is and who can open it, asked on the open handle (tracker #2833).
//!
//! Only an administrator's setup makes these files, and Windows gives what an administrator makes to
//! the Administrators group: an account without those rights cannot make such a file. So a file is
//! trusted when that group or the system owns it, and when nobody else than they and the account whose
//! profile it is in can open it. Which account that is, Windows says itself (its list of profiles); no
//! name in a file and no folder's name counts. What cannot be asked is refused.

use std::fs::File;
use std::io;
use std::path::Path;

/// The Administrators group and the system.
#[cfg(any(windows, test))]
const MACHINE: [&str; 2] = ["S-1-5-32-544", "S-1-5-18"];

// ACCESS_ALLOWED_ACE_TYPE and ACCESS_DENIED_ACE_TYPE share a layout.
#[cfg(any(windows, test))]
const ALLOW: u8 = 0;
#[cfg(any(windows, test))]
const DENY: u8 = 1;

#[cfg(any(windows, test))]
fn check_file_ace(kind: u8, flags: u8) -> io::Result<()> {
    // OBJECT_INHERIT, CONTAINER_INHERIT, NO_PROPAGATE and INHERITED describe
    // propagation or origin. Only these flags leave this entry effective here.
    const FILE_FLAGS: u8 = 0x01 | 0x02 | 0x04 | 0x10;
    if matches!(kind, ALLOW | DENY) && flags & !FILE_FLAGS == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "unsupported file access entry (type {kind}, flags {flags:#04x})"
        )))
    }
}

/// One entry of an access list: whether it allows or denies, whom, and what.
#[cfg(any(windows, test))]
#[derive(Clone, Debug)]
enum Entry {
    Allow(String, u32),
    Deny(String, u32),
}

/// `Err` with the reason when somebody else than `owners` owns the file, or somebody else than the
/// machine and `account` can open it. `entries` is `None` without a list: Windows then lets everyone in.
#[cfg(any(windows, test))]
fn judge(owner: &str, entries: Option<&[Entry]>, owners: &[&str], account: &str) -> Result<(), String> {
    if !owners.contains(&owner) {
        return Err("no administrator's setup made it: it belongs to another account".to_string());
    }
    let mut denied: Vec<(&str, u32)> = Vec::new();
    for entry in entries.ok_or("it has no access list")? {
        match entry {
            // Windows takes the entries in their order: a right that was denied is not given later.
            Entry::Deny(sid, rights) => denied.push((sid, *rights)),
            Entry::Allow(sid, _) if sid == account || MACHINE.contains(&sid.as_str()) => {}
            Entry::Allow(sid, rights) => {
                let without = denied.iter().filter(|(denied, _)| denied == sid).fold(0, |all, (_, rights)| all | rights);
                if rights & !without != 0 {
                    return Err("its access list lets another account in".to_string());
                }
            }
        }
    }
    Ok(())
}

/// Which owners are trusted, and how an account is found. The tests without accounts of their own give
/// other ones; the program always uses [`Rules::system`].
pub(super) struct Rules {
    #[cfg(windows)]
    owners: Vec<String>,
    #[cfg(windows)]
    account_of: fn(&Path) -> io::Result<String>,
    #[cfg(windows)]
    account_above: fn(&Path) -> io::Result<String>,
}

/// Only Windows has these accounts: `ragon sandbox setup --elevated` does nothing elsewhere.
#[cfg(not(windows))]
impl Rules {
    pub(super) fn system() -> Self {
        Self {}
    }

    pub(super) fn account_of(&self, _profile: &Path) -> io::Result<String> {
        Ok(String::new())
    }

    pub(super) fn account_above(&self, _home: &Path) -> io::Result<String> {
        Ok(String::new())
    }

    pub(super) fn check(&self, _file: &File, _account: &str) -> io::Result<()> {
        Ok(())
    }

    pub(super) fn close(&self, _file: &File, _account: &str) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
impl Rules {
    pub(super) fn system() -> Self {
        Self { owners: MACHINE.map(str::to_string).to_vec(), account_of: windows::account_of, account_above: windows::account_above }
    }

    /// This process's account in every role, for tests in a folder that is no profile.
    #[cfg(test)]
    pub(super) fn this_account() -> Self {
        let mut rules = Self::system();
        rules.owners.extend(ragon_supervisor::windows_service::current_user_sid());
        rules.account_of = |_| ragon_supervisor::windows_service::current_user_sid();
        rules.account_above = rules.account_of;
        rules
    }

    /// The account whose profile folder this is.
    pub(super) fn account_of(&self, profile: &Path) -> io::Result<String> {
        (self.account_of)(profile)
    }

    /// The account whose profile holds this `CODEX_HOME`, or else the one this program runs as.
    pub(super) fn account_above(&self, home: &Path) -> io::Result<String> {
        (self.account_above)(home)
    }

    /// Refuses `file` unless a trusted owner has it and nobody but `account` and the machine gets in.
    pub(super) fn check(&self, file: &File, account: &str) -> io::Result<()> {
        let (owner, entries) = windows::rights(file)?;
        let owners: Vec<&str> = self.owners.iter().map(String::as_str).collect();
        judge(&owner, entries.as_deref(), &owners, account).map_err(io::Error::other)
    }

    /// Gives `file` the rights that a setup gives its marker, whatever it had, and looks again.
    pub(super) fn close(&self, file: &File, account: &str) -> io::Result<()> {
        windows::set_rights(file, &format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;{account})"))?;
        self.check(file, account)
    }
}

#[cfg(windows)]
mod windows {
    use std::fs::File;
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Foundation::PSID;
    use windows_sys::Win32::Security::ACCESS_ALLOWED_ACE;
    use windows_sys::Win32::Security::ACE_HEADER;
    use windows_sys::Win32::Security::ACL;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::Authorization::GetSecurityInfo;
    use windows_sys::Win32::Security::Authorization::SDDL_REVISION_1;
    use windows_sys::Win32::Security::Authorization::SE_FILE_OBJECT;
    use windows_sys::Win32::Security::Authorization::SetSecurityInfo;
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
    use windows_sys::Win32::Security::GetAce;
    use windows_sys::Win32::Security::GetSecurityDescriptorDacl;
    use windows_sys::Win32::Security::OWNER_SECURITY_INFORMATION;
    use windows_sys::Win32::Security::PROTECTED_DACL_SECURITY_INFORMATION;
    use windows_sys::Win32::Security::PSECURITY_DESCRIPTOR;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
    use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;

    use super::ALLOW;
    use super::Entry;
    use super::check_file_ace;

    const PROFILES: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList";

    /// A descriptor that the system allocated.
    struct Descriptor(PSECURITY_DESCRIPTOR);

    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: allocated by the system (or null), and freed once.
            unsafe { LocalFree(self.0 as _) };
        }
    }

    /// The account as `S-1-…`.
    ///
    /// # Safety
    /// `sid` points to a valid SID.
    unsafe fn text(sid: PSID) -> io::Result<String> {
        let mut wide: *mut u16 = null_mut();
        // SAFETY: the caller's SID is valid; the text ends with a zero, is read once and freed once.
        unsafe {
            if ConvertSidToStringSidW(sid, &mut wide) == 0 {
                return Err(io::Error::last_os_error());
            }
            let length = (0..).take_while(|&at| *wide.add(at) != 0).count();
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(wide, length));
            LocalFree(wide as _);
            Ok(text)
        }
    }

    /// The owner of an open file and its access list, `None` when it has none.
    pub(super) fn rights(file: &File) -> io::Result<(String, Option<Vec<Entry>>)> {
        let (mut owner, mut list): (PSID, *mut ACL) = (null_mut(), null_mut());
        let mut descriptor = Descriptor(null_mut());
        // SAFETY: the handle is open and every out pointer valid; `owner` and `list` point into the
        // descriptor, which lives to the end of this function.
        let code = unsafe {
            GetSecurityInfo(file.as_raw_handle() as _, SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, &mut owner, null_mut(), &mut list, null_mut(), &mut descriptor.0)
        };
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        if owner.is_null() {
            return Err(io::Error::other("it has no owner"));
        }
        // SAFETY: a valid SID inside the descriptor.
        let owner = unsafe { text(owner)? };
        if list.is_null() {
            return Ok((owner, None));
        }
        let mut entries = Vec::new();
        // SAFETY: the system returned a valid list. GetAce gives an entry inside it, whose header tells
        // its kind; one that allows or denies has its rights and a valid SID. Others are not read.
        unsafe {
            for index in 0..u32::from((*list).AceCount) {
                let mut entry = null_mut();
                if GetAce(list, index, &mut entry) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let header = &*entry.cast::<ACE_HEADER>();
                let kind = header.AceType;
                check_file_ace(kind, header.AceFlags)?;
                let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
                let (sid, rights) = (text(std::ptr::addr_of_mut!((*entry).SidStart).cast())?, (*entry).Mask);
                entries.push(if kind == ALLOW { Entry::Allow(sid, rights) } else { Entry::Deny(sid, rights) });
            }
        }
        Ok((owner, Some(entries)))
    }

    /// Replaces the access list of an open file, and lets it inherit nothing.
    pub(super) fn set_rights(file: &File, sddl: &str) -> io::Result<()> {
        let sddl: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let mut descriptor = Descriptor(null_mut());
        let (mut present, mut list, mut defaulted) = (0, null_mut(), 0);
        // SAFETY: the text ends with a zero, the handle is open, every out pointer is valid, and the
        // list points into the descriptor, which lives to the end of this function.
        let code = unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut descriptor.0, null_mut()) == 0
                || GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut list, &mut defaulted) == 0
            {
                return Err(io::Error::last_os_error());
            }
            if present == 0 || list.is_null() {
                return Err(io::Error::other("no access list could be made for it"));
            }
            SetSecurityInfo(file.as_raw_handle() as _, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, null_mut(), null_mut(), list, null_mut())
        };
        if code == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(code as i32)) }
    }

    /// Where a folder really is, for a comparison with another one.
    fn place(folder: &Path) -> io::Result<String> {
        let folder = std::fs::OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(folder)?;
        Ok(super::super::place(&folder)?.to_lowercase())
    }

    /// The people's profiles that Windows lists, as account and folder. Windows writes their folders out
    /// in full; one it names by a variable, as it does for its own services, is not looked for.
    fn profiles() -> io::Result<Vec<(String, String)>> {
        let list = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(PROFILES)?;
        let mut found = Vec::new();
        for sid in list.enum_keys() {
            let sid = sid?;
            let person = ["S-1-5-21-", "S-1-12-1-"].iter().any(|start| sid.starts_with(start));
            // `<sid>.bak` is a record that Windows itself no longer uses.
            if !person || sid.contains('.') {
                continue;
            }
            let folder: io::Result<String> = list.open_subkey(&sid)?.get_value("ProfileImagePath");
            if let Some(place) = folder.ok().and_then(|folder| place(Path::new(&folder)).ok()) {
                found.push((sid, place));
            }
        }
        Ok(found)
    }

    fn listed(profiles: &[(String, String)], folder: &Path) -> io::Result<Option<String>> {
        let here = place(folder)?;
        let mut accounts = profiles.iter().filter(|(_, profile)| *profile == here).map(|(sid, _)| sid.clone());
        match (accounts.next(), accounts.next()) {
            (Some(_), Some(_)) => Err(io::Error::other("Windows lists its profile folder for two accounts")),
            (account, _) => Ok(account),
        }
    }

    pub(super) fn account_of(profile: &Path) -> io::Result<String> {
        listed(&profiles()?, profile)?.ok_or_else(|| io::Error::other("Windows lists its profile folder for no account"))
    }

    pub(super) fn account_above(home: &Path) -> io::Result<String> {
        let profiles = profiles()?;
        for above in home.canonicalize()?.ancestors() {
            if let Some(account) = listed(&profiles, above)? {
                return Ok(account);
            }
        }
        ragon_supervisor::windows_service::current_user_sid()
    }
}

#[cfg(all(windows, test))]
fn open_test_directory(path: &Path) -> File {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, READ_CONTROL, WRITE_DAC,
    };

    File::options()
        .access_mode(READ_CONTROL | WRITE_DAC)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .unwrap()
}

/// Lets the machine and `account` into `folder` and what is made in it, and nobody else, whatever the
/// folder had: the exact list, where `icacls` changes the one there is.
#[cfg(all(windows, test))]
pub(super) fn only_for(folder: &Path, account: &str) {
    let dacl = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{account})");
    windows::set_rights(&open_test_directory(folder), &dacl).unwrap();
}

/// Give the simulated profiles inheritable grants independent of the test runner's temp directory.
#[cfg(test)]
pub(super) fn profiles_root() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    only_for(dir.path(), &ragon_supervisor::windows_service::current_user_sid().unwrap());
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: &str = "S-1-5-21-1-2-3-1001";
    const SANDBOX: &str = "S-1-5-21-1-2-3-1009";
    const ALL: u32 = 0x001f_01ff;
    const READ: u32 = 0x0012_0089;

    fn allow(sid: &str, rights: u32) -> Entry {
        Entry::Allow(sid.to_string(), rights)
    }

    fn judged(owner: &str, more: &[Entry]) -> Result<(), String> {
        let own = [allow(MACHINE[1], ALL), allow(MACHINE[0], ALL), allow(ALICE, ALL)];
        judge(owner, Some(&[more, &own].concat()), &MACHINE, ALICE)
    }

    #[test]
    fn only_entries_applicable_to_this_file_are_evaluated() {
        for kind in [ALLOW, DENY] {
            // Inheritance and propagation flags alone still describe an effective entry.
            for flags in 0u8..=u8::MAX {
                let effective = flags & !0x17 == 0;
                assert_eq!(
                    check_file_ace(kind, flags).is_ok(),
                    effective,
                    "kind {kind}, flags {flags:#04x}"
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn file_check_reads_applicability_from_the_windows_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let parent = open_test_directory(dir.path());
        let rules = Rules::this_account();
        let account = rules.account_of(dir.path()).unwrap();
        for (flags, effective) in [("OI", true), ("OIIO", false)] {
            // A directory retains propagation flags. NTFS can normalize them on a leaf.
            let descriptor = format!(
                "D:P(D;{flags};FW;;;LS)(A;OICI;FA;;;{account})(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)"
            );
            windows::set_rights(&parent, &descriptor).unwrap();
            let result = rules.check(&parent, &account);
            if effective {
                result.unwrap();
            } else {
                let err = result.expect_err("the held descriptor must retain the inherit-only deny");
                assert!(err.to_string().contains("unsupported file access entry (type 1, flags 0x09)"), "{err}");
            }

            // In either case the leaf inherits an effective deny. Read its actual descriptor.
            let path = dir.path().join(flags);
            drop(File::create(&path).unwrap());
            let file = File::open(path).unwrap();
            let (_, entries) = windows::rights(&file).unwrap();
            assert!(entries.unwrap().iter().any(|entry| matches!(entry,
                Entry::Deny(sid, mask) if sid == "S-1-5-19" && *mask != 0
            )));
            rules.check(&file, &account).unwrap();
        }
    }

    /// Holds a folder, itself no link, so that it is neither moved nor replaced meanwhile.
    #[cfg(windows)]
    fn hold_folder(folder: &Path) -> io::Result<File> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };

        // Windows counts the missing delete sharing only on a handle that can read.
        let held = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(folder)?;
        let kind = held.metadata()?.file_attributes();
        if kind & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != FILE_ATTRIBUTE_DIRECTORY {
            return Err(io::Error::other("it is not a plain folder"));
        }
        Ok(held)
    }

    /// Makes the empty file `name` in the held folder. A name that is there already, a link too, is an
    /// error and stays as it is. Windows removes the file with its handle.
    #[cfg(windows)]
    fn create_in(folder: &File, name: &str) -> io::Result<File> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
        use windows_sys::Wdk::Storage::FileSystem::{
            FILE_CREATE, FILE_DELETE_ON_CLOSE, FILE_NON_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT,
            FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
        };
        use windows_sys::Win32::Foundation::{RtlNtStatusToDosError, UNICODE_STRING};
        use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_READ_ATTRIBUTES, READ_CONTROL, SYNCHRONIZE};
        use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

        assert!(!name.is_empty() && !name.contains(['\\', '/', ':']), "one name in the folder");
        let mut wide: Vec<u16> = name.encode_utf16().collect();
        let bytes = u16::try_from(wide.len() * 2).map_err(io::Error::other)?;
        let name = UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: wide.as_mut_ptr() };
        let attributes = OBJECT_ATTRIBUTES {
            Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: folder.as_raw_handle() as _,
            ObjectName: &name,
            Attributes: 0x40, // OBJ_CASE_INSENSITIVE
            // None: the file inherits the folder's entries and gets the token's default owner.
            SecurityDescriptor: std::ptr::null(),
            SecurityQualityOfService: std::ptr::null(),
        };
        let mut handle = 0;
        // SAFETY: plain data, for which zero is a valid value.
        let mut done: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        // SAFETY: the folder is open, and every pointer is valid for the call.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                READ_CONTROL | DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                &attributes,
                &mut done,
                std::ptr::null(),
                0,
                0,
                FILE_CREATE,
                FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | FILE_DELETE_ON_CLOSE,
                std::ptr::null(),
                0,
            )
        };
        if status < 0 {
            // SAFETY: only translates the number.
            return Err(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32));
        }
        // SAFETY: just opened, and owned by nothing else.
        Ok(unsafe { File::from_raw_handle(handle as _) })
    }

    #[cfg(windows)]
    #[test]
    fn the_profile_control_makes_only_a_new_file_in_the_held_folder() {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

        let names = |folder: &Path| {
            let entries = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name());
            entries.collect::<std::collections::BTreeSet<_>>()
        };
        let dir = tempfile::tempdir().unwrap();
        let (folder, moved, link) = (dir.path().join("folder"), dir.path().join("moved"), dir.path().join("link"));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("kept"), "text").unwrap();
        for (link, to) in [(&link, &folder), (&folder.join("junction"), &dir.path().to_path_buf())] {
            let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(to).output().unwrap();
            assert!(made.status.success(), "{made:?}");
        }

        assert!(hold_folder(&link).is_err(), "a link is no folder to hold");
        let held = hold_folder(&folder).unwrap();
        assert!(std::fs::rename(&folder, &moved).is_err(), "a held folder stays in its place");
        let outside = names(dir.path());
        let err = create_in(&held, "kept").expect_err("kept");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "kept: {err}");
        // A junction is a folder, and Windows answers a request for a file on a folder's name with
        // "access denied". The new file below shows that this folder allows the access asked for.
        let err = create_in(&held, "junction").expect_err("junction");
        assert!(matches!(err.kind(), io::ErrorKind::AlreadyExists | io::ErrorKind::PermissionDenied), "junction: {err}");
        assert_eq!(std::fs::read_to_string(folder.join("kept")).unwrap(), "text");
        let junction = std::fs::symlink_metadata(folder.join("junction")).unwrap();
        assert_ne!(junction.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT, 0, "the junction stays a link");
        assert_eq!(names(&folder), ["junction", "kept"].map(std::ffi::OsString::from).into());
        assert_eq!(names(dir.path()), outside, "nothing changed behind the junction");

        let file = create_in(&held, "new").unwrap();
        let place = |file: &File| std::path::PathBuf::from(super::super::place(file).unwrap());
        assert_eq!(place(&file), place(&held).join("new"));
        assert_eq!(create_in(&held, "new").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        drop(file);
        assert!(!folder.join("new").exists(), "it goes with its handle");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires an elevated session with a standard local user profile"]
    fn files_created_by_elevated_setup_in_a_real_profile_pass() {
        let rules = Rules::system();
        // The harness gives each case a temporary USERPROFILE, so Windows' own list names the real one.
        let sid = ragon_supervisor::windows_service::current_user_sid().unwrap();
        let profile: String = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
            .open_subkey(format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}"))
            .unwrap()
            .get_value("ProfileImagePath")
            .unwrap();
        // From here on the held folder counts, not its name.
        let profile = hold_folder(Path::new(&profile)).unwrap();
        let place = |file: &File| std::path::PathBuf::from(super::super::place(file).unwrap());
        let account = rules.account_of(&place(&profile)).unwrap();
        assert_eq!(account, sid);
        // One new empty file, with the profile's inherited entries and the token's default owner.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let name = format!(".ragon-test-{}-{now}", std::process::id());
        let file = create_in(&profile, &name).unwrap();
        assert_eq!(place(&file), place(&profile).join(&name));
        rules.check(&file, &account).unwrap();
    }

    #[test]
    fn a_setups_own_files_pass() {
        assert_eq!(judged(MACHINE[0], &[]), Ok(()));
        assert_eq!(judged(MACHINE[1], &[]), Ok(()));
        // The passwords' folder keeps the sandbox accounts out, whatever a folder above gives them.
        let kept_out = Entry::Deny(SANDBOX.to_string(), 0x001f_01bf);
        assert_eq!(judged(MACHINE[0], std::slice::from_ref(&kept_out)), Ok(()));
        assert_eq!(judged(MACHINE[0], &[kept_out, allow(SANDBOX, READ)]), Ok(()));
    }

    #[test]
    fn another_owner_another_reader_and_what_cannot_be_judged_do_not_pass() {
        assert!(judged(ALICE, &[]).is_err());
        assert!(judged(SANDBOX, &[]).is_err());
        assert!(judge(MACHINE[0], None, &MACHINE, ALICE).is_err());
        assert!(check_file_ace(9, 0).is_err());
        let (partly, someone_else) = (Entry::Deny(SANDBOX.to_string(), 1), Entry::Deny("S-1-1-0".to_string(), ALL));
        for more in [vec![allow(SANDBOX, READ)], vec![allow("S-1-1-0", 1)], vec![partly, allow(SANDBOX, READ)], vec![someone_else, allow(SANDBOX, READ)], vec![allow(SANDBOX, READ), Entry::Deny(SANDBOX.to_string(), ALL)]] {
            assert!(judged(MACHINE[0], &more).is_err(), "{more:?}");
        }
    }
}
