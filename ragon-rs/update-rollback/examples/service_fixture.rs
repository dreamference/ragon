//! A program at an old path or in a generation, for `tests/services.rs`. It says which version it is (the
//! text of the file `version` beside it) and what it was started with. With `HOLD` it then runs until it is
//! killed; as `--service` it is a Windows service that writes the same into the file `started` of the
//! folder that follows.
//!
//! With the file `base` beside it, it is the `ragon` of a version for `tests/windows_rollback.rs`: it answers
//! `--version` and `server status`, and what else it is asked to do it does until it is ended, also as a
//! service. Meanwhile the folder that `base` names holds the file `ran-<version>-<first argument>`. There
//! `dead-<version>` is a version that cannot start, and `dumb-<version>` one whose node never answers. Never
//! part of a release.

fn main() {
    let own = std::env::current_exe().unwrap();
    let version = std::fs::read_to_string(own.with_file_name("version")).unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if let Ok(base) = std::fs::read_to_string(own.with_file_name("base")) {
        return ragon(base.as_ref(), &version, &args);
    }
    let line = format!("{version} {}", args.join("|"));
    #[cfg(windows)]
    if args.first().is_some_and(|arg| arg == "--service") {
        let started = std::path::Path::new(&args[1]).join("started");
        return service::run(move || std::fs::write(&started, &line).unwrap());
    }
    println!("{line}");
    if std::env::var_os("SHOW_PATH").is_some() {
        println!("{}", std::env::var("PATH").unwrap());
    }
    if std::env::var_os("HOLD").is_some() {
        std::thread::sleep(std::time::Duration::from_secs(600));
    }
}

#[cfg(windows)]
fn ragon(base: &std::path::Path, version: &str, args: &[String]) {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;

    let fails = |how: &str| base.join(format!("{how}-{version}")).exists();
    let answer = |wrong: bool| std::process::exit(wrong.into());
    if args == ["--version"] {
        answer(fails("dead"));
    }
    if args.starts_with(&["server".into(), "status".into()]) {
        answer(args.contains(&"engine".into()) || fails("dumb"));
    }
    // Windows removes it however this program ends.
    let ran = base.join(format!("ran-{version}-{}", args[0]));
    let run = move || {
        let ran = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(ran);
        std::mem::forget(ran.unwrap());
    };
    if args.contains(&"--service".into()) {
        return service::run(run);
    }
    run();
    std::thread::sleep(std::time::Duration::from_secs(600));
}

#[cfg(windows)]
mod service {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows_sys::Win32::System::Services::{
        RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_STOP, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
        SERVICE_STATUS, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
        SetServiceStatus, StartServiceCtrlDispatcherW,
    };

    type Work = Box<dyn FnOnce() + Send>;
    static WORK: Mutex<Option<Work>> = Mutex::new(None);
    static STATUS: AtomicIsize = AtomicIsize::new(0);
    static NAME: [u16; 1] = [0];

    fn say(state: u32) {
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: SERVICE_ACCEPT_STOP,
            dwWin32ExitCode: 0,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: 0,
            dwWaitHint: 0,
        };
        // SAFETY: the handle is the one of this service, and `status` lives through the call.
        unsafe { SetServiceStatus(STATUS.load(Ordering::SeqCst), &raw const status) };
    }

    unsafe extern "system" fn control(
        control: u32,
        _: u32,
        _: *mut core::ffi::c_void,
        _: *mut core::ffi::c_void,
    ) -> u32 {
        if control == SERVICE_CONTROL_STOP {
            say(SERVICE_STOPPED);
        }
        0
    }

    unsafe extern "system" fn main(_: u32, _: *mut windows_sys::core::PWSTR) {
        // SAFETY: the name ends with a zero and is static, as the handler is.
        let handle = unsafe {
            RegisterServiceCtrlHandlerExW(NAME.as_ptr(), Some(control), std::ptr::null())
        };
        STATUS.store(handle, Ordering::SeqCst);
        if let Some(work) = WORK.lock().unwrap().take() {
            work();
        }
        say(SERVICE_RUNNING);
    }

    /// Returns when the service was stopped.
    pub fn run(work: impl FnOnce() + Send + 'static) {
        *WORK.lock().unwrap() = Some(Box::new(work));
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
        let ran = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
        assert!(ran != 0, "{}", std::io::Error::last_os_error());
    }
}
