use super::*;
use std::cell::RefCell;
use std::rc::Rc;

fn text(line: &str) -> String {
    format!("ExecStart={{ path=/h/ragon ; argv[]=/h/ragon {line} ; ignore_errors=no ; pid=1 }}\n")
}

#[test]
fn only_ragons_own_web_command_names_a_port_to_ask() {
    for (line, port) in [
        ("web serve", Some(3100)),
        ("web serve --lan", Some(3100)),
        ("web serve --lan --port 3105", Some(3105)),
        ("web serve --port", None),
        ("web serve --port x", None),
        ("chat serve", None),
    ] {
        assert_eq!(web_port(&text(line)), port, "{line}");
    }
    assert_eq!(web_port(&text("web serve").repeat(2)), None);
    assert_eq!(web_port("ExecStart=\n"), None);
    for (guard, port) in [
        ("--start=user.ragon-web.service --", Some(3105)),
        ("--start=user.ragon-chat.service --", None),
        ("--start=user.ragon-web.service", None),
    ] {
        let rescue = "/usr/local/lib/ragon-generations/ragon-rescue";
        let line = format!(
            "ExecStart={{ path={rescue} ; argv[]={rescue} {guard} /opt/r/bin/ragon web serve --port 3105 ; x }}\n"
        );
        assert_eq!(web_port(&line), port, "{guard}");
    }
}

#[test]
fn an_updates_lock_is_seen_and_another_files_is_not() {
    let locks = "1: FLOCK  ADVISORY  WRITE 12 08:02:345 0 EOF\n\
                 2: POSIX  ADVISORY  WRITE 13 08:02:346 0 EOF\n\
                 3: FLOCK  ADVISORY  READ 14 08:02:347 0 EOF\n";
    assert!(is_locked(locks, Some("08:02"), 345));
    assert!(is_locked(locks, None, 345));
    for free in [346, 347, 34, 2, 0] {
        assert!(!is_locked(locks, Some("08:02"), free), "{free}");
    }
}

#[test]
fn a_look_does_not_disturb_the_update_and_sees_its_lock() {
    let home = tempfile::tempdir().unwrap();
    let programs = home.path().join(PROGRAMS);
    fs::create_dir_all(&programs).unwrap();
    let computer = Linux::new(home.path().to_owned());
    let lock = fs::File::create(programs.join(".install.lock")).unwrap();
    assert_eq!(computer.updating(), Some(false));
    // Without it a lock on any file system would pass for this one.
    assert!(mount_device(&programs.join(".install.lock")).is_some());
    lock.lock().unwrap();
    assert_eq!(computer.updating(), Some(true));
}

#[test]
fn signal_is_repaired_only_as_ragon_installed_it() {
    let own = [
        ("LoadState", "loaded"),
        ("ActiveState", "failed"),
        ("UnitFileState", "enabled"),
        ("FragmentPath", SIGNAL_FILE),
        ("DropInPaths", ""),
        (
            "ExecStart",
            "{ path=/usr/local/lib/ragon/ragon-signal ; argv[]=/usr/local/lib/ragon/ragon-signal \
             serve --state /var/lib/ragon-signal ; ignore_errors=no }",
        ),
    ];
    let with = |key: &str, value: &str| {
        let mut shown: BTreeMap<_, _> = own
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        shown.insert(key.to_owned(), value.to_owned());
        signal_unit(&shown)
    };
    assert_eq!(with("LoadState", "loaded"), Unit::Dead);
    assert_eq!(with("ActiveState", "active"), Unit::Passing);
    assert_eq!(with("ActiveState", "activating"), Unit::Starting);
    assert_eq!(with("ActiveState", "inactive"), Unit::Off);
    assert_eq!(with("UnitFileState", "disabled"), Unit::Off);
    assert_eq!(with("LoadState", "not-found"), Unit::Off);
    for (key, value) in [
        ("FragmentPath", "/run/systemd/system/ragon-signal.service"),
        (
            "DropInPaths",
            "/etc/systemd/system/ragon-signal.service.d/a.conf",
        ),
        ("ExecStart", "{ path=/bin/sh ; argv[]=/bin/sh serve ; }"),
    ] {
        assert_eq!(with(key, value), Unit::Unmanaged, "{key}");
    }
    assert_eq!(signal_unit(&BTreeMap::new()), Unit::Off);
}

#[test]
fn pressure_is_low_only_below_both_limits() {
    let said = |ten: &str, sixty: &str| {
        low_pressure(&format!(
            "some avg10=90.00 avg60=90.00 avg300=0.00 total=1\n\
             full avg10={ten} avg60={sixty} avg300=0.00 total=1\n"
        ))
    };
    assert_eq!(said("0.00", "0.00"), Some(true));
    assert_eq!(said("5.00", "0.00"), Some(false));
    assert_eq!(said("0.00", "5.00"), Some(false));
    assert_eq!(said("x", "0.00"), None);
    assert_eq!(low_pressure(""), None);
}

#[test]
fn a_service_that_systemd_starts_again_and_again_is_dead_after_a_minute() {
    let start = Instant::now();
    let shown = |state: &str, sub: &str, process: u32| {
        properties(&format!(
            "ActiveState={state}\nSubState={sub}\nMainPID={process}\n"
        ))
    };
    let mut failing = Failing::default();
    let mut look = |unit, state: &str, sub: &str, process, seconds| {
        let now = start + Duration::from_secs(seconds);
        steady(unit, &shown(state, sub, process), &mut failing, now)
    };
    // Every third look finds none.
    let units: Vec<_> = (0..15_u32)
        .map(|index| {
            let seconds = u64::from(index) * 5;
            if index % 3 == 2 {
                look(Unit::Starting, "activating", "auto-restart", 0, seconds)
            } else {
                look(Unit::Passing, "active", "running", 100 + index, seconds)
            }
        })
        .collect();
    assert_eq!(units[..2], [Unit::Passing; 2]);
    assert_eq!(units[2..14], [Unit::Starting; 12]);
    assert_eq!(units[14], Unit::Dead);
    // Its owner stops it.
    assert_eq!(look(Unit::Off, "inactive", "dead", 0, 75), Unit::Off);
    assert_eq!(
        look(Unit::Passing, "active", "running", 7, 78),
        Unit::Passing
    );
    // A start may take its time, and an answer without a number proves nothing.
    for seconds in (80..200).step_by(5) {
        let unit = look(Unit::Starting, "activating", "start", 8, seconds);
        assert_eq!(unit, Unit::Starting);
    }
    assert_eq!(
        look(Unit::Passing, "active", "running", 0, 200),
        Unit::Passing
    );
    assert_eq!(look(Unit::Passing, "", "", 0, 205), Unit::Passing);
}

#[test]
fn a_lock_on_another_device_is_not_the_updates_and_a_missed_read_is_repeated() {
    let list = |device| format!("1: FLOCK  ADVISORY  WRITE 12 {device}:345 0 EOF\n");
    let files = [(Some("08:02".to_owned()), 345)];
    assert_eq!(lock_seen(&files, || Some(list("08:03"))), Some(false));
    let mut reads = [String::new(), list("08:02")].into_iter();
    assert_eq!(lock_seen(&files, || reads.next()), Some(true));
    assert_eq!(lock_seen(&files, || None), None);
}

#[test]
fn a_boot_loads_no_model_only_when_no_container_starts_by_itself() {
    let quiet = |list: Option<(i32, &str)>, inspect: Option<(i32, &str)>| {
        no_container_starts_itself([true, true], &mut |line| {
            let answer = match line[1].as_str() {
                "is-active" => Some((0, "active\n")),
                "ps" => list,
                _ => inspect,
            };
            answer.map(|(code, text)| (code, text.to_owned()))
        })
    };
    let two = Some((0, "aaa\nbbb\n"));
    assert!(quiet(Some((0, "")), None));
    assert!(quiet(two, Some((0, "no \n \n"))));
    for started in [
        "no \nunless-stopped \n",
        "no \nalways \n",
        "no unless-stopped\nno \n",
    ] {
        assert!(!quiet(two, Some((0, started))), "{started}");
    }
    // No answer, a failed one and a short one prove nothing.
    assert!(!quiet(None, None));
    assert!(!quiet(Some((1, "")), None));
    assert!(!quiet(two, None));
    assert!(!quiet(two, Some((0, "no \n"))));
    let mut unasked = |_: &[String]| -> Option<(i32, String)> { panic!("nothing to ask") };
    assert!(no_container_starts_itself([false, false], &mut unasked));
    assert!(!no_container_starts_itself([false, true], &mut unasked));
}

#[test]
fn docker_is_asked_only_while_its_service_runs() {
    for state in [
        None,
        Some((3, "inactive\n")),
        Some((3, "failed\n")),
        Some((3, "activating\n")),
        Some((0, "reloading\n")),
        Some((4, "unknown\n")),
    ] {
        let mut asked = Vec::new();
        let quiet = no_container_starts_itself([true, true], &mut |line| {
            asked.push(line.join(" "));
            // Docker's program would start the service through its socket, and then answer.
            if line[0] == DOCKER {
                return Some((0, String::new()));
            }
            state.map(|(code, text)| (code, text.to_owned()))
        });
        assert!(!quiet, "{state:?}");
        assert_eq!(
            asked,
            ["/usr/bin/systemctl is-active docker.service"],
            "{state:?}"
        );
    }
}

#[test]
#[ignore = "bug #164"]
fn a_docker_that_stops_after_the_look_at_its_service_is_not_started_again() {
    let mut asked = Vec::new();
    no_container_starts_itself([true, true], &mut |line| {
        asked.push(line.join(" "));
        // The service ends right after this answer. Its socket stays and starts it for any client.
        (line[1] == "is-active").then(|| (0, "active\n".to_owned()))
    });
    assert!(!asked.iter().any(|line| line.starts_with(DOCKER)), "{asked:?}");
}

#[test]
fn the_computer_is_restarted_by_one_fixed_command_and_only_while_it_may_be() {
    let home = tempfile::tempdir().unwrap();
    let programs = home.path().join(PROGRAMS);
    let settings = home.path().join(".config/dreamference");
    fs::create_dir_all(&programs).unwrap();
    fs::create_dir_all(&settings).unwrap();
    let switch = |on: bool| {
        let text = format!("[features]\nprimary_watchdog = {on}\n");
        fs::write(settings.join("config.toml"), text).unwrap();
    };
    let asked = Rc::new(RefCell::new(Vec::new()));
    let answer = Rc::new(RefCell::new(Some((0, String::new()))));
    let mut computer = Linux::new(home.path().to_owned());
    computer.run = Box::new({
        let (asked, answer) = (Rc::clone(&asked), Rc::clone(&answer));
        move |line: &[String], _| {
            asked.borrow_mut().push(line.join(" "));
            answer.borrow().clone()
        }
    });
    let reboot = Action::SoftwareReboot;

    switch(false);
    assert_eq!(computer.escalate(reboot), RequestResult::Refused);
    switch(true);
    let advertise = settings.join("node-advertise.json");
    fs::write(&advertise, r#"{"primary": "another"}"#).unwrap();
    assert_eq!(computer.escalate(reboot), RequestResult::Refused);
    fs::remove_file(&advertise).unwrap();
    let lock = fs::File::create(programs.join(".install.lock")).unwrap();
    lock.lock().unwrap();
    assert_eq!(computer.escalate(reboot), RequestResult::Refused);
    lock.unlock().unwrap();
    for other in [
        Action::RestartGroup,
        Action::Rollback {
            update_generation: 1,
        },
    ] {
        assert_eq!(computer.escalate(other), RequestResult::Refused);
    }
    assert!(asked.borrow().is_empty());

    assert_eq!(computer.escalate(reboot), RequestResult::Submitted);
    assert_eq!(asked.take(), ["/usr/bin/systemctl reboot"]);
    for failed in [Some((1, String::new())), None] {
        answer.replace(failed);
        assert_eq!(computer.escalate(reboot), RequestResult::Failed);
    }
}
