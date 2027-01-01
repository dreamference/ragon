//! The computer on Linux (spec W2, W3, W10, tracker #197): systemd, the installation's account, its
//! disk and the model server's own counters.
//!
//! The account's services are read and restarted by the node monitor's program, as that account
//! ([`crate::shared`]). systemd gives up on a service that fails five times in ten seconds, and starts
//! one that fails more slowly again for ever: whether it stays up is looked at here. Signal is a system service and is restarted from here. Everything reads as
//! unknown, and nothing is done, unless this runs as the system account for a home that belongs to an
//! ordinary one.
//!
//! What this computer cannot do is said, never tried: the manual model start has no way to make its
//! safety check alone, so the model is watched and never started. The rollback (#198) is
//! refused. The computer is restarted only when it is known that no container starts with it.

use crate::child;
use crate::local::{
    self, Account, Failing, LOOK, Model, PROGRAMS, RESCUE, RESTART, Tries, WEB_PORT, Web,
};
use crate::program::{role, settings};
use crate::repair::{Control, Machine, Pressure, Turn, Unit};
use crate::service::Platform;
use crate::shared::{self, Monitor};
use crate::{Action, Observation, Readiness, RequestResult, Role, SERVICES, Service, manifest};
use rustix::fs::{Mode, OFlags};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SYSTEMCTL: &str = "/usr/bin/systemctl";
const DOCKER: &str = "/usr/bin/docker";
const DOCKER_SOCKET: &str = "/run/docker.sock";
const DOCKER_SERVICE: &str = "docker.service";

const SIGNAL_FILE: &str = "/etc/systemd/system/ragon-signal.service";
const SIGNAL_PROGRAM: &str = "/usr/local/lib/ragon/ragon-signal";
/// The guard of update rollback starts the unit's own command from the installed version.
const GUARDED_WEB: &str = "--start=user.ragon-web.service";

pub struct Linux {
    home: PathBuf,
    locked: Option<bool>,
    web: Web,
    failing: [Failing; SERVICES.len()],
    signal: Tries,
    model: Model,
    requests: u64,
    run: Run,
}

/// How a command that is about the whole computer runs: [`child::run`], but in the tests.
type Run = Box<dyn FnMut(&[String], Duration) -> Option<(i32, String)>>;

fn as_account(account: &Account, command: &[&str]) -> Option<(i32, String)> {
    let mut line = shared::as_account(account.user, account.group, &account.home);
    line.extend(command.iter().map(|word| (*word).to_owned()));
    child::run(&line, LOOK)
}

impl Monitor for Account {
    fn run(&mut self, arguments: &[&str]) -> Option<(i32, String)> {
        let program = self.home.join(PROGRAMS).join("ragon-node-monitor");
        let mut line = shared::command(program.to_str()?, self.user, self.group, &self.home);
        line.extend(arguments.iter().map(|word| (*word).to_owned()));
        let limit = if arguments.contains(&"--restart") {
            RESTART
        } else {
            LOOK
        };
        child::run(&line, limit)
    }
}

impl Linux {
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            locked: None,
            web: Web::default(),
            failing: Default::default(),
            signal: Tries::default(),
            model: Model::default(),
            requests: 0,
            run: Box::new(child::run),
        }
    }

    fn account(&self) -> Option<Account> {
        Account::of(&self.home)
    }

    /// The account's service, which its manager starts or has started.
    fn of_the_account(&mut self, account: &Account, service: Service, unit: Unit) -> Unit {
        let line = [
            &format!("XDG_RUNTIME_DIR=/run/user/{}", account.user),
            SYSTEMCTL,
            "--user",
            "show",
            "-p",
            "ActiveState,SubState,MainPID,ExecStart",
            manifest::identity(Platform::Linux, service).name,
        ];
        let text = as_account(account, &line)
            .filter(|(code, _)| *code == 0)
            .map(|(_, text)| text)
            .unwrap_or_default();
        let failing = &mut self.failing[service as usize];
        match steady(unit, &properties(&text), failing, Instant::now()) {
            // The account's manager has not given up on it, so its restart is asked for as that of one
            // that hangs.
            Unit::Dead => Unit::Hung,
            Unit::Passing if service == Service::Web => self.web.look(web_port(&text)),
            unit => unit,
        }
    }

    fn signal(&mut self) -> Unit {
        let name = manifest::identity(Platform::Linux, Service::Signal).name;
        let now = Instant::now();
        let failing = &mut self.failing[Service::Signal as usize];
        let unit = system_show(name).map_or(Unit::Unknown, |shown| {
            steady(signal_unit(&shown), &shown, failing, now)
        });
        self.signal.note(unit, now);
        unit
    }

    fn restart_signal(&mut self) -> RequestResult {
        self.signal.tried = true;
        let commands = manifest::restart_commands(Platform::Linux, Service::Signal);
        let done = commands
            .into_iter()
            .flatten()
            .all(|command| child::run(&command, RESTART).is_some_and(|(code, _)| code == 0));
        if done {
            RequestResult::Submitted
        } else {
            RequestResult::Failed
        }
    }

    /// Whether `ragon update` holds a lock of this installation. Read from the kernel's own list, so
    /// that looking never stands in an update's way.
    fn updating(&self) -> Option<bool> {
        let files: Vec<_> = local::update_locks(&self.home)
            .iter()
            .filter_map(|file| Some((mount_device(file), fs::symlink_metadata(file).ok()?.ino())))
            .collect();
        lock_seen(&files, || fs::read_to_string("/proc/locks").ok())
    }
}

impl Machine for Linux {
    fn platform(&self) -> Platform {
        Platform::Linux
    }

    /// With the switch: this is asked again right before every action.
    fn role(&mut self) -> Role {
        if settings(&self.home).primary_watchdog {
            role(&self.home)
        } else {
            Role::Unknown
        }
    }

    fn now(&mut self) -> u64 {
        local::now()
    }

    fn boot(&mut self) -> u64 {
        fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .ok()
            .and_then(|id| u64::from_str_radix(id.replace('-', "").get(..16)?, 16).ok())
            .unwrap_or(0)
    }

    fn unit(&mut self, service: Service) -> Unit {
        let Some(mut account) = self.account() else {
            return Unit::Unknown;
        };
        if service == Service::Signal {
            return self.signal();
        }
        let mut unit = shared::unit(&mut account, service);
        if matches!(unit, Unit::Passing | Unit::Starting) {
            unit = self.of_the_account(&account, service, unit);
        } else if unit != Unit::Unknown {
            self.failing[service as usize] = Failing::default();
        }
        // Its silence was measured in this look or is over.
        if service == Service::Web && !matches!(unit, Unit::Passing | Unit::Starting | Unit::Hung) {
            self.web.forget();
        }
        unit
    }

    fn turn(&mut self, service: Service, unit: Unit) -> Turn {
        match self.account() {
            None => Turn::Unknown,
            Some(_) if service == Service::Signal => self.signal.turn(Instant::now()),
            Some(mut account) => shared::turn(&mut account, service, unit),
        }
    }

    fn restart(&mut self, service: Service, unit: Unit) -> RequestResult {
        // One step may restart several services, which takes time: the owner may have switched off.
        let account = self.account().filter(|_| self.role() == Role::Primary);
        let Some(mut account) = account else {
            return RequestResult::Refused;
        };
        local::alive();
        // What comes up now is judged afresh.
        self.failing[service as usize] = Failing::default();
        if service == Service::Signal {
            return self.restart_signal();
        }
        self.requests += 1;
        let id = format!("watchdog-{}-{}", self.now(), self.requests);
        let result = shared::restart(&mut account, service, unit, &id);
        if service == Service::Web {
            self.web.forget();
        }
        result
    }

    fn settled(&mut self, service: Service) -> bool {
        local::settled(|| {
            local::alive();
            self.unit(service) == Unit::Passing
        })
    }

    fn has(&mut self, control: Control) -> bool {
        match control {
            Control::ServiceManager => {
                Path::new("/run/systemd/system").is_dir() && self.account().is_some()
            }
            Control::LockedMemory => *self.locked.get_or_insert_with(|| {
                use rustix::mm::{MlockAllFlags, mlockall};
                let all = MlockAllFlags::CURRENT | MlockAllFlags::FUTURE | MlockAllFlags::ONFAULT;
                rustix::process::geteuid().is_root() && mlockall(all).is_ok()
            }),
            Control::MemoryPriority => fs::read_to_string("/proc/self/oom_score_adj")
                .is_ok_and(|score| score.trim() == "-1000"),
            Control::MemoryPressure => self.pressure().is_some(),
            // The manual start checks and guards in one go. There is no way to ask for the check alone.
            Control::StartCheck | Control::LoadGuard => false,
            // Nothing here arms such a timer yet.
            Control::HardwareReset => false,
        }
    }

    fn pressure(&mut self) -> Option<Pressure> {
        let low = low_pressure(&fs::read_to_string("/proc/pressure/memory").ok()?)?;
        Some(Pressure {
            low,
            at: self.now(),
        })
    }

    fn disk(&mut self) -> Readiness {
        if self.account().is_none() {
            return Readiness::Unknown;
        }
        local::disk(&self.home)
    }

    fn home(&mut self) -> (PathBuf, u32) {
        // No file belongs to the highest number, so without an account there is no cache.
        let user = self.account().map_or(u32::MAX, |account| account.user);
        (self.home.clone(), user)
    }

    fn model(&mut self) -> Readiness {
        if self.account().is_none() {
            return Readiness::Unknown;
        }
        self.model.look()
    }

    fn start_check(&mut self) -> bool {
        false
    }

    fn start_model(&mut self) -> RequestResult {
        RequestResult::Refused
    }

    fn finish(&mut self, sample: &mut Observation) {
        local::finish(sample, self.updating());
    }

    fn boot_starts_no_model(&mut self) -> bool {
        let [Ok(program), Ok(socket)] =
            [DOCKER, DOCKER_SOCKET].map(|path| Path::new(path).try_exists())
        else {
            return false;
        };
        let found = [program, socket];
        self.account().is_some()
            && no_container_starts_itself(found, Path::new("/"), &mut |line| (self.run)(line, LOOK))
    }

    fn escalate(&mut self, action: Action) -> RequestResult {
        // Asked again here: an update or the switch may have come since the sample.
        if action != Action::SoftwareReboot
            || self.role() != Role::Primary
            || self.updating() != Some(false)
        {
            return RequestResult::Refused;
        }
        let line = [SYSTEMCTL, "reboot"].map(str::to_owned);
        match (self.run)(&line, RESTART) {
            Some((0, _)) => RequestResult::Submitted,
            _ => RequestResult::Failed,
        }
    }
}

/// How [`no_container_starts_itself`] runs a command.
type Ask<'a> = dyn FnMut(&[String]) -> Option<(i32, String)> + 'a;

/// Whether no container would start when the computer does. The model server and its sidecars are
/// containers that Docker, or after an update Ragon's containers service, starts again at boot with
/// none of the checks of a manual start. `found` says whether Docker's program and its socket are
/// there, `root` is the folder that holds the computer's files. Any doubt is a "no".
///
/// Docker itself is never asked. Any client starts a stopped daemon through its socket, and the
/// daemon starts the model: also when it stops between a look at its service and the question. The
/// daemon writes down what it starts at boot, and these files are read instead.
fn no_container_starts_itself(found: [bool; 2], root: &Path, run: &mut Ask<'_>) -> bool {
    let [program, socket] = found;
    if !program {
        // Without the program nothing is known about a daemon that is there.
        return !socket;
    }
    let state = run(&[SYSTEMCTL, "is-active", DOCKER_SERVICE].map(str::to_owned));
    if !state.is_some_and(|(code, text)| code == 0 && text.trim() == "active") {
        return false;
    }
    const DOCKER_PROPERTIES: &str = concat!(
        "ExecStart,User,Group,DynamicUser,PrivateUsers,RootDirectory,RootImage,",
        "BindPaths,BindReadOnlyPaths,TemporaryFileSystem,MountImages,ExtensionImages,ExtensionDirectories"
    );
    let show = [
        SYSTEMCTL,
        "show",
        "--all",
        "-p",
        DOCKER_PROPERTIES,
        "--",
        DOCKER_SERVICE,
    ]
    .map(str::to_owned);
    let Some((0, shown)) = run(&show) else {
        return false;
    };
    docker_folder(&shown, root).is_some_and(|folder| all_stay_stopped(&folder) == Some(true))
}

/// The folder where the daemon that systemd starts keeps its containers. None for a daemon whose
/// command or settings could name another one in a way that is not known here.
fn docker_folder(shown: &str, root: &Path) -> Option<PathBuf> {
    let shown = properties(shown);
    let property = |name| shown.get(name).map(String::as_str);
    // The host's files only prove what a root daemon in the host filesystem sees.
    if !matches!(property("User"), Some("" | "root"))
        || !matches!(property("Group"), Some("" | "root"))
        || property("DynamicUser") != Some("no")
        || property("PrivateUsers") != Some("no")
        || !matches!(property("RootDirectory"), Some("" | "/"))
        || [
            "RootImage",
            "BindPaths",
            "BindReadOnlyPaths",
            "TemporaryFileSystem",
            "MountImages",
            "ExtensionImages",
            "ExtensionDirectories",
        ]
        .into_iter()
        .any(|name| property(name) != Some(""))
    {
        return None;
    }
    let command = property("ExecStart")?
        .strip_prefix("{ path=")?
        .strip_suffix(" }")?;
    if command.contains(['\n', '}']) {
        return None;
    }
    let (program, invocation) = command.split_once(" ; argv[]=")?;
    if !matches!(program, "/usr/bin/dockerd" | "/usr/sbin/dockerd") {
        return None;
    }
    let mut words = invocation.split_once(" ;")?.0.split_whitespace();
    if words.next() != Some(program) {
        return None;
    }
    while let Some(word) = words.next() {
        match word {
            "-H" | "--host" | "--containerd" => _ = words.next()?,
            _ if word.starts_with("--host=") || word.starts_with("--containerd=") => {}
            _ => return None,
        }
    }
    let settings = match fs::read(root.join("etc/docker/daemon.json")) {
        Ok(text) => serde_json::from_slice::<serde_json::Map<String, Value>>(&text).ok()?,
        Err(error) if error.kind() == ErrorKind::NotFound => serde_json::Map::new(),
        Err(_) => return None,
    };
    // The old name of the folder, and a setting that moves everything into a folder below it.
    if settings.contains_key("graph") || settings.contains_key("userns-remap") {
        return None;
    }
    let data = settings
        .get("data-root")
        .map_or(Some("/var/lib/docker"), Value::as_str)?;
    Some(root.join(data.strip_prefix('/')?).join("containers"))
}

/// Whether the daemon and Ragon's containers service leave every container in `folder` stopped.
/// None when one of them cannot be read.
fn all_stay_stopped(folder: &Path) -> Option<bool> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Host {
        restart_policy: Policy,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Policy {
        name: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Container {
        config: Labels,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Labels {
        labels: Option<BTreeMap<String, String>>,
    }
    for entry in fs::read_dir(folder).ok()? {
        let container = entry.ok()?.path();
        let host = fs::read(container.join("hostconfig.json")).ok()?;
        let host: Host = serde_json::from_slice(&host).ok()?;
        let config = fs::read(container.join("config.v2.json")).ok()?;
        let config: Container = serde_json::from_slice(&config).ok()?;
        let labels = config.config.labels.unwrap_or_default();
        if !matches!(host.restart_policy.name.as_str(), "" | "no")
            || labels
                .get("ragon.restart")
                .is_some_and(|set| !set.is_empty())
        {
            return Some(false);
        }
    }
    Some(true)
}

fn system_show(name: &str) -> Option<BTreeMap<String, String>> {
    const PROPERTIES: &str =
        "LoadState,ActiveState,SubState,MainPID,UnitFileState,FragmentPath,DropInPaths,ExecStart";
    let line = [SYSTEMCTL, "show", "--all", "-p", PROPERTIES, "--", name].map(str::to_owned);
    let (_, text) = child::run(&line, LOOK).filter(|(code, _)| *code == 0)?;
    Some(properties(&text))
}

/// `systemctl show` of one unit.
fn properties(text: &str) -> BTreeMap<String, String> {
    let mut shown = BTreeMap::new();
    for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
        // A second command under one name is a unit that Ragon did not write.
        shown
            .entry(key.to_owned())
            .and_modify(|text: &mut String| text.push('\n'))
            .or_insert_with(|| value.to_owned());
    }
    shown
}

/// The same service, unless it does not stay up. A start that takes its time is no failure.
fn steady(
    unit: Unit,
    shown: &BTreeMap<String, String>,
    failing: &mut Failing,
    now: Instant,
) -> Unit {
    let get = |key: &str| shown.get(key).map_or("", String::as_str);
    match (unit, get("ActiveState")) {
        (Unit::Passing | Unit::Starting, "active") => match get("MainPID").parse() {
            Ok(process @ 1..) => failing.note(Some(process), now),
            _ => unit,
        },
        // It ended, and systemd waits before it starts it again.
        (Unit::Passing | Unit::Starting, "activating")
            if get("SubState").starts_with("auto-restart") =>
        {
            failing.note(None, now)
        }
        (Unit::Passing | Unit::Starting | Unit::Unknown, _) => unit,
        _ => {
            *failing = Failing::default();
            unit
        }
    }
}

/// As the node monitor reads the account's units. A stop by the owner is off, not dead.
fn signal_unit(shown: &BTreeMap<String, String>) -> Unit {
    let get = |key: &str| shown.get(key).map_or("", String::as_str);
    if get("LoadState") != "loaded"
        || !matches!(get("UnitFileState"), "enabled" | "enabled-runtime")
    {
        return Unit::Off;
    }
    let program = format!("{{ path={SIGNAL_PROGRAM} ; argv[]={SIGNAL_PROGRAM} serve ");
    if get("FragmentPath") != SIGNAL_FILE
        || !get("DropInPaths").is_empty()
        || !get("ExecStart").starts_with(&program)
        || get("ExecStart").contains('\n')
    {
        return Unit::Unmanaged;
    }
    match get("ActiveState") {
        "active" => Unit::Passing,
        "inactive" => Unit::Off,
        "failed" => Unit::Dead,
        "activating" | "deactivating" | "reloading" => Unit::Starting,
        _ => Unit::Unknown,
    }
}

/// The port in the one command of Ragon's own unit, behind its guard or not, or `None` for any other text.
fn web_port(shown: &str) -> Option<u16> {
    let mut lines = shown
        .lines()
        .filter_map(|line| line.strip_prefix("ExecStart="));
    let line = lines.next().filter(|_| lines.next().is_none())?;
    let words: Vec<&str> = line
        .split_once(" ; argv[]=")?
        .1
        .split_once(" ; ")?
        .0
        .split_whitespace()
        .collect();
    let words = match words.as_slice() {
        [RESCUE, GUARDED_WEB, "--", own @ ..] => own,
        own => own,
    };
    let options = words.get(1..)?.strip_prefix(&["web", "serve"])?;
    match options.iter().position(|word| *word == "--port") {
        Some(index) => options.get(index + 1)?.parse().ok(),
        None => Some(WEB_PORT),
    }
}

/// The kernel hands its list of locks out a page at a time, and a lock taken or dropped elsewhere
/// between two pages can hide one that is held. It is held if any of these reads shows it, as
/// `lock_held` of the automations scheduler does.
const LOCK_READS: usize = 5;

/// Whether the kernel's list of locks, which `read` gives, shows one on any of these files, each
/// with its file system (when that is known) and its number.
fn lock_seen(
    files: &[(Option<String>, u64)],
    mut read: impl FnMut() -> Option<String>,
) -> Option<bool> {
    for _ in 0..LOCK_READS {
        let locks = read()?;
        if files
            .iter()
            .any(|(device, inode)| is_locked(&locks, device.as_deref(), *inode))
        {
            return Some(true);
        }
    }
    Some(false)
}

/// Whether a whole-file lock on this file is held: `1: FLOCK ADVISORY WRITE 12 08:02:345 0 EOF`.
fn is_locked(locks: &str, device: Option<&str>, inode: u64) -> bool {
    locks.lines().any(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        // A process that waits for the lock has `->` there and means that another one holds it.
        words.contains(&"FLOCK")
            && words.contains(&"WRITE")
            && words
                .iter()
                .filter_map(|word| word.rsplit_once(':'))
                .any(|(listed, file)| {
                    listed.contains(':')
                        && file.parse() == Ok(inode)
                        && device.is_none_or(|device| listed.eq_ignore_ascii_case(device))
                })
    })
}

/// `major:minor` of the file system that holds `file`, as `/proc/locks` writes it. It comes from
/// the mount: a file's own device number is another one on btrfs. None when it cannot be told.
fn mount_device(file: &Path) -> Option<String> {
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let held = rustix::fs::open(file, flags, Mode::empty()).ok()?;
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", held.as_raw_fd())).ok()?;
    let id = info.lines().find_map(|line| line.strip_prefix("mnt_id:"))?;
    let mounts = fs::read_to_string("/proc/self/mountinfo").ok()?;
    let mount = mounts
        .lines()
        .find(|line| line.split(' ').next() == Some(id.trim()))?;
    let (major, minor) = mount.split(' ').nth(2)?.split_once(':')?;
    let (major, minor) = (major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?);
    Some(format!("{major:02x}:{minor:02x}"))
}

/// The node monitor's limits: neither warning holds.
fn low_pressure(text: &str) -> Option<bool> {
    let full = text.lines().find(|line| line.starts_with("full "))?;
    let read = |key: &str| -> Option<f64> {
        full.split_whitespace()
            .find_map(|word| word.strip_prefix(key)?.parse().ok())
    };
    Some(read("avg10=")? < 5.0 && read("avg60=")? < 5.0)
}

#[cfg(test)]
mod tests;
