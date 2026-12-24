//! The watchdog as a service of Windows (tracker #200). The service manager starts the same `run` as a
//! person does, and wants to hear about it from the program itself.

use std::io;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use windows_sys::Win32::Foundation::{
    ERROR_CALL_NOT_IMPLEMENTED, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT,
    ERROR_SERVICE_SPECIFIC_ERROR, NO_ERROR,
};
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW,
    SERVICE_WIN32_OWN_PROCESS, SetServiceStatus, StartServiceCtrlDispatcherW,
};

/// What the service does. It calls its argument once it is ready, and returns only with an error.
type Work = fn(&mut dyn FnMut()) -> io::Result<()>;

static WORK: OnceLock<Work> = OnceLock::new();
static ERROR: Mutex<Option<io::Error>> = Mutex::new(None);
static STATUS: AtomicIsize = AtomicIsize::new(0);
/// A program with one service needs no name.
static NAME: [u16; 1] = [0];

fn say(state: u32, exit: u32) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: exit,
        dwServiceSpecificExitCode: u32::from(exit != NO_ERROR),
        dwCheckPoint: 0,
        dwWaitHint: 10_000,
    };
    // SAFETY: the handle is this service's, and `status` lives through the call.
    unsafe { SetServiceStatus(STATUS.load(Ordering::SeqCst), &raw const status) };
}

/// Every repair is written down before it is done, so a stop may come at any time, as on Linux.
unsafe extern "system" fn control(
    control: u32,
    _: u32,
    _: *mut core::ffi::c_void,
    _: *mut core::ffi::c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            // The dispatcher returns then, and with it the program ends.
            say(SERVICE_STOPPED, NO_ERROR);
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

unsafe extern "system" fn main(_: u32, _: *mut windows_sys::core::PWSTR) {
    // SAFETY: the name ends with a zero and is static, as the handler is.
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW(NAME.as_ptr(), Some(control), std::ptr::null()) };
    STATUS.store(handle, Ordering::SeqCst);
    say(SERVICE_START_PENDING, NO_ERROR);
    let Some(work) = WORK.get() else { return };
    if let Err(error) = work(&mut || say(SERVICE_RUNNING, NO_ERROR)) {
        *ERROR.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
    }
    // With an error, so that the service manager starts it again.
    say(SERVICE_STOPPED, ERROR_SERVICE_SPECIFIC_ERROR);
}

/// Do the work as the service, or right here for a person who started the program.
///
/// # Errors
/// The work ended.
pub fn run(work: Work) -> io::Result<()> {
    let _ = WORK.set(work);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: NAME.as_ptr().cast_mut(),
            lpServiceProc: Some(main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: std::ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: the table ends with an empty entry and lives until the dispatcher returns.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        let error = io::Error::last_os_error();
        let by_hand = ERROR_FAILED_SERVICE_CONTROLLER_CONNECT.cast_signed();
        return if error.raw_os_error() == Some(by_hand) {
            work(&mut || {})
        } else {
            Err(error)
        };
    }
    let ended = ERROR.lock().unwrap_or_else(PoisonError::into_inner).take();
    ended.map_or(Ok(()), Err)
}
