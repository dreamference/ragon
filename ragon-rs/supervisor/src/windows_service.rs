//! The `ragon-node` Windows service: install, uninstall, start, stop, query, and the service side
//! (`server run --service`, entered through the service control dispatcher).
//!
//! The service runs as the virtual account `NT SERVICE\ragon-node`: not an administrator, no
//! password to keep, its own SID for file permissions (the state directory is granted to it at
//! install, and nobody else but SYSTEM and the administrators may change that). Installing needs an
//! administrator once; the installing user is then granted start, stop and query on the service
//! itself, so day-to-day `server start|stop|status` needs no elevation. A supervisor that dies is
//! restarted by the service manager (failure actions), and the engine dies with it through the Job
//! Object (src/windows_job.rs).

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_CALL_NOT_IMPLEMENTED, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_CANNOT_ACCEPT_CTRL, ERROR_SERVICE_DOES_NOT_EXIST,
    ERROR_SERVICE_NOT_ACTIVE, ERROR_SERVICE_SPECIFIC_ERROR, HANDLE, LocalFree, NO_ERROR,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetTokenInformation, PSECURITY_DESCRIPTOR, SC_HANDLE, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, CloseServiceHandle, ControlService, ControlServiceExW, CreateServiceW, DeleteService, GetServiceDisplayNameW, OpenSCManagerW,
    OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfigW, QueryServiceStatusEx, RegisterServiceCtrlHandlerExW, SC_ACTION, SC_ACTION_RESTART,
    SC_MANAGER_CONNECT, SC_MANAGER_CREATE_SERVICE, SC_STATUS_PROCESS_INFO, SERVICE_ACCEPT_SHUTDOWN,
    SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS, SERVICE_AUTO_START, SERVICE_CONFIG_DESCRIPTION,
    SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONFIG_SERVICE_SID_INFO, SERVICE_CONTROL_INTERROGATE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STATUS_REASON_INFO, SERVICE_CONTROL_STATUS_REASON_PARAMSW, SERVICE_CONTROL_STOP, SERVICE_DEMAND_START, SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL,
    SERVICE_FAILURE_ACTIONSW, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_SID_INFO,
    SERVICE_SID_TYPE_UNRESTRICTED, SERVICE_START, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP,
    SERVICE_STOP_PENDING, SERVICE_STOP_REASON_FLAG_PLANNED, SERVICE_STOP_REASON_MAJOR_OTHER,
    SERVICE_STOP_REASON_MINOR_OTHER, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
    SetServiceObjectSecurity, SetServiceStatus, StartServiceCtrlDispatcherW, StartServiceW,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub use crate::beside::Query;
use crate::beside::{Opened, Registration};
use crate::job_service::Work;

const DELETE: u32 = 0x0001_0000;

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn last_error(what: &str) -> io::Error {
    let e = io::Error::last_os_error();
    io::Error::new(e.kind(), format!("{what}: {e}"))
}

/// Read creation time and, for a bound stop, terminate through that same process handle.
pub(super) fn worker_process(pid: u32, expected: Option<u64>) -> io::Result<u64> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, FILETIME, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };
    let rights = PROCESS_QUERY_LIMITED_INFORMATION | if expected.is_some() { PROCESS_TERMINATE | PROCESS_SYNCHRONIZE } else { 0 };
    let raw = unsafe { OpenProcess(rights, 0, pid) };
    if raw == 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) && expected.is_some() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "observed worker PID has gone; other processes left alone"));
        }
        return Err(e);
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw as _) };
    let mut times: [FILETIME; 4] = unsafe { std::mem::zeroed() };
    let [born, exit, kernel, user] = &mut times;
    if unsafe { GetProcessTimes(handle.as_raw_handle() as HANDLE, born, exit, kernel, user) } == 0 {
        return Err(last_error("worker creation time unknown; process left alone"));
    }
    let time = (u64::from(born.dwHighDateTime) << 32) | u64::from(born.dwLowDateTime);
    if time == 0 { return Err(io::Error::other("worker creation time unknown; process left alone")); }
    if let Some(expected) = expected {
        if expected != time { return Err(io::Error::new(io::ErrorKind::NotFound, "worker creation time changed; process left alone")); }
        let process = handle.as_raw_handle() as HANDLE;
        if unsafe { WaitForSingleObject(process, 0) } != WAIT_OBJECT_0 {
            if unsafe { TerminateProcess(process, 0) } == 0 {
                let error = last_error("stop observed worker");
                if unsafe { WaitForSingleObject(process, 0) } != WAIT_OBJECT_0 { return Err(error); }
            }
            match unsafe { WaitForSingleObject(process, 10_000) } {
                WAIT_OBJECT_0 => {}
                WAIT_TIMEOUT => return Err(io::Error::new(io::ErrorKind::TimedOut, "observed worker is still ending")),
                _ => return Err(last_error("wait for observed worker")),
            }
        }
    }
    Ok(time)
}

/// Lets the node's service read when the process of a job was created: that is how it knows a process that
/// its worker `service` started, and tells it the level (src/job_service.rs, tracker #4725). An account
/// reads nothing of another one's process otherwise.
///
/// # Errors
/// The right was not given; the node will not know this process.
pub fn allow_identify(service: &str) -> io::Result<()> {
    use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
    allow_node(node_of_worker(service)?, PROCESS_QUERY_LIMITED_INFORMATION)
}

/// Grant the node's service SID the process rights needed for an identity-bound stop.
fn allow_bound_stop(node: &str) -> io::Result<()> {
    use windows_sys::Win32::System::Threading::{PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
    allow_node(node, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE)
}

/// Grant the node's service SID `rights` on this process.
fn allow_node(node: &str, rights: u32) -> io::Result<()> {
    use std::ptr::null_mut;
    use windows_sys::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, GRANT_ACCESS, GetSecurityInfo, SE_KERNEL_OBJECT, SetEntriesInAclW, SetSecurityInfo,
        TRUSTEE_IS_NAME, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
    };
    let process = unsafe { GetCurrentProcess() };
    let mut existing = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: the returned descriptor owns the old DACL until SetEntriesInAclW has copied it.
    let rc = unsafe { GetSecurityInfo(process, SE_KERNEL_OBJECT, DACL_SECURITY_INFORMATION,
        null_mut(), null_mut(), &mut existing, null_mut(), &mut descriptor) };
    if rc != NO_ERROR { return Err(io::Error::from_raw_os_error(rc as i32)); }
    if existing.is_null() {
        unsafe { LocalFree(descriptor as _) };
        return Ok(());
    }
    let mut account = wide(format!(r"NT SERVICE\{node}"));
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: rights,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: 0,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(), MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_NAME, TrusteeType: TRUSTEE_IS_UNKNOWN, ptstrName: account.as_mut_ptr(),
        },
    };
    let mut updated = null_mut();
    let rc = unsafe { SetEntriesInAclW(1, &entry, existing, &mut updated) };
    unsafe { LocalFree(descriptor as _) };
    if rc != NO_ERROR { return Err(io::Error::from_raw_os_error(rc as i32)); }
    let rc = unsafe { SetSecurityInfo(process, SE_KERNEL_OBJECT, DACL_SECURITY_INFORMATION,
        null_mut(), null_mut(), updated, null_mut()) };
    unsafe { LocalFree(updated as _) };
    if rc != NO_ERROR { return Err(io::Error::from_raw_os_error(rc as i32)); }
    Ok(())
}

/// Dispatch an installed worker. It grants its node access to this process before it says that it runs:
/// from then on the node looks for its creation time.
pub fn run_worker_as_service(name: &str, body: Body) -> io::Result<i32> {
    let _ = NODE.set(node_of_worker(name)?.to_owned());
    run_as_service(name, body)
}

/// The node's service of the worker service `name`.
fn node_of_worker(name: &str) -> io::Result<&str> {
    name.strip_suffix("-jobs").or_else(|| name.strip_suffix("-night"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected a worker service name"))
}

/// A service-manager handle, closed on drop.
pub struct Sc(SC_HANDLE);

impl Drop for Sc {
    fn drop(&mut self) {
        // SAFETY: owned handle.
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn manager(access: u32) -> io::Result<Sc> {
    // SAFETY: null machine and database names mean the local active database.
    let h = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), access) };
    if h == 0 {
        return Err(last_error("OpenSCManager"));
    }
    Ok(Sc(h))
}

/// `Ok(None)` when the service does not exist.
fn open(name: &str, access: u32) -> io::Result<Option<Sc>> {
    let scm = manager(SC_MANAGER_CONNECT)?;
    let wname = wide(name);
    // SAFETY: valid manager handle and NUL-terminated name.
    let h = unsafe { OpenServiceW(scm.0, wname.as_ptr(), access) };
    if h == 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) {
            return Ok(None);
        }
        return Err(io::Error::new(e.kind(), format!("OpenService {name}: {e}")));
    }
    Ok(Some(Sc(h)))
}

fn state_name(state: u32) -> &'static str {
    match state {
        1 => "stopped",
        2 => "start_pending",
        3 => "stop_pending",
        4 => "running",
        5 => "continue_pending",
        6 => "pause_pending",
        7 => "paused",
        _ => "unknown",
    }
}

fn query_handle(service: &Sc) -> io::Result<Query> {
    // SAFETY: the buffer is a SERVICE_STATUS_PROCESS of the size passed.
    unsafe {
        let mut status: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut needed = 0u32;
        let ok = QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        );
        if ok == 0 {
            return Err(last_error("QueryServiceStatusEx"));
        }
        Ok(Query { state: state_name(status.dwCurrentState), pid: status.dwProcessId })
    }
}

/// The account the installed service runs as (its configuration's start name, `NT SERVICE\<name>`
/// for the install's default); `Ok(None)` when it is not installed.
pub fn account(name: &str) -> io::Result<Option<String>> {
    Ok(registration(name)?.map(|config| config.account))
}

/// The command line the installed service is started with; `Ok(None)` when it is not installed.
pub fn command_line(name: &str) -> io::Result<Option<String>> {
    Ok(registration(name)?.map(|config| config.line))
}

/// What `services.msc` calls the service; `Ok(None)` when it is not installed. The manager's own access
/// list decides who may ask, not the service's.
pub fn display_name(name: &str) -> io::Result<Option<String>> {
    let scm = manager(SC_MANAGER_CONNECT)?;
    // The longest display name has 256 characters.
    let (wname, mut text) = (wide(name), [0u16; 257]);
    let mut length = text.len() as u32;
    // SAFETY: valid manager handle, NUL-terminated name, and a buffer of the length that is given.
    if unsafe { GetServiceDisplayNameW(scm.0, wname.as_ptr(), text.as_mut_ptr(), &mut length) } == 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) {
            return Ok(None);
        }
        return Err(io::Error::new(e.kind(), format!("GetServiceDisplayName {name}: {e}")));
    }
    let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
    Ok(Some(String::from_utf16_lossy(&text[..end])))
}

pub(super) fn registration(name: &str) -> io::Result<Option<Registration>> {
    let Some(service) = open(name, SERVICE_QUERY_CONFIG)? else { return Ok(None) };
    service.registration().map(Some)
}

/// The service's state and process id; `Ok(None)` when it is not installed.
pub fn query(name: &str) -> io::Result<Option<Query>> {
    match open(name, SERVICE_QUERY_STATUS)? {
        Some(service) => query_handle(&service).map(Some),
        None => Ok(None),
    }
}

pub fn start(name: &str) -> io::Result<()> {
    let service = open(name, SERVICE_START | SERVICE_QUERY_STATUS)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("service {name} is not installed")))?;
    start_handle(&service).map_err(|e| io::Error::new(e.kind(), format!("service {name}: {e}")))
}

/// Starts it; one that runs is fine.
fn start_handle(service: &Sc) -> io::Result<()> {
    // SAFETY: valid service handle, no arguments.
    if unsafe { StartServiceW(service.0, 0, std::ptr::null()) } == 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(ERROR_SERVICE_ALREADY_RUNNING as i32) {
            return Err(io::Error::new(e.kind(), format!("StartService: {e}")));
        }
    }
    Ok(())
}

/// What a stop does next, after the service manager refused the stop control with `refusal`
/// (a raw OS error) while the service was in `state`: a service that is already stopping (its
/// handler accepts no control while it is: error 1061, ERROR_SERVICE_CANNOT_ACCEPT_CTRL, as after
/// a `server stop` that gave up waiting) or still starting is waited for, not reported as a
/// failure; a stopped one is done.
#[derive(Debug, PartialEq, Eq)]
enum AfterRefusal {
    Done,
    Wait,
    Fail,
}

fn after_refusal(refusal: Option<i32>, state: &str) -> AfterRefusal {
    if refusal == Some(ERROR_SERVICE_NOT_ACTIVE as i32) || state == "stopped" {
        return AfterRefusal::Done;
    }
    if refusal == Some(ERROR_SERVICE_CANNOT_ACCEPT_CTRL as i32) && matches!(state, "stop_pending" | "start_pending") {
        return AfterRefusal::Wait;
    }
    AfterRefusal::Fail
}

fn stop_handle(service: &Sc, timeout: Duration) -> io::Result<()> {
    let until = Instant::now() + timeout;
    let mut sent = false;
    while Instant::now() < until {
        if !sent {
            // SAFETY: valid handle; the status buffer is ours.
            let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
            if unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) } != 0 {
                sent = true;
            } else {
                let e = io::Error::last_os_error();
                match after_refusal(e.raw_os_error(), query_handle(service)?.state) {
                    AfterRefusal::Done => return Ok(()),
                    // A starting service takes the stop once it runs; a stopping one needs none.
                    AfterRefusal::Wait => sent = query_handle(service)?.state == "stop_pending",
                    AfterRefusal::Fail => return Err(io::Error::new(e.kind(), format!("ControlService(stop): {e}"))),
                }
            }
        }
        if query_handle(service)?.state == "stopped" {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "the service did not stop in time"))
}

pub fn stop(name: &str, timeout: Duration) -> io::Result<()> {
    let service = open(name, SERVICE_STOP | SERVICE_QUERY_STATUS)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("service {name} is not installed")))?;
    stop_handle(&service, timeout)
}

/// The service for a stop of one process ([`crate::beside::stop_process`]). Without the right to start it
/// again, it is not opened.
pub(super) fn opened(name: &str) -> io::Result<Option<Sc>> {
    let control = SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS;
    match open(name, control | SERVICE_QUERY_CONFIG) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => open(name, control),
        result => result,
    }
}

impl Opened for Sc {
    fn registration(&self) -> io::Result<Registration> {
        // SAFETY: the second query fills aligned storage. Both NUL-terminated strings are
        // copied while that single configuration snapshot is alive.
        unsafe {
            let mut needed = 0;
            QueryServiceConfigW(self.0, std::ptr::null_mut(), 0, &mut needed);
            if needed == 0 { return Err(last_error("QueryServiceConfigW")); }
            let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
            let config = buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
            if QueryServiceConfigW(self.0, config, (buf.len() * 8) as u32, &mut needed) == 0 {
                return Err(last_error("QueryServiceConfigW"));
            }
            let copy = |text: *const u16| {
                if text.is_null() { return String::new(); }
                let len = (0..).take_while(|&i| *text.add(i) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
            };
            Ok(Registration { line: copy((*config).lpBinaryPathName), account: copy((*config).lpServiceStartName) })
        }
    }

    fn query(&self) -> io::Result<Query> {
        query_handle(self)
    }

    fn stop(&self) -> io::Result<Option<Query>> {
        // This control hands back the service's status, with the process, from the same call.
        let mut told = SERVICE_CONTROL_STATUS_REASON_PARAMSW {
            dwReason: SERVICE_STOP_REASON_FLAG_PLANNED | SERVICE_STOP_REASON_MAJOR_OTHER | SERVICE_STOP_REASON_MINOR_OTHER,
            pszComment: std::ptr::null_mut(),
            // SAFETY: plain numbers, for which zero is a value.
            ServiceStatus: unsafe { std::mem::zeroed() },
        };
        // SAFETY: valid handle; the structure is that of the information level and outlives the call.
        let sent = unsafe {
            ControlServiceExW(self.0, SERVICE_CONTROL_STOP, SERVICE_CONTROL_STATUS_REASON_INFO, (&mut told as *mut SERVICE_CONTROL_STATUS_REASON_PARAMSW).cast())
        };
        if sent != 0 {
            return Ok(Some(Query { state: state_name(told.ServiceStatus.dwCurrentState), pid: told.ServiceStatus.dwProcessId }));
        }
        let e = io::Error::last_os_error();
        match after_refusal(e.raw_os_error(), query_handle(self)?.state) {
            AfterRefusal::Done | AfterRefusal::Wait => Ok(None),
            AfterRefusal::Fail => Err(io::Error::new(e.kind(), format!("ControlServiceEx(stop): {e}"))),
        }
    }

    fn start(&self) -> io::Result<()> {
        start_handle(self)
    }
}

/// The SID string (`S-1-5-21-...`) of the user running this process: its token's, not `USERNAME`,
/// which a service, a cleared environment or a domain account with a local namesake gets wrong.
pub fn current_user_sid() -> io::Result<String> {
    // SAFETY: token handle closed below; the buffer is sized by the first call; the string from
    // ConvertSidToStringSidW is freed with LocalFree.
    unsafe {
        let mut token: HANDLE = 0;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(last_error("OpenProcessToken"));
        }
        let mut len = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len);
        CloseHandle(token);
        if ok == 0 {
            return Err(last_error("GetTokenInformation"));
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut text: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
            return Err(last_error("ConvertSidToStringSid"));
        }
        let mut n = 0;
        while *text.add(n) != 0 {
            n += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
        LocalFree(text.cast());
        Ok(sid)
    }
}

/// The service's access list: Windows' default for a new service, plus query for authenticated
/// users (status over a remote shell is not an interactive logon), plus start, stop and query
/// for the operator (the user who installed it).
pub fn service_sddl(operator_sid: &str) -> String {
    format!(
        "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWLOCRRC;;;IU)\
         (A;;CCLCSWLOCRRC;;;SU)(A;;CCLCSWLOCRRC;;;AU)(A;;CCLCSWRPWPLORC;;;{operator_sid})"
    )
}

fn set_security(service: &Sc, sddl: &str) -> io::Result<()> {
    let wsddl = wide(sddl);
    // SAFETY: the descriptor is allocated by the conversion and freed with LocalFree.
    unsafe {
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(wsddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut())
            == 0
        {
            return Err(last_error("ConvertStringSecurityDescriptorToSecurityDescriptor"));
        }
        let ok = SetServiceObjectSecurity(service.0, DACL_SECURITY_INFORMATION, sd);
        LocalFree(sd);
        if ok == 0 {
            return Err(last_error("SetServiceObjectSecurity"));
        }
    }
    Ok(())
}

/// Creates the service (auto start, own process, `account` without a password), its description,
/// an unrestricted service SID, failure actions that restart the supervisor after 5, 10 and 30 s,
/// the operator's rights, and the state directory with modify rights for the service's account.
/// `sidecars` are the folders of the sidecars' own, closed by themselves afterwards.
pub fn install(name: &str, account: &str, command_line: &str, state_dir: &Path, sidecars: &[std::path::PathBuf]) -> io::Result<()> {
    let scm = manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
    let (wname, wdisplay, wcmd, waccount) =
        (wide(name), wide(crate::installed_node::DISPLAY_NAME), wide(command_line), wide(account));
    // SAFETY: all strings are NUL-terminated and outlive the call.
    let h = unsafe {
        CreateServiceW(
            scm.0,
            wname.as_ptr(),
            wdisplay.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            wcmd.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            waccount.as_ptr(),
            std::ptr::null(),
        )
    };
    if h == 0 {
        return Err(last_error(&format!("CreateService {name}")));
    }
    let service = Sc(h);
    let configure = || -> io::Result<()> {
        let mut description = wide(
            "Starts, watches and restarts the Ragon model server (ragon server start|stop|status).",
        );
        let info = SERVICE_DESCRIPTIONW { lpDescription: description.as_mut_ptr() };
        // SAFETY: the structures and the strings they point to outlive each call.
        unsafe {
            if ChangeServiceConfig2W(service.0, SERVICE_CONFIG_DESCRIPTION, (&info as *const SERVICE_DESCRIPTIONW).cast())
                == 0
            {
                return Err(last_error("ChangeServiceConfig2(description)"));
            }
            let sid = SERVICE_SID_INFO { dwServiceSidType: SERVICE_SID_TYPE_UNRESTRICTED };
            if ChangeServiceConfig2W(service.0, SERVICE_CONFIG_SERVICE_SID_INFO, (&sid as *const SERVICE_SID_INFO).cast())
                == 0
            {
                return Err(last_error("ChangeServiceConfig2(sid)"));
            }
            let mut actions = [
                SC_ACTION { Type: SC_ACTION_RESTART, Delay: 5_000 },
                SC_ACTION { Type: SC_ACTION_RESTART, Delay: 10_000 },
                SC_ACTION { Type: SC_ACTION_RESTART, Delay: 30_000 },
            ];
            let failure = SERVICE_FAILURE_ACTIONSW {
                dwResetPeriod: 86_400,
                lpRebootMsg: std::ptr::null_mut(),
                lpCommand: std::ptr::null_mut(),
                cActions: actions.len() as u32,
                lpsaActions: actions.as_mut_ptr(),
            };
            if ChangeServiceConfig2W(
                service.0,
                SERVICE_CONFIG_FAILURE_ACTIONS,
                (&failure as *const SERVICE_FAILURE_ACTIONSW).cast(),
            ) == 0
            {
                return Err(last_error("ChangeServiceConfig2(failure actions)"));
            }
        }
        set_security(&service, &service_sddl(&current_user_sid()?))?;
        let said = crate::beside_state::close(state_dir, account, sidecars).map_err(io::Error::other)?;
        crate::sidecar_run::close_state_dir(state_dir, account).map_err(io::Error::other)?;
        said.iter().for_each(|line| println!("{line}"));
        Ok(())
    };
    if let Err(e) = configure() {
        // SAFETY: valid handle with DELETE access (SERVICE_ALL_ACCESS).
        unsafe { DeleteService(service.0) };
        return Err(e);
    }
    Ok(())
}

/// Creates the service that does `work` beside the node's (src/job_service.rs): `account` without a password,
/// started on demand by the node's service, whose SID `node` may start, stop and query it.
pub fn install_beside(work: Work, name: &str, account: &str, command_line: &str, node: &str) -> io::Result<()> {
    let scm = manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
    let (display, does) = match work {
        Work::Jobs => ("Ragon node jobs", "Runs the jobs of the Ragon node"),
        Work::Night => ("Ragon node Night Shift", "Works the Night Shift tasks other machines hand to the Ragon node"),
    };
    let (wname, wdisplay, wcmd, waccount) = (wide(name), wide(display), wide(command_line), wide(account));
    // SAFETY: all strings are NUL-terminated and outlive the call.
    let h = unsafe {
        CreateServiceW(
            scm.0,
            wname.as_ptr(),
            wdisplay.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_DEMAND_START,
            SERVICE_ERROR_NORMAL,
            wcmd.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            waccount.as_ptr(),
            std::ptr::null(),
        )
    };
    if h == 0 {
        return Err(last_error(&format!("CreateService {name}")));
    }
    let service = Sc(h);
    let mut description = wide(format!("{does} under an account of their own. The node's service starts and stops it."));
    let info = SERVICE_DESCRIPTIONW { lpDescription: description.as_mut_ptr() };
    // SAFETY: the structure and the string it points to outlive the call.
    let described =
        unsafe { ChangeServiceConfig2W(service.0, SERVICE_CONFIG_DESCRIPTION, (&info as *const SERVICE_DESCRIPTIONW).cast()) } != 0;
    let done = if described { set_security(&service, &service_sddl(node)) } else { Err(last_error("ChangeServiceConfig2(description)")) };
    if done.is_err() {
        // SAFETY: valid handle with DELETE access (SERVICE_ALL_ACCESS).
        unsafe { DeleteService(service.0) };
    }
    done
}

/// How long `uninstall` waits for the service to stop: the supervisor stops the engine first,
/// and a model server releasing a large model can take longer than `server stop`'s 30 s.
const UNINSTALL_STOP_S: u64 = 120;

/// Stops the service if it runs (or waits for a stop already under way) and deletes it. Not
/// installed is not an error.
pub fn uninstall(name: &str) -> io::Result<()> {
    let Some(service) = open(name, DELETE | SERVICE_STOP | SERVICE_QUERY_STATUS)? else {
        return Ok(());
    };
    if query_handle(&service)?.state != "stopped" {
        stop_handle(&service, Duration::from_secs(UNINSTALL_STOP_S))?;
    }
    // SAFETY: valid handle with DELETE access.
    if unsafe { DeleteService(service.0) } == 0 {
        return Err(last_error("DeleteService"));
    }
    Ok(())
}

type Body = Box<dyn FnOnce(Arc<AtomicBool>) -> i32 + Send>;

static BODY: Mutex<Option<Body>> = Mutex::new(None);
static NAME: OnceLock<Vec<u16>> = OnceLock::new();
/// The node of a worker service.
static NODE: OnceLock<String> = OnceLock::new();
static STOP: OnceLock<Arc<AtomicBool>> = OnceLock::new();
static STATUS_HANDLE: AtomicIsize = AtomicIsize::new(0);
static EXIT: AtomicI32 = AtomicI32::new(0);

fn report(state: u32, accepted: u32, exit_code: i32, wait_hint_ms: u32) {
    let handle = STATUS_HANDLE.load(Ordering::SeqCst);
    if handle == 0 {
        return;
    }
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: if exit_code == 0 { NO_ERROR } else { ERROR_SERVICE_SPECIFIC_ERROR },
        dwServiceSpecificExitCode: exit_code as u32,
        dwCheckPoint: 0,
        dwWaitHint: wait_hint_ms,
    };
    // SAFETY: the handle came from RegisterServiceCtrlHandlerExW and is never closed.
    unsafe { SetServiceStatus(handle, &status) };
}

unsafe extern "system" fn control_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut core::ffi::c_void,
    _context: *mut core::ffi::c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            if let Some(stop) = STOP.get() {
                stop.store(true, Ordering::SeqCst);
            }
            report(SERVICE_STOP_PENDING, 0, 0, 30_000);
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut windows_sys::core::PWSTR) {
    let Some(name) = NAME.get() else { return };
    // SAFETY: the name is a static NUL-terminated string; the handler is a static function.
    let handle = unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(control_handler), std::ptr::null()) };
    if handle == 0 {
        return;
    }
    STATUS_HANDLE.store(handle, Ordering::SeqCst);
    if let Some(Err(error)) = NODE.get().map(|node| allow_bound_stop(node)) {
        eprintln!("cannot grant the node access to its worker process: {error}");
        EXIT.store(1, Ordering::SeqCst);
        report(SERVICE_STOPPED, 0, 1, 0);
        return;
    }
    report(SERVICE_RUNNING, SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN, 0, 0);
    let body = BODY.lock().ok().and_then(|mut b| b.take());
    let stop = STOP.get().cloned().unwrap_or_default();
    let code = body.map(|body| body(stop)).unwrap_or(1);
    EXIT.store(code, Ordering::SeqCst);
    report(SERVICE_STOPPED, 0, code, 0);
}

/// Hands the process to the service control dispatcher, which calls `body` on the service thread
/// with a flag that the stop and shutdown controls set. Returns `body`'s exit code once the
/// service has stopped; fails (error 1063) when the process was not started by the service manager.
pub fn run_as_service(name: &str, body: Body) -> io::Result<i32> {
    *BODY.lock().map_err(|_| io::Error::other("service body lock poisoned"))? = Some(body);
    let _ = NAME.set(wide(name));
    let _ = STOP.set(Arc::new(AtomicBool::new(false)));
    let name_ptr = NAME.get().map(|n| n.as_ptr() as *mut u16).unwrap_or(std::ptr::null_mut());
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: name_ptr, lpServiceProc: Some(service_main) },
        SERVICE_TABLE_ENTRYW { lpServiceName: std::ptr::null_mut(), lpServiceProc: None },
    ];
    // SAFETY: the table is NUL-terminated and lives until the dispatcher returns.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        return Err(last_error("StartServiceCtrlDispatcher"));
    }
    Ok(EXIT.load(Ordering::SeqCst))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_creation_time_can_end_the_observed_process() {
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "set /p waiting="])
            .stdin(std::process::Stdio::piped()).spawn().unwrap();
        let pid = child.id();
        let created = worker_process(pid, None).unwrap();
        assert!(worker_process(pid, Some(created ^ 1)).is_err());
        assert!(child.try_wait().unwrap().is_none());
        worker_process(pid, Some(created)).unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn a_stop_refused_while_the_service_is_stopping_or_starting_is_waited_for() {
        let busy = Some(ERROR_SERVICE_CANNOT_ACCEPT_CTRL as i32);
        assert_eq!(after_refusal(busy, "stop_pending"), AfterRefusal::Wait);
        assert_eq!(after_refusal(busy, "start_pending"), AfterRefusal::Wait);
        assert_eq!(after_refusal(busy, "stopped"), AfterRefusal::Done);
        assert_eq!(after_refusal(Some(ERROR_SERVICE_NOT_ACTIVE as i32), "running"), AfterRefusal::Done);
        // Access denied is a failure, whatever the state.
        assert_eq!(after_refusal(Some(5), "running"), AfterRefusal::Fail);
        assert_eq!(after_refusal(busy, "running"), AfterRefusal::Fail);
    }
}
