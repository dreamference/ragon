use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// As macOS 12.3 and 27.0 print it; the differences are in the cases.
fn printed(label: &str, words: &[&str], state: &str, rest: &str) -> String {
    let arguments: String = words.iter().map(|word| format!("\t\t{word}\n")).collect();
    let program = words[0];
    format!(
        "system/{label} = {{\n\tactive count = 1\n\tpath = {DAEMONS}/{label}.plist\n\
         \ttype = LaunchDaemon\n\tstate = {state}\n\n\tprogram = {program}\n\
         \targuments = {{\n{arguments}\t}}\n\n\
         \tdefault environment = {{\n\t\tPATH => /usr/bin:/bin:/usr/sbin:/sbin\n\t}}\n\n\
         \tdomain = system\n\tminimum runtime = 10\n{rest}\n\
         \tsemaphores = {{\n\t\tsuccessful exit => 0\n\t\tstate = running\n\t}}\n\n\
         \tproperties = runatload | inferred program\n}}\n"
    )
}

const WEB: &str = "ai.dreamference.ragon-web";
const CHAT: &str = "ai.dreamference.ragon-chat";
const OWN: [&str; 3] = ["/usr/local/lib/ragon/ragon", "web", "serve"];
const OWN_CHAT: [&str; 3] = ["/usr/local/lib/ragon/ragon", "chat", "serve"];
const HOME: &str = "/Users/user";

/// A launchd that says what the test wrote down and notes what it is asked to do.
#[derive(Default)]
struct Recorded {
    jobs: BTreeMap<String, String>,
    disabled: String,
    not_roots: BTreeSet<String>,
    files: BTreeSet<String>,
    asked: Vec<String>,
    deaf: bool,
}

impl System for Recorded {
    fn run(&mut self, command: &[&str], _limit: Duration) -> Option<(i32, String)> {
        assert_eq!(command[0], "/bin/launchctl");
        if self.deaf {
            return None;
        }
        match command[1..] {
            ["print", target] => Some(self.jobs.get(target).map_or_else(
                || (113, "Bad request.\n".to_owned()),
                |text| (0, text.clone()),
            )),
            ["print-disabled", "system"] => Some((
                0,
                format!(
                    "disabled services = {{\n\t\"com.apple.ftpd\" => disabled\n{}}}\n",
                    self.disabled
                ),
            )),
            _ => {
                self.asked.push(command.join(" "));
                Some((0, String::new()))
            }
        }
    }

    fn is_roots(&self, file: &Path) -> bool {
        !self.not_roots.contains(file.to_str().unwrap())
    }

    fn exists(&self, file: &Path) -> bool {
        self.files.contains(file.to_str().unwrap())
    }
}

fn with(label: &str, text: String) -> Services<Recorded> {
    let mut services = Services::new(Recorded::default());
    let jobs = &mut services.system.jobs;
    jobs.insert(format!("system/{label}"), text);
    services
}

fn chat(state: &str, rest: &str) -> Services<Recorded> {
    with(CHAT, printed(CHAT, &OWN_CHAT, state, rest))
}

fn look(services: &mut Services<Recorded>, service: Service, now: Instant) -> Unit {
    services.look(Path::new(HOME), service, now).0
}

const RUNNING: &str = "\truns = 1\n\tpid = 71\n\tlast exit code = (never exited)\n";

#[test]
fn a_service_is_read_as_launchd_has_it() {
    for (state, rest, unit) in [
        ("running", RUNNING, Unit::Passing),
        (
            "not running",
            "\truns = 2\n\tlast exit code = 3\n",
            Unit::Dead,
        ),
        (
            "not running",
            "\truns = 1\n\tlast terminating signal = Killed: 9\n",
            Unit::Dead,
        ),
        // It ended well, was stopped by its owner, or was never asked for.
        (
            "not running",
            "\truns = 1\n\tlast exit code = 0\n",
            Unit::Off,
        ),
        (
            "not running",
            "\truns = 1\n\tlast terminating signal = Terminated: 15\n",
            Unit::Off,
        ),
        ("not running", "\truns = 0\n", Unit::Off),
        ("spawn scheduled", "\truns = 2\n", Unit::Starting),
        ("something new", RUNNING, Unit::Unknown),
    ] {
        let found = look(&mut chat(state, rest), Service::Chat, Instant::now());
        assert_eq!(found, unit, "{state} {rest}");
    }
}

#[test]
fn a_service_that_launchd_starts_again_and_again_is_dead_after_a_minute() {
    let start = Instant::now();
    let mut services = chat("spawn scheduled", "\truns = 2\n\tlast exit code = 3\n");
    let mut at = |state: &str, pid: u32, seconds| {
        let rest = format!("\truns = 3\n\tpid = {pid}\n");
        let rest = if state == "running" {
            &rest
        } else {
            "\truns = 3\n"
        };
        let text = printed(CHAT, &OWN_CHAT, state, rest);
        services.system.jobs.insert(format!("system/{CHAT}"), text);
        look(
            &mut services,
            Service::Chat,
            start + Duration::from_secs(seconds),
        )
    };
    assert_eq!(at("spawn scheduled", 0, 0), Unit::Starting);
    // A process that comes and goes in between proves nothing.
    assert_eq!(at("running", 80, 30), Unit::Starting);
    assert_eq!(at("spawn scheduled", 0, 59), Unit::Starting);
    assert_eq!(at("spawn scheduled", 0, 60), Unit::Dead);
    assert_eq!(at("running", 81, 65), Unit::Starting);
    // Another process than the one before: its time counts from now.
    assert_eq!(at("running", 82, 100), Unit::Starting);
    assert_eq!(at("running", 82, 129), Unit::Starting);
    assert_eq!(at("running", 82, 130), Unit::Passing);
    assert_eq!(at("spawn scheduled", 0, 140), Unit::Starting);
}

#[test]
fn a_service_that_always_runs_as_another_process_is_restarted_once() {
    let start = Instant::now();
    let at = |seconds: u32| start + Duration::from_secs(seconds.into());
    let mut services = chat("running", RUNNING);
    let look = |services: &mut Services<Recorded>, seconds: u32| {
        let rest = format!("\truns = {seconds}\n\tpid = {}\n", 100 + seconds);
        let text = printed(CHAT, &OWN_CHAT, "running", &rest);
        services.system.jobs.insert(format!("system/{CHAT}"), text);
        services.unit(Path::new(HOME), Service::Chat, at(seconds))
    };
    let units: Vec<_> = (0..=80)
        .step_by(5)
        .map(|at| look(&mut services, at))
        .collect();
    assert_eq!(units[..2], [Unit::Passing; 2]);
    assert_eq!(units[2..13], [Unit::Starting; 11]);
    assert_eq!(units[13..], [Unit::Dead; 4]);
    assert_eq!(services.turn(Service::Chat, at(80)), Turn::Free);
    assert_eq!(services.restart(Service::Chat), RequestResult::Submitted);
    // It goes on, and gets no second restart.
    let units: Vec<_> = (85..=600)
        .step_by(5)
        .map(|at| look(&mut services, at))
        .collect();
    assert_eq!(units.last(), Some(&Unit::Dead));
    assert_eq!(services.turn(Service::Chat, at(600)), Turn::Spent);
    assert_eq!(services.system.asked.len(), 1);
}

#[test]
fn a_service_that_is_switched_off_or_not_there_is_off() {
    // macOS 12 says `true` and `false` where later ones say `disabled` and `enabled`.
    for (word, unit) in [
        ("disabled", Unit::Off),
        ("true", Unit::Off),
        ("enabled", Unit::Dead),
        ("false", Unit::Dead),
        ("maybe", Unit::Unknown),
    ] {
        let mut services = chat("not running", "\truns = 1\n\tlast exit code = 1\n");
        services.system.disabled = format!("\t\"{CHAT}\" => {word}\n");
        let found = look(&mut services, Service::Chat, Instant::now());
        assert_eq!(found, unit, "{word}");
    }
    let mut services = Services::new(Recorded::default());
    for service in SERVICES {
        assert_eq!(look(&mut services, service, Instant::now()), Unit::Off);
    }
    services.system.deaf = true;
    assert_eq!(
        look(&mut services, Service::Web, Instant::now()),
        Unit::Unknown
    );
}

#[test]
fn a_service_that_ragon_did_not_install_in_this_form_is_left_alone() {
    let dead = "\truns = 1\n\tlast exit code = 1\n";
    let now = Instant::now();
    let read = |text: String| look(&mut with(CHAT, text), Service::Chat, now);
    let own = printed(CHAT, &OWN_CHAT, "not running", dead);
    assert_eq!(read(own.clone()), Unit::Dead);
    let changed = [
        own.replace(DAEMONS, "/Users/user/Library/LaunchAgents"),
        own.replace("program = /usr/local/lib/ragon/ragon", "program = /bin/sh"),
        printed(CHAT, &["/bin/sh", "chat", "serve"], "not running", dead),
        printed(CHAT, &OWN, "not running", dead),
        printed(CHAT, &OWN_CHAT[..2], "not running", dead),
        "system/x = {\n}\n".to_owned(),
    ];
    for text in changed {
        assert_eq!(read(text.clone()), Unit::Unmanaged, "{text}");
    }
    // A definition or a program that another account can change is not Ragon's alone.
    for file in [
        "/Library/LaunchDaemons/ai.dreamference.ragon-chat.plist",
        "/usr/local/lib/ragon/ragon",
    ] {
        let mut services = with(CHAT, own.clone());
        services.system.not_roots.insert(file.to_owned());
        assert_eq!(look(&mut services, Service::Chat, now), Unit::Unmanaged);
    }
    // The account's own web server, which `ragon web start` writes, runs in its login session.
    let mut services = Services::new(Recorded::default());
    let agent = format!("{HOME}/Library/LaunchAgents/{WEB}.plist");
    services.system.files.insert(agent);
    assert_eq!(look(&mut services, Service::Web, now), Unit::Unmanaged);
    assert_eq!(look(&mut services, Service::Chat, now), Unit::Off);
}

#[test]
fn a_service_behind_the_guard_of_an_update_is_still_ragons() {
    let guarded = |guard: &str| {
        let words = [&[RESCUE, guard, "--"], &OWN[..], &["--port", "3105"]].concat();
        let text = printed(WEB, &words, "running", RUNNING);
        with(WEB, text).look(Path::new(HOME), Service::Web, Instant::now())
    };
    assert_eq!(
        guarded("--start=ai.dreamference.ragon-web"),
        (Unit::Passing, Some(3105))
    );
    assert_eq!(
        guarded("--start=ai.dreamference.ragon-chat"),
        (Unit::Unmanaged, None)
    );
}

#[test]
fn the_web_servers_port_is_in_its_own_command() {
    for (options, port) in [
        (&[][..], Some(3100)),
        (&["--lan"], Some(3100)),
        (&["--lan", "--port", "3105"], Some(3105)),
        (&["--port"], None),
        (&["--port", "x"], None),
    ] {
        let text = printed(WEB, &[&OWN[..], options].concat(), "running", RUNNING);
        assert_eq!(Job::read(&text).web_port(), port, "{options:?}");
    }
}

#[test]
fn a_dead_service_gets_one_restart_by_its_own_name() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut services = chat("not running", "\truns = 1\n\tlast exit code = 1\n");
    let home = Path::new(HOME);
    assert_eq!(services.unit(home, Service::Chat, at(0)), Unit::Dead);
    assert_eq!(services.turn(Service::Chat, at(14)), Turn::Later);
    assert_eq!(services.turn(Service::Chat, at(15)), Turn::Free);
    assert_eq!(services.restart(Service::Chat), RequestResult::Submitted);
    assert_eq!(
        services.system.asked,
        ["/bin/launchctl kickstart -k system/ai.dreamference.ragon-chat"]
    );
    assert_eq!(services.unit(home, Service::Chat, at(20)), Unit::Dead);
    assert_eq!(services.turn(Service::Chat, at(60)), Turn::Spent);
    // The other services have their own.
    assert_eq!(services.turn(Service::Signal, at(60)), Turn::Later);
    services.system.deaf = true;
    assert_eq!(services.restart(Service::Chat), RequestResult::Failed);
}
