//! The repairs through [`tick`], the ledger on disk and a stand-in for the computer (tracker #197).

use crate::repair::*;
use crate::service::Platform;
use crate::status::{Status, respond};
use crate::tests::{enabled, ledger};
use crate::*;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

const PLATFORMS: [Platform; 3] = [Platform::Linux, Platform::MacOs, Platform::Windows];
const START: u64 = 1_000_000;

struct Computer {
    platform: Platform,
    now: u64,
    units: BTreeMap<usize, Unit>,
    turns: BTreeMap<usize, Turn>,
    /// The services that a restart brings back.
    curable: Vec<Service>,
    missing: Vec<Control>,
    pressure: Option<Pressure>,
    disk: Readiness,
    home: PathBuf,
    account: u32,
    model: Readiness,
    check: bool,
    updating: bool,
    boot: u64,
    quiet_boot: bool,
    calls: Vec<String>,
    reads: usize,
}

type Shared = Rc<RefCell<Computer>>;

/// The computer as the repairs hold it; the test keeps the other end.
struct Hands(Shared);

fn index(service: Service) -> usize {
    SERVICES.iter().position(|key| *key == service).unwrap()
}

fn computer(platform: Platform) -> Shared {
    Rc::new(RefCell::new(Computer {
        platform,
        now: START,
        units: (0..5).map(|key| (key, Unit::Passing)).collect(),
        turns: BTreeMap::new(),
        curable: SERVICES.to_vec(),
        missing: Vec::new(),
        pressure: Some(Pressure {
            low: true,
            at: START,
        }),
        disk: Readiness::Passing,
        home: PathBuf::from("/nonexistent"),
        account: 0,
        model: Readiness::Passing,
        check: true,
        updating: false,
        boot: 1,
        quiet_boot: false,
        calls: Vec::new(),
        reads: 0,
    }))
}

impl Machine for Hands {
    fn platform(&self) -> Platform {
        self.0.borrow().platform
    }
    fn role(&mut self) -> Role {
        self.0.borrow_mut().reads += 1;
        Role::Primary
    }
    fn now(&mut self) -> u64 {
        self.0.borrow().now
    }
    fn boot(&mut self) -> u64 {
        self.0.borrow().boot
    }
    fn boot_starts_no_model(&mut self) -> bool {
        self.0.borrow().quiet_boot
    }
    fn unit(&mut self, service: Service) -> Unit {
        self.0.borrow().units[&index(service)]
    }
    fn turn(&mut self, service: Service, _unit: Unit) -> Turn {
        let turns = &self.0.borrow().turns;
        turns.get(&index(service)).copied().unwrap_or(Turn::Free)
    }
    fn restart(&mut self, service: Service, _unit: Unit) -> RequestResult {
        let mut computer = self.0.borrow_mut();
        let name = manifest::identity(computer.platform, service).name;
        computer.calls.push(format!("restart {name}"));
        if computer.curable.contains(&service) {
            computer.units.insert(index(service), Unit::Passing);
        }
        RequestResult::Submitted
    }
    fn settled(&mut self, service: Service) -> bool {
        self.unit(service) == Unit::Passing
    }
    fn has(&mut self, control: Control) -> bool {
        !self.0.borrow().missing.contains(&control)
    }
    fn pressure(&mut self) -> Option<Pressure> {
        self.0.borrow().pressure
    }
    fn disk(&mut self) -> Readiness {
        self.0.borrow().disk
    }
    fn home(&mut self) -> (PathBuf, u32) {
        let computer = self.0.borrow();
        (computer.home.clone(), computer.account)
    }
    fn model(&mut self) -> Readiness {
        self.0.borrow().model
    }
    fn start_check(&mut self) -> bool {
        self.0.borrow().check
    }
    fn start_model(&mut self) -> RequestResult {
        self.0.borrow_mut().calls.push("start model".to_owned());
        RequestResult::Submitted
    }
    fn finish(&mut self, sample: &mut Observation) {
        let updating = self.0.borrow().updating;
        crate::local::finish_with(sample, Some(updating), self);
    }
    fn escalate(&mut self, action: Action) -> RequestResult {
        self.0.borrow_mut().calls.push(format!("{action:?}"));
        RequestResult::Submitted
    }
}

/// No rollback was ever set up on this computer: neither its program nor its record is there.
impl crate::rollback::Rescue for Hands {
    fn installed(&mut self) -> bool {
        false
    }
    fn run(&mut self, arguments: &[&str]) -> Option<(i32, String)> {
        let mut computer = self.0.borrow_mut();
        computer.calls.push(format!("ragon-rescue {arguments:?}"));
        None
    }
}

struct Bench {
    _folder: tempfile::TempDir,
    ledger: PathBuf,
    computer: Shared,
    repairs: Repairs<Hands>,
}

impl Bench {
    fn new(platform: Platform) -> Self {
        let (folder, ledger) = ledger();
        let computer = computer(platform);
        Self {
            _folder: folder,
            ledger,
            repairs: Repairs::new(Hands(Rc::clone(&computer))),
            computer,
        }
    }

    fn fail(&self, service: Service, unit: Unit) {
        let mut computer = self.computer.borrow_mut();
        computer.units.insert(index(service), unit);
        computer.curable.retain(|key| *key != service);
    }

    fn tick(&self, settings: Settings) -> Outcome {
        loop {
            // A program that another test starts can hold a copy of the ledger's lock for a moment.
            match tick(
                settings,
                &self.ledger,
                &mut &self.repairs,
                &mut &self.repairs,
            ) {
                Outcome::LeaseBusy => std::thread::yield_now(),
                outcome => return outcome,
            }
        }
    }

    /// Ticks every ten seconds for this long, with a fresh pressure reading each time.
    fn run(&self, seconds: u64) -> Outcome {
        let mut outcome = self.tick(enabled());
        for _ in 0..seconds / 10 {
            {
                let mut computer = self.computer.borrow_mut();
                computer.now += 10;
                let now = computer.now;
                if let Some(pressure) = &mut computer.pressure {
                    pressure.at = now;
                }
            }
            outcome = self.tick(enabled());
        }
        outcome
    }

    fn calls(&self) -> Vec<String> {
        self.computer.borrow().calls.clone()
    }

    fn report(&self) -> Report {
        Probes::report(&&self.repairs)
    }
}

/// The row's own case: a killed or hanging service of the manifest gets exactly one repair, under
/// its own name; with the switch off nothing is even read.
#[test]
fn every_killed_or_hung_service_is_restarted_once_and_never_with_the_switch_off() {
    for platform in PLATFORMS {
        for service in SERVICES {
            for unit in [Unit::Dead, Unit::Hung] {
                let bench = Bench::new(platform);
                let mut computer = bench.computer.borrow_mut();
                computer.units.insert(index(service), unit);
                drop(computer);

                assert_eq!(bench.tick(Settings::default()), Outcome::Idle);
                assert_eq!(bench.computer.borrow().reads, 0);
                assert!(bench.calls().is_empty());

                assert_eq!(bench.run(700), Outcome::Healthy, "{platform:?} {service:?}");
                let name = manifest::identity(platform, service).name;
                assert_eq!(bench.calls(), [format!("restart {name}")]);
            }
        }
    }
}

#[test]
fn a_service_that_stays_dead_gets_one_restart_and_then_an_alert() {
    let bench = Bench::new(Platform::Linux);
    bench.fail(Service::NodeMonitor, Unit::Dead);
    assert_eq!(bench.run(3600), Outcome::AlertOnly);
    assert_eq!(bench.calls(), ["restart ragon-node-monitor.service"]);
}

/// The switch `update_rollback` is off, as it is by default, and nothing of the rollback is there.
#[test]
fn without_the_rollback_every_service_is_repaired_and_the_rollback_is_never_called() {
    for platform in PLATFORMS {
        for service in SERVICES {
            let restart = format!("restart {}", manifest::identity(platform, service).name);
            let bench = Bench::new(platform);
            let unit = Unit::Dead;
            bench
                .computer
                .borrow_mut()
                .units
                .insert(index(service), unit);
            assert_eq!(bench.run(700), Outcome::Healthy, "{platform:?} {service:?}");
            assert_eq!(bench.calls(), std::slice::from_ref(&restart));

            // Also not where a rollback would be the next step.
            let bench = Bench::new(platform);
            bench.fail(service, Unit::Dead);
            assert_eq!(bench.run(3600), Outcome::AlertOnly);
            assert!(bench.calls().iter().all(|call| *call == restart));
        }
    }
}

#[test]
fn unmanaged_and_switched_off_services_are_never_touched() {
    for platform in PLATFORMS {
        let bench = Bench::new(platform);
        let mut computer = bench.computer.borrow_mut();
        computer.units.insert(index(Service::Web), Unit::Unmanaged);
        computer.units.insert(index(Service::Signal), Unit::Off);
        computer
            .units
            .insert(index(Service::NodeMonitor), Unit::Dead);
        drop(computer);
        bench.run(60);
        let monitor = manifest::identity(platform, Service::NodeMonitor).name;
        assert_eq!(bench.calls(), [format!("restart {monitor}")]);
        assert_eq!(bench.report().unmanaged, [Service::Web]);
        assert!(bench.report().skipped.is_empty());
        let sample = Probes::observe(&mut &bench.repairs);
        assert_eq!(sample.services[index(Service::Web)], Readiness::Unknown);
    }
}

/// The tries of NODE_HEALTH N3 belong to all watchers of the node.
#[test]
fn the_shared_tries_are_waited_for_and_never_exceeded() {
    let bench = Bench::new(Platform::Linux);
    bench.fail(Service::Web, Unit::Dead);
    let web = index(Service::Web);
    let turn = |turn| bench.computer.borrow_mut().turns.insert(web, turn);
    turn(Turn::Later);
    assert_eq!(bench.run(300), Outcome::Waiting);
    assert!(
        bench.calls().is_empty(),
        "the ordinary recovery comes first"
    );

    // Another failed service is not held up by the one whose tries are spent.
    turn(Turn::Spent);
    bench.fail(Service::NodeMonitor, Unit::Dead);
    assert_eq!(bench.run(600), Outcome::AlertOnly);
    assert_eq!(bench.calls(), ["restart ragon-node-monitor.service"]);
    let skipped = (Step::Restart(Service::Web), Skip::TriesSpent);
    assert!(bench.report().skipped.contains(&skipped));

    let bench = Bench::new(Platform::Linux);
    bench.fail(Service::Web, Unit::Dead);
    let unknown = Turn::Unknown;
    bench.computer.borrow_mut().turns.insert(web, unknown);
    assert_eq!(bench.run(600), Outcome::AlertOnly);
    assert!(bench.calls().is_empty());
}

#[test]
fn an_update_stops_every_repair() {
    let bench = Bench::new(Platform::Linux);
    bench.fail(Service::Web, Unit::Dead);
    bench.computer.borrow_mut().updating = true;
    assert_eq!(bench.run(600), Outcome::Waiting);
    assert!(bench.calls().is_empty());
}

/// Everything failed with the web server: the first step brings it back, the group the others.
#[test]
fn the_group_follows_the_web_server_in_order() {
    let bench = Bench::new(Platform::Linux);
    for service in SERVICES {
        let mut computer = bench.computer.borrow_mut();
        computer.units.insert(index(service), Unit::Dead);
    }
    let off = Unit::Off;
    let mut computer = bench.computer.borrow_mut();
    computer.units.insert(index(Service::Signal), off);
    drop(computer);
    bench.run(60);
    assert_eq!(
        bench.calls(),
        [
            "restart ragon-web.service",
            "restart ragon-code-index.service",
            "restart ragon-node-monitor.service",
            "restart ragon-chat.service",
        ]
    );
}

#[test]
fn the_group_leaves_the_bridges_and_a_costly_index_alone() {
    let bench = Bench::new(Platform::Linux);
    for service in SERVICES {
        bench.fail(service, Unit::Dead);
    }
    if let Some(pressure) = &mut bench.computer.borrow_mut().pressure {
        pressure.low = false;
    }
    assert_eq!(bench.run(3600), Outcome::AlertOnly);
    assert_eq!(
        bench.calls(),
        [
            "restart ragon-web.service",
            // The group: the web server does not come back, so the bridges are not started.
            "restart ragon-web.service",
            "restart ragon-node-monitor.service",
        ]
    );
    let skipped = bench.report().skipped;
    for expected in [
        (Step::Restart(Service::CodeIndex), Skip::HighPressure),
        (Step::Restart(Service::Chat), Skip::WebDown),
        (Step::Restart(Service::Signal), Skip::WebDown),
    ] {
        assert!(skipped.contains(&expected), "{skipped:?}");
    }
}

/// A bridge that failed by itself warrants no group.
#[test]
fn one_failed_bridge_does_not_restart_the_group() {
    let bench = Bench::new(Platform::Linux);
    bench.fail(Service::Chat, Unit::Hung);
    assert_eq!(bench.run(3600), Outcome::AlertOnly);
    assert_eq!(bench.calls(), ["restart ragon-chat.service"]);
}

#[test]
fn the_group_follows_the_web_server_across_a_restart_of_the_watchdog() {
    let mut bench = Bench::new(Platform::Linux);
    bench
        .computer
        .borrow_mut()
        .units
        .insert(index(Service::Web), Unit::Dead);
    bench.fail(Service::Chat, Unit::Dead);
    assert_eq!(
        bench.tick(enabled()),
        Outcome::Requested(
            Action::RestartService(Service::Web),
            RequestResult::Submitted
        )
    );

    bench.repairs = Repairs::new(Hands(Rc::clone(&bench.computer)));
    bench.computer.borrow_mut().now += AFTER_SERVICE_S;
    assert_eq!(
        bench.tick(enabled()),
        Outcome::Requested(Action::RestartGroup, RequestResult::Submitted)
    );
}

#[test]
fn the_model_is_started_once_and_only_behind_every_guard() {
    let start = |change: &dyn Fn(&mut Computer)| {
        let bench = Bench::new(Platform::Linux);
        let mut computer = bench.computer.borrow_mut();
        computer.model = Readiness::Failed;
        change(&mut computer);
        drop(computer);
        assert!(matches!(
            bench.tick(enabled()),
            Outcome::AlertOnly | Outcome::Requested(Action::StartModel, _)
        ));
        let skipped = bench.report().skipped;
        bench.computer.borrow_mut().now += 600;
        assert_eq!(bench.tick(enabled()), Outcome::AlertOnly);
        (bench.calls(), skipped)
    };
    assert_eq!(start(&|_| {}).0, ["start model"]);

    let refused = |change: &dyn Fn(&mut Computer), skip| {
        let (calls, skipped) = start(change);
        assert!(calls.is_empty(), "{skip:?}: {calls:?}");
        assert_eq!(skipped, [(Step::StartModel, skip)]);
    };
    // A model never waits for the reset timer: it only acts once the watchdog itself has stopped.
    let no_timer = |computer: &mut Computer| computer.missing.push(Control::HardwareReset);
    assert_eq!(start(&no_timer).0, ["start model"]);
    for control in CONTROLS {
        if !matches!(control, Control::ServiceManager | Control::HardwareReset) {
            refused(
                &|computer| computer.missing.push(control),
                Skip::Missing(control),
            );
        }
    }
    let pressure = |low, at| Some(Pressure { low, at });
    refused(
        &|computer| computer.pressure = pressure(false, START),
        Skip::HighPressure,
    );
    for at in [START - PRESSURE_FRESH_S - 1, START + 1] {
        refused(
            &|computer| computer.pressure = pressure(true, at),
            Skip::StalePressure,
        );
    }
    refused(
        &|computer| computer.pressure = None,
        Skip::Missing(Control::MemoryPressure),
    );
    refused(&|computer| computer.check = false, Skip::CheckRefused);
}

/// Between the sample and the request the computer may have changed.
#[test]
fn a_request_looks_again() {
    let bench = Bench::new(Platform::Linux);
    let request = |action| ServiceManager::request(&mut &bench.repairs, action);
    for action in [
        Action::RestartService(Service::Web),
        Action::RestartGroup,
        Action::ReclaimCaches,
        Action::StartModel,
    ] {
        assert_eq!(request(action), RequestResult::Refused, "{action:?}");
    }
    let mut computer = bench.computer.borrow_mut();
    computer.model = Readiness::Failed;
    computer.check = false;
    drop(computer);
    assert_eq!(request(Action::StartModel), RequestResult::Refused);
    assert!(bench.calls().is_empty());
}

#[test]
fn missing_protections_skip_the_step_and_say_so_on_every_platform() {
    for platform in PLATFORMS {
        let bench = Bench::new(platform);
        bench.fail(Service::Web, Unit::Dead);
        let mut computer = bench.computer.borrow_mut();
        computer.missing = CONTROLS.to_vec();
        computer.model = Readiness::Failed;
        computer.disk = Readiness::Failed;
        computer.units.insert(index(Service::Chat), Unit::Unmanaged);
        drop(computer);
        assert_eq!(bench.run(3600), Outcome::AlertOnly);
        assert!(bench.calls().is_empty());
        let report = bench.report();
        assert_eq!(report.unavailable, CONTROLS);

        let status = Status {
            report,
            ..Status::default()
        };
        let bound = "127.0.0.1:3197".parse().unwrap();
        let request = b"GET / HTTP/1.1\r\nHost: 127.0.0.1:3197\r\n\r\n";
        let page = String::from_utf8(respond(bound, request, &status)).unwrap();
        for line in [
            "<h2>Services left alone</h2>\n<ul>\n<li>chat</li>",
            "<h2>Unavailable on this computer</h2>\n<ul>\n<li>service manager</li>",
            "<li>restart of web: unavailable: service manager</li>",
            "<li>start of the model: unavailable: locked memory for the watchdog</li>",
            "<li>removal of caches: ",
        ] {
            assert!(page.contains(line), "{line}\n{page}");
        }
    }
}

/// The closed list: the same five units, labels and names as the node's own repair, and no more.
#[test]
fn the_manifest_is_the_one_of_node_health() {
    use ragon_node_monitor::repair::SERVICES as KEYS;
    assert_eq!(KEYS.len(), SERVICES.len());
    for (key, service) in KEYS.into_iter().zip(SERVICES) {
        let linux = manifest::identity(Platform::Linux, service);
        assert_eq!(linux.name, key.systemd_unit());
        assert_eq!(
            linux.scope == manifest::Scope::System,
            service == Service::Signal
        );
        let name = linux.name.strip_suffix(".service").unwrap();
        assert_eq!(manifest::identity(Platform::Windows, service).name, name);
        assert_eq!(
            manifest::identity(Platform::MacOs, service).name,
            format!("ai.dreamference.{name}")
        );
        assert!(manifest::GROUP.contains(&service));
    }
    // What a restart of a system service runs: the one name, and nothing that starts others.
    let run = |platform, service| manifest::restart_commands(platform, service);
    let lines = |platform, service| -> Vec<String> {
        let commands = run(platform, service).unwrap();
        commands.iter().map(|command| command.join(" ")).collect()
    };
    assert_eq!(run(Platform::Linux, Service::Web), None);
    assert_eq!(
        lines(Platform::Linux, Service::Signal),
        ["/usr/bin/systemctl --job-mode=ignore-dependencies restart ragon-signal.service"]
    );
    assert_eq!(
        lines(Platform::MacOs, Service::Web),
        ["/bin/launchctl kickstart -k system/ai.dreamference.ragon-web"]
    );
    assert_eq!(run(Platform::Windows, Service::Chat), None);
}

/// The monitor's words, and what an unusable answer means: nothing is restarted.
#[test]
fn the_monitor_is_asked_as_the_account_and_its_words_are_understood() {
    use crate::shared::{self, Monitor};

    struct Says(Option<(i32, &'static str)>, String);
    impl Monitor for Says {
        fn run(&mut self, arguments: &[&str]) -> Option<(i32, String)> {
            self.1 = arguments.join(" ");
            self.0.map(|(code, text)| (code, text.to_owned()))
        }
    }
    for (word, unit, turn) in [
        ("passing", Unit::Passing, Turn::Later),
        ("off", Unit::Off, Turn::Later),
        ("starting", Unit::Starting, Turn::Later),
        ("unmanaged", Unit::Unmanaged, Turn::Unknown),
        ("free", Unit::Dead, Turn::Free),
        ("later", Unit::Dead, Turn::Later),
        ("spent", Unit::Dead, Turn::Spent),
        ("unknown", Unit::Unknown, Turn::Unknown),
        ("", Unit::Unknown, Turn::Unknown),
    ] {
        let mut says = Says(Some((0, word)), String::new());
        assert_eq!(shared::unit(&mut says, Service::Web), unit, "{word}");
        assert_eq!(says.1, "web");
        let asked = shared::turn(&mut says, Service::CodeIndex, Unit::Hung);
        assert_eq!((asked, says.1.as_str()), (turn, "index --hung"), "{word}");
    }
    for (answer, result) in [
        (Some((0, "submitted\n")), RequestResult::Submitted),
        (Some((0, "refused\n")), RequestResult::Refused),
        (Some((0, "failed\n")), RequestResult::Failed),
        (Some((1, "submitted\n")), RequestResult::Failed),
        (None, RequestResult::Failed),
    ] {
        let mut says = Says(answer, String::new());
        let asked = shared::restart(&mut says, Service::Chat, Unit::Dead, "w-1");
        assert_eq!((asked, says.1.as_str()), (result, "chat --restart w-1"));
    }
    let mut says = Says(Some((0, "free")), String::new());
    assert_eq!(shared::unit(&mut says, Service::Signal), Unit::Unknown);
    assert_eq!(says.1, "", "Signal is not the account's service");
    assert_eq!(
        shared::command("/r/ragon-node-monitor", 1000, 100, "/home/u".as_ref()).join(" "),
        "/usr/bin/setpriv --reuid=1000 --regid=100 --clear-groups -- /usr/bin/env -i \
         HOME=/home/u PATH=/usr/bin:/bin /r/ragon-node-monitor watchdog-repair"
    );
}

/// The web server hangs and a bridge dies with it. Until the hang is proven the web server reads as
/// starting; that must not end the ladder before its first step.
#[test]
fn a_bridge_that_dies_before_the_web_servers_hang_is_proven_waits_and_both_come_back() {
    for platform in PLATFORMS {
        let bench = Bench::new(platform);
        let set = |service, unit| {
            let mut computer = bench.computer.borrow_mut();
            computer.units.insert(index(service), unit);
        };
        set(Service::Web, Unit::Starting);
        set(Service::Chat, Unit::Dead);
        assert_eq!(bench.run(60), Outcome::Waiting);
        assert!(bench.calls().is_empty());
        set(Service::Web, Unit::Hung);
        bench.run(60);
        let name = |service| manifest::identity(platform, service).name;
        assert_eq!(
            bench.calls(),
            [
                format!("restart {}", name(Service::Web)),
                format!("restart {}", name(Service::Chat)),
            ]
        );
    }
}

/// One that never finishes starting holds nobody back for good: the alert comes.
#[test]
fn a_dead_bridge_waits_for_a_starting_web_server_only_for_a_time() {
    for platform in PLATFORMS {
        let bench = Bench::new(platform);
        {
            let mut computer = bench.computer.borrow_mut();
            computer.units.insert(index(Service::Web), Unit::Starting);
            computer.units.insert(index(Service::Chat), Unit::Dead);
        }
        assert_eq!(bench.run(60), Outcome::Waiting);
        assert_eq!(bench.run(600), Outcome::AlertOnly);
        assert!(bench.calls().is_empty());
    }
}

#[cfg(unix)]
mod caches {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::path::Path;

    const CACHE: &str = ".cache/dreamference/tmp";
    /// What must be there after every step, byte for byte.
    const KEPT: [&str; 7] = [
        ".cache/dreamference/tensorizer/model/weights.bin",
        ".cache/dreamference/tmp-notes",
        ".cache/huggingface/hub/weights.bin",
        ".local/share/dreamference/accounts/users.db",
        ".local/state/dreamference/repair.json",
        ".ragon/config.toml",
        "project/src/main.rs",
    ];

    fn write(home: &Path, name: &str, bytes: usize) {
        let path = home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7; bytes]).unwrap();
    }

    fn home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        for name in KEPT {
            write(home.path(), name, 100);
        }
        home
    }

    fn assert_kept(home: &Path) {
        for name in KEPT {
            assert_eq!(fs::read(home.join(name)).unwrap(), [7; 100], "{name}");
        }
    }

    /// A small volume that is full from this many bytes in the cache on.
    fn full(home: &Path) -> bool {
        fn bytes(folder: &Path) -> u64 {
            let entries = fs::read_dir(folder).into_iter().flatten().flatten();
            entries
                .map(|entry| match entry.metadata().unwrap() {
                    data if data.is_dir() => bytes(&entry.path()),
                    data => data.len(),
                })
                .sum()
        }
        bytes(&home.join(CACHE)) >= 1_000_000
    }

    fn step(bench: &Bench, home: &Path) -> Outcome {
        {
            let mut computer = bench.computer.borrow_mut();
            home.clone_into(&mut computer.home);
            computer.account = fs::metadata(home).unwrap().uid();
            computer.disk = if full(home) {
                Readiness::Failed
            } else {
                Readiness::Passing
            };
        }
        bench.tick(enabled())
    }

    #[test]
    fn a_full_volume_is_freed_from_the_listed_cache_only() {
        let home = home();
        for name in ["a.bin", "deep/er/b.bin", "deep/c.bin"] {
            write(home.path(), &format!("{CACHE}/{name}"), 400_000);
        }
        // More names than one round reads.
        for name in 0..1500 {
            write(home.path(), &format!("{CACHE}/many/{name}"), 1);
        }
        let bench = Bench::new(Platform::Linux);
        assert_eq!(
            step(&bench, home.path()),
            Outcome::Requested(Action::ReclaimCaches, RequestResult::Submitted)
        );
        assert!(!full(home.path()));
        assert_eq!(fs::read_dir(home.path().join(CACHE)).unwrap().count(), 0);
        assert_kept(home.path());
        bench.computer.borrow_mut().now += 60;
        assert_eq!(step(&bench, home.path()), Outcome::Healthy);
        assert!(bench.calls().is_empty(), "no service was restarted for it");
    }

    #[test]
    fn links_inside_the_cache_lead_nowhere() {
        let home = home();
        write(home.path(), &format!("{CACHE}/own.bin"), 1_000_000);
        let cache = home.path().join(CACHE);
        symlink(home.path().join("project"), cache.join("project")).unwrap();
        symlink(home.path().join(KEPT[3]), cache.join("users.db")).unwrap();
        fs::hard_link(home.path().join(KEPT[2]), cache.join("weights.bin")).unwrap();
        let account = fs::metadata(home.path()).unwrap().uid();
        let done = reclaim::run(home.path(), account);
        assert_eq!((done.files, done.left), (1, true));
        assert!(done.bytes >= 1_000_000);
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 3);
        assert_kept(home.path());
    }

    /// The account can swap its own folders for links at any time.
    #[test]
    fn a_cache_that_is_a_link_or_another_accounts_is_skipped() {
        for link in [CACHE, ".cache/dreamference", ".cache"] {
            let home = home();
            let other = tempfile::tempdir().unwrap();
            let rest = CACHE.strip_prefix(link).unwrap().trim_start_matches('/');
            write(&other.path().join(rest), "victim", 100);
            let path = home.path().join(link);
            if path.exists() {
                fs::rename(&path, home.path().join("moved")).unwrap();
            }
            symlink(other.path(), &path).unwrap();
            let account = fs::metadata(home.path()).unwrap().uid();
            assert!(!reclaim::possible(home.path(), account), "{link}");
            assert_eq!(reclaim::run(home.path(), account).files, 0);
            assert!(other.path().join(rest).join("victim").exists());
        }
        let home = home();
        write(home.path(), &format!("{CACHE}/a"), 100);
        let stranger = fs::metadata(home.path()).unwrap().uid() + 1;
        assert!(!reclaim::possible(home.path(), stranger));
        assert_eq!(reclaim::run(home.path(), stranger).files, 0);
        assert!(home.path().join(CACHE).join("a").exists());
    }

    #[test]
    fn without_a_listed_cache_a_full_disk_is_an_alert() {
        for (platform, skip) in [
            (Platform::Linux, Skip::NoCache),
            (Platform::MacOs, Skip::NoCache),
            (Platform::Windows, Skip::DeleteUnsafe),
        ] {
            let home = home();
            let bench = Bench::new(platform);
            let mut computer = bench.computer.borrow_mut();
            home.path().clone_into(&mut computer.home);
            computer.account = fs::metadata(home.path()).unwrap().uid();
            computer.disk = Readiness::Failed;
            drop(computer);
            assert_eq!(bench.run(600), Outcome::AlertOnly);
            assert_eq!(bench.report().skipped, [(Step::Reclaim, skip)]);
            assert!(bench.calls().is_empty());
            assert_kept(home.path());
        }
    }
}

fn reboots(bench: &Bench) -> usize {
    bench
        .calls()
        .iter()
        .filter(|call| *call == "SoftwareReboot")
        .count()
}

#[test]
fn a_service_that_no_softer_step_brings_back_restarts_the_computer_once() {
    let bench = Bench::new(Platform::Linux);
    bench.computer.borrow_mut().quiet_boot = true;
    bench.fail(Service::Web, Unit::Dead);
    assert_eq!(bench.run(3600), Outcome::AlertOnly);
    let calls = bench.calls();
    assert_eq!(
        calls.last().map(String::as_str),
        Some("SoftwareReboot"),
        "{calls:?}"
    );
    assert!(calls[0].starts_with("restart "), "{calls:?}");

    // The failed service persists after boot. The durable reservation must still be spent.
    bench.computer.borrow_mut().boot = 2;
    assert_eq!(bench.run(3600), Outcome::AlertOnly);
    assert_eq!(reboots(&bench), 1);
}

#[test]
fn the_computer_is_never_restarted_where_a_model_would_start_with_it() {
    let bench = Bench::new(Platform::Linux);
    bench.fail(Service::Web, Unit::Dead);
    assert_eq!(bench.run(3600), Outcome::AlertOnly);
    assert_eq!(reboots(&bench), 0);
    let skipped = bench.report().skipped;
    assert!(
        skipped.contains(&(Step::Reboot, Skip::ModelAtBoot)),
        "{skipped:?}"
    );
}

#[test]
fn the_computer_is_not_restarted_past_a_softer_step_that_was_not_tried() {
    let bench = Bench::new(Platform::Linux);
    bench.fail(Service::Web, Unit::Dead);
    let mut computer = bench.computer.borrow_mut();
    computer.quiet_boot = true;
    computer.turns.insert(index(Service::Web), Turn::Unknown);
    drop(computer);
    assert_eq!(bench.run(3600), Outcome::AlertOnly);
    assert!(bench.calls().is_empty());

    let bench = Bench::new(Platform::Linux);
    bench.fail(Service::Web, Unit::Dead);
    let mut computer = bench.computer.borrow_mut();
    computer.quiet_boot = true;
    computer.disk = Readiness::Failed;
    drop(computer);
    bench.run(3600);
    assert_eq!(reboots(&bench), 0);
}

#[test]
fn a_restart_of_the_computer_looks_again() {
    let bench = Bench::new(Platform::Linux);
    let request = || ServiceManager::request(&mut &bench.repairs, Action::SoftwareReboot);
    bench.computer.borrow_mut().quiet_boot = true;
    // Nothing is failed any more.
    assert_eq!(request(), RequestResult::Refused);
    bench.fail(Service::Web, Unit::Dead);
    bench.computer.borrow_mut().quiet_boot = false;
    assert_eq!(request(), RequestResult::Refused);
    assert!(bench.calls().is_empty());
}
