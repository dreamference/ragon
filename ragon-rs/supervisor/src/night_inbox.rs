//! Whose files the worker of a Windows node's Night Shift takes (tracker #4139). The requests of
//! `jobs\night-inbox` come from the account a primary logs in as ([`JOB_ACCOUNT`]), but the jobs
//! folder around it is written by the jobs, their sandbox and the services beside the node too. So:
//!
//! - The folder's access list names SYSTEM, the administrators, the node's services and that account
//!   ([`access`]), and nothing comes down to it from the jobs folder.
//! - Each file is opened once ([`open`]), and what was opened is asked: a plain file with one name,
//!   owned by the account that writes such files. Its name and its text say nothing about that.

mod directory;
pub use directory::Directory;

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

/// The account sshd lets a primary into on a Windows node (install.ps1 `$NodeJobAccount`).
pub const JOB_ACCOUNT: &str = "RagonJob";

/// Opens `path` for reading when it is a plain file with one name that one of `owners` owns: each
/// a SID on Windows, a user id elsewhere. A link is opened as itself, never followed.
///
/// # Errors
/// `NotFound`: there is none. Anything else: it is another kind of file, or that cannot be told.
pub fn open(path: &Path, owners: &[String]) -> io::Result<File> {
    let file = system::open(OpenOptions::new().read(true), path)?;
    verify(&file, owners)?;
    Ok(file)
}

fn matches_writer(file: &File, owners: &[String]) -> io::Result<bool> {
    let (names, owner) = system::names_and_owner(file)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&meta) & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Ok(false);
    }
    Ok(meta.is_file() && names == 1 && owners.contains(&owner))
}

fn verify(file: &File, owners: &[String]) -> io::Result<()> {
    if matches_writer(file, owners)? {
        return Ok(());
    }
    Err(io::Error::new(io::ErrorKind::PermissionDenied, "not a plain file of the account that writes it"))
}

/// The owners of the files that this process makes.
///
/// # Errors
/// The system does not tell who it runs as.
pub fn own() -> io::Result<Vec<String>> {
    system::own()
}

/// The SID of an account, `None` when there is no such account; one named alone is this machine's,
/// never a domain's of that name.
///
/// # Errors
/// The system could not tell: the account may well be there.
#[cfg(windows)]
pub fn account(name: &str) -> io::Result<Option<String>> {
    let machine = || std::env::var("COMPUTERNAME").map_err(io::Error::other);
    let named = if name.contains('\\') { name.to_string() } else { format!(r"{}\{name}", machine()?) };
    found(crate::sidecar_run::find_sid(&named))
}

/// [`account`] for a caller that takes nothing without an answer and asks again.
#[cfg(windows)]
pub fn sid(account: &str) -> Option<String> {
    self::account(account).ok().flatten()
}

/// Only this one answer says that an account is not there.
#[cfg_attr(not(windows), allow(dead_code))]
fn found(answer: io::Result<String>) -> io::Result<Option<String>> {
    const ERROR_NONE_MAPPED: i32 = 1332;
    match answer {
        Err(e) if e.raw_os_error() == Some(ERROR_NONE_MAPPED) => Ok(None),
        answer => answer.map(Some),
    }
}

const SYSTEM: &str = "S-1-5-18";
const ADMINISTRATORS: &str = "S-1-5-32-544";

/// Type, trustee SID, access mask and inheritance flags of one Windows ACE.
pub type Ace = (u8, String, u32, u8);

const FULL: u32 = 0x001F_01FF;
const MODIFY: u32 = 0x0013_01BF;
const OBJECT_AND_CONTAINER_INHERIT: u8 = 3;

fn grants<'a>(services: &'a [&'a str], job: Option<&'a str>) -> impl Iterator<Item = (&'a str, u32)> {
    let mut granted = std::collections::BTreeSet::new();
    [(SYSTEM, FULL), (ADMINISTRATORS, FULL)]
        .into_iter()
        .chain(services.iter().copied().chain(job).map(|sid| (sid, MODIFY)))
        .filter(move |(sid, _)| granted.insert(*sid))
}

/// The icacls arguments, one call each, that give the folder of the requests to the administrators and
/// close it to every account but SYSTEM, them, `services` and `job`: SIDs, `job` none where a node has
/// no such account. `/L`: a link put in its place meanwhile is changed itself.
pub fn access(services: &[&str], job: Option<&str>) -> Vec<Vec<String>> {
    let words = |words: &[&str]| words.iter().map(ToString::to_string).collect::<Vec<_>>();
    let mut closed = words(&["/inheritance:r"]);
    for (sid, mask) in grants(services, job) {
        let rights = if mask == FULL { "F" } else { "M" };
        closed.extend(["/grant:r".to_string(), format!("*{sid}:(OI)(CI){rights}")]);
    }
    // First the owner, who could change the list again; then every entry somebody wrote in it.
    vec![words(&["/setowner", "*S-1-5-32-544"]), words(&["/reset"]), closed]
}

/// The calls of [`access`] that a folder still needs, none for one that is right: it belongs to `owner`
/// and has these entries (including their inheritance flags). While it is closed to every other account it is not
/// opened again (`/reset`) for an entry that is missing.
pub fn repair(owner: &str, protected: bool, aces: &[Ace], services: &[&str], job: Option<&str>) -> Vec<Vec<String>> {
    let required = grants(services, job).collect::<std::collections::BTreeMap<_, _>>();
    let closed = owner == ADMINISTRATORS && protected && aces.iter().all(|(kind, sid, _, _)| *kind == 0 && required.contains_key(sid.as_str()));
    let whole = aces.len() == required.len() && required.iter().all(|(who, rights)| {
        aces.iter().any(|(_, sid, mask, flags)| sid == who && mask == rights && *flags == OBJECT_AND_CONTAINER_INHERIT)
    });
    let mut calls = access(services, job);
    if closed {
        calls.drain(..if whole { calls.len() } else { calls.len() - 1 });
    }
    calls
}

#[cfg(unix)]
mod system {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::Path;

    #[cfg(target_os = "linux")]
    const NOT_THROUGH_A_LINK: i32 = if cfg!(any(target_arch = "aarch64", target_arch = "arm")) { 0o100000 } else { 0o400000 };
    #[cfg(not(target_os = "linux"))]
    const NOT_THROUGH_A_LINK: i32 = 0x100;
    /// A pipe in the file's place must not hold the caller.
    const NOT_WAITING: i32 = if cfg!(target_os = "linux") { 0o4000 } else { 0x4 };

    pub fn open(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
        options.custom_flags(NOT_THROUGH_A_LINK | NOT_WAITING).open(path)
    }

    pub fn names_and_owner(file: &File) -> io::Result<(u64, String)> {
        let meta = file.metadata()?;
        Ok((meta.nlink(), meta.uid().to_string()))
    }

    pub fn own() -> io::Result<Vec<String>> {
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        // SAFETY: geteuid has no preconditions and cannot fail.
        Ok(vec![unsafe { geteuid() }.to_string()])
    }
}

#[cfg(windows)]
mod system {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree, PSID};
    use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, GetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_OWNER, TOKEN_QUERY, TokenOwner};
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, GetFileInformationByHandle};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// The link itself, whose metadata then says it is no file.
    pub fn open(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).open(path)
    }

    pub fn names_and_owner(file: &File) -> io::Result<(u64, String)> {
        let handle = file.as_raw_handle() as HANDLE;
        let (mut owner, mut descriptor): (PSID, PSECURITY_DESCRIPTOR) = (std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: the handle is open for reading, which includes its security; every out pointer is
        // valid; the owner points into the descriptor, which is freed once, after it was read.
        unsafe {
            let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            if GetFileInformationByHandle(handle, &mut info) == 0 {
                return Err(io::Error::last_os_error());
            }
            let (none, no_list) = (std::ptr::null_mut(), std::ptr::null_mut());
            let status = GetSecurityInfo(handle, SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, &mut owner, none, no_list, std::ptr::null_mut(), &mut descriptor);
            if status != 0 {
                return Err(io::Error::from_raw_os_error(status as i32));
            }
            let sid = text(owner);
            LocalFree(descriptor);
            Ok((u64::from(info.nNumberOfLinks), sid?))
        }
    }

    /// The account, and the owner Windows gives the files it makes: the administrators' group for an
    /// elevated shell or SYSTEM.
    pub fn own() -> io::Result<Vec<String>> {
        // SAFETY: the token is closed once; the buffer is as large as the first call asks for, and
        // holds a TOKEN_OWNER whose SID lies inside it.
        let owner = unsafe {
            let mut token: HANDLE = 0;
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut size = 0u32;
            GetTokenInformation(token, TokenOwner, std::ptr::null_mut(), 0, &mut size);
            let mut buffer = vec![0u64; (size as usize).div_ceil(8).max(1)];
            let read = GetTokenInformation(token, TokenOwner, buffer.as_mut_ptr().cast(), size, &mut size);
            let failed = io::Error::last_os_error();
            CloseHandle(token);
            if read == 0 {
                return Err(failed);
            }
            text((*buffer.as_ptr().cast::<TOKEN_OWNER>()).Owner)?
        };
        Ok(vec![crate::windows_service::current_user_sid()?, owner])
    }

    /// `sid` as `S-1-...`.
    ///
    /// # Safety
    /// It is null or a valid SID.
    unsafe fn text(sid: PSID) -> io::Result<String> {
        if sid.is_null() {
            return Err(io::Error::other("the file has no owner"));
        }
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: a valid SID in; the text that comes out ends with a zero and is freed once.
        unsafe {
            if ConvertSidToStringSidW(sid, &mut text) == 0 {
                return Err(io::Error::last_os_error());
            }
            let length = (0..).take_while(|&at| *text.add(at) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
            Ok(sid)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("night-inbox-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn refused(path: &Path, owners: &[String]) {
        assert!(open(path, owners).is_err_and(|e| e.kind() != io::ErrorKind::NotFound), "{} was opened", path.display());
    }

    #[test]
    fn a_directory_handle_identifies_its_original_folder() {
        let root = folder("directory-identity");
        let path = root.join("inbox");
        let retired = root.join("retired");
        std::fs::create_dir(&path).unwrap();
        let directory = Directory::open(&path).unwrap();
        directory.check_location().unwrap();
        #[cfg(unix)]
        {
            std::fs::rename(&path, &retired).unwrap();
            std::fs::create_dir(&path).unwrap();
            assert!(directory.check_location().is_err());
        }
        #[cfg(windows)]
        {
            assert!(std::fs::rename(&path, &retired).is_err());
            directory.check_location().unwrap();
        }
        drop(directory);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_a_plain_file_with_one_name_and_the_right_owner_is_opened() {
        let dir = folder("open");
        let (file, second, own) = (dir.join("file"), dir.join("second"), own().unwrap());
        assert_eq!(open(&file, &own).unwrap_err().kind(), io::ErrorKind::NotFound);
        std::fs::write(&file, "text").unwrap();
        let mut text = String::new();
        open(&file, &own).unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "text");
        // Another account's, and one of nobody we know.
        refused(&file, &["S-1-5-80-1-2-3-4-5".to_string(), "4294967294".to_string()]);
        refused(&file, &[]);
        refused(&dir, &own);
        std::fs::hard_link(&file, &second).unwrap();
        refused(&file, &own);
        refused(&second, &own);
        std::fs::remove_file(&second).unwrap();
        open(&file, &own).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_and_a_pipe_are_refused_at_once() {
        let dir = folder("link");
        let (file, link, pipe, own) = (dir.join("file"), dir.join("link"), dir.join("pipe"), own().unwrap());
        std::fs::write(&file, "text").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        refused(&link, &own);
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        refused(&pipe, &own);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The access list on Windows itself: what the jobs folder hands down does not reach the requests.
    #[cfg(windows)]
    #[test]
    fn the_folder_of_the_requests_takes_nothing_from_the_jobs_folder() {
        let jobs = folder("access");
        let inbox = jobs.join("night-inbox");
        std::fs::create_dir(&inbox).unwrap();
        let icacls = |path: &Path, args: &[String]| {
            let out = std::process::Command::new("icacls").arg(path).args(args).output().unwrap();
            assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stdout));
        };
        // Everyone stands for the accounts of the jobs' sandbox.
        icacls(&jobs, &["/grant".into(), "*S-1-1-0:(OI)(CI)M".into()]);
        icacls(&inbox, &["/grant".into(), "*S-1-1-0:(OI)(CI)M".into()]);
        let me = crate::windows_service::current_user_sid().unwrap();
        for args in access(&["S-1-5-80-1-2-3-4-5"], Some(&me)) {
            // Only an elevated shell gives a file to the administrators.
            if args[0] != "/setowner" {
                icacls(&inbox, &args);
            }
        }
        let request = inbox.join("request");
        std::fs::write(&request, "text").unwrap();
        for path in [&inbox, &request] {
            let (_, mut sids) = crate::sidecar_run::dacl(path).unwrap();
            sids.sort();
            let mut expected = [me.as_str(), "S-1-5-18", "S-1-5-32-544", "S-1-5-80-1-2-3-4-5"].map(|sid| (0u8, sid.to_string())).to_vec();
            expected.sort();
            assert_eq!(sids, expected, "{}", path.display());
        }
        let _ = std::fs::remove_dir_all(jobs);
    }

    /// A look that failed must not pass for a machine without the account: the folder would be closed to it.
    #[test]
    fn only_the_answer_that_there_is_none_says_that_an_account_is_not_there() {
        assert_eq!(found(Ok("S-job".into())).unwrap().as_deref(), Some("S-job"));
        assert_eq!(found(Err(io::Error::from_raw_os_error(1332))).unwrap(), None);
        // The domain does not answer, the lookup service does not, access is denied, memory is short.
        for code in [1789, 1722, 5, 8] {
            assert_eq!(found(Err(io::Error::from_raw_os_error(code))).unwrap_err().raw_os_error(), Some(code));
        }
        assert!(found(Err(io::Error::other("its SID cannot be read"))).is_err());
    }

    #[test]
    fn a_folder_is_repaired_as_far_as_it_is_wrong() {
        const FULL: u32 = 0x001F_01FF;
        const M: u32 = 0x0013_01BF;
        let services = ["S-night", "S-node"];
        let entries = |list: &[(&str, u32)]| list.iter().map(|(sid, mask)| (0u8, sid.to_string(), *mask, OBJECT_AND_CONTAINER_INHERIT)).collect::<Vec<_>>();
        let right = entries(&[(SYSTEM, FULL), (ADMINISTRATORS, FULL), ("S-night", M), ("S-node", M), ("S-job", M)]);
        let all = access(&services, Some("S-job"));
        let grants = all[2..].to_vec();
        let calls = |owner: &str, protected: bool, aces: &[Ace]| repair(owner, protected, aces, &services, Some("S-job"));
        assert!(calls(ADMINISTRATORS, true, &right).is_empty());
        // Made while the account was not there or could not be found: only the grants, never open meanwhile.
        assert_eq!(calls(ADMINISTRATORS, true, &right[..4]), grants);
        let mut reads = right.clone();
        reads[4].2 = 0x0012_00A9;
        assert_eq!(calls(ADMINISTRATORS, true, &reads), grants);
        for (index, wrong) in [(0, M), (1, M), (2, FULL), (4, FULL)] {
            let mut altered = right.clone();
            altered[index].2 = wrong;
            assert_eq!(calls(ADMINISTRATORS, true, &altered), grants, "grant {index}");
        }
        for flags in [0, 1, 2, 7, 11, 19] {
            let mut altered = right.clone();
            altered[4].3 = flags;
            assert_eq!(calls(ADMINISTRATORS, true, &altered), grants);
        }
        // The list of an earlier version (inherited), another owner, another account, an entry that denies.
        assert_eq!(calls(ADMINISTRATORS, false, &right), all);
        assert_eq!(calls("S-job", true, &right), all);
        let mut more = right.clone();
        more.push((0, "S-sandbox".into(), M, 3));
        assert_eq!(calls(ADMINISTRATORS, true, &more), all);
        more[5] = (1, "S-job".into(), M, 3);
        assert_eq!(calls(ADMINISTRATORS, true, &more), all);
        // The account was removed, or made anew under the same name: its old entry goes.
        assert_eq!(repair(ADMINISTRATORS, true, &right, &services, None), access(&services, None));
        assert_eq!(repair(ADMINISTRATORS, true, &right, &services, Some("S-new")), access(&services, Some("S-new")));
    }

    #[test]
    fn a_local_system_node_keeps_the_system_full_control_grant() {
        let services = ["S-night", SYSTEM];
        let right = [(SYSTEM, FULL), (ADMINISTRATORS, FULL), ("S-night", MODIFY), ("S-job", MODIFY)]
            .map(|(sid, mask)| (0, sid.to_string(), mask, OBJECT_AND_CONTAINER_INHERIT));
        assert!(repair(ADMINISTRATORS, true, &right, &services, Some("S-job")).is_empty());

        let mut reduced = right;
        reduced[0].2 = MODIFY;
        let calls = repair(ADMINISTRATORS, true, &reduced, &services, Some("S-job"));
        assert_eq!(
            calls,
            vec![vec![
                "/inheritance:r",
                "/grant:r", "*S-1-5-18:(OI)(CI)F",
                "/grant:r", "*S-1-5-32-544:(OI)(CI)F",
                "/grant:r", "*S-night:(OI)(CI)M",
                "/grant:r", "*S-job:(OI)(CI)M",
            ]],
        );
    }

    #[test]
    fn the_folder_of_the_requests_is_closed_to_all_but_the_accounts_that_use_it() {
        let calls = access(&["S-night", "S-node"], Some("S-job"));
        let last = calls.last().unwrap().join(" ");
        assert_eq!(
            last,
            "/inheritance:r /grant:r *S-1-5-18:(OI)(CI)F /grant:r *S-1-5-32-544:(OI)(CI)F /grant:r *S-night:(OI)(CI)M /grant:r *S-node:(OI)(CI)M /grant:r *S-job:(OI)(CI)M"
        );
        assert_eq!(calls[..2], [vec!["/setowner".to_string(), "*S-1-5-32-544".into()], vec!["/reset".to_string()]]);
        assert!(!access(&["S-night"], None).concat().join(" ").contains("S-job"));
    }
}
