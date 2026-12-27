//! The Windows calls behind the decisions in lib.rs.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::os::windows::io::FromRawHandle;
use std::os::windows::io::OwnedHandle;
use std::path::Path;
use std::ptr::null;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
use windows_sys::Win32::Foundation::ERROR_NONE_MAPPED;
use windows_sys::Win32::Foundation::ERROR_PATH_NOT_FOUND;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Foundation::HLOCAL;
use windows_sys::Win32::Foundation::LUID;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::AdjustTokenPrivileges;
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::EqualSid;
use windows_sys::Win32::Security::GetTokenInformation;
use windows_sys::Win32::Security::LUID_AND_ATTRIBUTES;
use windows_sys::Win32::Security::LookupAccountNameW;
use windows_sys::Win32::Security::LookupPrivilegeValueW;
use windows_sys::Win32::Security::SE_PRIVILEGE_ENABLED;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Security::TOKEN_ADJUST_PRIVILEGES;
use windows_sys::Win32::Security::TOKEN_PRIVILEGES;
use windows_sys::Win32::Security::TOKEN_QUERY;
use windows_sys::Win32::Security::TOKEN_USER;
use windows_sys::Win32::Security::TokenUser;
use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows_sys::Win32::System::Registry::REG_SZ;
use windows_sys::Win32::System::Registry::RRF_RT_REG_SZ;
use windows_sys::Win32::System::Registry::RegDeleteKeyValueW;
use windows_sys::Win32::System::Registry::RegGetValueW;
use windows_sys::Win32::System::Registry::RegSetKeyValueW;
use windows_sys::Win32::System::RemoteDesktop::WTS_CURRENT_SERVER_HANDLE;
use windows_sys::Win32::System::RemoteDesktop::WTS_PROCESS_INFOW;
use windows_sys::Win32::System::RemoteDesktop::WTSEnumerateProcessesW;
use windows_sys::Win32::System::RemoteDesktop::WTSFreeMemory;
use windows_sys::Win32::System::Threading::CreateEventExW;
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::System::Threading::OpenEventW;
use windows_sys::Win32::System::Threading::OpenProcess;
use windows_sys::Win32::System::Threading::OpenProcessToken;
use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;

use crate::Machine;
use crate::Network;
use crate::Running;

/// Below `HKEY_LOCAL_MACHINE\SOFTWARE`, where every user reads and only an administrator writes.
const KEY: &str = r"SOFTWARE\Ragon\WindowsSandbox";
const NETWORK_VALUE: &str = "Network";
const PASSWORDS_VALUE: &str = "Passwords";
/// Exists while an air-gapped command starts, in any session.
const STARTING_EVENT: &str = r"Global\RagonAirgappedCommandStarting";
/// The right to wait for an event, which is all that anyone needs here.
const SYNCHRONIZE: u32 = 0x0010_0000;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn read_value(name: &str) -> io::Result<Option<String>> {
    let mut value = [0u16; 4096];
    let mut size = std::mem::size_of_val(&value) as u32;
    // SAFETY: NUL-terminated names, and a buffer as long as said.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(KEY).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut size,
        )
    };
    match status {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => return Ok(None),
        status => return Err(io::Error::from_raw_os_error(status as i32)),
    }
    let text = &value[..size as usize / 2];
    String::from_utf16(text.strip_suffix(&[0]).unwrap_or(text)).map(Some).map_err(io::Error::other)
}

fn write_value(name: &str, text: &str) -> io::Result<()> {
    let text = wide(text);
    // SAFETY: NUL-terminated names and text, with the text's own size.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_LOCAL_MACHINE,
            wide(KEY).as_ptr(),
            wide(name).as_ptr(),
            REG_SZ,
            text.as_ptr().cast(),
            (text.len() * 2) as u32,
        )
    };
    if status == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(status as i32)) }
}

/// The machine as an elevated setup sees it, for one offline account.
struct Setup<'a> {
    offline_username: &'a str,
}

impl Machine for Setup<'_> {
    fn read(&self) -> io::Result<Option<String>> {
        read_value(NETWORK_VALUE)
    }

    fn write(&self, record: &str) -> io::Result<()> {
        write_value(NETWORK_VALUE, record)
    }

    fn starting(&self) -> io::Result<bool> {
        // SAFETY: a NUL-terminated name.
        let event = unsafe { OpenEventW(SYNCHRONIZE, 0, wide(STARTING_EVENT).as_ptr()) };
        if event == 0 {
            // SAFETY: no arguments.
            return match unsafe { GetLastError() } {
                ERROR_FILE_NOT_FOUND => Ok(false),
                // There is one, and it is somebody's who does not let us look.
                ERROR_ACCESS_DENIED => Ok(true),
                error => Err(io::Error::from_raw_os_error(error as i32)),
            };
        }
        // SAFETY: just opened, and owned by nothing else.
        drop(unsafe { OwnedHandle::from_raw_handle(event as _) });
        Ok(true)
    }

    fn running(&self) -> io::Result<Vec<Running>> {
        let Some(account) = account_sid(self.offline_username)? else { return Ok(Vec::new()) };
        may_look_at_every_process()?;
        let (mut list, mut count) = (null_mut::<WTS_PROCESS_INFOW>(), 0u32);
        // SAFETY: both results are valid for the call.
        if unsafe { WTSEnumerateProcessesW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut list, &mut count) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut found = Ok(Vec::new());
        for index in 0..count as usize {
            // SAFETY: Windows returned `count` entries.
            let process = unsafe { &*list.add(index) };
            let ours = if process.pUserSid.is_null() {
                of_account(process.ProcessId, &account)
            } else {
                // SAFETY: two valid SIDs.
                Ok(unsafe { EqualSid(process.pUserSid, account.as_ptr() as *mut c_void) } != 0)
            };
            match ours {
                Ok(true) => {
                    if let Ok(found) = &mut found {
                        found.push(Running { name: text(process.pProcessName), pid: process.ProcessId });
                    }
                }
                Ok(false) => {}
                Err(err) => {
                    found = Err(io::Error::new(err.kind(), format!("process {}: {err}", process.ProcessId)));
                    break;
                }
            }
        }
        // SAFETY: the list Windows returned, freed once.
        unsafe { WTSFreeMemory(list.cast()) };
        found
    }
}

/// A NUL-terminated name from Windows.
fn text(name: *const u16) -> String {
    if name.is_null() {
        return "a program without a name".to_string();
    }
    let mut length = 0;
    // SAFETY: Windows ends the name with a NUL.
    let name = unsafe {
        while *name.add(length) != 0 {
            length += 1;
        }
        std::slice::from_raw_parts(name, length)
    };
    String::from_utf16_lossy(name)
}

/// Whether a process that the list names without its user is `account`'s.
fn of_account(pid: u32, account: &[u8]) -> io::Result<bool> {
    // The idle process and the kernel have no user.
    if pid == 0 || pid == 4 {
        return Ok(false);
    }
    // Ended meanwhile, or one that Windows keeps even from an administrator who may debug every
    // process: only Windows' own are, and none runs as the sandbox's account.
    let not_ours = |err: io::Error| match err.raw_os_error().map(|code| code as u32) {
        Some(ERROR_INVALID_PARAMETER | ERROR_ACCESS_DENIED) => Ok(false),
        _ => Err(err),
    };
    // SAFETY: plain arguments.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process == 0 {
        return not_ours(io::Error::last_os_error());
    }
    // SAFETY: just opened, and owned by nothing else.
    let process = unsafe { OwnedHandle::from_raw_handle(process as _) };
    let mut token: HANDLE = 0;
    // SAFETY: an open process and a result valid for the call.
    if unsafe { OpenProcessToken(process.as_raw_handle() as HANDLE, TOKEN_QUERY, &mut token) } == 0 {
        return not_ours(io::Error::last_os_error());
    }
    // SAFETY: just opened, and owned by nothing else.
    let token = unsafe { OwnedHandle::from_raw_handle(token as _) };
    // A TOKEN_USER, aligned, with room for the longest SID.
    let mut user = [0u64; 16];
    let mut size = 0;
    // SAFETY: an open token and a buffer as long as said.
    let asked = unsafe {
        GetTokenInformation(
            token.as_raw_handle() as HANDLE,
            TokenUser,
            user.as_mut_ptr().cast(),
            std::mem::size_of_val(&user) as u32,
            &mut size,
        )
    };
    if asked == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Windows filled in a TOKEN_USER, whose SID lies in the same buffer.
    Ok(unsafe { EqualSid((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, account.as_ptr() as *mut c_void) } != 0)
}

/// The account's SID, or `None` when there is no such account.
fn account_sid(name: &str) -> io::Result<Option<Vec<u8>>> {
    let name = wide(name);
    let (mut sid_size, mut domain_size, mut kind) = (0u32, 0u32, 0);
    // SAFETY: asks for the sizes only.
    unsafe {
        LookupAccountNameW(null(), name.as_ptr(), null_mut(), &mut sid_size, null_mut(), &mut domain_size, &mut kind)
    };
    let error = io::Error::last_os_error();
    match error.raw_os_error().map(|code| code as u32) {
        Some(ERROR_NONE_MAPPED) => return Ok(None),
        Some(ERROR_INSUFFICIENT_BUFFER) => {}
        _ => return Err(error),
    }
    let (mut sid, mut domain) = (vec![0u8; sid_size as usize], vec![0u16; domain_size as usize]);
    // SAFETY: both buffers are as long as said.
    let found = unsafe {
        LookupAccountNameW(
            null(),
            name.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut sid_size,
            domain.as_mut_ptr(),
            &mut domain_size,
            &mut kind,
        )
    };
    if found == 0 { Err(io::Error::last_os_error()) } else { Ok(Some(sid)) }
}

/// Lets this elevated setup see the user of every process. An error where it may not.
fn may_look_at_every_process() -> io::Result<()> {
    let mut token: HANDLE = 0;
    // SAFETY: this process's own token, into a result valid for the call.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just opened, and owned by nothing else.
    let token = unsafe { OwnedHandle::from_raw_handle(token as _) };
    let mut debug = LUID { LowPart: 0, HighPart: 0 };
    // SAFETY: a NUL-terminated name and a result valid for the call.
    if unsafe { LookupPrivilegeValueW(null(), wide("SeDebugPrivilege").as_ptr(), &mut debug) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let wanted = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES { Luid: debug, Attributes: SE_PRIVILEGE_ENABLED }],
    };
    // SAFETY: an open token and one privilege, as counted.
    let adjusted = unsafe {
        AdjustTokenPrivileges(token.as_raw_handle() as HANDLE, 0, &wanted, 0, null_mut(), null_mut())
    };
    // The call succeeds without having given the privilege, and says so only here.
    // SAFETY: no arguments.
    match (adjusted, unsafe { GetLastError() }) {
        (0, error) => Err(io::Error::from_raw_os_error(error as i32)),
        (_, ERROR_SUCCESS) => Ok(()),
        (_, error) => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

/// [`crate::begins`] on this machine, for the elevated setup.
pub fn setup_begins(offline_username: &str, proxy_ports: &[u16], allow_local_binding: bool) -> io::Result<()> {
    let wanted = Network { proxy_ports: proxy_ports.to_vec(), allow_local_binding };
    crate::begins(&Setup { offline_username }, &wanted)
}

/// [`crate::done`] on this machine, for the elevated setup.
pub fn setup_done(offline_username: &str, proxy_ports: &[u16], allow_local_binding: bool) -> io::Result<()> {
    let network = Network { proxy_ports: proxy_ports.to_vec(), allow_local_binding };
    crate::done(&Setup { offline_username }, &network)
}

/// Writes down, for the elevated setup, which passwords file it is about to make. The passwords
/// themselves stay in that file.
pub fn passwords_made(users_json: &[u8]) -> io::Result<()> {
    write_value(PASSWORDS_VALUE, &crate::digest(users_json))
}

/// What the last setup wrote down. The network is read first: a setup says that it changes the network
/// before it makes new passwords, so a known network with a file's own digest belongs to that file.
pub fn recorded() -> io::Result<crate::Recorded> {
    let network = crate::network(read_value(NETWORK_VALUE)?.as_deref());
    Ok(crate::Recorded { network, passwords: read_value(PASSWORDS_VALUE)? })
}

/// Before the filters are removed: nothing is known of the network any more.
pub fn forget() -> io::Result<()> {
    // SAFETY: NUL-terminated names.
    match unsafe { RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, wide(KEY).as_ptr(), wide(NETWORK_VALUE).as_ptr()) } {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
        status => Err(io::Error::from_raw_os_error(status as i32)),
    }
}

/// An air-gapped command that is starting. Kept until its runner runs.
#[must_use]
pub struct Starting {
    _event: OwnedHandle,
}

/// Says that an air-gapped command of `codex_home` is starting, and has the setup close the network
/// first where it is not known to be closed. On an error the command must not start.
pub fn start_airgapped(codex_home: &Path) -> io::Result<Starting> {
    let event = starting_event().map_err(|err| {
        io::Error::new(err.kind(), format!("the air-gapped command was not started: this PC could not be told that it starts: {err}"))
    })?;
    crate::ensure_closed(read_value(NETWORK_VALUE), &codex_home.join(".sandbox").join("setup_marker.json"))?;
    Ok(Starting { _event: event })
}

fn starting_event() -> io::Result<OwnedHandle> {
    let mut descriptor = null_mut();
    // Everybody may see it, and nobody needs more.
    // SAFETY: a NUL-terminated text and a result valid for the call.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide("D:P(A;;0x100000;;;WD)").as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // Opens the one another command made, if there is one.
    // SAFETY: valid attributes and a NUL-terminated name.
    let event = unsafe { CreateEventExW(&attributes, wide(STARTING_EVENT).as_ptr(), 0, SYNCHRONIZE) };
    let error = io::Error::last_os_error();
    // SAFETY: Windows allocated the descriptor; it is not used after this.
    unsafe { LocalFree(descriptor as HLOCAL) };
    if event == 0 {
        return Err(error);
    }
    // SAFETY: just made, and owned by nothing else.
    Ok(unsafe { OwnedHandle::from_raw_handle(event as _) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_starting_command_is_seen_until_it_has_started() {
        let setup = Setup { offline_username: "nobody of this name" };
        let first = starting_event().unwrap();
        let second = starting_event().unwrap();
        drop(first);
        assert!(setup.starting().unwrap());
        drop(second);
        assert!(!setup.starting().unwrap());
    }

    #[test]
    fn an_account_that_does_not_exist_runs_nothing() {
        assert_eq!(Setup { offline_username: "nobody of this name" }.running().unwrap(), Vec::new());
    }

    /// Needs an elevated prompt.
    #[test]
    #[ignore = "asks for the users of every process: run it elevated"]
    fn this_process_is_found_under_its_own_account() {
        let user = std::env::var("USERNAME").unwrap();
        let running = Setup { offline_username: &user }.running().unwrap();
        assert!(running.iter().any(|process| process.pid == std::process::id()), "{running:?}");
    }
}
