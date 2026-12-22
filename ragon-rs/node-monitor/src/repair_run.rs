//! The primary's repair of its own services through systemd, and the notices about it. A node that
//! is not the primary keeps its incidents and repairs nothing; Mac and Windows have no manager here.

use crate::fleet::health_inventory;
use crate::health::enabled_on;
use crate::host::{Host, RealHost};
use crate::repair::{
    Caller, Ledger, Reply, Request, SERVICES, ServiceKey, ServiceManager, Target, UnitState,
};
use crate::store::Store;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::time::Duration;

const TICK: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const RESTART_TIMEOUT: Duration = Duration::from_secs(30);

const PROPERTIES: &str = "Id,LoadState,ActiveState,UnitFileState,Wants,Requires,Requisite,BindsTo,Upholds,OnFailure,OnSuccess,ConsistsOf";
/// What one unit can start with it, natively. systemd's own restart after a crash starts these too.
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
/// Units without a program of Ragon's behind them.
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
const BRIDGES: &str = "ragon-signal@*.service";

type Properties = BTreeMap<String, String>;

pub struct Systemd<'a> {
    host: &'a dyn Host,
    runtime_dir: String,
}

impl<'a> Systemd<'a> {
    /// `uid` is the account the units run in, which is this process's own.
    pub fn new(host: &'a dyn Host, uid: u32) -> Self {
        Self {
            host,
            runtime_dir: format!("XDG_RUNTIME_DIR=/run/user/{uid}"),
        }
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
        let mut args = vec!["show", "-p", PROPERTIES];
        args.extend(
            SERVICES
                .iter()
                .filter(|key| **key != ServiceKey::Signal)
                .map(|key| key.systemd_unit()),
        );
        blocks(self.user(&args, READ_TIMEOUT))
    }

    fn system_units(&self, units: &[&str]) -> BTreeMap<String, Properties> {
        let mut args = vec!["show", "-p", PROPERTIES];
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
            let unit: Properties = block
                .lines()
                .filter_map(|line| line.split_once('='))
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .collect();
            Some((unit.get("Id")?.clone(), unit))
        })
        .collect()
}

/// The first unit that a restart of `unit` could start and that is not known to be harmless.
fn outside(unit: &str, units: &BTreeMap<String, Properties>) -> Option<String> {
    let mut seen = BTreeSet::new();
    let mut next = vec![unit.to_owned()];
    while let Some(name) = next.pop() {
        if HARMLESS.contains(&name.as_str()) || !seen.insert(name.clone()) {
            continue;
        }
        let known = SERVICES.iter().any(|key| key.systemd_unit() == name);
        let Some(properties) = units.get(&name).filter(|_| known) else {
            return Some(name);
        };
        for pull in PULLS {
            let names = properties.get(pull).map_or("", String::as_str);
            next.extend(names.split_whitespace().map(str::to_owned));
        }
    }
    None
}

fn unit_state(unit: &str, units: &BTreeMap<String, Properties>) -> UnitState {
    let Some(properties) = units.get(unit) else {
        return UnitState::Unknown;
    };
    let get = |key: &str| properties.get(key).map_or("", String::as_str);
    if get("LoadState") != "loaded" || !crate::units::enabled(get("UnitFileState")) {
        return UnitState::Off;
    }
    match get("ActiveState") {
        "active" => UnitState::Passing,
        // `systemctl stop`, or an end the unit counts as its own.
        "inactive" => UnitState::Off,
        "failed" => UnitState::Failed {
            unrepairable: outside(unit, units).map(|name| format!("it can start {name}")),
        },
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
    fn states(&self) -> Vec<(Target, UnitState)> {
        let user = self.user_units();
        let mut states: Vec<_> = SERVICES
            .into_iter()
            .filter(|key| *key != ServiceKey::Signal)
            .map(|key| (Target::Service(key), unit_state(key.systemd_unit(), &user)))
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
        unit_state(unit, &self.user_units())
    }

    fn restart(&self, service: ServiceKey) -> io::Result<()> {
        if service == ServiceKey::Signal {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let output = self.user(
            &[
                "--job-mode=ignore-dependencies",
                "restart",
                service.systemd_unit(),
            ],
            RESTART_TIMEOUT,
        )?;
        if output.success {
            Ok(())
        } else {
            Err(io::Error::other("systemctl restart failed"))
        }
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

/// One round: the readings always, and on the primary the repair that is due and the notices.
pub fn tick(
    primary: bool,
    clock: &dyn Fn() -> i64,
    manager: &dyn ServiceManager,
    ledger: &Ledger,
    store: Option<(&mut Store, &str)>,
) -> io::Result<()> {
    let record = ledger.observe(clock(), manager)?;
    if !primary {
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
            ledger.request(&request, true, clock, manager)?
        {
            eprintln!("restarted {}: try {attempt}, {outcome:?}", service.as_str());
        }
    }
    let Some((store, node)) = store else {
        return Ok(());
    };
    for (name, incident) in ledger.view()?.incidents() {
        store.tell_repair(clock(), node, name, incident)?;
    }
    Ok(())
}

/// Watches this node's services beside the sampler until the process ends.
pub fn run(host: &RealHost, db: &Path) -> io::Result<()> {
    if !cfg!(target_os = "linux") {
        loop {
            std::thread::park();
        }
    }
    let dir = db.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let ledger = Ledger::new(dir);
    #[cfg(unix)]
    // SAFETY: getuid only returns the caller's user id.
    let uid = unsafe { libc::getuid() };
    #[cfg(not(unix))]
    let uid = 0;
    let manager = Systemd::new(host, uid);
    let clock = || i64::try_from(host.now_unix()).unwrap_or(i64::MAX);
    let node = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
    let mut store = None;
    let mut said = String::new();
    loop {
        let result = if enabled_on(host) {
            let primary = health_inventory(host).is_some();
            if primary && store.is_none() {
                store = Store::open(db)
                    .inspect_err(|error| eprintln!("repair notices have no store: {error}"))
                    .ok();
            }
            tick(
                primary,
                &clock,
                &manager,
                &ledger,
                store.as_mut().map(|store| (store, node.trim())),
            )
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
