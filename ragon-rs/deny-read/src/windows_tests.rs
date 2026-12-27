//! The denials on real folders and a real job. No test needs an administrator or a sandbox account.

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::Duration;
use std::time::Instant;

use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows_sys::Win32::Security::SetFileSecurityW;

use super::*;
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
