//! The real [`Machine`]: process handles, tokens and the process list of Windows.

use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, INVALID_HANDLE_VALUE, LocalFree, PSID, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW};
use windows_sys::Win32::Security::{GetTokenInformation, LookupAccountSidW, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessId, GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};

use super::{Facts, Held, Machine, TO_1970};

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: an open handle of its own, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

struct Process {
    handle: Handle,
    /// Whether this account may end it.
    may_end: bool,
}

/// When the process started.
fn began(process: HANDLE) -> io::Result<u64> {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut start, mut end, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: an open process handle and four out pointers.
    if unsafe { GetProcessTimes(process, &mut start, &mut end, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(u64::from(start.dwHighDateTime) << 32 | u64::from(start.dwLowDateTime))
}

pub(super) fn started() -> Option<u64> {
    // SAFETY: the pseudo handle of this process needs no closing.
    began(unsafe { GetCurrentProcess() }).ok()
}

/// The account a process runs as, `S-1-...`.
fn owner(process: HANDLE) -> io::Result<String> {
    let mut token = 0;
    // SAFETY: an open process handle and a valid out pointer; the token is closed by its guard.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = Handle(token);
    // A TOKEN_USER and the longest SID (68 bytes) fit; u64 keeps the structure aligned.
    let (mut buffer, mut used) = ([0u64; 32], 0);
    // SAFETY: the buffer has the length given; on success it holds a TOKEN_USER whose SID points into
    // it. The text is NUL-terminated, read once and freed once.
    unsafe {
        let size = std::mem::size_of_val(&buffer) as u32;
        if GetTokenInformation(token.0, TokenUser, buffer.as_mut_ptr().cast(), size, &mut used) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut text: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let length = (0..).take_while(|&at| *text.add(at) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Ok(sid)
    }
}

impl Held for Process {
    fn facts(&self) -> io::Result<Facts> {
        let mut path = vec![0u16; 32_768];
        let mut length = path.len() as u32;
        // SAFETY: an open process handle; the path is written into the buffer, at most `length` characters.
        if unsafe { QueryFullProcessImageNameW(self.handle.0, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut length) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let image = PathBuf::from(std::ffi::OsString::from_wide(&path[..length as usize]));
        Ok(Facts { started: began(self.handle.0)?, owner: owner(self.handle.0).unwrap_or_default(), image: Windows.resolved(&image) })
    }

    fn gone(&self) -> bool {
        // SAFETY: an open process handle.
        unsafe { WaitForSingleObject(self.handle.0, 0) == WAIT_OBJECT_0 }
    }

    fn end(&self, wait: Duration) -> io::Result<()> {
        if self.gone() {
            return Ok(());
        }
        if !self.may_end {
            return Err(io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32));
        }
        // SAFETY: an open process handle with the right to end it.
        if unsafe { TerminateProcess(self.handle.0, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the same handle.
        if unsafe { WaitForSingleObject(self.handle.0, wait.as_millis() as u32) } != WAIT_OBJECT_0 {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "it did not end in time"));
        }
        Ok(())
    }
}

/// This machine.
pub struct Windows;

impl Machine for Windows {
    fn hold(&self, pid: u32) -> io::Result<Option<Box<dyn Held>>> {
        const LOOK: u32 = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        // SAFETY: plain calls; the handle goes to its guard.
        let open = |rights: u32| unsafe {
            let handle = OpenProcess(rights, 0, pid);
            if handle == 0 { Err(io::Error::last_os_error()) } else { Ok(Handle(handle)) }
        };
        let denied = |err: &io::Error| err.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32);
        let (handle, may_end) = match open(LOOK | PROCESS_TERMINATE) {
            Ok(handle) => (handle, true),
            Err(err) if denied(&err) => (open(LOOK)?, false),
            Err(err) if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => return Ok(None),
            Err(err) => return Err(err),
        };
        // Windows rounds a number it never gave out down to one it did.
        // SAFETY: an open process handle.
        if unsafe { GetProcessId(handle.0) } != pid {
            return Ok(None);
        }
        let process = Process { handle, may_end };
        Ok(if process.gone() { None } else { Some(Box::new(process)) })
    }

    fn processes(&self) -> io::Result<Vec<(u32, u32)>> {
        // SAFETY: the snapshot is checked and closed by its guard; the entry has its size set.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let snapshot = Handle(snapshot);
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut all = Vec::new();
            let mut more = Process32FirstW(snapshot.0, &mut entry);
            if more == 0 {
                return Err(io::Error::last_os_error());
            }
            while more != 0 {
                all.push((entry.th32ProcessID, entry.th32ParentProcessID));
                more = Process32NextW(snapshot.0, &mut entry);
            }
            Ok(all)
        }
    }

    fn account(&self) -> io::Result<String> {
        // SAFETY: the pseudo handle of this process needs no closing.
        owner(unsafe { GetCurrentProcess() })
    }

    fn name(&self, account: &str) -> String {
        let text: Vec<u16> = account.encode_utf16().chain(Some(0)).collect();
        let mut sid: PSID = std::ptr::null_mut();
        let (mut name, mut domain) = ([0u16; 256], [0u16; 256]);
        let (mut name_length, mut domain_length, mut kind) = (name.len() as u32, domain.len() as u32, 0);
        // SAFETY: NUL-terminated text in; the SID is freed once; the buffers have the lengths given.
        let found = unsafe {
            if ConvertStringSidToSidW(text.as_ptr(), &mut sid) == 0 {
                return account.to_string();
            }
            let found = LookupAccountSidW(
                std::ptr::null(),
                sid,
                name.as_mut_ptr(),
                &mut name_length,
                domain.as_mut_ptr(),
                &mut domain_length,
                &mut kind,
            );
            LocalFree(sid);
            found != 0
        };
        if !found {
            return account.to_string();
        }
        let text = |buffer: &[u16], length: u32| String::from_utf16_lossy(&buffer[..length as usize]);
        format!("{}\\{}", text(&domain, domain_length), text(&name, name_length))
    }

    fn booted(&self) -> Option<u64> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        // SAFETY: no arguments, cannot fail.
        let up = Duration::from_millis(unsafe { GetTickCount64() });
        Some(TO_1970 + u64::try_from(now.checked_sub(up)?.as_nanos() / 100).ok()?)
    }

    fn resolved(&self, path: &Path) -> PathBuf {
        path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
    }

    fn answers(&self, state: &Path, port: u16) -> Option<u32> {
        crate::cli::probe(state, port)?.get("pid")?.as_u64()?.try_into().ok()
    }
}

/// PowerShell of Windows itself, without a window.
pub fn powershell(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let root = std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from);
    let output = std::process::Command::new(root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|err| format!("could not run PowerShell: {err}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    Err(String::from_utf8_lossy(&output.stderr).split_whitespace().collect::<Vec<_>>().join(" "))
}
