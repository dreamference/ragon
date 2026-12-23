//! The denials on real folders. No test needs an administrator or a sandbox account.

use super::*;
use crate::sync_with;
use std::time::Duration;
use std::time::Instant;
use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;

/// Principals no process has.
const SID: &str = "S-1-5-21-10-20-30-1256";
const OTHER: &str = "S-1-5-21-10-20-30-1257";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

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
        all[all.find('(').unwrap_or(all.len())..]
            .trim_end_matches('\0')
            .to_owned()
    }
}

/// Replaces the explicit entries of `path`.
fn set_entries(path: &Path, entries: &str) {
    let mut descriptor = null_mut();
    // SAFETY: the text ends in a zero and the descriptor is freed after its use.
    unsafe {
        let text = wide(&format!("D:P{entries}"));
        check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        ))
        .expect("a descriptor");
        let path = wide(path.to_str().expect("a plain path"));
        check(SetFileSecurityW(
            path.as_ptr(),
            DACL_SECURITY_INFORMATION,
            descriptor,
        ))
        .expect("set the entries");
        LocalFree(descriptor as _);
    }
}

fn sync(home: &Path, sid: &str, paths: &[&Path]) {
    let paths: Vec<PathBuf> = paths.iter().map(|path| path.to_path_buf()).collect();
    sync_with(&system(sid), home, sid, &paths, &|note| println!("{note}")).expect("sync");
}

/// Syncs with nothing asked for until `path` has these entries again. A process of this session that
/// does not let itself be asked may start during the test, and holds the denial while it runs.
fn lifted(home: &Path, path: &Path, expected: &str) {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        sync(home, SID, &[]);
        let now = entries(path);
        if now == expected {
            return;
        }
        assert!(Instant::now() < end, "left: {now}\nexpected: {expected}");
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[test]
fn lifting_leaves_every_other_entry_as_it_was() {
    let home = tempfile::tempdir().expect("home");
    let folder = home.path().join("secret");
    std::fs::create_dir(&folder).expect("folder");
    // Denied writes and allowed reads for the same principal, denied reads for another.
    set_entries(
        &folder,
        &format!(
            "(D;OICI;0x110156;;;{SID})(D;OICI;FR;;;{OTHER})(A;OICI;FR;;;{SID})(A;OICI;FA;;;WD)"
        ),
    );
    let file = folder.join("file.txt");
    std::fs::write(&file, "secret").expect("file");
    let (before, below) = (entries(&folder), entries(&file));
    let ours = format!("(D;OICI;FR;;;{SID})");
    assert!(!before.contains(&ours), "{before}");

    sync(home.path(), SID, &[&folder]);
    sync(home.path(), SID, &[&folder]);
    assert_eq!(entries(&folder), format!("{ours}{before}"));
    let object = system(SID).open(&file).expect("open the file");
    assert_eq!(
        system(SID).denied(&object).expect("its denials"),
        Denied::Inherited
    );

    lifted(home.path(), &folder, &before);
    assert_eq!(entries(&file), below);
}

#[test]
fn a_denial_of_reads_and_writes_set_by_an_administrator_stays() {
    let home = tempfile::tempdir().expect("home");
    let folder = home.path().join("secret");
    std::fs::create_dir(&folder).expect("folder");
    set_entries(&folder, &format!("(D;OICI;FRFW;;;{SID})(A;OICI;FA;;;WD)"));
    let before = entries(&folder);
    sync(home.path(), SID, &[&folder]);
    assert_eq!(entries(&folder), before);
    sync(home.path(), SID, &[]);
    assert_eq!(entries(&folder), before);
}

#[test]
fn a_file_is_denied_and_lifted_too() {
    let home = tempfile::tempdir().expect("home");
    let file = home.path().join("secret.env");
    std::fs::write(&file, "secret").expect("file");
    let before = entries(&file);
    sync(home.path(), SID, &[&file]);
    assert!(
        entries(&file).starts_with(&format!("(D;;FR;;;{SID})")),
        "{}",
        entries(&file)
    );
    lifted(home.path(), &file, &before);
}

#[test]
fn a_whole_drive_is_refused() {
    let folder = std::env::temp_dir();
    let drive = folder.ancestors().last().expect("the drive");
    let error = system(SID).open(drive).err().expect("no drive");
    assert_eq!(error.to_string(), "reads of a whole drive cannot be denied");
}

#[test]
fn a_starting_command_is_seen_until_its_file_is_closed() {
    let home = tempfile::tempdir().expect("home");
    let folder = home.path().join("secret");
    std::fs::create_dir(&folder).expect("folder");
    let before = entries(&folder);
    let starting = crate::hold(home.path(), std::slice::from_ref(&folder)).expect("hold");
    sync(home.path(), SID, &[&folder]);
    sync(home.path(), SID, &[]);
    assert_ne!(entries(&folder), before);
    drop(starting);
    lifted(home.path(), &folder, &before);
}

#[test]
fn processes_are_found_by_the_principal_in_their_token() {
    // SAFETY: the token is owned and the buffer is as large as Windows asks.
    let own = unsafe {
        let mut token = 0;
        check(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))
        .expect("own token");
        let _token = OwnedHandle::from_raw_handle(token as _);
        let mut bytes = 0;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut bytes);
        // The SID must outlive this block.
        let buffer = vec![0_u64; (bytes as usize).div_ceil(8)].leak();
        check(GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
        ))
        .expect("own user");
        Windows {
            psid: (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid,
        }
    };
    let has = |system: &Windows, pid| {
        let found = system.processes().expect("processes");
        found
            .iter()
            .any(|process| process.pid == pid && process.started != 0)
    };
    let mut child = std::process::Command::new("ping")
        .args(["-n", "60", "127.0.0.1"])
        .spawn()
        .expect("ping");
    assert!(has(&own, std::process::id()));
    assert!(has(&own, child.id()));
    assert!(!has(&system(SID), child.id()));
    child.kill().expect("kill");
    child.wait().expect("wait");
    // Its handle is still open here, so its number is not used again.
    assert!(!has(&own, child.id()));
}
