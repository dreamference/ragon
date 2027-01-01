//! The repair ledger and its two watchers with a fake service manager and a fake clock.

use crate::fake::FakeHost;
use crate::fleet_alerts::Kind;
use crate::repair::*;
use crate::repair_run::{Systemd, Told, quiet_at, tick};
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
    /// After so many looks at one service, its state becomes this.
    turns: RefCell<Option<(usize, UnitState)>>,
    stops: Cell<usize>,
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
            turns: RefCell::default(),
            stops: Cell::new(0),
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
            .request(&request, &|| true, &|| self.now.get(), self)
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
        let turn = self.turns.borrow_mut().take();
        match turn {
            Some((0, state)) => self.set(service, state),
            Some((looks, state)) => *self.turns.borrow_mut() = Some((looks - 1, state)),
            None => {}
        }
        self.units.borrow()[&Target::Service(service)].clone()
    }

    fn restart(&self, service: ServiceKey) -> io::Result<()> {
        self.restarts.borrow_mut().push(service);
        assert!(!self.dies.get(), "killed inside the restart");
        let state = self.after.borrow_mut().pop_front().unwrap_or_else(dead);
        self.set(service, state);
        Ok(())
    }

    fn stop(&self, _: ServiceKey) -> io::Result<()> {
        self.stops.set(self.stops.get() + 1);
        Ok(())
    }
}

/// The monitor for `seconds`, one round every 10 s, with a new `Ledger` and store each round when
/// `restarted`: nothing may live in the process.
fn monitor(fake: &Fake, dir: &Path, seconds: i64, restarted: bool) {
    monitor_in(fake, dir, seconds, restarted, false);
}

fn monitor_in(fake: &Fake, dir: &Path, seconds: i64, restarted: bool, quiet: bool) {
    let db = dir.join("monitor.sqlite");
    let (mut ledger, mut store) = (Ledger::new(dir), Store::open(&db).unwrap());
    let end = fake.now.get() + seconds;
    while fake.now.get() < end {
        if restarted {
            (ledger, store) = (Ledger::new(dir), Store::open(&db).unwrap());
        }
        tick(
            &|| true,
            &|| fake.now.get(),
            fake,
            &ledger,
            Some(Told {
                store: &mut store,
                node: "node-a",
                quiet,
            }),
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
        tick(&|| true, &|| fake.now.get(), &fake, &ledger, None).unwrap();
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
        let record = ledger.view().unwrap();
        store
            .tell_repairs(fake.now.get(), "node-a", false, record.incidents())
            .unwrap();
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
        fn stop(&self, service: ServiceKey) -> io::Result<()> {
            self.0.stop(service)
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
            .request(&request, &|| true, &|| fake.now.get(), &fake)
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
    let ask = |enabled| ledger.request(&request, &|| enabled, &|| fake.now.get(), &fake);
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
            &|| false,
            &|| fake.now.get(),
            &fake,
            &ledger,
            Some(Told {
                store: &mut store,
                node: "node-b",
                quiet: false,
            }),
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

/// The switch, the role or the service may change while a round is at work. The last look comes
/// after the last write and before the start; what it refuses costs no try.
#[test]
fn a_switch_off_or_a_stop_during_the_round_starts_nothing_and_costs_no_try() {
    let due = |dir: &Path| {
        let fake = Fake::new(&[ServiceKey::Web]);
        let ledger = Ledger::new(dir);
        ledger.observe(T0, &fake).unwrap();
        fake.now.set(T0 + 20);
        (fake, ledger)
    };
    let round = |fake: &Fake, ledger: &Ledger, primary: &dyn Fn() -> bool| {
        tick(primary, &|| fake.now.get(), fake, ledger, None).unwrap();
    };

    // The tick asks once, the request twice: off at the second or the third question.
    for yes in [1, 2] {
        let dir = tempfile::tempdir().unwrap();
        let (fake, ledger) = due(dir.path());
        let asked = Cell::new(0);
        round(&fake, &ledger, &|| {
            asked.set(asked.get() + 1);
            asked.get() <= yes
        });
        assert_eq!((asked.get(), fake.restarts()), (yes + 1, 0));
        let record = ledger.view().unwrap();
        assert!(record.open(ServiceKey::Web).unwrap().attempts.is_empty());
        round(&fake, &ledger, &|| true);
        assert_eq!(fake.restarts(), 1, "switched on again it is due at once");
    }

    // The service is stopped, disabled, being started by hand or running at the last look.
    for state in [
        UnitState::Off,
        UnitState::Starting,
        UnitState::Passing,
        UnitState::Unknown,
        UnitState::Failed {
            unrepairable: Some("changed".into()),
        },
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (fake, ledger) = due(dir.path());
        *fake.turns.borrow_mut() = Some((1, state.clone()));
        round(&fake, &ledger, &|| true);
        assert_eq!((fake.restarts(), fake.stops.get()), (0, 0), "{state:?}");
        let record = ledger.view().unwrap();
        let open = record.open(ServiceKey::Web);
        assert_eq!(open.is_none(), state == UnitState::Off);
        assert!(open.is_none_or(|incident| incident.attempts.is_empty()));
    }

    // Disabled after that look: the start is taken back.
    let dir = tempfile::tempdir().unwrap();
    let (fake, ledger) = due(dir.path());
    fake.after.borrow_mut().push_back(UnitState::Off);
    round(&fake, &ledger, &|| true);
    assert_eq!((fake.restarts(), fake.stops.get()), (1, 1));
    assert!(ledger.view().unwrap().open(ServiceKey::Web).is_none());
}

/// Every older or changed copy of the ledger is refused, also a well-formed one.
#[test]
fn a_ledger_that_is_not_the_last_one_written_allows_no_try() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Web]);
    let (file, lock) = (dir.path().join(LEDGER_FILE), dir.path().join("repair.lock"));
    let ledger = Ledger::new(dir.path());
    ledger.observe(T0, &fake).unwrap();
    let before = std::fs::read_to_string(&file).unwrap();
    fake.now.set(T0 + 15);
    assert!(matches!(
        fake.ask(&ledger, Caller::NodeMonitor, ServiceKey::Web, "a"),
        Reply::Attempted { attempt: 1, .. }
    ));
    let last = std::fs::read_to_string(&file).unwrap();
    let mark = std::fs::read(&lock).unwrap();
    fake.now.set(T0 + 1000);
    let refused = || {
        ledger.observe(T0 + 1000, &fake).unwrap_err();
        assert_eq!(ledger.items(T0 + 1000)[0].state, State::Unknown);
    };
    let empty = r#"{"version":1,"last_at":0,"generation":0,"open":{},"ended":{}}"#;
    for text in [
        before.as_str(),
        empty,
        &last.replace("\"failed\"", "\"lost\""),
    ] {
        assert_ne!(text, last);
        std::fs::write(&file, text).unwrap();
        refused();
    }
    std::fs::write(&file, &last).unwrap();
    for text in [
        &b""[..],
        &mark[..20],
        b"not a mark of thirty-four bytes..\n",
    ] {
        std::fs::write(&lock, text).unwrap();
        refused();
    }
    std::fs::remove_file(&lock).unwrap();
    refused();
    std::fs::write(&lock, &mark).unwrap();
    ledger.observe(T0 + 1000, &fake).unwrap();
    assert_eq!(fake.restarts(), 1);
    assert_eq!(told(dir.path()), []);
}

/// A write that was cut off leaves the old or the new ledger, and both are true.
#[test]
fn a_cut_off_write_keeps_the_ledger_usable() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Web]);
    let (file, lock) = (dir.path().join(LEDGER_FILE), dir.path().join("repair.lock"));
    let ledger = Ledger::new(dir.path());
    let mark = || std::fs::read_to_string(&lock).unwrap();
    ledger.observe(T0, &fake).unwrap();
    let (old, old_mark) = (std::fs::read(&file).unwrap(), mark());
    fake.now.set(T0 + 15);
    fake.ask(&ledger, Caller::NodeMonitor, ServiceKey::Web, "a");
    let new = std::fs::read(&file).unwrap();
    let both = format!("{} {}\n", &old_mark[..16], &mark()[..16]);
    for (text, other, tries) in [(&old, &new, 0), (&new, &old, 1)] {
        std::fs::write(&file, text).unwrap();
        std::fs::write(&lock, &both).unwrap();
        let record = ledger.view().unwrap();
        assert_eq!(record.open(ServiceKey::Web).unwrap().attempts.len(), tries);
        ledger.observe(T0 + 16, &fake).unwrap();
        // The next round settles it: the other one is not the true one any more.
        let kept = std::fs::read(&file).unwrap();
        std::fs::write(&file, other).unwrap();
        assert!(ledger.observe(T0 + 17, &fake).is_err());
        std::fs::write(&file, kept).unwrap();
        ledger.observe(T0 + 17, &fake).unwrap();
    }
    // The very first write: there is a mark and no ledger yet.
    std::fs::remove_file(&file).unwrap();
    std::fs::write(&lock, format!("{:016x} {}\n", 0, &both[..16])).unwrap();
    assert!(ledger.items(T0).is_empty());
    ledger.observe(T0, &fake).unwrap();
}

/// The lock file removed while it is held: the holder starts nothing, and nothing is written.
#[cfg(unix)]
#[test]
fn a_lock_file_removed_during_a_repair_stops_it() {
    struct Removes<'a>(&'a Fake, &'a Path, Cell<usize>);
    impl ServiceManager for Removes<'_> {
        fn states(&self) -> Vec<(Target, UnitState)> {
            self.0.states()
        }
        fn state(&self, service: ServiceKey) -> UnitState {
            self.2.set(self.2.get() + 1);
            if self.2.get() == 1 {
                std::fs::remove_file(self.1).unwrap();
            }
            self.0.state(service)
        }
        fn restart(&self, service: ServiceKey) -> io::Result<()> {
            self.0.restart(service)
        }
        fn stop(&self, service: ServiceKey) -> io::Result<()> {
            self.0.stop(service)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Web]);
    let ledger = Ledger::new(dir.path());
    ledger.observe(T0, &fake).unwrap();
    fake.now.set(T0 + 20);
    let lock = dir.path().join("repair.lock");
    let removes = Removes(&fake, &lock, Cell::new(0));
    tick(&|| true, &|| fake.now.get(), &removes, &ledger, None).unwrap_err();
    assert_eq!(fake.restarts(), 0);
    assert!(!lock.exists());

    // The way back: an empty ledger under a lock file that stays.
    ledger.reset().unwrap();
    assert!(ledger.view().unwrap().open(ServiceKey::Web).is_none());
    let held = std::fs::File::open(&lock).unwrap();
    held.lock().unwrap();
    assert_eq!(
        ledger.reset().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    held.unlock().unwrap();
    ledger.observe(T0 + 30, &fake).unwrap();
}

#[test]
fn in_quiet_hours_only_a_failed_repair_is_told_and_the_rest_afterwards_in_one_message() {
    // Mended within the quiet hours: nobody hears of it.
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Web]);
    fake.after.borrow_mut().push_back(UnitState::Passing);
    monitor_in(&fake, dir.path(), 1200, true, true);
    monitor(&fake, dir.path(), 60, true);
    assert_eq!((fake.restarts(), told(dir.path())), (1, vec![]));

    // Two services still down when they end, one of them given up.
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Web]);
    let reason = || UnitState::Failed {
        unrepairable: Some("it has a drop-in".into()),
    };
    fake.set(ServiceKey::Chat, reason());
    fake.set(ServiceKey::Index, reason());
    monitor_in(&fake, dir.path(), 1200, true, true);
    let night = told(dir.path());
    assert_eq!(night.len(), 1, "{night:?}");
    assert_eq!(night[0].2, "repair failed after 3 tries");
    monitor(&fake, dir.path(), 60, true);
    let batch = Store::read_notices(&dir.path().join("monitor.sqlite"), 0).unwrap();
    let sizes: Vec<usize> = batch.notices.iter().map(|n| n.events.len()).collect();
    assert_eq!(sizes, [1, 2]);

    // Its end is a quiet matter too.
    fake.set(ServiceKey::Web, UnitState::Passing);
    monitor_in(&fake, dir.path(), 1200, true, true);
    assert_eq!(told(dir.path()).len(), 3);
    monitor(&fake, dir.path(), 20, true);
    assert_eq!(told(dir.path())[3].0, Kind::Green);
}

#[test]
fn the_morning_summary_is_one_message_for_repairs_and_the_other_nodes_health() {
    use crate::health_rules::{Finding, Health, Topic};
    use crate::health_state::{Incident, NodeState};
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[ServiceKey::Web]);
    let ledger = Ledger::new(dir.path());
    let record = ledger.observe(fake.now.get(), &fake).unwrap();
    let mut store = Store::open(&dir.path().join("monitor.sqlite")).unwrap();
    let finding = Finding::new(Health::Degraded, Topic::Disk, "disk:/", "filling");
    let state = NodeState {
        health: Health::Degraded,
        since: 1,
        stale: false,
        reason: finding.reason.clone(),
        next_step: String::new(),
        others: Vec::new(),
        not_evaluated: Vec::new(),
        incident: Some(Incident {
            opened: 1,
            urgent: finding.urgent(),
            finding,
            healthy_since: None,
            ended: None,
        }),
    };
    let now = fake.now.get();
    let states = [("node-b", &state)];
    store.save_health_states(now, states.into_iter()).unwrap();
    for (quiet, told) in [(true, vec![]), (false, vec![2]), (false, vec![2])] {
        store
            .tell_repairs(now, "node-a", quiet, record.incidents())
            .unwrap();
        let batch = Store::read_notices(&dir.path().join("monitor.sqlite"), 0).unwrap();
        let sizes: Vec<usize> = batch.notices.iter().map(|n| n.events.len()).collect();
        assert_eq!(sizes, told);
    }
}

#[test]
fn the_quiet_hours_are_the_ones_of_the_alert_settings() {
    let at = |hour: i64, minute: i64| 20_000 * 86_400 + hour * 3600 + minute * 60;
    let host = |text: &str| {
        let path = "/home/u/.local/state/dreamference/admin-alerts.json";
        let mut host = FakeHost::default().file(path, text);
        host.home = Some("/home/u".into());
        host
    };
    let night = host(r#"{"quietFrom":"22:00","quietTo":"07:00"}"#);
    let day = host(r#"{"quietFrom":"09:00","quietTo":"10:30"}"#);
    for (hour, minute, in_night, in_day) in [
        (21, 59, false, false),
        (22, 0, true, false),
        (0, 0, true, false),
        (6, 59, true, false),
        (7, 0, false, false),
        (9, 0, false, true),
        (10, 30, false, false),
    ] {
        let now = at(hour, minute);
        assert_eq!(
            (quiet_at(&night, now), quiet_at(&day, now)),
            (in_night, in_day),
            "{hour}"
        );
    }
    for text in [
        "",
        "{}",
        r#"{"quietFrom":"","quietTo":""}"#,
        r#"{"quietFrom":"25:00","quietTo":"07:00"}"#,
    ] {
        assert!(!quiet_at(&host(text), at(23, 0)), "{text}");
    }
    assert!(!quiet_at(&FakeHost::default(), at(23, 0)));
}

const ENV: &str = "env -u DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR=/run/user/1000 systemctl --user";
const PROPERTIES: &str = "Id,LoadState,ActiveState,UnitFileState,FragmentPath,DropInPaths,ExecCondition,ExecStartPre,ExecStart,ExecStartPost,ExecStop,ExecStopPost,Wants,Requires,Requisite,BindsTo,Upholds,OnFailure,OnSuccess,ConsistsOf";
const TARGETS: &str = "-.mount -.slice app.slice basic.target dbus.socket network-online.target network.target sysinit.target system.slice";
const LIST: &str = "systemctl list-units --all --plain --no-legend --full ragon-signal@*.service";
const USER: [ServiceKey; 4] = [
    ServiceKey::Web,
    ServiceKey::Index,
    ServiceKey::Reporter,
    ServiceKey::Chat,
];

fn exec(words: &str) -> String {
    let path = words.split(' ').next().unwrap();
    format!(
        "{{ path={path} ; argv[]={words} ; ignore_errors=no ; start_time=[n/a] ; stop_time=[n/a] ; pid=0 ; code=(null) ; status=0/0 }}"
    )
}

/// `systemctl show --all` of a unit as Ragon writes it, except for `changes`.
fn unit(key: ServiceKey, active: &str, changes: &[(&str, &str)]) -> String {
    let name = key.systemd_unit();
    let command = match key {
        ServiceKey::Chat => "/opt/r/bin/ragon chat serve",
        ServiceKey::Reporter => "/opt/r/bin/ragon-node-monitor run",
        _ => "/opt/r/bin/ragon web serve --lan --port 3101",
    };
    let mut properties: Vec<(&str, String)> = vec![
        ("LoadState", "loaded".into()),
        ("ActiveState", active.into()),
        ("UnitFileState", "enabled".into()),
        (
            "FragmentPath",
            format!("/home/u/.config/systemd/user/{name}"),
        ),
        ("ExecStart", exec(command)),
        ("Requires", "basic.target app.slice".into()),
    ];
    let empty = [
        "DropInPaths",
        "Wants",
        "Requisite",
        "BindsTo",
        "Upholds",
        "OnFailure",
        "OnSuccess",
        "ConsistsOf",
    ];
    properties.extend(empty.map(|key| (key, String::new())));
    for (key, value) in changes {
        properties.retain(|(name, _)| name != key);
        if *value != "absent" {
            properties.push((key, (*value).to_owned()));
        }
    }
    let lines: String = properties
        .iter()
        .map(|(key, value)| format!("{key}={value}\n"))
        .collect();
    format!("Id={name}\n{lines}")
}

/// A machine with these user units; every other service runs. `basic` is the state of basic.target.
fn machine(units: &[(ServiceKey, String)], basic: &str) -> FakeHost {
    let text = |key: ServiceKey| {
        let given = units.iter().find(|(name, _)| *name == key);
        given.map_or_else(|| unit(key, "active", &[]), |(_, text)| text.clone())
    };
    let targets: Vec<String> = TARGETS
        .split(' ')
        .map(|name| {
            let (load, active) = match name {
                "basic.target" => ("loaded", basic),
                "network-online.target" => ("not-found", "inactive"),
                _ => ("loaded", "active"),
            };
            format!("Id={name}\nLoadState={load}\nActiveState={active}\n")
        })
        .collect();
    let names = USER.map(ServiceKey::systemd_unit).join(" ");
    let mut host = FakeHost::default()
        .command(
            &format!("{ENV} show --all -p {PROPERTIES} -- {names} {TARGETS}"),
            &format!("{}\n{}", USER.map(text).join("\n"), targets.join("\n")),
        )
        .command(
            &format!("systemctl show --all -p {PROPERTIES} -- ragon-signal.service"),
            &text(ServiceKey::Signal),
        )
        .command(LIST, "");
    host.home = Some("/home/u".into());
    for key in SERVICES {
        for verb in ["start", "stop"] {
            let line = format!(
                "{ENV} --job-mode=ignore-dependencies {verb} {}",
                key.systemd_unit()
            );
            host = host.command(&line, "");
        }
    }
    host
}

/// Every service in every state, with every native dependency and every change of its unit, asked
/// for by every caller. The only command besides reads is the start of the one dead service.
#[test]
fn no_input_starts_a_model_removes_a_cache_or_drains() {
    let mut cases: Vec<(ServiceKey, String, bool)> = Vec::new();
    for key in SERVICES {
        // No unit for the code index is written by Ragon yet.
        let known = key != ServiceKey::Index;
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
            for file in [
                "enabled",
                "enabled-runtime",
                "linked",
                "linked-runtime",
                "disabled",
                "static",
                "",
            ] {
                for load in ["loaded", "not-found", "masked"] {
                    let dead =
                        (load, active) == ("loaded", "failed") && file.starts_with("enabled");
                    let changes = [("UnitFileState", file), ("LoadState", load)];
                    cases.push((key, unit(key, active, &changes), dead && known));
                }
            }
        }
        for pull in [
            "Wants",
            "Requires",
            "Requisite",
            "BindsTo",
            "Upholds",
            "OnFailure",
            "OnSuccess",
            "ConsistsOf",
        ] {
            for (dependency, fine) in [
                ("network-online.target", true),
                ("ragon-web.service", key == ServiceKey::Chat),
                ("ragon-code-index.service", false),
                ("ragon-model-gate.service", false),
                ("ragon-forge.service", false),
                ("docker.service", false),
                ("default.target", false),
                ("network-online.target ragon-model-gate.service", false),
                ("absent", false),
            ] {
                cases.push((
                    key,
                    unit(key, "failed", &[(pull, dependency)]),
                    fine && known,
                ));
            }
        }
        let other = format!(
            "{}\nExecStart={}",
            exec("/opt/r/bin/ragon web serve"),
            exec("/bin/other")
        );
        for (property, value) in [
            ("FragmentPath", "/etc/systemd/user/ragon-web.service"),
            ("FragmentPath", ""),
            (
                "DropInPaths",
                "/home/u/.config/systemd/user/x.service.d/model.conf",
            ),
            ("DropInPaths", "absent"),
            ("ExecStartPre", &exec("/bin/start-a-model")),
            ("ExecStartPost", &exec("/bin/start-a-model")),
            ("ExecCondition", &exec("/bin/true")),
            ("ExecStop", &exec("/bin/true")),
            ("ExecStopPost", &exec("/bin/true")),
            ("ExecStart", &other),
            ("ExecStart", &exec("/bin/start-a-model web serve")),
            ("ExecStart", &exec("/opt/r/bin/ragon serve --model x")),
            (
                "ExecStart",
                &exec("/opt/r/bin/ragon web serve --port 1 --x"),
            ),
            ("ExecStart", &exec("/opt/r/bin/ragon chat serve --x")),
            ("ExecStart", ""),
            ("ExecStart", "absent"),
        ] {
            cases.push((key, unit(key, "failed", &[(property, value)]), false));
        }
        // The guard of update rollback starts the unit's own command, and only its own guard does.
        let name = key.systemd_unit();
        let folder = format!("/home/u/.config/systemd/user/{name}.d");
        let guard = format!("{folder}/zz-ragon-rescue.conf");
        let two = format!("{folder}/a.conf {guard}");
        let own = match key {
            ServiceKey::Chat => "/opt/r/bin/ragon chat serve",
            ServiceKey::Reporter => "/opt/r/bin/ragon-node-monitor run",
            _ => "/opt/r/bin/ragon web serve --lan --port 3101",
        };
        let rescue = "/usr/local/lib/ragon-generations/ragon-rescue";
        let started = format!("{rescue} --start=user.{name} -- {own}");
        for (drop_ins, command, fine) in [
            (guard.as_str(), started.clone(), true),
            ("", started.clone(), false),
            (&two, started.clone(), false),
            (&guard, own.to_owned(), false),
            (&guard, format!("/tmp/{started}"), false),
            (
                &guard,
                format!("{rescue} --start=user.other.service -- {own}"),
                false,
            ),
            (
                &guard,
                format!("{rescue} --start=user.{name} -- /bin/start-a-model"),
                false,
            ),
            (&guard, format!("{rescue} --start=user.{name} --"), false),
        ] {
            let changes = [("DropInPaths", drop_ins), ("ExecStart", &exec(&command))];
            cases.push((key, unit(key, "failed", &changes), fine && known));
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
            let host = machine(&[(*key, text.clone())], "active");
            let manager = Systemd::new(&host, 1000);
            let ledger = Ledger::new(dir.path());
            let ask = |now: i64, id: &str| {
                let request = Request {
                    caller,
                    service: *key,
                    generation: Some(T0),
                    id: id.into(),
                };
                ledger
                    .request(&request, &|| true, &|| now, &manager)
                    .unwrap()
            };
            ask(T0, "a");
            ask(T0 + 15, "b");
            let expected = *may
                && *key != ServiceKey::Signal
                && (caller != Caller::RemotePrimary || key.remote());
            let ran = host.ran.borrow();
            let acted: Vec<&String> = ran
                .iter()
                .filter(|line| !line.contains(" show --all -p ") && *line != LIST)
                .collect();
            let wanted = format!(
                "{ENV} --job-mode=ignore-dependencies start {}",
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

/// The chat bridge brings a missing web server up, by its unit and by its own program.
#[test]
fn the_chat_bridge_is_restarted_only_while_the_web_server_runs() {
    let reason = |chat: &[(&str, &str)], web: &str, basic: &str| {
        let units = [
            (ServiceKey::Chat, unit(ServiceKey::Chat, "failed", chat)),
            (ServiceKey::Web, unit(ServiceKey::Web, web, &[])),
        ];
        let host = machine(&units, basic);
        match Systemd::new(&host, 1000).state(ServiceKey::Chat) {
            UnitState::Failed { unrepairable } => unrepairable,
            state => panic!("{state:?}"),
        }
    };
    let wants = [("Wants", "ragon-web.service")];
    for chat in [&wants[..], &[]] {
        assert_eq!(reason(chat, "active", "active"), None);
        for web in ["inactive", "failed", "activating"] {
            assert_eq!(
                reason(chat, web, "active").as_deref(),
                Some("it would start ragon-web.service, which is not running")
            );
        }
    }
    assert_eq!(
        reason(&[], "active", "inactive").as_deref(),
        Some("it can start basic.target, which is not active")
    );
}

#[test]
fn units_that_cannot_be_read_are_unknown() {
    let host = FakeHost::default().command(
        LIST,
        "ragon-signal@office.service loaded failed failed Ragon\nragon-signal@a/b.service x\n",
    );
    let manager = Systemd::new(&host, 1000);
    let states: BTreeMap<_, _> = manager.states().into_iter().collect();
    assert_eq!(states.len(), 6);
    assert!(states.contains_key(&Target::Bridge("office".into())));
    assert!(states.values().all(|state| *state == UnitState::Unknown));
}

/// A round in which the bridges cannot be listed says nothing about them: an open incident of one
/// stays open, is not told a second time, and does not count the round as time it ran well.
#[test]
#[ignore = "bug #6795"]
fn a_failed_bridge_listing_neither_ends_nor_repeats_a_bridge_incident() {
    let office = "ragon-signal@office.service";
    let host = |active: &str| {
        let listed = format!("{office} loaded {active} {active} Ragon\n");
        let shown = format!(
            "{}\nId={office}\nLoadState=loaded\nActiveState={active}\nUnitFileState=enabled\n",
            unit(ServiceKey::Signal, "active", &[])
        );
        machine(&[], "active").command(LIST, &listed).command(
            &format!("systemctl show --all -p {PROPERTIES} -- ragon-signal.service {office}"),
            &shown,
        )
    };
    let timed_out = {
        let mut host = host("failed");
        host.commands.remove(LIST);
        host
    };
    let exited_non_zero = {
        let mut host = host("failed");
        host.commands.get_mut(LIST).unwrap().success = false;
        host.commands.get_mut(LIST).unwrap().stdout.clear();
        host
    };

    for broken in [timed_out, exited_non_zero] {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("monitor.sqlite")).unwrap();
        let ledger = Ledger::new(dir.path());
        let mut round = |host: &FakeHost, now: i64| {
            tick(
                &|| true,
                &|| now,
                &Systemd::new(host, 1000),
                &ledger,
                Some(Told {
                    store: &mut store,
                    node: "node-a",
                    quiet: false,
                }),
            )
            .unwrap();
            let bridge = item(dir.path(), "repair:signal@office", now).unwrap();
            let alerts = told(dir.path())
                .into_iter()
                .filter(|t| t.1 == "signal@office")
                .count();
            (bridge.state, bridge.values["generation"].as_i64(), alerts)
        };
        let open = (State::Down, Some(1000), 1);
        assert_eq!(round(&host("failed"), 1000), open);
        assert_eq!(round(&broken, 1010), open, "the listing failed");
        assert_eq!(
            round(&host("failed"), 1020),
            open,
            "the listing works again"
        );

        // It runs again, and the listing fails just before it has run for long enough.
        let watched = (State::Degraded, Some(1000), 1);
        let active = host("active");
        for now in (1030..1030 + RECOVERY_S).step_by(10) {
            assert_eq!(round(&active, now), watched, "{now}");
        }
        round(&broken, 1630);
        for now in (1640..1640 + RECOVERY_S).step_by(10) {
            assert_eq!(round(&active, now), watched, "timed anew, {now}");
        }
        let recovered = (State::Ok, Some(1000), 2);
        assert_eq!(round(&active, 1640 + RECOVERY_S), recovered);
    }
}

/// The watchdog's side of the shared tries, on real unit readings: it waits like everybody else,
/// says one word, and restarts a service that hangs, which no other watcher may touch.
#[test]
fn the_watchdog_shares_the_tries_and_may_restart_what_hangs() {
    use crate::repair_run::{Asked, for_watchdog};

    let run = |active: &str, changes: &[(&str, &str)], switch: &str, hung: bool| {
        let dir = tempfile::tempdir().unwrap();
        let web = ServiceKey::Web;
        let mut host = machine(&[(web, unit(web, active, changes))], "active");
        let verb = if hung { "restart" } else { "start" };
        let restart = format!("{ENV} --job-mode=ignore-dependencies {verb} ragon-web.service");
        host = host.command(&restart, "").file(
            "/home/u/.config/dreamference/config.toml",
            &format!("[features]\nprimary_watchdog = {switch}\n"),
        );
        let ledger = Ledger::new(dir.path());
        let ask = |now: i64, restart| {
            let asked = Asked {
                service: web,
                hung,
                restart,
            };
            for_watchdog(&host, 1000, &ledger, &|| now, asked).unwrap()
        };
        let first = ask(T0, None);
        let early = ask(T0 + WAITS_S[0] - 1, Some("a"));
        let due = ask(T0 + WAITS_S[0], None);
        let done = ask(T0 + WAITS_S[0], Some("b"));
        let after = ask(T0 + WAITS_S[0], None);
        let ran = host.ran.borrow();
        let restarts = ran.iter().filter(|line| **line == restart).count();
        ([first, early, due, done, after], restarts)
    };
    // The reading stays the same in this stand-in, so a started service still counts as failed.
    assert_eq!(
        run("failed", &[], "true", false),
        (["later", "refused", "free", "failed", "later"], 1)
    );
    // Restarted, a hanging service runs again as far as systemd can tell.
    assert_eq!(
        run("active", &[], "true", true),
        (["later", "refused", "free", "submitted", "later"], 1)
    );
    // Between two of the starts of one that systemd starts again and again.
    let (words, restarts) = run("activating", &[], "true", true);
    assert_eq!((words[0], words[2], restarts), ("later", "free", 1));
    let (words, restarts) = run("deactivating", &[], "true", true);
    assert_eq!((words[2], words[3], restarts), ("starting", "refused", 0));
    for hung in [false, true] {
        let active = if hung { "active" } else { "failed" };
        let (words, restarts) = run(active, &[], "false", hung);
        assert_eq!((words[3], restarts), ("refused", 0), "switched off");
        let foreign = [("DropInPaths", "/etc/x.conf")];
        let (words, restarts) = run(active, &foreign, "true", hung);
        assert_eq!((words[2], words[3], restarts), ("unmanaged", "refused", 0));
    }
    for (active, word) in [
        ("active", "passing"),
        ("inactive", "off"),
        ("activating", "starting"),
        ("maintenance", "unknown"),
    ] {
        let (words, restarts) = run(active, &[], "true", false);
        assert_eq!((words[2], words[3], restarts), (word, "refused", 0));
    }
}

/// While the monitor repairs, the watchdog waits; after its three tries nothing is left.
#[test]
fn the_watchdog_waits_for_the_monitor() {
    let dir = tempfile::tempdir().unwrap();
    let web = ServiceKey::Web;
    let host = machine(&[(web, unit(web, "failed", &[]))], "active");
    let manager = Systemd::new(&host, 1000);
    let ledger = Ledger::new(dir.path());
    let look = |now| {
        let caller = Caller::PrimaryWatchdog;
        ledger.look(caller, web, now, &manager).unwrap()
    };
    let mut held = 0;
    for now in (T0..T0 + 300).step_by(10) {
        tick(&|| true, &|| now, &manager, &ledger, None).unwrap();
        match look(now) {
            Some(Reply::Held(Caller::NodeMonitor)) => held += 1,
            Some(Reply::RepairFailed) => {
                assert_eq!(ledger.view().unwrap().open(web).unwrap().attempts.len(), 3);
                assert!(held >= 10, "{held}");
                return;
            }
            other => panic!("{other:?}"),
        }
    }
    panic!("the monitor's tries never ended");
}
