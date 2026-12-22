//! The repair ledger and its two watchers with a fake service manager and a fake clock.

use crate::fake::FakeHost;
use crate::fleet_alerts::Kind;
use crate::repair::*;
use crate::repair_run::{Systemd, tick};
use crate::store::Store;
use crate::{Item, State};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::Path;

const T0: i64 = 1_800_000_000;

/// A manager whose services do as they are told. `after` is what each restart leaves behind.
struct Fake {
    now: Cell<i64>,
    units: RefCell<BTreeMap<Target, UnitState>>,
    after: RefCell<VecDeque<UnitState>>,
    restarts: RefCell<Vec<ServiceKey>>,
    /// Panics inside the restart, as a process that is killed there.
    dies: Cell<bool>,
}

fn dead() -> UnitState {
    UnitState::Failed { unrepairable: None }
}

impl Fake {
    fn new(dead_ones: &[ServiceKey]) -> Self {
        let units = SERVICES.into_iter().map(|key| {
            let state = if dead_ones.contains(&key) {
                dead()
            } else {
                UnitState::Passing
            };
            (Target::Service(key), state)
        });
        Self {
            now: Cell::new(T0),
            units: RefCell::new(units.collect()),
            after: RefCell::default(),
            restarts: RefCell::default(),
            dies: Cell::new(false),
        }
    }

    fn set(&self, key: ServiceKey, state: UnitState) {
        self.units.borrow_mut().insert(Target::Service(key), state);
    }

    fn restarts(&self) -> usize {
        self.restarts.borrow().len()
    }

    fn ask(&self, ledger: &Ledger, caller: Caller, key: ServiceKey, id: &str) -> Reply {
        let generation = ledger
            .view()
            .ok()
            .and_then(|r| r.open(key).map(|i| i.generation));
        let request = Request {
            caller,
            service: key,
            generation,
            id: id.to_owned(),
        };
        ledger
            .request(&request, true, &|| self.now.get(), self)
            .unwrap()
    }
}

impl ServiceManager for Fake {
    fn states(&self) -> Vec<(Target, UnitState)> {
        self.units
            .borrow()
            .iter()
            .map(|(t, s)| (t.clone(), s.clone()))
            .collect()
    }

    fn state(&self, service: ServiceKey) -> UnitState {
        self.units.borrow()[&Target::Service(service)].clone()
    }

    fn restart(&self, service: ServiceKey) -> io::Result<()> {
        self.restarts.borrow_mut().push(service);
        assert!(!self.dies.get(), "killed inside the restart");
        let state = self.after.borrow_mut().pop_front().unwrap_or_else(dead);
        self.set(service, state);
        Ok(())
    }
}

/// The monitor for `seconds`, one round every 10 s, with a new `Ledger` and store each round when
/// `restarted`: nothing may live in the process.
fn monitor(fake: &Fake, dir: &Path, seconds: i64, restarted: bool) {
    let db = dir.join("monitor.sqlite");
    let (mut ledger, mut store) = (Ledger::new(dir), Store::open(&db).unwrap());
    let end = fake.now.get() + seconds;
    while fake.now.get() < end {
        if restarted {
            (ledger, store) = (Ledger::new(dir), Store::open(&db).unwrap());
        }
        tick(
            true,
            &|| fake.now.get(),
            fake,
            &ledger,
            Some((&mut store, "node-a")),
        )
        .unwrap();
        fake.now.set(fake.now.get() + 10);
    }
}

fn told(dir: &Path) -> Vec<(Kind, String, String)> {
    let batch = Store::read_notices(&dir.join("monitor.sqlite"), 0).unwrap();
    batch
        .notices
        .into_iter()
        .flat_map(|notice| notice.events)
        .map(|event| (event.kind, event.component, event.reason))
        .collect()
}

fn item(dir: &Path, name: &str, now: i64) -> Option<Item> {
    Ledger::new(dir)
        .items(now)
        .into_iter()
        .find(|item| item.name == name)
}

#[test]
fn a_dead_service_gets_three_tries_and_one_terminal_alert_across_restarts() {
    for restarted in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake::new(&[ServiceKey::Web]);
        monitor(&fake, dir.path(), 3 * 3600, restarted);
        assert_eq!(*fake.restarts.borrow(), vec![ServiceKey::Web; 3]);
        let record = Ledger::new(dir.path()).view().unwrap();
        let incident = record.open(ServiceKey::Web).unwrap();
        let at: Vec<i64> = incident.attempts.iter().map(|a| a.at - T0).collect();
        // 15, 30 and 60 s, each at the first round after it.
        assert_eq!(at, [20, 50, 110]);
        assert_eq!(incident.repair_failed, Some(T0 + 110));
        assert_eq!(
            told(dir.path()),
            [
                (
                    Kind::Red,
                    "web".into(),
                    "stopped working, Ragon restarts it".into()
                ),
                (
                    Kind::Red,
                    "web".into(),
                    "repair failed after 3 tries".into()
                ),
            ]
        );
        let shown = item(dir.path(), "repair:web", fake.now.get()).unwrap();
        assert_eq!(
            (shown.state, shown.detail.as_str()),
            (State::Down, "repair failed after 3 tries")
        );

        // The owner mends it: one end, and the next failure is a new incident.
        fake.set(ServiceKey::Web, UnitState::Passing);
        monitor(&fake, dir.path(), 700, restarted);
        assert_eq!(told(dir.path()).len(), 3);
        assert_eq!(told(dir.path())[2].0, Kind::Green);
        fake.set(ServiceKey::Web, dead());
        monitor(&fake, dir.path(), 30, restarted);
        assert_eq!(fake.restarts(), 4);
    }
}

#[test]
fn a_killed_service_recovers_with_one_start_and_one_end() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Chat]);
    fake.after.borrow_mut().push_back(UnitState::Passing);
    monitor(&fake, dir.path(), 60, true);
    let shown = item(dir.path(), "repair:chat", fake.now.get()).unwrap();
    assert_eq!(
        shown.state,
        State::Degraded,
        "watched until it has passed for ten minutes"
    );
    monitor(&fake, dir.path(), 3600, true);
    assert_eq!(fake.restarts(), 1);
    let kinds: Vec<Kind> = told(dir.path()).into_iter().map(|t| t.0).collect();
    assert_eq!(kinds, [Kind::Red, Kind::Green]);
    assert!(item(dir.path(), "repair:chat", fake.now.get()).is_none());
}

/// Up at every check after a restart and dead a round later: still one incident, three tries.
#[test]
fn a_service_that_dies_again_and_again_does_not_earn_new_tries() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Web]);
    let ledger = Ledger::new(dir.path());
    for round in 0..200 {
        if round % 3 == 2 {
            fake.set(ServiceKey::Web, dead());
        }
        fake.after.borrow_mut().push_back(UnitState::Passing);
        tick(true, &|| fake.now.get(), &fake, &ledger, None).unwrap();
        fake.now.set(fake.now.get() + 10);
    }
    assert_eq!(fake.restarts(), 3);
    assert!(
        ledger
            .view()
            .unwrap()
            .open(ServiceKey::Web)
            .unwrap()
            .repair_failed
            .is_some()
    );
}

#[test]
fn a_try_that_was_cut_off_is_spent_and_never_made_again() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Web]);
    let ledger = Ledger::new(dir.path());
    let ask = |id: &str| fake.ask(&ledger, Caller::NodeMonitor, ServiceKey::Web, id);
    assert_eq!(ask("a"), Reply::Waiting { until: T0 + 15 });
    fake.now.set(T0 + 14);
    assert_eq!(
        ask("a"),
        Reply::Waiting { until: T0 + 15 },
        "one second early"
    );
    fake.now.set(T0 + 15);
    fake.dies.set(true);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ask("a"))).unwrap_err();
    fake.dies.set(false);
    assert_eq!(fake.restarts(), 1);

    // The same request again is answered from the ledger; a new one waits its turn.
    fake.now.set(T0 + 44);
    assert_eq!(
        ask("a"),
        Reply::Attempted {
            attempt: 1,
            outcome: Outcome::Lost
        }
    );
    assert_eq!(ask("b"), Reply::Waiting { until: T0 + 45 });
    assert_eq!(fake.restarts(), 1);
    fake.now.set(T0 + 45);
    assert_eq!(
        ask("b"),
        Reply::Attempted {
            attempt: 2,
            outcome: Outcome::Failed
        }
    );
    assert_eq!(
        ask("b"),
        Reply::Attempted {
            attempt: 2,
            outcome: Outcome::Failed
        }
    );
    assert_eq!(ask("c"), Reply::Waiting { until: T0 + 105 });
    fake.now.set(T0 + 105);
    assert_eq!(
        ask("c"),
        Reply::Attempted {
            attempt: 3,
            outcome: Outcome::Failed
        }
    );
    fake.now.set(T0 + 100_000);
    assert_eq!(ask("d"), Reply::RepairFailed);
    assert_eq!(fake.restarts(), 3);
}

#[test]
fn two_watchers_share_one_owner_and_three_tries() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Signal]);
    let (monitor, watchdog) = (Ledger::new(dir.path()), Ledger::new(dir.path()));
    let mut ids = 0;
    let mut owners = Vec::new();
    // Both ask every 5 s. The watchdog is first at the start and falls silent after its second try.
    for second in (0..1000).step_by(5) {
        fake.now.set(T0 + second);
        for (ledger, caller) in [
            (&watchdog, Caller::PrimaryWatchdog),
            (&monitor, Caller::NodeMonitor),
        ] {
            if caller == Caller::PrimaryWatchdog && fake.restarts() >= 2 {
                continue;
            }
            ids += 1;
            let reply = fake.ask(ledger, caller, ServiceKey::Signal, &format!("{ids}"));
            if let Reply::Attempted { .. } = reply {
                owners.push(caller);
            } else if caller == Caller::NodeMonitor && fake.restarts() < 2 {
                assert_eq!(reply, Reply::Held(Caller::PrimaryWatchdog));
            }
        }
    }
    assert_eq!(
        owners,
        [
            Caller::PrimaryWatchdog,
            Caller::PrimaryWatchdog,
            Caller::NodeMonitor
        ]
    );
    assert_eq!(*fake.restarts.borrow(), vec![ServiceKey::Signal; 3]);

    // Both watchers publish what the ledger says; the admins hear of it once.
    let mut store = Store::open(&dir.path().join("monitor.sqlite")).unwrap();
    for ledger in [&monitor, &watchdog, &monitor] {
        for (name, incident) in ledger.view().unwrap().incidents() {
            store
                .tell_repair(fake.now.get(), "node-a", name, incident)
                .unwrap();
        }
    }
    let told = told(dir.path());
    assert_eq!(
        told.len(),
        1,
        "first seen as failed, so start and failure are one: {told:?}"
    );
}

#[test]
fn while_one_process_repairs_another_gets_busy() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Web]);
    let ledger = Ledger::new(dir.path());
    ledger.observe(T0, &fake).unwrap();
    let held = std::fs::File::open(dir.path().join("repair.lock")).unwrap();
    held.lock().unwrap();
    fake.now.set(T0 + 60);
    assert_eq!(
        fake.ask(&ledger, Caller::NodeMonitor, ServiceKey::Web, "a"),
        Reply::Busy
    );
    held.unlock().unwrap();
    assert!(matches!(
        fake.ask(&ledger, Caller::NodeMonitor, ServiceKey::Web, "a"),
        Reply::Attempted { .. }
    ));
}

/// Another thread that starts a child leaves it a copy of the open lock file until the child's own
/// program runs. That copy must not keep the lock.
#[cfg(target_os = "linux")]
#[test]
fn a_copy_of_the_lock_file_in_a_starting_child_does_not_hold_the_ledger() {
    struct Copies<'a>(&'a Fake, &'a Path, Cell<Option<std::os::fd::OwnedFd>>);
    impl ServiceManager for Copies<'_> {
        fn states(&self) -> Vec<(Target, UnitState)> {
            for entry in std::fs::read_dir("/proc/self/fd").unwrap().flatten() {
                if std::fs::read_link(entry.path()).is_ok_and(|to| to == self.1) {
                    let fd = entry.file_name().to_str().unwrap().parse().unwrap();
                    // SAFETY: the descriptor is the ledger's lock, open for the whole call.
                    let lock = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
                    self.2.set(Some(lock.try_clone_to_owned().unwrap()));
                }
            }
            self.0.states()
        }
        fn state(&self, service: ServiceKey) -> UnitState {
            self.0.state(service)
        }
        fn restart(&self, service: ServiceKey) -> io::Result<()> {
            self.0.restart(service)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().canonicalize().unwrap().join("repair.lock");
    let fake = Fake::new(&[ServiceKey::Web]);
    let copies = Copies(&fake, &lock, Cell::new(None));
    let ledger = Ledger::new(dir.path());
    ledger.observe(T0, &copies).unwrap();
    let copy = copies.2.take();
    assert!(copy.is_some());
    ledger.observe(T0, &fake).unwrap();
}

#[test]
fn only_the_first_bridge_and_chat_restart_and_other_bridges_only_alert() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Chat, ServiceKey::Signal]);
    fake.units
        .borrow_mut()
        .insert(Target::Bridge("office".into()), dead());
    monitor(&fake, dir.path(), 3600, true);
    let restarts = fake.restarts.borrow();
    let count = |key| restarts.iter().filter(|made| **made == key).count();
    assert_eq!(
        (
            count(ServiceKey::Chat),
            count(ServiceKey::Signal),
            restarts.len()
        ),
        (3, 3, 6)
    );
    let office: Vec<_> = told(dir.path())
        .into_iter()
        .filter(|t| t.1 == "signal@office")
        .collect();
    assert_eq!(office.len(), 1);
    assert!(office[0].2.contains("not restarted"), "{office:?}");
    assert_eq!(
        item(dir.path(), "repair:signal@office", fake.now.get())
            .unwrap()
            .state,
        State::Down
    );
    for word in [
        "signal@office",
        "ragon-signal@office",
        "ragon-web.service",
        "Web",
        "model",
        "web ",
        "",
    ] {
        assert_eq!(ServiceKey::parse(word), None);
    }

    drop(restarts);
    fake.units
        .borrow_mut()
        .remove(&Target::Bridge("office".into()));
    monitor(&fake, dir.path(), 20, true);
    let shown = item(dir.path(), "repair:signal@office", fake.now.get()).unwrap();
    assert_eq!(shown.state, State::Off);
}

#[test]
fn another_nodes_primary_is_bound_to_the_incident_and_the_remote_services() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&SERVICES);
    let ledger = Ledger::new(dir.path());
    let ask = |service, generation, id: &str| {
        let request = Request {
            caller: Caller::RemotePrimary,
            service,
            generation,
            id: id.into(),
        };
        ledger
            .request(&request, true, &|| fake.now.get(), &fake)
            .unwrap()
    };
    assert_eq!(ask(ServiceKey::Chat, Some(T0), "a"), Reply::Refused);
    assert_eq!(ask(ServiceKey::Signal, Some(T0), "a"), Reply::Refused);
    assert_eq!(ask(ServiceKey::Web, None, "a"), Reply::Refused);
    // The node names its incident to a caller that cannot know it yet, as with a dead reporter.
    assert_eq!(
        ask(ServiceKey::Reporter, Some(0), "a"),
        Reply::OtherIncident(T0)
    );
    fake.now.set(T0 + 15);
    assert_eq!(
        ask(ServiceKey::Reporter, Some(T0 - 1), "b"),
        Reply::OtherIncident(T0)
    );
    assert_eq!(fake.restarts(), 0);
    assert!(matches!(
        ask(ServiceKey::Reporter, Some(T0), "b"),
        Reply::Attempted { attempt: 1, .. }
    ));
    assert_eq!(*fake.restarts.borrow(), [ServiceKey::Reporter]);
}

#[test]
fn a_damaged_or_lost_ledger_or_the_switch_off_allows_no_try() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Web]);
    let ledger = Ledger::new(dir.path());
    let request = Request {
        caller: Caller::NodeMonitor,
        service: ServiceKey::Web,
        generation: None,
        id: "a".into(),
    };
    let ask = |enabled| ledger.request(&request, enabled, &|| fake.now.get(), &fake);
    assert_eq!(ask(false).unwrap(), Reply::SwitchedOff);
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "switched off it writes nothing"
    );
    assert!(ledger.items(T0).is_empty());
    ask(true).unwrap();
    fake.now.set(T0 + 1000);
    let file = dir.path().join(LEDGER_FILE);
    let good = std::fs::read_to_string(&file).unwrap();
    for text in [
        "",
        "{}",
        &good[..good.len() / 2],
        &good.replace("\"version\":1", "\"version\":2"),
    ] {
        std::fs::write(&file, text).unwrap();
        ask(true).unwrap_err();
        assert_eq!(ledger.items(T0)[0].state, State::Unknown);
    }
    std::fs::remove_file(&file).unwrap();
    ask(true).unwrap_err();
    assert_eq!(ledger.items(T0)[0].state, State::Unknown);
    assert_eq!(fake.restarts(), 0);
    std::fs::write(&file, good).unwrap();
    assert!(matches!(
        ask(true).unwrap(),
        Reply::Attempted { attempt: 1, .. }
    ));
}

#[test]
fn a_clock_set_back_keeps_the_spent_tries_and_waits_again() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Web]);
    let ledger = Ledger::new(dir.path());
    let ask = |id: &str| fake.ask(&ledger, Caller::NodeMonitor, ServiceKey::Web, id);
    ask("a");
    fake.now.set(T0 + 15);
    assert!(matches!(ask("a"), Reply::Attempted { attempt: 1, .. }));
    let back = T0 - 86_400;
    fake.now.set(back);
    assert_eq!(ask("b"), Reply::Waiting { until: back + 30 });
    fake.now.set(back + 30);
    assert!(matches!(ask("b"), Reply::Attempted { attempt: 2, .. }));

    // Ten minutes of recovery are ten minutes of samples, not one jump of the clock.
    fake.set(ServiceKey::Web, UnitState::Passing);
    ledger.observe(back + 40, &fake).unwrap();
    let record = ledger.observe(back + 40 + RECOVERY_S, &fake).unwrap();
    assert!(record.open(ServiceKey::Web).is_some());
}

#[test]
fn a_node_that_is_not_the_primary_reports_and_repairs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Web]);
    let ledger = Ledger::new(dir.path());
    let mut store = Store::open(&dir.path().join("monitor.sqlite")).unwrap();
    for _ in 0..100 {
        tick(
            false,
            &|| fake.now.get(),
            &fake,
            &ledger,
            Some((&mut store, "node-b")),
        )
        .unwrap();
        fake.now.set(fake.now.get() + 10);
    }
    assert_eq!(fake.restarts(), 0);
    assert_eq!(told(dir.path()), []);
    let shown = item(dir.path(), "repair:web", fake.now.get()).unwrap();
    assert_eq!(
        (shown.state, shown.detail.as_str()),
        (State::Down, "failed, no repair started")
    );
}

/// The rounds of a node with nothing to time leave its disk alone.
#[test]
fn a_quiet_or_a_given_up_node_writes_nothing() {
    for dead_ones in [&[][..], &[ServiceKey::Web][..]] {
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake::new(dead_ones);
        monitor(&fake, dir.path(), 1200, true);
        let file = dir.path().join(LEDGER_FILE);
        let written = || {
            let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
            (std::fs::read(&file).unwrap(), modified)
        };
        let before = written();
        monitor(&fake, dir.path(), 1200, true);
        assert_eq!(written(), before);
        assert_eq!(fake.restarts(), 3 * dead_ones.len());
    }
}

const ENV: &str = "env -u DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR=/run/user/1000 systemctl --user";
const PROPERTIES: &str = "Id,LoadState,ActiveState,UnitFileState,Wants,Requires,Requisite,BindsTo,Upholds,OnFailure,OnSuccess,ConsistsOf";
const LIST: &str = "systemctl list-units --all --plain --no-legend --full ragon-signal@*.service";

fn block(unit: &str, load: &str, active: &str, file: &str, pulls: &str) -> String {
    format!(
        "Id={unit}\nLoadState={load}\nActiveState={active}\nUnitFileState={file}\n\
         Requires=basic.target app.slice\n{pulls}\n"
    )
}

/// A machine where `unit` is as given and every other service runs.
fn machine(unit: &str, text: &str) -> FakeHost {
    let block_of = |key: ServiceKey| {
        let name = key.systemd_unit();
        if name == unit {
            text.to_owned()
        } else {
            block(name, "loaded", "active", "enabled", "")
        }
    };
    let user = [
        ServiceKey::Web,
        ServiceKey::Index,
        ServiceKey::Reporter,
        ServiceKey::Chat,
    ];
    let names = user.map(ServiceKey::systemd_unit).join(" ");
    let mut host = FakeHost::default()
        .command(
            &format!("{ENV} show -p {PROPERTIES} {names}"),
            &user.map(block_of).join("\n"),
        )
        .command(
            &format!("systemctl show -p {PROPERTIES} ragon-signal.service"),
            &block_of(ServiceKey::Signal),
        )
        .command(LIST, "");
    for key in SERVICES {
        let line = format!(
            "{ENV} --job-mode=ignore-dependencies restart {}",
            key.systemd_unit()
        );
        host = host.command(&line, "");
    }
    host
}

/// Every service in every state, with every native dependency, asked for by every caller. The only
/// command besides reads is the restart of the one dead service.
#[test]
fn no_input_starts_a_model_removes_a_cache_or_drains() {
    let mut cases = Vec::new();
    for key in SERVICES {
        let unit = key.systemd_unit();
        for active in [
            "active",
            "inactive",
            "failed",
            "activating",
            "deactivating",
            "reloading",
            "maintenance",
            "",
        ] {
            for file in ["enabled", "linked", "disabled", "static", ""] {
                for load in ["loaded", "not-found", "masked"] {
                    let dead = (load, active, matches!(file, "enabled" | "linked"))
                        == ("loaded", "failed", true);
                    cases.push((key, block(unit, load, active, file, ""), dead));
                }
            }
        }
        for pull in [
            "Wants",
            "Requisite",
            "BindsTo",
            "Upholds",
            "OnFailure",
            "OnSuccess",
            "ConsistsOf",
        ] {
            for (dependency, fine) in [
                ("network-online.target", true),
                ("ragon-web.service", true),
                ("ragon-model-gate.service", false),
                ("ragon-forge.service", false),
                ("docker.service", false),
                ("default.target", false),
                ("network-online.target ragon-model-gate.service", false),
            ] {
                let text = block(
                    unit,
                    "loaded",
                    "failed",
                    "enabled",
                    &format!("{pull}={dependency}"),
                );
                cases.push((key, text, fine));
            }
        }
    }
    let mut restarts = 0;
    for (key, text, may) in &cases {
        for caller in [
            Caller::NodeMonitor,
            Caller::PrimaryWatchdog,
            Caller::RemotePrimary,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let host = machine(key.systemd_unit(), text);
            let manager = Systemd::new(&host, 1000);
            let ledger = Ledger::new(dir.path());
            let ask = |now: i64, id: &str| {
                let request = Request {
                    caller,
                    service: *key,
                    generation: Some(T0),
                    id: id.into(),
                };
                ledger.request(&request, true, &|| now, &manager).unwrap()
            };
            ask(T0, "a");
            ask(T0 + 15, "b");
            let expected = *may
                && *key != ServiceKey::Signal
                && (caller != Caller::RemotePrimary || key.remote());
            let ran = host.ran.borrow();
            let acted: Vec<&String> = ran
                .iter()
                .filter(|line| !line.contains(" show -p ") && *line != LIST)
                .collect();
            let wanted = format!(
                "{ENV} --job-mode=ignore-dependencies restart {}",
                key.systemd_unit()
            );
            assert_eq!(
                acted,
                vec![&wanted; usize::from(expected)],
                "{caller:?} {text}"
            );
            restarts += acted.len();
        }
    }
    assert!(restarts > 0);
}

#[test]
fn a_dependency_of_a_dependency_counts_and_unreadable_units_are_unknown() {
    let chat = block(
        "ragon-chat.service",
        "loaded",
        "failed",
        "enabled",
        "Wants=ragon-web.service",
    );
    let web = block(
        "ragon-web.service",
        "loaded",
        "active",
        "enabled",
        "Wants=ragon-model-gate.service",
    );
    let names =
        "ragon-web.service ragon-code-index.service ragon-node-monitor.service ragon-chat.service";
    let host = FakeHost::default()
        .command(
            &format!("{ENV} show -p {PROPERTIES} {names}"),
            &format!("{web}\n{chat}"),
        )
        .command(
            LIST,
            "ragon-signal@office.service loaded failed failed Ragon\nragon-signal@a/b.service x\n",
        );
    let manager = Systemd::new(&host, 1000);
    let states: BTreeMap<_, _> = manager.states().into_iter().collect();
    assert_eq!(
        states[&Target::Service(ServiceKey::Chat)],
        UnitState::Failed {
            unrepairable: Some("it can start ragon-model-gate.service".into())
        }
    );
    assert_eq!(
        states[&Target::Service(ServiceKey::Index)],
        UnitState::Unknown
    );
    assert_eq!(
        states[&Target::Service(ServiceKey::Signal)],
        UnitState::Unknown
    );
    assert_eq!(states[&Target::Bridge("office".into())], UnitState::Unknown);
    assert_eq!(states.len(), 6);
}
