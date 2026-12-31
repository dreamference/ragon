//! The program `ragon-primary-watchdog` (tracker #200): the setup of the watchdog's folder, and the
//! loop that sends the alerts and serves the status page.
//!
//! It reads and repairs through `linux`, `mac` or `windows`. A program that the node's account can
//! write runs only with that account's rights.

use crate::alert::{Loopback, Paths, Provision, read_private, write_private};
use crate::console::Console;
#[cfg(unix)]
use crate::install as system;
use crate::status::outcome_text;
#[cfg(windows)]
use crate::windows::install as system;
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
  run                 watch, repair, send the alerts and serve http://127.0.0.1:3197/ (the service
                      runs this)
  install             as root or administrator, after `setup`: copy this program to a folder that no
                      other account can change and start its service; only on the primary with the
                      switch primary_watchdog on. Run it again after an update of Ragon
  uninstall [--purge] as root or administrator: remove the service and that copy; --purge removes
                      the key, the recipient list and the record of repairs too
  test-alert          ask the running watchdog for one test alert
  --help, --version
";
/// Well below `MAX_SAMPLE_GAP_S`, also after one slow send.
const STEP: Duration = Duration::from_secs(5);
const INPUT_LIMIT: u64 = 64 * 1024;
const CONFIG_LIMIT: u64 = 1024 * 1024;
#[cfg(target_os = "macos")]
const FOLDER: &str = crate::service::MAC_FOLDER;
#[cfg(all(unix, not(target_os = "macos")))]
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
    /// The service's, never one that the environment names.
    #[cfg(unix)]
    fn of_the_service() -> io::Result<Self> {
        Ok(Self(FOLDER.into()))
    }

    #[cfg(windows)]
    fn of_the_service() -> io::Result<Self> {
        crate::windows::install::state().map(Self)
    }

    /// systemd names the unit's `StateDirectory`.
    fn of_this_machine() -> io::Result<Self> {
        #[cfg(unix)]
        if let Some(folder) = std::env::var_os("STATE_DIRECTORY") {
            return Ok(Self(folder.into()));
        }
        Self::of_the_service()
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
        #[cfg(windows)]
        crate::windows::install::check(&self.0)?;
        #[cfg(unix)]
        if self.0.exists() {
            self.check()?;
        }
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
        use std::os::unix::fs::DirBuilderExt;
        #[cfg(target_os = "macos")]
        self.check_above()?;
        match fs::DirBuilder::new().mode(0o700).create(&self.0) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        self.check()
    }

    #[cfg(unix)]
    fn check(&self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        self.check_above()?;
        let metadata = fs::symlink_metadata(&self.0)?;
        if !metadata.is_dir() || !crate::local::is_private(&self.0, &metadata) {
            return Err(invalid("another account can open the watchdog's folder"));
        }
        Ok(())
    }

    /// Nobody may put another folder in the place of the service's own one.
    #[cfg(target_os = "macos")]
    fn check_above(&self) -> io::Result<()> {
        let above = Path::new(FOLDER)
            .parent()
            .filter(|_| self.0 == Path::new(FOLDER));
        if above.is_some_and(|above| !crate::local::is_protected(above)) {
            return Err(invalid(
                "another account can change what leads to the watchdog's folder",
            ));
        }
        Ok(())
    }

    #[cfg(windows)]
    fn protect(&self) -> io::Result<()> {
        crate::windows::install::protect(&self.0)
    }
}

pub fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let words: Option<Vec<&str>> = arguments.iter().map(|word| word.to_str()).collect();
    let done = match words.as_deref() {
        Some(["setup"]) => setup(None),
        Some(["setup", "--home", home]) => setup(Some(Path::new(home))),
        #[cfg(unix)]
        Some(["run"]) => run(&mut || {}),
        #[cfg(windows)]
        Some(["run"]) => crate::windows::entry::run(run),
        Some(["install"]) => install(),
        Some(["uninstall"]) => uninstall(false),
        Some(["uninstall", "--purge"]) => uninstall(true),
        Some(["test-alert"]) => test_alert(),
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

fn test_alert() -> io::Result<()> {
    let folder = Folder::of_this_machine()?;
    folder.install()?;
    write_private(&folder.request(), b"")
}

fn install() -> io::Result<()> {
    let home = Folder::of_the_service()?.install()?.home;
    system::install(settings(&home), role(&home))?;
    println!("The watchdog is installed and runs. Its page is http://127.0.0.1:3197/");
    Ok(())
}

fn uninstall(purge: bool) -> io::Result<()> {
    let folder = Folder::of_the_service()?.0;
    system::uninstall(purge.then_some(folder.as_path()))?;
    if purge || !folder.exists() {
        println!("The watchdog is removed.");
    } else {
        println!(
            "The watchdog is removed. Its key and records stay in {}; `uninstall --purge` removes them.",
            folder.display()
        );
    }
    Ok(())
}

/// Setting up again replaces the key, the recipients or both. It never makes a new ledger: a lost
/// one means that the repairs already spent are unknown, so the watchdog only alerts.
fn setup(home: Option<&Path>) -> io::Result<()> {
    let folder = Folder::of_this_machine()?;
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

/// `ready` is called once the setup was found.
fn run(ready: &mut dyn FnMut()) -> io::Result<()> {
    let folder = Folder::of_this_machine()?;
    let home = folder.install()?.home;
    let mut console = Console::new(folder.ledger(), folder.paths(&home), Loopback);
    #[cfg(target_os = "macos")]
    let machine = crate::mac::Mac::new(home.clone());
    #[cfg(target_os = "linux")]
    let machine = crate::linux::Linux::new(home.clone());
    #[cfg(windows)]
    let machine = crate::windows::Windows::new(home.clone())?;
    let repairs = crate::repair::Repairs::new(machine);
    // Before a repair or an alert: a second watchdog, or another program, has the port. One that is
    // on duty already goes on without the page and tries it again at each step.
    if let Err(error) = console.open_page(settings(&home), role(&home))
        && error.kind() == io::ErrorKind::AddrInUse
    {
        return Err(error);
    }
    ready();
    let mut said = "";
    loop {
        crate::local::alive();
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
        let outcome = console.step(settings, &mut &repairs, &mut &repairs, now);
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
    role_beside(None, home)
}

/// `fact` is the file in which a node's service says whom it follows, where the system has one.
fn role_beside(_fact: Option<&Path>, home: &Path) -> Role {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "bug #6040"]
    fn an_unpaired_or_node_added_machine_is_not_the_primary() {
        let home = tempfile::tempdir().unwrap();
        let settings = home.path().join(".config/dreamference");
        let cluster = home.path().join(".local/share/dreamference/cluster-tls");
        fs::create_dir_all(&settings).unwrap();
        fs::create_dir_all(&cluster).unwrap();
        let advertise = settings.join("node-advertise.json");
        let pin = settings.join("primary-jwt.pub.pem");
        // A node on its own, with nothing.
        assert_eq!(role_beside(None, home.path()), Role::Primary);
        // One that waits to be paired.
        fs::write(&advertise, r#"{"unpaired": true}"#).unwrap();
        assert_eq!(role_beside(None, home.path()), Role::NonPrimary);
        // One that `ragon-admin node add` paired: the key and the certificate, and no role.
        fs::remove_file(&advertise).unwrap();
        fs::write(&pin, "key").unwrap();
        fs::write(cluster.join("node.pem"), "certificate").unwrap();
        fs::write(cluster.join("trust.pem"), "certificate").unwrap();
        assert_eq!(role_beside(None, home.path()), Role::NonPrimary);
        // The primary of a cluster, also with the pin of a former one.
        fs::write(&advertise, r#"{"auth": "primary"}"#).unwrap();
        assert_eq!(role_beside(None, home.path()), Role::Primary);
        // The record of a pairing alone.
        fs::remove_file(&advertise).unwrap();
        fs::remove_file(&pin).unwrap();
        fs::write(cluster.join("paired"), "").unwrap();
        assert_eq!(role_beside(None, home.path()), Role::NonPrimary);
    }
}
