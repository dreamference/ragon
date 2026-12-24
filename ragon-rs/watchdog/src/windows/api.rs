//! The calls of Windows that the watchdog makes (tracker #197). Everything is said in Rust's own types
//! here, and no other file of the crate calls Windows.

use super::access::{Access, Closed, Entry};
use super::scm::{self, Shown, State, Steps};
use std::ffi::{OsStr, OsString, c_void};
use std::fs;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::ptr::{null, null_mut};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST,
    ERROR_SERVICE_NOT_ACTIVE, HANDLE, LocalFree, PSID,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, GetTokenInformation,
    INHERIT_ONLY_ACE, IsWellKnownSid, OWNER_SECURITY_INFORMATION, SC_HANDLE, SECURITY_ATTRIBUTES,
    TOKEN_QUERY, TOKEN_USER, TokenUser, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, GetDiskFreeSpaceExW, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Memory::{
    QUOTA_LIMITS_HARDWS_MAX_ENABLE, QUOTA_LIMITS_HARDWS_MIN_ENABLE, SetProcessWorkingSetSizeEx,
};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW,
    QueryServiceConfigW, QueryServiceStatusEx, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO,
    SERVICE_AUTO_START, SERVICE_CONTROL_STOP, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_PROCESS,
    SERVICE_STOP, SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_WIN32_OWN_PROCESS, StartServiceW,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_TERMINATE, TerminateProcess,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_System, IsUserAnAdmin,
    SHGetKnownFolderPath,
};

/// `ACCESS_ALLOWED_ACE_TYPE`, and the kinds that take rights away or only write a log.
const ALLOWED: u8 = 0;
const HARMLESS: [u8; 3] = [1, 2, 3];

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn done(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn is(error: &io::Error, code: u32) -> bool {
    error.raw_os_error() == i32::try_from(code).ok()
}

/// # Safety
/// `text` ends with a zero.
unsafe fn read(text: *const u16) -> OsString {
    // SAFETY: the caller's promise.
    unsafe {
        let length = (0..).take_while(|&at| *text.add(at) != 0).count();
        OsString::from_wide(std::slice::from_raw_parts(text, length))
    }
}

/// The computer's own folders, as Windows has them and not as the environment says.
#[derive(Clone, Copy)]
pub enum Known {
    /// `C:\Program Files`
    Programs,
    /// `C:\ProgramData`
    Data,
    /// `C:\Windows\System32`
    System,
}

pub fn known(folder: Known) -> io::Result<PathBuf> {
    let id = match folder {
        Known::Programs => &FOLDERID_ProgramFiles,
        Known::Data => &FOLDERID_ProgramData,
        Known::System => &FOLDERID_System,
    };
    let mut path = null_mut();
    // SAFETY: the call fills `path`, which ends with a zero then and is freed once.
    unsafe {
        let result = SHGetKnownFolderPath(id, 0, 0, &raw mut path);
        let found = if result == 0 {
            Ok(PathBuf::from(read(path)))
        } else {
            Err(io::Error::from_raw_os_error(result))
        };
        windows_sys::Win32::System::Com::CoTaskMemFree(path.cast());
        found
    }
}

pub fn is_administrator() -> bool {
    // SAFETY: it has no arguments and cannot fail.
    unsafe { IsUserAnAdmin() != 0 }
}

/// Whether this runs as the system account.
pub fn is_system() -> bool {
    // SAFETY: the token is closed once; eight-byte words align the answer, whose size is given.
    unsafe {
        let mut token: HANDLE = 0;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) == 0 {
            return false;
        }
        let mut user = [0u64; 32];
        let mut size = 0;
        let bytes = size_of_val(&user) as u32;
        let given = GetTokenInformation(
            token,
            TokenUser,
            user.as_mut_ptr().cast(),
            bytes,
            &raw mut size,
        );
        CloseHandle(token);
        let user = user.as_ptr().cast::<TOKEN_USER>();
        given != 0 && IsWellKnownSid((*user).User.Sid, WinLocalSystemSid) != 0
    }
}

/// The number that Windows counts up at each start.
pub fn boot() -> Option<u64> {
    const KEY: &str =
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";
    let (key, name) = (wide(KEY.as_ref()), wide("BootId".as_ref()));
    let (mut number, mut size) = (0u32, 4u32);
    // SAFETY: the names end with a zero, and `size` is the size of `number`.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut number).cast(),
            &raw mut size,
        )
    };
    (result == 0).then_some(number.into())
}

/// All bytes and the free ones of the volume that holds this folder.
pub fn space(folder: &Path) -> Option<(u64, u64)> {
    let folder = wide(folder.as_os_str());
    let (mut free, mut all) = (0, 0);
    // SAFETY: the name ends with a zero, and the last number may be left out.
    let given =
        unsafe { GetDiskFreeSpaceExW(folder.as_ptr(), &raw mut free, &raw mut all, null_mut()) };
    (given != 0).then_some((all, free))
}

/// All memory and what is left of it: the smaller of the free memory and of what may still be promised.
pub fn memory() -> Option<(u64, u64)> {
    // SAFETY: zero is a valid value of every field, and the size is given.
    unsafe {
        let mut memory: MEMORYSTATUSEX = std::mem::zeroed();
        memory.dwLength = size_of_val(&memory) as u32;
        (GlobalMemoryStatusEx(&raw mut memory) != 0).then_some((
            memory.ullTotalPhys,
            memory.ullAvailPhys.min(memory.ullAvailPageFile),
        ))
    }
}

/// Windows then never takes the first `least` bytes from this program, nor gives it more than `most`.
pub fn keep_resident(least: usize, most: usize) -> bool {
    let flags = QUOTA_LIMITS_HARDWS_MIN_ENABLE | QUOTA_LIMITS_HARDWS_MAX_ENABLE;
    // SAFETY: the handle is this program's own and needs no closing.
    unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), least, most, flags) != 0 }
}

/// Programs that end when this is dropped, with all that they started.
pub struct Job(HANDLE);

impl Job {
    pub fn new() -> io::Result<Self> {
        // SAFETY: a job needs no name; zero is a valid value of every field, and the size is given.
        unsafe {
            let job = Self(CreateJobObjectW(null(), null()));
            if job.0 == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            done(SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            ))?;
            Ok(job)
        }
    }

    pub fn take(&self, program: &Child) -> io::Result<()> {
        // SAFETY: both handles are open.
        done(unsafe { AssignProcessToJobObject(self.0, program.as_raw_handle() as HANDLE) })
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: opened by `new` and closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// # Safety
/// `sid` is a valid one.
unsafe fn account(sid: PSID) -> io::Result<String> {
    let mut text = null_mut();
    // SAFETY: the caller's promise; the call allocates `text`, which is freed once.
    unsafe {
        done(ConvertSidToStringSidW(sid, &raw mut text))?;
        let account = read(text).to_string_lossy().into_owned();
        LocalFree(text.cast());
        Ok(account)
    }
}

/// Who owns this file or folder, and who may do what with it.
fn access(path: &Path) -> io::Result<Access> {
    let name = wide(path.as_os_str());
    let (mut owner, mut list, mut descriptor) = (null_mut(), null_mut::<ACL>(), null_mut());
    // SAFETY: the name ends with a zero. The call allocates `descriptor`, into which the others point.
    let result = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            null_mut(),
            &raw mut list,
            null_mut(),
            &raw mut descriptor,
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result.cast_signed()));
    }
    let look = || -> io::Result<Access> {
        // SAFETY: as above; every entry of a valid list starts with its header, and one that allows has
        // the account after its rights.
        unsafe {
            let mut entries = Vec::new();
            let count = if list.is_null() { 0 } else { (*list).AceCount };
            for index in 0..u32::from(count) {
                let mut entry: *mut c_void = null_mut();
                done(GetAce(list, index, &raw mut entry))?;
                let header = &*entry.cast::<ACE_HEADER>();
                let handed_on = u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0;
                entries.push(if handed_on || HARMLESS.contains(&header.AceType) {
                    Entry::Harmless
                } else if header.AceType == ALLOWED {
                    let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
                    let who = (&raw mut (*entry).SidStart).cast();
                    Entry::Allows((*entry).Mask, account(who)?)
                } else {
                    Entry::Unknown
                });
            }
            Ok(Access {
                owner: account(owner)?,
                entries: (!list.is_null()).then_some(entries),
            })
        }
    };
    let access = look();
    // SAFETY: allocated above and freed once.
    unsafe { LocalFree(descriptor) };
    access
}

/// Whether only administrators may do this with the file or folder, which is no link, and could put
/// nothing else in its place.
pub fn is_closed(path: &Path, closed: Closed) -> bool {
    path.is_absolute()
        && path.ancestors().enumerate().all(|(above, part)| {
            let closed = if above == 0 { closed } else { Closed::Above };
            fs::symlink_metadata(part).is_ok_and(|found| !found.is_symlink())
                && access(part).is_ok_and(|access| access.is_closed(closed))
        })
}

/// Makes the folder with its access list in one step. One that is there already is left as it is.
pub fn create_folder(folder: &Path, access: &str) -> io::Result<()> {
    let (name, access) = (wide(folder.as_os_str()), wide(access.as_ref()));
    let mut descriptor = null_mut();
    // SAFETY: both texts end with a zero; the descriptor is allocated here and freed once.
    unsafe {
        done(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            access.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor,
            null_mut(),
        ))?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let made = done(CreateDirectoryW(name.as_ptr(), &raw const attributes));
        LocalFree(descriptor);
        match made {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            made => made,
        }
    }
}

/// Windows removes the file, or the folder if it is empty then, when the computer starts.
pub fn remove_at_start(path: &Path) -> io::Result<()> {
    let path = wide(path.as_os_str());
    // SAFETY: the name ends with a zero, and no second one means a removal.
    done(unsafe { MoveFileExW(path.as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT) })
}

struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: opened by `open` and closed once.
        unsafe { CloseServiceHandle(self.0) };
    }
}

/// `None` for a service that does not exist.
fn open(name: &str, rights: u32) -> io::Result<Option<Handle>> {
    let name = wide(name.as_ref());
    // SAFETY: null is this computer and its list of services, and the name ends with a zero.
    unsafe {
        let manager = Handle(OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT));
        if manager.0 == 0 {
            return Err(io::Error::last_os_error());
        }
        let service = OpenServiceW(manager.0, name.as_ptr(), rights);
        if service != 0 {
            return Ok(Some(Handle(service)));
        }
    }
    let error = io::Error::last_os_error();
    if is(&error, ERROR_SERVICE_DOES_NOT_EXIST) {
        Ok(None)
    } else {
        Err(error)
    }
}

impl Handle {
    fn status(&self) -> io::Result<SERVICE_STATUS_PROCESS> {
        // SAFETY: zero is a valid value of every field, and the size is given.
        unsafe {
            let mut status: SERVICE_STATUS_PROCESS = std::mem::zeroed();
            let mut needed = 0;
            done(QueryServiceStatusEx(
                self.0,
                SC_STATUS_PROCESS_INFO,
                (&raw mut status).cast(),
                size_of_val(&status) as u32,
                &raw mut needed,
            ))?;
            Ok(status)
        }
    }

    /// Whether the service is in this state before the time is over.
    fn comes_to(&self, state: u32, end: Instant) -> io::Result<bool> {
        loop {
            if self.status()?.dwCurrentState == state {
                return Ok(true);
            }
            if Instant::now() >= end {
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn shown(&self) -> io::Result<Shown> {
        let mut needed = 0;
        // SAFETY: without a buffer the call only asks for the size.
        unsafe { QueryServiceConfigW(self.0, null_mut(), 0, &raw mut needed) };
        // Eight-byte words align the answer.
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let config = buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        // SAFETY: the buffer has the size that is given, and the call fills it.
        let (command, start, kind) = unsafe {
            done(QueryServiceConfigW(self.0, config, needed, &raw mut needed))?;
            let config = &*config;
            let command = read(config.lpBinaryPathName);
            (command, config.dwStartType, config.dwServiceType)
        };
        let status = self.status()?;
        Ok(Shown {
            command: command
                .into_string()
                .map_err(|_| io::Error::other("the command line is not text"))?,
            automatic: start == SERVICE_AUTO_START,
            alone: kind == SERVICE_WIN32_OWN_PROCESS,
            state: match status.dwCurrentState {
                SERVICE_STOPPED => State::Stopped,
                SERVICE_START_PENDING => State::Starting,
                SERVICE_STOP_PENDING => State::Stopping,
                SERVICE_RUNNING => State::Running,
                _ => State::Paused,
            },
            exit: status.dwWin32ExitCode,
            process: status.dwProcessId,
        })
    }

    /// Asks the service to stop, and waits for that.
    fn stop(&self, end: Instant) -> io::Result<bool> {
        // SAFETY: zero is a valid value of every field, and the call fills it.
        let asked = done(unsafe {
            let mut status: SERVICE_STATUS = std::mem::zeroed();
            ControlService(self.0, SERVICE_CONTROL_STOP, &raw mut status)
        });
        match asked {
            Err(error) if is(&error, ERROR_SERVICE_NOT_ACTIVE) => Ok(true),
            // One that hangs answers nothing, and one that starts or stops takes no question.
            _ => self.comes_to(SERVICE_STOPPED, end),
        }
    }

    /// Ends the program that runs the service, and no other.
    fn end(&self) -> io::Result<()> {
        let process = self.status()?.dwProcessId;
        if process == 0 {
            return Ok(());
        }
        // SAFETY: the handle is closed once.
        unsafe {
            let program = OpenProcess(PROCESS_TERMINATE, 0, process);
            if program == 0 {
                return Err(io::Error::last_os_error());
            }
            // The number belongs to that program for as long as the handle is open.
            let ended = if self.status()?.dwProcessId == process {
                done(TerminateProcess(program, 1))
            } else {
                Ok(())
            };
            CloseHandle(program);
            ended
        }
    }
}

pub fn show(name: &str) -> Option<Option<Shown>> {
    match open(name, SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS) {
        Ok(None) => Some(None),
        Ok(Some(service)) => service.shown().ok().map(Some),
        Err(_) => None,
    }
}

/// A service that is restarted now, and until when.
struct Restart {
    service: Handle,
    begin: Instant,
    limit: Duration,
}

impl Steps for Restart {
    /// Half the time is left for the end of its program.
    fn stop(&mut self) -> io::Result<bool> {
        self.service.stop(self.begin + self.limit / 2)
    }

    fn end(&mut self) -> io::Result<()> {
        self.service.end()?;
        self.service
            .comes_to(SERVICE_STOPPED, self.begin + self.limit)?;
        Ok(())
    }

    fn start(&mut self) -> io::Result<()> {
        // SAFETY: the handle is open, and there are no arguments.
        match done(unsafe { StartServiceW(self.service.0, 0, null()) }) {
            // The service manager's own recovery was faster.
            Err(error) if is(&error, ERROR_SERVICE_ALREADY_RUNNING) => Ok(()),
            started => started,
        }
    }
}

/// Stops the service, ends its program if it does not stop within half the time, and starts it, for as
/// long as it is `allowed`.
pub fn restart(
    name: &str,
    limit: Duration,
    allowed: &mut dyn FnMut() -> bool,
) -> io::Result<Option<()>> {
    let service = open(name, SERVICE_QUERY_STATUS | SERVICE_STOP | SERVICE_START)?
        .ok_or(io::ErrorKind::NotFound)?;
    let begin = Instant::now();
    let mut steps = Restart {
        service,
        begin,
        limit,
    };
    scm::replace(&mut steps, allowed)
}

/// Stops the service and waits for the end of its program. One that is not there is stopped.
pub fn stop(name: &str, limit: Duration) -> io::Result<()> {
    let Some(service) = open(name, SERVICE_QUERY_STATUS | SERVICE_STOP)? else {
        return Ok(());
    };
    let end = Instant::now() + limit;
    if service.stop(end)? {
        Ok(())
    } else {
        Err(io::ErrorKind::TimedOut.into())
    }
}

/// Whether the service came up, or `false` once it has ended or the time is over.
pub fn is_up(name: &str, limit: Duration) -> io::Result<bool> {
    let Some(service) = open(name, SERVICE_QUERY_STATUS)? else {
        return Ok(false);
    };
    service.comes_to(SERVICE_RUNNING, Instant::now() + limit)
}

/// Whether the service manager still has the service: a deleted one stays until nobody has it open.
pub fn is_there(name: &str) -> io::Result<bool> {
    Ok(open(name, SERVICE_QUERY_STATUS)?.is_some())
}
