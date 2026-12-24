use super::*;
use std::collections::{BTreeMap, BTreeSet};

const PROGRAMS: &str = r"C:\Program Files";
const CHAT: &str = r#""C:\Program Files\Ragon\current\bin\ragon.exe" chat serve"#;
const WEB: &str = r#""C:\Program Files\Ragon\current\bin\ragon.exe" web serve --port 3100"#;

/// A service manager that says what the test wrote down and notes what it is asked to do.
#[derive(Default)]
struct Recorded {
    services: BTreeMap<String, Shown>,
    open: BTreeSet<String>,
    restarted: Vec<String>,
    fails: bool,
    deaf: bool,
}

impl System for Recorded {
    fn show(&mut self, name: &str) -> Option<Option<Shown>> {
        (!self.deaf).then(|| self.services.get(name).cloned())
    }

    fn restart(&mut self, name: &str, limit: Duration) -> bool {
        assert_eq!(limit, RESTART);
        self.restarted.push(name.to_owned());
        !self.fails
    }

    fn is_protected(&self, program: &Path) -> bool {
        !self.open.contains(program.to_str().unwrap())
    }

    fn programs(&self) -> &str {
        PROGRAMS
    }
}

/// As Windows Server 2025 has a service with this last end.
fn shown(command: &str, state: State, exit: u32, process: u32) -> Shown {
    Shown {
        command: command.to_owned(),
        automatic: true,
        alone: true,
        state,
        exit,
        process,
    }
}

fn running(command: &str) -> Shown {
    shown(command, State::Running, 0, 71)
}

fn chat(shown: Shown) -> Services<Recorded> {
    let mut services = Services::new(Recorded::default());
    set(&mut services, shown);
    services
}

fn set(services: &mut Services<Recorded>, shown: Shown) {
    let all = &mut services.system.services;
    all.insert("ragon-chat".to_owned(), shown);
}

fn after(start: Instant, seconds: u64) -> Instant {
    start + Duration::from_secs(seconds)
}

#[test]
fn a_killed_service_is_dead_after_a_minute_and_a_stopped_one_is_off() {
    let start = Instant::now();
    for (state, exit, process, unit) in [
        (State::Running, 0, 71, Unit::Passing),
        // Killed, and ended with an error of its own.
        (State::Stopped, 1067, 0, Unit::Dead),
        (State::Stopped, 1066, 0, Unit::Dead),
        (State::Starting, 0, 71, Unit::Dead),
        // Stopped by its owner, and never started since the computer was.
        (State::Stopped, 0, 0, Unit::Off),
        (State::Stopped, 1077, 0, Unit::Off),
        (State::Paused, 0, 71, Unit::Off),
        (State::Stopping, 0, 71, Unit::Starting),
    ] {
        let mut services = chat(shown(CHAT, state, exit, process));
        let first = services.unit(Service::Chat, start);
        assert_eq!(first == unit, unit != Unit::Dead, "{state:?} {exit}");
        services.unit(Service::Chat, after(start, 59));
        assert_eq!(
            services.unit(Service::Chat, after(start, 60)),
            unit,
            "{state:?} {exit}"
        );
    }
}

#[test]
fn a_service_that_windows_starts_again_and_again_is_dead_after_a_minute() {
    let start = Instant::now();
    let mut services = chat(running(CHAT));
    assert_eq!(services.unit(Service::Chat, start), Unit::Passing);
    for second in 1..=60 {
        set(
            &mut services,
            if second % 5 == 0 {
                shown(CHAT, State::Running, 0, 100 + second)
            } else {
                shown(CHAT, State::Stopped, 1067, 0)
            },
        );
        let unit = services.unit(Service::Chat, after(start, second.into()));
        assert_eq!(unit, Unit::Starting, "{second}");
    }
    set(&mut services, shown(CHAT, State::Stopped, 1067, 0));
    assert_eq!(services.unit(Service::Chat, after(start, 61)), Unit::Dead);
    // One process that lives on is the end of it.
    set(&mut services, running(CHAT));
    let mut at = |second| services.unit(Service::Chat, after(start, second));
    assert_eq!(
        [at(62), at(91), at(92)],
        [Unit::Starting, Unit::Starting, Unit::Passing]
    );
}

#[test]
fn a_service_that_failed_between_two_looks_starts_its_time_again() {
    let start = Instant::now();
    let mut services = chat(shown(CHAT, State::Stopped, 1067, 0));
    assert_eq!(services.unit(Service::Chat, start), Unit::Starting);
    let mut look = |process, second| {
        set(&mut services, shown(CHAT, State::Running, 0, process));
        services.unit(Service::Chat, after(start, second))
    };
    assert_eq!([look(7, 1), look(7, 20)], [Unit::Starting; 2]);
    // Another process: the service manager started it again, and nobody saw it down.
    assert_eq!([look(8, 25), look(8, 54)], [Unit::Starting; 2]);
    assert_eq!(look(8, 55), Unit::Passing);
}

#[test]
fn a_service_that_is_not_there_or_not_switched_on_is_off() {
    let now = Instant::now();
    let mut services = chat(Shown {
        automatic: false,
        ..shown(CHAT, State::Stopped, 1067, 0)
    });
    assert_eq!(services.unit(Service::Chat, now), Unit::Off);
    assert_eq!(services.unit(Service::Signal, now), Unit::Off);
    services.system.deaf = true;
    assert_eq!(services.unit(Service::Chat, now), Unit::Unknown);
}

#[test]
fn a_service_that_ragon_did_not_install_in_this_form_is_left_alone() {
    let now = Instant::now();
    for command in [
        r"C:\Program Files\Ragon\current\bin\ragon.exe chat serve",
        r#""C:\Users\user\Ragon\current\bin\ragon.exe" chat serve"#,
        r#""C:\Program Files\Ragon\current\bin\ragon.exe" web serve"#,
        r#""C:\Program Files\Ragon\current\bin\ragon.exe" chat"#,
        r#""C:\Program Files\Ragon\current\bin\ragon.exe""#,
        r#""C:\Program Files\Ragon\current\bin\ragon.exe" chat "serve"#,
        r#""C:\Program Files\Ragon\current\bin\ragon.exe"chat serve"#,
        r#""C:\Program Files\Ragon\current\bin\..\..\ragon.exe" chat serve"#,
        r#"cmd.exe /c "C:\Program Files\Ragon\current\bin\ragon.exe" chat serve"#,
        "",
    ] {
        let mut services = chat(running(command));
        assert_eq!(
            services.unit(Service::Chat, now),
            Unit::Unmanaged,
            "{command}"
        );
    }
    let mut services = chat(Shown {
        alone: false,
        ..running(CHAT)
    });
    assert_eq!(services.unit(Service::Chat, now), Unit::Unmanaged);
    // An ordinary account could have put another program there.
    let mut services = chat(running(CHAT));
    let program = format!(r"{PROGRAMS}\Ragon\current\bin\ragon.exe");
    services.system.open.insert(program);
    assert_eq!(services.unit(Service::Chat, now), Unit::Unmanaged);
}

#[test]
fn a_service_behind_the_guard_of_an_update_is_still_ragons() {
    let now = Instant::now();
    let rescue = r"C:\Program Files\Ragon-Generations\ragon-rescue.exe";
    let guarded = |name| format!(r#""{rescue}" --start={name} -- {CHAT}"#);
    let mut services = chat(running(&guarded("ragon-chat")));
    assert_eq!(services.unit(Service::Chat, now), Unit::Passing);
    services.system.open.insert(rescue.to_owned());
    assert_eq!(services.unit(Service::Chat, now), Unit::Unmanaged);
    let mut services = chat(running(&guarded("ragon-web")));
    assert_eq!(services.unit(Service::Chat, now), Unit::Unmanaged);
}

#[test]
fn the_web_servers_port_is_in_its_own_command() {
    let port = |line: &str| web_port(&own(Service::Web, line, PROGRAMS).unwrap().1);
    assert_eq!(port(WEB), Some(3100));
    assert_eq!(port(&WEB.replace("3100", "8080")), Some(8080));
    assert_eq!(port(&WEB.replace(" --port 3100", "")), Some(WEB_PORT));
    assert_eq!(port(&WEB.replace("3100", "many")), None);
}

#[test]
fn a_dead_service_gets_one_restart_by_its_own_name() {
    let start = Instant::now();
    let mut services = chat(shown(CHAT, State::Stopped, 1067, 0));
    services.unit(Service::Chat, start);
    assert_eq!(services.turn(Service::Chat, start), Turn::Later);
    let dead = after(start, 60);
    assert_eq!(services.unit(Service::Chat, dead), Unit::Dead);
    assert_eq!(services.turn(Service::Chat, after(start, 75)), Turn::Free);
    assert_eq!(services.restart(Service::Chat), RequestResult::Submitted);
    assert_eq!(services.system.restarted, ["ragon-chat"]);
    assert_eq!(services.turn(Service::Chat, after(start, 76)), Turn::Spent);
    // What came up with the restart is well at once.
    set(&mut services, running(CHAT));
    assert_eq!(
        services.unit(Service::Chat, after(start, 77)),
        Unit::Passing
    );
    services.system.fails = true;
    assert_eq!(services.restart(Service::Signal), RequestResult::Failed);
}
