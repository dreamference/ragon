//! The real [`Machine`]: process handles, tokens and the process list of Windows.

use std::collections::BTreeSet;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows_sys::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, LocalFree, NTSTATUS, PSID,
    RtlNtStatusToDosError, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING, WAIT_OBJECT_0,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER};
use windows_sys::Win32::Networking::WinSock::AF_INET;
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW};
use windows_sys::Win32::Security::{GetTokenInformation, LookupAccountSidW, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessId, GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_BASIC_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};

use super::{Answer, Facts, Held, Listed, Machine};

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

fn nt(status: NTSTATUS) -> io::Error {
    // SAFETY: a plain conversion.
    io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32)
}

/// The number of the process that started it, as the process itself has it.
fn parent(process: HANDLE) -> io::Result<u32> {
    // SAFETY: an open process handle; the structure is plain data and has the length given.
    unsafe {
        let mut basic: PROCESS_BASIC_INFORMATION = std::mem::zeroed();
        let size = std::mem::size_of::<PROCESS_BASIC_INFORMATION>() as u32;
        let status = NtQueryInformationProcess(process, ProcessBasicInformation, (&raw mut basic).cast(), size, std::ptr::null_mut());
        if status < 0 { Err(nt(status)) } else { Ok(basic.InheritedFromUniqueProcessId as u32) }
    }
}

/// One entry of the list of all processes (`SYSTEM_PROCESS_INFORMATION`), up to what is read here;
/// windows-sys has the start time among its reserved fields.
#[repr(C)]
struct Entry {
    next: u32,
    _threads: u32,
    _counts: [i64; 3],
    started: i64,
    _times: [i64; 2],
    name: UNICODE_STRING,
    _priority: i32,
    pid: usize,
    parent: usize,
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
        Ok(Facts { started: began(self.handle.0)?, parent: parent(self.handle.0)?, owner: owner(self.handle.0).unwrap_or_default(), image: Windows.resolved(&image) })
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

    fn processes(&self) -> io::Result<Vec<Listed>> {
        let mut buffer = vec![0u64; 1 << 16];
        loop {
            let mut used = 0;
            let size = std::mem::size_of_val(buffer.as_slice()) as u32;
            // SAFETY: the buffer has the length given.
            let status = unsafe { NtQuerySystemInformation(SystemProcessInformation, buffer.as_mut_ptr().cast(), size, &mut used) };
            if status == STATUS_INFO_LENGTH_MISMATCH && buffer.len() < 1 << 24 {
                buffer.resize(buffer.len() * 2, 0);
                continue;
            }
            if status < 0 {
                return Err(nt(status));
            }
            break;
        }
        let mut all = Vec::new();
        let mut at = 0;
        loop {
            // SAFETY: Windows wrote whole entries into the buffer, each `next` bytes after the one before,
            // and the names they point to; the buffer is not changed while they are read.
            let entry = unsafe { buffer.as_ptr().cast::<u8>().add(at).cast::<Entry>().read_unaligned() };
            let name = if entry.name.Buffer.is_null() {
                String::new()
            } else {
                // SAFETY: as above; the length is in bytes.
                String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(entry.name.Buffer, usize::from(entry.name.Length) / 2) })
            };
            all.push(Listed { pid: entry.pid as u32, parent: entry.parent as u32, started: entry.started as u64, name });
            if entry.next == 0 {
                return Ok(all);
            }
            at += entry.next as usize;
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

    fn resolved(&self, path: &Path) -> PathBuf {
        path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
    }

    /// The IPv4 table: a server that has no listener there does not start (`cli::bind`).
    fn listens(&self, pid: u32, port: u16) -> io::Result<bool> {
        let mut table = vec![0u32; 1 << 10];
        loop {
            let mut size = std::mem::size_of_val(table.as_slice()) as u32;
            // SAFETY: the buffer has the length given; on ERROR_INSUFFICIENT_BUFFER `size` is what it needs.
            let result = unsafe { GetExtendedTcpTable(table.as_mut_ptr().cast(), &mut size, 0, u32::from(AF_INET), TCP_TABLE_OWNER_PID_LISTENER, 0) };
            match result {
                0 => break,
                // Room for listeners that open meanwhile.
                ERROR_INSUFFICIENT_BUFFER if size < 1 << 26 => table.resize(size as usize / 4 + 1024, 0),
                other => return Err(io::Error::from_raw_os_error(other as i32)),
            }
        }
        // A count, then the rows: all of them 32-bit numbers. The port is in network order.
        const ROW: usize = std::mem::size_of::<MIB_TCPROW_OWNER_PID>() / 4;
        let rows = table[1..].chunks_exact(ROW).take(table[0] as usize);
        Ok(rows.into_iter().any(|row| u16::from_be(row[2] as u16) == port && row[5] == pid))
    }

    fn answers(&self, state: &Path, port: u16) -> Option<Answer> {
        let (status, body) = crate::cli::ask_healthz(state, port)?;
        let said: Option<serde_json::Value> = serde_json::from_str(&body).ok();
        Some(Answer { status, pid: said.and_then(|said| said.get("pid")?.as_u64()?.try_into().ok()) })
    }

    fn programs(&self, root: &Path) -> io::Result<BTreeSet<String>> {
        let (mut all, mut folders) = (BTreeSet::new(), vec![root.to_path_buf()]);
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder)? {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    folders.push(entry.path());
                } else {
                    all.insert(entry.file_name().to_string_lossy().to_lowercase());
                }
            }
        }
        Ok(all)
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
