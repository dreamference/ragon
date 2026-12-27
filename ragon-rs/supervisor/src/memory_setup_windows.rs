//! The Windows side of `ragon server memory` (`memory_setup.rs`): what is read on this computer, and
//! the page file setting, the record and the restart.
//!
//! The graphics memory is set by a program of its own, `ragon-graphics-memory.exe`, which comes with the
//! engine and speaks to AMD's driver. Where it is missing or the driver does not answer it,
//! [`Readings::graphics`] is empty and the person is told what to choose in AMD's own program.

use std::ffi::c_void;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, FreeLibrary, HANDLE};
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_64KEY, REG_MULTI_SZ,
    RRF_RT_REG_MULTI_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::memory_setup::{Computer, Readings, check, graphics_options};

const MEMORY_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management";
const SESSION_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager";
const MIB: u64 = 1 << 20;
/// The Radeon 8060S of the Ryzen AI Max+ 395.
const CHIP: (u32, u32) = (0x1002, 0x1586);

pub struct ThisPc;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// `C:\Windows\System32`, from Windows and not from the environment, which the caller may have set.
fn system_folder() -> Option<PathBuf> {
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer and its length belong together.
    let n = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    (n > 0 && n < buffer.len()).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..n])))
}

fn system_drive() -> Option<String> {
    system_folder()?.to_str()?.get(..2).filter(|drive| drive.ends_with(':')).map(String::from)
}

/// Beside the node's own folder, which an uninstall removes: administrators alone write below
/// `Program Files`, and the old values stay for the way back.
pub fn settings_folder() -> Option<PathBuf> {
    Some(program_files()?.join("Ragon-Node-Settings"))
}

pub fn program_files() -> Option<PathBuf> {
    Some(Path::new(&format!(r"{}\", system_drive()?)).join("Program Files"))
}

fn record_path() -> Option<PathBuf> {
    Some(settings_folder()?.join("memory.json"))
}

/// A program that runs with administrator rights. The person's own variables can name module folders,
/// profilers and libraries that they alone control: none of them reaches it.
fn protected(program: &Path) -> Result<Command, String> {
    let system = system_folder().ok_or("Windows did not name its folder")?;
    let mut command = Command::new(program);
    command.env_clear().current_dir(&system);
    if let Some(windows) = system.parent() {
        command.env("SystemRoot", windows).env("windir", windows);
    }
    Ok(command)
}

/// The installed node's own copy, whichever `ragon.exe` runs: its folder is closed to users.
fn graphics_program(words: &[&str]) -> Result<String, String> {
    let drive = system_drive().ok_or("Windows did not name its folder")?;
    // The uninstall keeps a copy beside the old values until they are back: administrators' alone too.
    let installed = PathBuf::from(format!(r"{drive}\Program Files\Ragon\current\engine\ragon-graphics-memory.exe"));
    let kept = settings_folder().map(|folder| folder.join("ragon-graphics-memory.exe"));
    let program = [Some(installed), kept].into_iter().flatten().find(|program| program.is_file()).ok_or("this node has no program for it")?;
    let out = protected(&program)?.args(words).output().map_err(|e| format!("{}: {e}", program.display()))?;
    let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() { Ok(said) } else { Err(format!("{} ({})", said.lines().last().unwrap_or("no answer"), out.status)) }
}

/// What the record says of this computer now; nothing where the set-up never changed it.
pub fn after_restart() -> Vec<String> {
    match ThisPc.record() {
        Ok(None) => Vec::new(),
        Ok(Some(record)) => {
            let mut readings = Readings { dedicated: adapter().map(|(_, mib)| mib), ..Readings::default() };
            memory(&mut readings);
            check(&record, &readings)
        }
        Err(why) => vec![format!("the record of the graphics memory and page file cannot be read: {why}")],
    }
}

/// `DXGI_ADAPTER_DESC1`.
#[repr(C)]
struct AdapterDescription {
    description: [u16; 128],
    vendor: u32,
    device: u32,
    subsystem: u32,
    revision: u32,
    dedicated_video: usize,
    dedicated_system: usize,
    shared_system: usize,
    luid: [u32; 2],
    flags: u32,
}

type Interface = *mut *const [*const c_void; 14];

/// The method in this place of the interface's table (dxgi.h).
///
/// # Safety
/// `object` is a live DXGI interface whose table has the place, and `F` is that method's type.
unsafe fn method<F: Copy>(object: Interface, place: usize) -> F {
    // SAFETY: the caller's.
    unsafe { std::mem::transmute_copy::<*const c_void, F>(&(**object)[place]) }
}

type Release = unsafe extern "system" fn(Interface) -> u32;
type Enumerate = unsafe extern "system" fn(Interface, u32, *mut Interface) -> i32;
type Describe = unsafe extern "system" fn(Interface, *mut AdapterDescription) -> i32;
type Create = unsafe extern "system" fn(*const windows_sys::core::GUID, *mut Interface) -> i32;

const DXGI_ERROR_NOT_FOUND: i32 = 0x887A_0002u32 as i32;

/// Whether the supported chip is here, and its dedicated memory in MiB, from DXGI as the engine reads
/// it. `None` when Windows did not answer to the end of its list.
fn adapter() -> Option<(bool, u64)> {
    const FACTORY1: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0x770aae78_f26f_4dba_a829_253c83d1b387);
    const RELEASE: usize = 2;
    const GET_DESC1: usize = 10;
    const ENUM_ADAPTERS1: usize = 12;
    // SAFETY: dxgi.dll is loaded from System32 alone; the places are IUnknown's Release, IDXGIAdapter1's
    // GetDesc1 and IDXGIFactory1's EnumAdapters1; each interface is released once, before the library.
    unsafe {
        let library = LoadLibraryExW(wide("dxgi.dll").as_ptr(), 0, LOAD_LIBRARY_SEARCH_SYSTEM32);
        if library == 0 {
            return None;
        }
        let mut found = None;
        if let Some(create) = GetProcAddress(library, c"CreateDXGIFactory1".as_ptr().cast()) {
            let create: Create = std::mem::transmute(create);
            let mut factory: Interface = std::ptr::null_mut();
            if create(&FACTORY1, &mut factory) >= 0 && !factory.is_null() {
                found = Some((false, 0));
                for index in 0.. {
                    let mut adapter: Interface = std::ptr::null_mut();
                    let code = method::<Enumerate>(factory, ENUM_ADAPTERS1)(factory, index, &mut adapter);
                    if code < 0 || adapter.is_null() {
                        if code != DXGI_ERROR_NOT_FOUND {
                            found = None;
                        }
                        break;
                    }
                    let mut about: AdapterDescription = std::mem::zeroed();
                    let code = method::<Describe>(adapter, GET_DESC1)(adapter, &mut about);
                    method::<Release>(adapter, RELEASE)(adapter);
                    if code < 0 {
                        found = None;
                        break;
                    }
                    if (about.vendor, about.device) == CHIP {
                        found = Some((true, about.dedicated_video as u64 / MIB));
                        break;
                    }
                }
                method::<Release>(factory, RELEASE)(factory);
            }
        }
        FreeLibrary(library);
        found
    }
}

/// The memory Windows sees, what is committed, and all page files at their size of now, as the engine
/// reads them (`windows_memory.hpp`).
fn memory(readings: &mut Readings) {
    // SAFETY: a zeroed PERFORMANCE_INFORMATION with its length is what the call expects.
    let mut info: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    info.cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
    if unsafe { GetPerformanceInfo(&mut info, info.cb) } == 0 || info.PageSize == 0 {
        return;
    }
    let mib = |pages: usize| pages as u64 * info.PageSize as u64 / MIB;
    readings.physical = Some(mib(info.PhysicalTotal));
    readings.commit_used = Some(mib(info.CommitTotal));
    readings.page_file_active = Some(mib(info.CommitLimit.saturating_sub(info.PhysicalTotal)));
}

pub fn administrator() -> Option<bool> {
    // SAFETY: the token is closed below; the structure and its length belong together.
    unsafe {
        let mut token: HANDLE = 0;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut size = std::mem::size_of::<TOKEN_ELEVATION>() as u32;
        let read = GetTokenInformation(token, TokenElevation, (&raw mut elevation).cast(), size, &mut size);
        CloseHandle(token);
        (read != 0).then_some(elevation.TokenIsElevated != 0)
    }
}

/// A REG_MULTI_SZ of the machine's registry; `Ok(None)` where the value is not there.
fn lines(key: &str, value: &str) -> Result<Option<Vec<String>>, String> {
    let (key, value) = (wide(key), wide(value));
    let mut size = 0u32;
    let mut buffer: Vec<u16> = Vec::new();
    loop {
        let data = if buffer.is_empty() { std::ptr::null_mut() } else { buffer.as_mut_ptr().cast() };
        // SAFETY: `size` is the length of `data` in bytes, or `data` is null and only the length is asked.
        let code = unsafe {
            RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_MULTI_SZ, std::ptr::null_mut(), data, &mut size)
        };
        match code {
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_SUCCESS if !buffer.is_empty() => break,
            ERROR_SUCCESS | windows_sys::Win32::Foundation::ERROR_MORE_DATA => buffer = vec![0; size as usize / 2 + 2],
            code => return Err(format!("the registry answered {code}")),
        }
        size = (buffer.len() * 2) as u32;
    }
    Ok(Some(buffer[..size as usize / 2].split(|unit| *unit == 0).filter(|line| !line.is_empty()).map(String::from_utf16_lossy).collect()))
}

fn key_exists(key: &str) -> Option<bool> {
    let key = wide(key);
    let mut handle: HKEY = 0;
    // SAFETY: the handle is closed when the call gave one.
    match unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, key.as_ptr(), 0, KEY_READ | KEY_WOW64_64KEY, &mut handle) } {
        ERROR_SUCCESS => {
            unsafe { RegCloseKey(handle) };
            Some(true)
        }
        ERROR_FILE_NOT_FOUND => Some(false),
        _ => None,
    }
}

/// Whether Windows waits for a restart: its servicing, its updates, or files to replace at the start.
fn restart_pending() -> Option<bool> {
    let servicing = key_exists(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending")?;
    let updates = key_exists(r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired")?;
    let files = lines(SESSION_KEY, "PendingFileRenameOperations").ok()?.is_some_and(|files| !files.is_empty());
    Some(servicing || updates || files)
}

/// Whether BitLocker protects the system drive; `None` where Windows does not say. The numbers of
/// `Win32_EncryptableVolume.ProtectionStatus`: 0 off, 1 on, 2 unknown.
fn encryption_on(drive: &str) -> Option<bool> {
    let script = format!(
        "$ErrorActionPreference = 'Stop'; (Get-CimInstance -Namespace root/cimv2/Security/MicrosoftVolumeEncryption \
         -ClassName Win32_EncryptableVolume -Filter \"DriveLetter='{drive}'\").ProtectionStatus"
    );
    match powershell(&script).ok()?.trim() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

/// Windows' own PowerShell with nothing of the person's: no profile, no variables, no module folders.
/// The script goes in through standard input, which has no limit of length.
pub fn powershell(script: &str) -> Result<String, String> {
    let folder = system_folder().ok_or("Windows did not name its folder")?.join(r"WindowsPowerShell\v1.0");
    let failed = |e: std::io::Error| format!("PowerShell: {e}");
    let mut child = protected(&folder.join("powershell.exe"))?
        .env("PSModulePath", folder.join("Modules"))
        .args(["-NoProfile", "-NonInteractive", "-Command", "& ([scriptblock]::Create([Console]::In.ReadToEnd()))"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    // The scripts have ASCII letters alone, whatever code page the console has.
    let sent = child.stdin.take().map_or(Ok(()), |mut input| input.write_all(script.as_bytes()));
    let out = child.wait_with_output().map_err(failed)?;
    sent.map_err(failed)?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let why = String::from_utf8_lossy(&out.stderr);
    Err(format!("PowerShell: {}", why.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("no answer")))
}

fn free(drive: &str) -> Option<u64> {
    let mut bytes = 0u64;
    // SAFETY: the two counters that are not wanted may be null.
    let read = unsafe { GetDiskFreeSpaceExW(wide(&format!(r"{drive}\")).as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), &mut bytes) };
    (read != 0).then_some(bytes / MIB)
}

impl Computer for ThisPc {
    fn read(&mut self) -> Readings {
        let found = adapter();
        let drive = system_drive();
        let mut readings = Readings {
            administrator: administrator(),
            graphics_chip: found.map(|(chip, _)| chip),
            dedicated: found.filter(|(chip, _)| *chip).map(|(_, mib)| mib),
            page_files: lines(MEMORY_KEY, "PagingFiles").ok().flatten(),
            graphics: graphics_program(&["read"]).ok().as_deref().and_then(graphics_options),
            free: drive.as_deref().and_then(free),
            encryption_on: drive.as_deref().and_then(encryption_on),
            restart_pending: restart_pending(),
            system_drive: drive,
            ..Readings::default()
        };
        memory(&mut readings);
        readings
    }

    fn record(&mut self) -> Result<Option<String>, String> {
        let path = record_path().ok_or("Windows did not name its folder")?;
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    fn write_record(&mut self, text: Option<&str>) -> Result<(), String> {
        let path = record_path().ok_or("Windows did not name its folder")?;
        crate::host_setup_windows::keep_file(&path, text)
    }

    fn set_page_files(&mut self, entries: &[String]) -> Result<(), String> {
        let data: Vec<u16> = entries.iter().flat_map(|entry| wide(entry)).chain([0]).collect();
        let mut key: HKEY = 0;
        // SAFETY: the key is closed below; the data and its length in bytes belong together.
        let code = unsafe {
            let mut code = RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide(MEMORY_KEY).as_ptr(), 0, KEY_SET_VALUE | KEY_WOW64_64KEY, &mut key);
            if code == ERROR_SUCCESS {
                code = RegSetValueExW(key, wide("PagingFiles").as_ptr(), 0, REG_MULTI_SZ, data.as_ptr().cast(), (data.len() * 2) as u32);
                RegCloseKey(key);
            }
            code
        };
        if code != ERROR_SUCCESS {
            return Err(format!("the registry answered {code}"));
        }
        match lines(MEMORY_KEY, "PagingFiles")? {
            Some(now) if now == entries => Ok(()),
            _ => Err("the setting is not there after it was written".into()),
        }
    }

    fn set_graphics(&mut self, mib: u64) -> Result<(), String> {
        graphics_program(&["set", &mib.to_string()]).map(|_| ())
    }

    fn restart(&mut self) -> Result<(), String> {
        let program = system_folder().ok_or("Windows did not name its folder")?.join("shutdown.exe");
        // `/f` is implied by a waiting time; the question said that open programs are closed.
        let out = protected(&program)?
            .args(["/r", "/t", "10", "/d", "p:2:4", "/c", "Ragon has set the memory for the Advisor. Windows restarts once."])
            .output()
            .map_err(|e| format!("shutdown.exe: {e}"))?;
        if out.status.success() { Ok(()) } else { Err(format!("shutdown.exe: {}", String::from_utf8_lossy(&out.stderr).trim())) }
    }

    /// After the uninstall this program itself runs from the settings folder: Windows deletes it and the
    /// graphics program at its next start.
    fn tidy(&mut self) {
        let Some(folder) = settings_folder() else { return };
        if !std::env::current_exe().is_ok_and(|exe| exe.parent() == Some(&folder)) {
            return;
        }
        for path in ["ragon.exe", "ragon-graphics-memory.exe", "host.lock"].map(|name| folder.join(name)).iter().chain([&folder]) {
            // SAFETY: the name ends with a zero, and no new name deletes the file at the next start.
            unsafe { MoveFileExW(wide(&path.display().to_string()).as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
        }
    }

    fn ask(&mut self, question: &str) -> Option<String> {
        if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            return None;
        }
        print!("{question}");
        std::io::stdout().flush().ok()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer).ok()?;
        Some(answer)
    }

    fn say(&mut self, line: &str) {
        println!("{line}");
    }

    fn now(&self) -> String {
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        crate::core::utc_timestamp(since.as_secs())
    }
}
