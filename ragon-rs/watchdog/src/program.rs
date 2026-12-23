//! The program `ragon-primary-watchdog` (tracker #200): the setup of the watchdog's folder, and the
//! loop that sends the alerts and serves the status page.
//!
//! On Linux it reads and repairs through `linux`. On a Mac and on Windows no such part exists yet
//! (#197): every reading is `Unknown`, so the policy waits and never says "healthy" of what it did not
//! see. A program that the node's account can write runs only with that account's rights.

use crate::alert::{Loopback, Paths, Provision, read_private, write_private};
use crate::console::Console;
#[cfg(not(target_os = "linux"))]
use crate::repair::{CONTROLS, Report};
use crate::status::outcome_text;
#[cfg(not(target_os = "linux"))]
use crate::{
    Action, ModelSafety, Observation, Probes, Readiness, RecoveryWindow, RequestResult,
    ServiceManager,
};
use crate::{FileLedger, Role, Settings};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HELP: &str = "\
ragon-primary-watchdog: alerts and a status page on the primary, with no other Ragon service

  setup [--home DIR]  write the sender key and the recipient list, given as JSON on standard input;
                      the first setup needs both, and the home folder of the node's account
  run                 watch, repair on Linux, send the alerts and serve http://127.0.0.1:3197/
                      (the service runs this)
  install             on Linux, as root, after `setup`: copy this program to /usr/local/lib/ragon and
                      start its service; only on the primary with the switch primary_watchdog on.
                      Run it again after an update of Ragon
  uninstall [--purge] on Linux, as root: remove the service and that copy; --purge removes the key,
                      the recipient list and the record of repairs too
  test-alert          ask the running watchdog for one test alert
  --help, --version
";
/// Well below `MAX_SAMPLE_GAP_S`, also after one slow send.
const STEP: Duration = Duration::from_secs(5);
const INPUT_LIMIT: u64 = 64 * 1024;
const CONFIG_LIMIT: u64 = 1024 * 1024;
#[cfg(target_os = "macos")]
const FOLDER: &str = "/Library/Application Support/ragon-primary-watchdog";
#[cfg(not(target_os = "macos"))]
const FOLDER: &str = "/var/lib/ragon-primary-watchdog";

/// The last file of a setup: with it, the setup is complete.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Install {
    /// Whose configuration has the switch, the air-gap level and the node's role.
    home: PathBuf,
}

/// The watchdog's own folder, which only its account can open.
struct Folder(PathBuf);

impl Folder {
    /// systemd names the unit's `StateDirectory`.
    fn of_this_machine() -> Self {
        Self(std::env::var_os("STATE_DIRECTORY").map_or_else(|| FOLDER.into(), PathBuf::from))
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn ledger(&self) -> PathBuf {
        self.file("ledger")
    }

    fn request(&self) -> PathBuf {
        self.file("test-alert")
    }

    fn paths(&self, home: &Path) -> Paths {
        Paths {
            configs: vec![config(home)],
            key: self.file("sender.json"),
            recipients: self.file("recipients.json"),
            journal: self.file("alerts.json"),
        }
    }

    fn install(&self) -> io::Result<Install> {
        read_private(&self.file("install.json")).map_err(|error| {
            io::Error::new(
                error.kind(),
                "the watchdog is not set up: run its `setup` first",
            )
        })
    }

    /// Create the folder, or refuse one that another account can open.
    #[cfg(unix)]
    fn protect(&self) -> io::Result<()> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        match fs::DirBuilder::new().mode(0o700).create(&self.0) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        let metadata = fs::symlink_metadata(&self.0)?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(invalid("another account can open the watchdog's folder"));
        }
        Ok(())
    }

    /// A new folder on Windows is readable by every user until an installer protects it.
    #[cfg(not(unix))]
    fn protect(&self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the setup does not support this system yet",
        ))
    }
}

pub fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let words: Option<Vec<&str>> = arguments.iter().map(|word| word.to_str()).collect();
    let folder = Folder::of_this_machine();
    let done = match words.as_deref() {
        Some(["setup"]) => setup(&folder, None),
        Some(["setup", "--home", home]) => setup(&folder, Some(Path::new(home))),
        Some(["run"]) => run(&folder),
        Some(["install"]) => install(),
        Some(["uninstall"]) => uninstall(false),
        Some(["uninstall", "--purge"]) => uninstall(true),
        Some(["test-alert"]) => folder
            .install()
            .and_then(|_| write_private(&folder.request(), b"")),
        Some(["--help"]) => {
            print!("{HELP}");
            Ok(())
        }
        Some(["--version"]) => {
            println!("ragon-primary-watchdog {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => {
            eprint!("{HELP}");
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ragon-primary-watchdog: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The folder is the service's, never one that the environment names.
#[cfg(target_os = "linux")]
fn install() -> io::Result<()> {
    let home = Folder(FOLDER.into()).install()?.home;
    crate::install::install(settings(&home), role(&home))?;
    println!("The watchdog is installed and runs. Its page is http://127.0.0.1:3197/");
    Ok(())
}

#[cfg(target_os = "linux")]
fn uninstall(purge: bool) -> io::Result<()> {
    crate::install::uninstall(purge.then_some(Path::new(FOLDER)))?;
    if purge || !Path::new(FOLDER).exists() {
        println!("The watchdog is removed.");
    } else {
        println!(
            "The watchdog is removed. Its key and records stay in {FOLDER}; `uninstall --purge` removes them."
        );
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn install() -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Ragon cannot install the watchdog's service on this system yet",
    ))
}

#[cfg(not(target_os = "linux"))]
fn uninstall(_purge: bool) -> io::Result<()> {
    install()
}

/// Setting up again replaces the key, the recipients or both. It never makes a new ledger: a lost
/// one means that the repairs already spent are unknown, so the watchdog only alerts.
fn setup(folder: &Folder, home: Option<&Path>) -> io::Result<()> {
    let mut text = Vec::new();
    io::stdin().take(INPUT_LIMIT).read_to_end(&mut text)?;
    let given = Provision::read(&text, now()?)?;
    if folder.file("install.json").try_exists()? {
        let install = folder.install()?;
        if home.is_some_and(|home| home != install.home) {
            return Err(invalid("the watchdog is set up for another home folder"));
        }
        folder.protect()?;
        return given.store(&folder.paths(&install.home));
    }
    let home = home
        .filter(|home| home.is_absolute() && home.is_dir())
        .ok_or_else(|| invalid("the first setup needs --home and an existing folder"))?;
    if !given.is_whole() {
        return Err(invalid(
            "the first setup needs a sender and a recipient list",
        ));
    }
    folder.protect()?;
    given.store(&folder.paths(home))?;
    match FileLedger::initialize_verified_install(&folder.ledger()) {
        // An earlier setup stopped between the ledger and its last file.
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let install = Install {
        home: home.to_owned(),
    };
    write_private(&folder.file("install.json"), &serde_json::to_vec(&install)?)
}

fn run(folder: &Folder) -> io::Result<()> {
    let home = folder.install()?.home;
    let mut console = Console::new(folder.ledger(), folder.paths(&home), Loopback);
    #[cfg(target_os = "linux")]
    let repairs = crate::repair::Repairs::new(crate::linux::Linux::new(home.clone()));
    let mut said = "";
    loop {
        let settings = settings(&home);
        let now = now()?;
        if settings.primary_watchdog
            && role(&home) == Role::Primary
            && folder.request().exists()
            // The alert is on record before its request goes: a stop in between loses neither.
            && console.queue_test(now).is_ok()
        {
            fs::remove_file(folder.request())?;
        }
        #[cfg(target_os = "linux")]
        let outcome = console.step(settings, &mut &repairs, &mut &repairs, now);
        #[cfg(not(target_os = "linux"))]
        let outcome = console.step(settings, &mut AlertOnly(&home), &mut Refuse, now);
        let state = outcome_text(outcome);
        if state != said {
            println!("{state}");
            said = state;
        }
        std::thread::sleep(STEP);
    }
}

/// Off when the file is missing or cannot be read.
pub(crate) fn settings(home: &Path) -> Settings {
    read(&config(home))
        .ok()
        .and_then(|text| Settings::from_toml(&text).ok())
        .unwrap_or_default()
}

/// As the node reads it (`NodeSettings.role`), but a file it would ignore proves nothing here.
pub(crate) fn role(home: &Path) -> Role {
    let path = home.join(".config/dreamference/node-advertise.json");
    let text = match read(&path) {
        // A node on its own is its own primary.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Role::Primary,
        Err(_) => return Role::Unknown,
        Ok(text) => text,
    };
    let Ok(Value::Object(settings)) = serde_json::from_str(&text) else {
        return Role::Unknown;
    };
    match settings.get("primary") {
        None | Some(Value::Null) => Role::Primary,
        Some(Value::String(primary)) if primary.is_empty() => Role::Primary,
        Some(Value::String(_)) => Role::NonPrimary,
        Some(_) => Role::Unknown,
    }
}

/// The node on a system without repairs: its role, and nothing else that could be read.
#[cfg(not(target_os = "linux"))]
struct AlertOnly<'a>(&'a Path);

#[cfg(not(target_os = "linux"))]
impl Probes for AlertOnly<'_> {
    fn role(&mut self) -> Role {
        role(self.0)
    }

    fn observe(&mut self) -> Observation {
        Observation {
            now: now().unwrap_or_default(),
            boot: 0,
            services: [Readiness::Unknown; 5],
            service_restart_allowed: [false; 5],
            disk: Readiness::Unknown,
            model: Readiness::Unknown,
            window: RecoveryWindow::Unknown,
            cache_reclaim_allowed: false,
            group_restart_allowed: false,
            model_safety: ModelSafety::UnsafeOrUnavailable,
            update_failure: None,
            rollback_allowed: false,
            reboot_allowed: false,
        }
    }

    fn report(&self) -> Report {
        Report {
            unsupported: true,
            unavailable: CONTROLS.to_vec(),
            ..Report::default()
        }
    }
}

#[cfg(not(target_os = "linux"))]
struct Refuse;

#[cfg(not(target_os = "linux"))]
impl ServiceManager for Refuse {
    fn request(&mut self, _action: Action) -> RequestResult {
        RequestResult::Refused
    }
}

fn config(home: &Path) -> PathBuf {
    home.join(".config/dreamference/config.toml")
}

/// The account owns these files, so neither a pipe nor a huge one may stop the watchdog.
fn read(path: &Path) -> io::Result<String> {
    if !fs::metadata(path)?.is_file() {
        return Err(invalid("not a file"));
    }
    let mut text = String::new();
    let read = File::open(path)?
        .take(CONFIG_LIMIT)
        .read_to_string(&mut text)?;
    if read as u64 == CONFIG_LIMIT {
        return Err(invalid("too large"));
    }
    Ok(text)
}

fn now() -> io::Result<u64> {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    Ok(since.map_err(io::Error::other)?.as_secs())
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}
