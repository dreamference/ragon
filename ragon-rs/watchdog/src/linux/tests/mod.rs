use super::*;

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
fn a_disk_is_full_below_fifteen_gibibytes_or_a_twentieth_of_a_small_one() {
    assert!(is_full(1000 * GIB, 15 * GIB - 1));
    assert!(!is_full(1000 * GIB, 15 * GIB));
    assert!(is_full(100, 4));
    assert!(!is_full(100, 5));
}

#[test]
fn an_updates_lock_is_seen_and_another_files_is_not() {
    let locks = "1: FLOCK  ADVISORY  WRITE 12 08:02:345 0 EOF\n\
                 2: POSIX  ADVISORY  WRITE 13 08:02:346 0 EOF\n\
                 3: FLOCK  ADVISORY  READ 14 08:02:347 0 EOF\n";
    assert!(is_locked(locks, 345));
    for free in [346, 347, 34, 2, 0] {
        assert!(!is_locked(locks, free), "{free}");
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
    lock.lock().unwrap();
    assert_eq!(computer.updating(), Some(true));
}

#[test]
fn a_model_is_wedged_only_while_work_waits_and_no_token_comes() {
    let said = |tokens: u32, running: u32, queued: u32| {
        format!(
            "# HELP x\nragon:generation_tokens_total{{a=\"1\"}} {tokens}\n\
             ragon:num_running_reqs {running}\nragon:num_queue_reqs {queued}\n"
        )
    };
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut model = Model::default();
    assert_eq!(model.note(&said(5, 1, 0), at(0)), Readiness::Passing);
    assert_eq!(model.note(&said(5, 1, 0), at(59)), Readiness::Passing);
    assert_eq!(model.note(&said(5, 0, 1), at(60)), Readiness::Failed);
    assert_eq!(model.note(&said(6, 0, 1), at(61)), Readiness::Passing);
    // Idle is well, however long it lasts, and the time before the next request does not count.
    assert_eq!(model.note(&said(6, 0, 0), at(500)), Readiness::Passing);
    assert_eq!(model.note(&said(6, 1, 0), at(505)), Readiness::Passing);
    assert_eq!(
        model.note("ragon:num_running_reqs 1\n", at(900)),
        Readiness::Unknown
    );
}

#[test]
fn signal_gets_one_try_after_a_wait_and_another_after_ten_good_minutes() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut signal = Signal::default();
    signal.note(Unit::Dead, at(0));
    assert_eq!(signal.turn(at(14)), Turn::Later);
    assert_eq!(signal.turn(at(15)), Turn::Free);
    signal.tried = true;
    signal.note(Unit::Passing, at(20));
    signal.note(Unit::Dead, at(619));
    assert_eq!(signal.turn(at(700)), Turn::Spent);
    signal.note(Unit::Passing, at(700));
    signal.note(Unit::Passing, at(1300));
    signal.note(Unit::Dead, at(1301));
    assert_eq!(signal.turn(at(1316)), Turn::Free);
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
fn a_child_has_a_deadline_and_a_bounded_answer() {
    let shell = |script: &str, limit| {
        let line = ["/bin/sh", "-c", script].map(str::to_owned);
        child::run(&line, Duration::from_millis(limit))
    };
    assert_eq!(
        shell("echo yes; exit 3", 5000),
        Some((3, "yes\n".to_owned()))
    );
    assert_eq!(shell("kill -9 $$", 5000), None);
    assert_eq!(shell("head -c 70000 /dev/zero", 5000), None);
    let start = Instant::now();
    // A program left behind holds the pipe, and one that never ends holds everything.
    assert_eq!(
        shell("sleep 20 & echo yes", 5000),
        Some((0, "yes\n".to_owned()))
    );
    assert_eq!(shell("sleep 20; echo late", 200), None);
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_silent_port_is_told_from_a_closed_one_and_from_any_answer() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let ask = |port| child::get(port, "/healthz", 1, Duration::from_millis(300));
    // Never accepted, as from a process that stands still.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    assert_eq!(ask(silent.local_addr().unwrap().port()), Answer::Silent);
    let closed = silent.local_addr().unwrap().port();
    drop(silent);
    assert_eq!(ask(closed), Answer::Closed);
    for answer in ["HTTP/1.1 500 Internal Server Error\r\n\r\n", ""] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 1024]);
            let _ = stream.write_all(answer.as_bytes());
        });
        assert!(matches!(ask(port), Answer::Said(_)), "{answer:?}");
        server.join().unwrap();
    }
}
