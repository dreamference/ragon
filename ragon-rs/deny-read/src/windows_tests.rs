//! The denials on real folders and a real job. No test needs an administrator or a sandbox account.

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::Duration;
use std::time::Instant;

use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows_sys::Win32::Security::SetFileSecurityW;

use super::*;
use crate::Kind;
use crate::sync_with;

/// Principals no process has.
const SID: &str = "S-1-5-21-10-20-30-1256";
const OTHER: &str = "S-1-5-21-10-20-30-1257";

fn system(sid: &str) -> Windows {
    let mut psid = null_mut();
    // SAFETY: the text ends in a zero. The SID lives as long as the test process.
    check(unsafe { ConvertStringSidToSidW(wide(sid).as_ptr(), &mut psid) }).expect("a SID");
    Windows { psid }
}

/// The entries of the access list, in Windows' own notation.
fn entries(path: &Path) -> String {
    let object = system(SID).open(path).expect("open");
    let (mut descriptor, mut text, mut length) = (null_mut(), null_mut(), 0);
    // SAFETY: Windows allocates both results; the text has the length it says.
    unsafe {
        let code = GetSecurityInfo(
            object.file.as_raw_handle() as HANDLE,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        );
        assert_eq!(code, 0);
        check(ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            &mut length,
        ))
        .expect("the access list as text");
        let all = String::from_utf16_lossy(std::slice::from_raw_parts(text, length as usize));
        LocalFree(text as _);
        LocalFree(descriptor as _);
        all[all.find('(').unwrap_or(all.len())..].trim_end_matches('\0').to_owned()
    }
}

/// Replaces the explicit entries of `path`.
fn set_entries(path: &Path, entries: &str) {
    let mut descriptor = null_mut();
    // SAFETY: the text ends in a zero and the descriptor is freed after its use.
    unsafe {
        let text = wide(&format!("D:P{entries}"));
        check(ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), 1, &mut descriptor, null_mut()))
            .expect("a descriptor");
        let path = wide(path.to_str().expect("a plain path"));
        check(SetFileSecurityW(path.as_ptr(), DACL_SECURITY_INFORMATION, descriptor)).expect("set the entries");
        LocalFree(descriptor as _);
    }
}

/// A home whose records the sandbox cannot write, as the setup leaves it.
fn home() -> tempfile::TempDir {
    let home = tempfile::tempdir().expect("home");
    let secrets = home.path().join(".sandbox-secrets");
    std::fs::create_dir(&secrets).expect("the records' folder");
    set_entries(&secrets, &format!("(D;OICI;FRFWFXSD;;;{SID})(A;OICI;FA;;;WD)"));
    home
}

fn sync(home: &Path, paths: &[&Path]) {
    let paths: Vec<PathBuf> = paths.iter().map(|path| path.to_path_buf()).collect();
    sync_with(&system(SID), home, SID, &paths, &|note| println!("{note}")).expect("sync");
}

fn folder(home: &Path) -> PathBuf {
    let folder = home.join("secret");
    std::fs::create_dir(&folder).expect("folder");
    folder
}

#[test]
fn lifting_leaves_every_other_entry_as_it_was() {
    let home = home();
    let folder = folder(home.path());
    // Denied writes and allowed reads for the same principal, denied reads for another.
    set_entries(&folder, &format!("(D;OICI;0x110156;;;{SID})(D;OICI;FR;;;{OTHER})(A;OICI;FR;;;{SID})(A;OICI;FA;;;WD)"));
    let file = folder.join("file.txt");
    std::fs::write(&file, "secret").expect("file");
    let (before, below) = (entries(&folder), entries(&file));
    let ours = format!("(D;OICI;0x1a0089;;;{SID})");
    assert!(!before.contains(&ours), "{before}");

    sync(home.path(), &[&folder]);
    sync(home.path(), &[&folder]);
    assert_eq!(entries(&folder), format!("{ours}{before}"));
    assert!(entries(&file).contains(&format!("(D;ID;0x1a0089;;;{SID})")), "{}", entries(&file));

    sync(home.path(), &[]);
    assert_eq!(entries(&folder), before);
    assert_eq!(entries(&file), below);
}

#[test]
fn a_denial_set_by_an_administrator_is_used_and_stays() {
    for rights in ["FR", "FRFW"] {
        let home = home();
        let folder = folder(home.path());
        set_entries(&folder, &format!("(D;OICI;{rights};;;{SID})(A;OICI;FA;;;WD)"));
        let before = entries(&folder);
        sync(home.path(), &[&folder]);
        assert_eq!(entries(&folder), before);
        sync(home.path(), &[]);
        assert_eq!(entries(&folder), before);
    }
}

#[test]
fn a_denial_that_does_not_cover_everything_is_not_enough() {
    // Not for what is in the folder, only for that, only one level deep, and after an allowance.
    for incomplete in [
        format!("(D;;FR;;;{SID})(A;OICI;FA;;;WD)"),
        format!("(D;OICIIO;FR;;;{SID})(A;OICI;FA;;;WD)"),
        format!("(D;OICINP;FR;;;{SID})(A;OICI;FA;;;WD)"),
        format!("(A;OICI;FA;;;WD)(D;OICI;FR;;;{SID})"),
    ] {
        let home = home();
        let folder = folder(home.path());
        set_entries(&folder, &incomplete);
        let before = entries(&folder);
        sync(home.path(), &[&folder]);
        assert_eq!(entries(&folder), format!("(D;OICI;0x1a0089;;;{SID}){before}"));
        sync(home.path(), &[]);
        assert_eq!(entries(&folder), before);
    }
}

#[test]
fn a_file_is_denied_and_lifted_too() {
    let home = home();
    let file = home.path().join("secret.env");
    std::fs::write(&file, "secret").expect("file");
    let before = entries(&file);
    sync(home.path(), &[&file]);
    assert!(entries(&file).starts_with(&format!("(D;;0x1a0089;;;{SID})")), "{}", entries(&file));
    sync(home.path(), &[]);
    assert_eq!(entries(&file), before);
}

#[test]
fn nothing_is_lifted_when_the_sandbox_may_write_the_records() {
    let home = home();
    let folder = folder(home.path());
    sync(home.path(), &[&folder]);
    let denied = entries(&folder);
    set_entries(&home.path().join(".sandbox-secrets"), "(A;OICI;FA;;;WD)");
    sync(home.path(), &[]);
    assert_eq!(entries(&folder), denied);
}

const PROTECTED: &str = "(D;OICI;0x1f0156;;;S-1-5-21-10-20-30-1256)";

fn leases(home: &Path) -> PathBuf {
    home.join(".sandbox-secrets").join("deny-read-leases")
}

/// The command makes the folder first, without rights of its own; the setup adds them once, and what is
/// in it already gets them too.
#[test]
fn the_folder_of_the_leases_gets_its_own_entry_and_hands_it_down() {
    let home = home();
    // As before the first setup: the records' folder is not locked yet.
    set_entries(&home.path().join(".sandbox-secrets"), "(A;OICI;FA;;;WD)");
    let folder = folder(home.path());
    let lease = Lease::begin(home.path(), std::slice::from_ref(&folder)).expect("lease").expect("a lease");
    let file = std::fs::read_dir(leases(home.path())).expect("leases").next().expect("one").expect("one").path();
    assert!(!entries(&file).contains(SID), "{}", entries(&file));
    sync(home.path(), &[&folder]);
    sync(home.path(), &[&folder]);
    let now = entries(&leases(home.path()));
    assert!(now.starts_with(PROTECTED), "{now}");
    assert_eq!(now.matches("0x1f0156").count(), 1, "{now}");
    assert!(entries(&file).starts_with(&format!("(D;ID;0x1f0156;;;{SID})")), "{}", entries(&file));
    let system = system(SID);
    let open = system.open_record(&file, Kind::File, None).expect("the lease");
    assert!(system.protected(&open).expect("its rights"));
    drop(lease);
}

#[test]
fn nothing_is_lifted_when_the_sandbox_may_write_the_leases() {
    // Only inherited rights, too few, not for the files, after an allowance.
    for open in [
        "(A;OICI;FA;;;WD)".to_owned(),
        format!("(D;OICI;FW;;;{SID})(A;OICI;FA;;;WD)"),
        format!("(D;;0x1f0156;;;{SID})(A;OICI;FA;;;WD)"),
        format!("(A;OICI;FA;;;WD){PROTECTED}"),
    ] {
        let home = home();
        let folder = folder(home.path());
        sync(home.path(), &[&folder]);
        let denied = entries(&folder);
        set_entries(&leases(home.path()), &open);
        sync(home.path(), &[]);
        assert_eq!(entries(&folder), denied, "{open}");
    }
}

#[test]
fn nothing_is_lifted_when_the_sandbox_may_write_one_lease() {
    let home = home();
    let folder = folder(home.path());
    sync(home.path(), &[&folder]);
    let denied = entries(&folder);
    let file = leases(home.path()).join("1-0");
    std::fs::write(&file, "0{}").expect("a lease");
    set_entries(&file, "(A;;FA;;;WD)");
    sync(home.path(), &[]);
    assert_eq!(entries(&folder), denied);
    assert!(file.exists());
}

/// A junction needs no right that an ordinary user lacks.
#[test]
fn a_junction_does_not_pass_for_the_folder_of_the_leases() {
    let home = home();
    let folder = folder(home.path());
    sync(home.path(), &[&folder]);
    let denied = entries(&folder);
    let elsewhere = home.path().join("elsewhere");
    std::fs::rename(leases(home.path()), &elsewhere).expect("move");
    let made = Command::new("cmd").args(["/c", "mklink", "/j"]).arg(leases(home.path())).arg(&elsewhere).status();
    assert!(made.expect("mklink").success());
    sync(home.path(), &[]);
    assert_eq!(entries(&folder), denied);
}

#[test]
fn a_record_is_opened_only_where_it_should_be() {
    let home = home();
    let folder = folder(home.path());
    std::fs::write(folder.join("1-0"), "").expect("a file");
    let system = system(SID);
    let open = |path: &Path, kind, inside| system.open_record(path, kind, inside);
    let (root, inside) = (open(home.path(), Kind::Folder, None), open(&folder, Kind::Folder, None));
    let (root, inside) = (root.expect("the home"), inside.expect("the folder"));
    assert!(open(&folder, Kind::Folder, Some(&root)).is_ok());
    assert!(open(&folder.join("1-0"), Kind::File, Some(&inside)).is_ok());
    assert!(open(&folder.join("1-0"), Kind::File, Some(&root)).is_err(), "in another folder");
    assert!(open(&folder.join("1-0"), Kind::Folder, Some(&inside)).is_err(), "a file");
    assert!(open(&folder, Kind::File, Some(&root)).is_err(), "a folder");
    assert_eq!(system.names(&inside).expect("names"), ["1-0"]);
    assert_eq!(system.names(&inside).expect("the same names again"), ["1-0"]);
    // While it is open nobody puts another in its place.
    assert!(std::fs::rename(&folder, home.path().join("moved")).is_err());
}

#[test]
fn a_whole_drive_is_refused() {
    let folder = std::env::temp_dir();
    let drive = folder.ancestors().last().expect("the drive");
    let error = system(SID).open(drive).err().expect("no drive");
    assert_eq!(error.to_string(), "reads of a whole drive cannot be denied");
}

/// A command starts a process that outlives it and tries to leave the job: the denial stays for it.
#[test]
fn a_process_left_behind_keeps_the_denial() {
    const CREATE_SUSPENDED: u32 = 0x4;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let me = std::env::current_exe().expect("this test");
    if let Ok(pid_file) = std::env::var("RAGON_DENY_READ_CREW") {
        // In the job: Windows refuses to let the child out, so it is started inside.
        let ping = |flags| Command::new("ping").args(["-n", "60", "127.0.0.1"]).creation_flags(flags).spawn();
        let left = ping(CREATE_BREAKAWAY_FROM_JOB).or_else(|_| ping(0)).expect("ping");
        std::fs::write(pid_file, left.id().to_string()).expect("its number");
        std::process::exit(0);
    }
    let home = home();
    let folder = folder(home.path());
    let before = entries(&folder);
    let pid_file = home.path().join("left.pid");
    let lease = Lease::begin(home.path(), std::slice::from_ref(&folder)).expect("lease").expect("a lease");
    sync(home.path(), &[&folder]);
    let denied = entries(&folder);
    let mut command = Command::new(me)
        .args(["--exact", "windows::tests::a_process_left_behind_keeps_the_denial"])
        .env("RAGON_DENY_READ_CREW", &pid_file)
        .creation_flags(CREATE_SUSPENDED)
        .spawn()
        .expect("the command");
    let thread = first_thread(command.id());
    lease.contain(command.as_raw_handle() as HANDLE, thread.as_raw_handle() as HANDLE).expect("contain");
    command.wait().expect("its end");
    let left: u32 = std::fs::read_to_string(&pid_file).expect("the process left behind").parse().expect("a number");
    drop(lease);
    sync(home.path(), &[]);
    assert_eq!(entries(&folder), denied, "a process still runs");
    let killed = Command::new("taskkill").args(["/f", "/pid", &left.to_string()]).status().expect("taskkill");
    assert!(killed.success());
    let end = Instant::now() + Duration::from_secs(20);
    while entries(&folder) != before {
        assert!(Instant::now() < end, "the denial stayed");
        std::thread::sleep(Duration::from_millis(100));
        sync(home.path(), &[]);
    }
}

/// The only thread of a process that was made suspended.
fn first_thread(pid: u32) -> OwnedHandle {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::CreateToolhelp32Snapshot;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::TH32CS_SNAPTHREAD;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::THREADENTRY32;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::Thread32First;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::Thread32Next;
    use windows_sys::Win32::System::Threading::OpenThread;
    use windows_sys::Win32::System::Threading::THREAD_SUSPEND_RESUME;
    // SAFETY: the snapshot stays open through the loop and the entry has its size set.
    unsafe {
        let snapshot = OwnedHandle::from_raw_handle(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) as _);
        let mut entry: THREADENTRY32 = zeroed();
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut more = Thread32First(snapshot.as_raw_handle() as HANDLE, &mut entry);
        while more != 0 {
            if entry.th32OwnerProcessID == pid {
                return OwnedHandle::from_raw_handle(OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) as _);
            }
            more = Thread32Next(snapshot.as_raw_handle() as HANDLE, &mut entry);
        }
    }
    panic!("no thread of process {pid}");
}
