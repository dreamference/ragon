//! The primary's repair of its own services through systemd, and the notices about it. A node that
//! is not the primary keeps its incidents and repairs nothing; Mac and Windows have no manager here.

use crate::fleet::health_inventory;
use crate::health::enabled_on;
use crate::host::{Host, RealHost};
use crate::repair_audit;
use crate::repair::{
    Caller, Ledger, Outcome, Reply, Request, SERVICES, ServiceKey, ServiceManager, Target,
    UnitState,
};
use crate::store::{DB_PATH, Store};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const TICK: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const RESTART_TIMEOUT: Duration = Duration::from_secs(30);

const PROPERTIES: &str = "Id,LoadState,ActiveState,UnitFileState,FragmentPath,DropInPaths,ExecCondition,ExecStartPre,ExecStart,ExecStartPost,ExecStop,ExecStopPost,Wants,Requires,Requisite,BindsTo,Upholds,OnFailure,OnSuccess,ConsistsOf";
/// What one unit can start with it, natively. Our own start leaves these alone, but systemd's own
/// restart after a crash starts them too.
const PULLS: [&str; 8] = [
    "Wants",
    "Requires",
    "Requisite",
    "BindsTo",
    "Upholds",
    "OnFailure",
    "OnSuccess",
    "ConsistsOf",
];
/// The commands beside `ExecStart`, of which Ragon's units have none.
const EXTRA_COMMANDS: [&str; 5] = [
    "ExecCondition",
    "ExecStartPre",
    "ExecStartPost",
    "ExecStop",
    "ExecStopPost",
];
/// Units without a program behind them. While one is active, starting a unit that needs it starts
/// nothing else, whatever the target itself wants.
const HARMLESS: [&str; 9] = [
    "-.mount",
    "-.slice",
    "app.slice",
    "basic.target",
    "dbus.socket",
    "network-online.target",
    "network.target",
    "sysinit.target",
    "system.slice",
];
/// Where update rollback (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md §7) puts the guard of a unit, and
/// the program that guards: it starts the unit's own command from the installed version.
const GUARD: &str = "zz-ragon-rescue.conf";
const RESCUE: &str = "/usr/local/lib/ragon-generations/ragon-rescue";
const BRIDGES: &str = "ragon-signal@*.service";

type Properties = BTreeMap<String, String>;

pub struct Systemd<'a> {
    host: &'a dyn Host,
    runtime_dir: String,
    /// A service that runs and does not answer, or that systemd starts again and again. It counts as
    /// dead until its one restart.
    hung: Cell<Option<ServiceKey>>,
    /// Each try goes into the account's admin audit; only the monitor's own runs ask for it.
    audited: bool,
}

impl<'a> Systemd<'a> {
    /// `uid` is the account the units run in, which is this process's own.
    pub fn new(host: &'a dyn Host, uid: u32) -> Self {
        Self {
            host,
            runtime_dir: format!("XDG_RUNTIME_DIR=/run/user/{uid}"),
            hung: Cell::new(None),
            audited: false,
        }
    }

    /// Writes every try into the admin audit of this account.
    pub fn audited(mut self) -> Self {
        self.audited = true;
        self
    }

    fn with_hung(self, service: Option<ServiceKey>) -> Self {
        self.hung.set(service);
        self
    }

    /// The user's own manager, whatever address the environment names.
    fn user(&self, args: &[&str], timeout: Duration) -> io::Result<crate::host::CmdOutput> {
        let mut line = vec![
            "-u",
            "DBUS_SESSION_BUS_ADDRESS",
            &self.runtime_dir,
            "systemctl",
            "--user",
        ];
        line.extend(args);
        self.host.run("env", &line, timeout)
    }

    fn user_units(&self) -> BTreeMap<String, Properties> {
        let mut args = vec!["show", "--all", "-p", PROPERTIES, "--"];
        args.extend(
            SERVICES
                .iter()
                .filter(|key| **key != ServiceKey::Signal)
                .map(|key| key.systemd_unit()),
        );
        args.extend(HARMLESS);
        blocks(self.user(&args, READ_TIMEOUT))
    }

    fn user_state(&self, service: ServiceKey, units: &BTreeMap<String, Properties>) -> UnitState {
        match unit_state(service.systemd_unit(), units) {
            // One that is just being stopped is its owner's.
            UnitState::Passing | UnitState::Starting
                if self.hung.get() == Some(service)
                    && units
                        .get(service.systemd_unit())
                        .and_then(|unit| unit.get("ActiveState"))
                        .is_some_and(|state| state != "deactivating") =>
            {
                UnitState::Failed {
                    unrepairable: self.unrepairable(service, units),
                }
            }
            UnitState::Failed { .. } => UnitState::Failed {
                unrepairable: self.unrepairable(service, units),
            },
            state => state,
        }
    }

    /// Why Ragon must not restart this unit. What counts is the unit as systemd has it loaded: it
    /// has to be the one that Ragon wrote, run Ragon's own command and start nothing else.
    fn unrepairable(
        &self,
        service: ServiceKey,
        units: &BTreeMap<String, Properties>,
    ) -> Option<String> {
        let unit = service.systemd_unit();
        let properties = units.get(unit)?;
        let get = |key: &str| properties.get(key).map(String::as_str);
        let own = self
            .host
            .home()
            .map(|home| format!("{home}/.config/systemd/user/{unit}"));
        if own.is_none() || get("FragmentPath") != own.as_deref() {
            return Some("its unit file is not the one Ragon writes".to_owned());
        }
        let guard = own.map(|own| format!("{own}.d/{GUARD}"));
        let drop_ins = get("DropInPaths");
        let guarded = drop_ins.is_some() && drop_ins == guard.as_deref();
        if drop_ins != Some("") && !guarded {
            return Some("its unit has a drop-in file".to_owned());
        }
        if EXTRA_COMMANDS
            .iter()
            .any(|key| get(key).is_some_and(|line| !line.is_empty()))
            || !own_command(service, get("ExecStart").unwrap_or_default(), guarded)
        {
            return Some("it does not run Ragon's own command alone".to_owned());
        }
        for pull in PULLS {
            let Some(names) = get(pull) else {
                return Some(format!("systemd does not say its {pull}"));
            };
            for name in names.split_whitespace() {
                let other = units.get(name);
                let is = |key: &str, value: &str| {
                    other.and_then(|other| other.get(key)).map(String::as_str) == Some(value)
                };
                if HARMLESS.contains(&name) {
                    if is("ActiveState", "active") || is("LoadState", "not-found") {
                        continue;
                    }
                    return Some(format!("it can start {name}, which is not active"));
                }
                // The chat bridge brings the web server up, by its unit and by its own program.
                if (service, name) == (ServiceKey::Chat, ServiceKey::Web.systemd_unit()) {
                    continue;
                }
                return Some(format!("it can start {name}"));
            }
        }
        // That must not undo a stop by the owner, nor pass by the web server's own three tries.
        let web = ServiceKey::Web.systemd_unit();
        (service == ServiceKey::Chat && unit_state(web, units) != UnitState::Passing)
            .then(|| format!("it would start {web}, which is not running"))
    }

    fn system_units(&self, units: &[&str]) -> BTreeMap<String, Properties> {
        let mut args = vec!["show", "--all", "-p", PROPERTIES, "--"];
        args.extend(units);
        blocks(self.host.run("systemctl", &args, READ_TIMEOUT))
    }
}

/// The units of one `systemctl show`, by name. A failed call names none, and they read as unknown.
fn blocks(output: io::Result<crate::host::CmdOutput>) -> BTreeMap<String, Properties> {
    let Some(output) = output.ok().filter(|output| output.success) else {
        return BTreeMap::new();
    };
    output
        .stdout
        .split("\n\n")
        .filter_map(|block| {
            let unit: Properties = block.lines().filter_map(|line| line.split_once('=')).fold(
                Properties::new(),
                |mut unit, (key, value)| {
                    // A unit with two commands says so in two lines of one name.
                    unit.entry(key.to_owned())
                        .and_modify(|text| {
                            text.push('\n');
                            text.push_str(value);
                        })
                        .or_insert_with(|| value.to_owned());
                    unit
                },
            );
            Some((unit.get("Id")?.clone(), unit))
        })
        .collect()
}

/// Whether systemd's `ExecStart` is the one command that Ragon writes into this unit, behind its guard
/// if it is `guarded`.
fn own_command(service: ServiceKey, line: &str, guarded: bool) -> bool {
    let (binary, verb): (&str, &[&str]) = match service {
        ServiceKey::Web => ("ragon", &["web", "serve"]),
        ServiceKey::Chat => ("ragon", &["chat", "serve"]),
        ServiceKey::Reporter => ("ragon-node-monitor", &["run"]),
        // No unit for the code index is written yet, and Signal's is not this account's.
        ServiceKey::Index | ServiceKey::Signal => return false,
    };
    let command = line
        .strip_prefix("{ path=")
        .filter(|_| !line.contains('\n'))
        .and_then(|line| line.split_once(" ; argv[]="));
    let Some((path, rest)) = command else {
        return false;
    };
    let Some(words) = rest
        .strip_prefix(path)
        .and_then(|rest| rest.split_once(" ; ignore_errors=no ; "))
        .map(|(words, _)| words.split_whitespace().collect::<Vec<_>>())
    else {
        return false;
    };
    let start = format!("--start=user.{}", service.systemd_unit());
    let (path, words) = match words.as_slice() {
        words if !guarded => (path, words),
        [first, "--", program, words @ ..] if path == RESCUE && *first == start => {
            (*program, words)
        }
        _ => return false,
    };
    let Some(options) = words.strip_prefix(verb) else {
        return false;
    };
    let options = match (service, options) {
        (ServiceKey::Web, ["--lan", rest @ ..]) => rest,
        (_, options) => options,
    };
    let plain = match (service, options) {
        (_, []) => true,
        (ServiceKey::Web, ["--port", port]) => port.parse::<u16>().is_ok(),
        _ => false,
    };
    plain && Path::new(path).file_name() == Some(std::ffi::OsStr::new(binary))
}

fn unit_state(unit: &str, units: &BTreeMap<String, Properties>) -> UnitState {
    let Some(properties) = units.get(unit) else {
        return UnitState::Unknown;
    };
    let get = |key: &str| properties.get(key).map_or("", String::as_str);
    // Not `linked`: that is a file systemd knows of, not a service that somebody switched on.
    if get("LoadState") != "loaded"
        || !matches!(get("UnitFileState"), "enabled" | "enabled-runtime")
    {
        return UnitState::Off;
    }
    match get("ActiveState") {
        "active" => UnitState::Passing,
        // `systemctl stop`, or an end the unit counts as its own.
        "inactive" => UnitState::Off,
        "failed" => UnitState::Failed { unrepairable: None },
        "activating" | "deactivating" | "reloading" => UnitState::Starting,
        _ => UnitState::Unknown,
    }
}

/// Signal's bridges are system units of another account, which this process may only read.
fn reported_only(state: UnitState) -> UnitState {
    match state {
        UnitState::Failed { .. } => UnitState::Failed {
            unrepairable: Some("it is a system service".to_owned()),
        },
        state => state,
    }
}

impl ServiceManager for Systemd<'_> {
    fn audit(&self, service: ServiceKey, attempt: usize, outcome: Outcome, now: i64) {
        let Some(home) = self.host.home().filter(|_| self.audited) else {
            return;
        };
        let node = self
            .host
            .read_file(&format!("{home}/.config/dreamference/node-id"))
            .unwrap_or_default();
        let home = Path::new(&home);
        if let Err(error) =
            repair_audit::record(home, node.trim(), service, attempt, outcome, now)
        {
            eprintln!("a repair could not be written to the admin audit: {error}");
        }
    }

    fn states(&self) -> Vec<(Target, UnitState)> {
        let user = self.user_units();
        let mut states: Vec<_> = SERVICES
            .into_iter()
            .filter(|key| *key != ServiceKey::Signal)
            .map(|key| (Target::Service(key), self.user_state(key, &user)))
            .collect();
        let listed = self.host.run(
            "systemctl",
            &[
                "list-units",
                "--all",
                "--plain",
                "--no-legend",
                "--full",
                BRIDGES,
            ],
            READ_TIMEOUT,
        );
        let bridges: Vec<String> = listed
            .map(|output| output.stdout)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .filter(|unit| bridge_name(unit).is_some())
            .map(str::to_owned)
            .collect();
        let signal = ServiceKey::Signal.systemd_unit();
        let mut wanted = vec![signal];
        wanted.extend(bridges.iter().map(String::as_str));
        let system = self.system_units(&wanted);
        states.push((
            Target::Service(ServiceKey::Signal),
            reported_only(unit_state(signal, &system)),
        ));
        states.extend(bridges.iter().filter_map(|unit| {
            Some((
                Target::Bridge(bridge_name(unit)?.to_owned()),
                unit_state(unit, &system),
            ))
        }));
        states
    }

    fn state(&self, service: ServiceKey) -> UnitState {
        let unit = service.systemd_unit();
        if service == ServiceKey::Signal {
            return reported_only(unit_state(unit, &self.system_units(&[unit])));
        }
        self.user_state(service, &self.user_units())
    }

    fn restart(&self, service: ServiceKey) -> io::Result<()> {
        if service == ServiceKey::Signal {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let hung = self.hung.take() == Some(service);
        let output = self.user(
            &[
                "--job-mode=ignore-dependencies",
                if hung { "restart" } else { "start" },
                service.systemd_unit(),
            ],
            RESTART_TIMEOUT,
        )?;
        if output.success {
            Ok(())
        } else {
            Err(io::Error::other("systemctl start failed"))
        }
    }

    fn stop(&self, service: ServiceKey) -> io::Result<()> {
        if service == ServiceKey::Signal {
            return Err(io::ErrorKind::Unsupported.into());
        }
        self.user(
            &[
                "--job-mode=ignore-dependencies",
                "stop",
                service.systemd_unit(),
            ],
            RESTART_TIMEOUT,
        )
        .map(|_| ())
    }
}

fn bridge_name(unit: &str) -> Option<&str> {
    let name = unit
        .strip_prefix("ragon-signal@")?
        .strip_suffix(".service")?;
    let plain = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    (plain && (1..=64).contains(&name.len())).then_some(name)
}

/// Where a repair is told: the store of this installation, the node's name and whether its admins
/// have quiet hours now.
pub struct Told<'a> {
    pub store: &'a mut Store,
    pub node: &'a str,
    pub quiet: bool,
}

/// One round: the readings always, and on the primary the repair that is due and the notices.
/// `primary` is asked again before every start: the switch or the role may change in a round.
pub fn tick(
    primary: &dyn Fn() -> bool,
    clock: &dyn Fn() -> i64,
    manager: &dyn ServiceManager,
    ledger: &Ledger,
    told: Option<Told<'_>>,
) -> io::Result<()> {
    let record = ledger.observe(clock(), manager)?;
    if !primary() {
        return Ok(());
    }
    for service in SERVICES {
        let Some(incident) = record.open(service) else {
            continue;
        };
        let request = Request {
            caller: Caller::NodeMonitor,
            service,
            generation: Some(incident.generation),
            id: format!(
                "local-{}-{}",
                incident.generation,
                incident.attempts.len() + 1
            ),
        };
        if let Reply::Attempted { attempt, outcome } =
            ledger.request(&request, primary, clock, manager)?
        {
            eprintln!("restarted {}: try {attempt}, {outcome:?}", service.as_str());
        }
    }
    if let Some(told) = told {
        let record = ledger.view()?;
        told.store
            .tell_repairs(clock(), told.node, told.quiet, record.incidents())?;
    }
    Ok(())
}

/// What the primary's watchdog asks of this installation's shared tries. It runs this program as
/// the installation's account and links none of its code.
#[derive(Clone, Copy, Debug)]
pub struct Asked<'a> {
    pub service: ServiceKey,
    /// The watchdog's own check found that the service runs and does not answer, or does not stay up.
    pub hung: bool,
    /// Restart it under this request id; without one, only look.
    pub restart: Option<&'a str>,
}

/// One word for the watchdog. A look says how the service is, or for a failed one whose turn it is:
/// `off`, `starting`, `passing`, `unknown`, `unmanaged`, `later`, `spent` or `free`. A restart
/// says `submitted`, `refused` or `failed`.
pub fn for_watchdog(
    host: &dyn Host,
    uid: u32,
    ledger: &Ledger,
    clock: &dyn Fn() -> i64,
    asked: Asked<'_>,
) -> io::Result<&'static str> {
    let Asked {
        service,
        hung,
        restart,
    } = asked;
    let allowed = || watchdog_on(host);
    let manager = Systemd::new(host, uid)
        .with_hung(hung.then_some(service))
        .audited();
    let caller = Caller::PrimaryWatchdog;
    let Some(id) = restart else {
        return Ok(match ledger.look(caller, service, clock(), &manager)? {
            None => "free",
            Some(Reply::NotDead(state)) => match state {
                UnitState::Passing => "passing",
                UnitState::Off => "off",
                UnitState::Starting => "starting",
                UnitState::Failed { .. } | UnitState::Unknown => "unknown",
            },
            Some(Reply::Unrepairable(_)) => "unmanaged",
            Some(Reply::RepairFailed) => "spent",
            Some(_) => "later",
        });
    };
    let request = Request {
        caller,
        service,
        generation: None,
        id: id.to_owned(),
    };
    Ok(match ledger.request(&request, &allowed, clock, &manager)? {
        Reply::Attempted { outcome, .. } => match outcome {
            Outcome::Running | Outcome::Starting => "submitted",
            Outcome::Failed | Outcome::Lost => "failed",
        },
        _ => "refused",
    })
}

/// `[features] primary_watchdog` of this installation, off unless it is plainly on.
fn watchdog_on(host: &dyn Host) -> bool {
    let read = || {
        let path = format!("{}/.config/dreamference/config.toml", host.home()?);
        let config: toml::Table = host.read_file(&path).ok()?.parse().ok()?;
        config.get("features")?.get("primary_watchdog")?.as_bool()
    };
    read().unwrap_or(false)
}

/// Whether the admins' phone quiet hours, in UTC, hold at `now`: the window that Admin's alert
/// settings keep. No window, or one that cannot be read, holds nothing.
pub fn quiet_at(host: &dyn Host, now: i64) -> bool {
    let window = || {
        let path = format!(
            "{}/.local/state/dreamference/admin-alerts.json",
            host.home()?
        );
        let settings: serde_json::Value =
            serde_json::from_str(&host.read_file(&path).ok()?).ok()?;
        let minute = |key: &str| {
            let (hours, minutes) = settings.get(key)?.as_str()?.split_once(':')?;
            let (hours, minutes): (i64, i64) = (hours.parse().ok()?, minutes.parse().ok()?);
            ((0..24).contains(&hours) && (0..60).contains(&minutes)).then_some(hours * 60 + minutes)
        };
        Some((minute("quietFrom")?, minute("quietTo")?))
    };
    let now = now.div_euclid(60).rem_euclid(24 * 60);
    window().is_some_and(|(from, to)| {
        if from <= to {
            (from..to).contains(&now)
        } else {
            now >= from || now < to
        }
    })
}

/// The one folder of the repair state, and the store of the other nodes' states and of the notices of
/// both. It goes with the installation whose switch is read, not with the sampler's `--db`: two
/// monitors share the tries and the notices.
pub fn home_store(host: &dyn Host) -> Option<PathBuf> {
    Some(Path::new(&host.home()?).join(DB_PATH))
}

/// Watches this node's services beside the sampler until the process ends.
pub fn run(host: &RealHost) -> io::Result<()> {
    // Without a home directory there is no switch to read, so the feature is off. The sampler runs
    // on: with `--db` it needs no home.
    let home = home_store(host).filter(|_| cfg!(target_os = "linux"));
    let Some(db) = home else {
        loop {
            std::thread::park();
        }
    };
    let dir = db.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let ledger = Ledger::new(dir);
    #[cfg(unix)]
    // SAFETY: getuid only returns the caller's user id.
    let uid = unsafe { libc::getuid() };
    #[cfg(not(unix))]
    let uid = 0;
    let manager = Systemd::new(host, uid).audited();
    let clock = || i64::try_from(host.now_unix()).unwrap_or(i64::MAX);
    let primary = || health_inventory(host).is_some();
    let node = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
    let mut store = None;
    let mut said = String::new();
    loop {
        let result = if enabled_on(host) {
            let made = std::fs::create_dir_all(dir);
            if store.is_none() && primary() {
                store = Store::open(&db)
                    .inspect_err(|error| eprintln!("repair notices have no store: {error}"))
                    .ok();
            }
            let told = store.as_mut().map(|store| Told {
                store,
                node: node.trim(),
                quiet: quiet_at(host, clock()),
            });
            let result = made.and_then(|()| tick(&primary, &clock, &manager, &ledger, told));
            // This node's record being unreadable does not silence the other nodes' health.
            if result.is_err()
                && primary()
                && let Some(store) = &mut store
            {
                let _ = store.tell_repairs(
                    clock(),
                    node.trim(),
                    quiet_at(host, clock()),
                    std::iter::empty(),
                );
            }
            result
        } else {
            store = None;
            Ok(())
        };
        // A lasting fault is said once, not at every round.
        let fault = result
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        if fault != said && !fault.is_empty() {
            eprintln!("service repair stands still: {fault}");
        }
        said = fault;
        std::thread::sleep(TICK);
    }
}
