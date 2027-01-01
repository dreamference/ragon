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

const DOCKERD: &str = "/usr/bin/dockerd -H fd:// --containerd=/run/containerd/containerd.sock";

/// A computer's files with Docker's containers in `data`.
struct Docker {
    root: tempfile::TempDir,
    containers: PathBuf,
}

impl Docker {
    fn new(data: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let containers = root.path().join(data).join("containers");
        fs::create_dir_all(&containers).unwrap();
        fs::create_dir_all(root.path().join("etc/docker")).unwrap();
        Self { root, containers }
    }

    fn write(&self, id: &str, name: &str, text: &str) {
        fs::create_dir_all(self.containers.join(id)).unwrap();
        fs::write(self.containers.join(id).join(name), text).unwrap();
    }

    /// As Docker 29 writes it, without what is not read.
    fn container(&self, id: &str, policy: &str, labels: &str) {
        let host = format!(
            r#"{{"RestartPolicy":{{"Name":"{policy}","MaximumRetryCount":0}},"Binds":null}}"#
        );
        let config = format!(r#"{{"ID":"{id}","Config":{{"Image":"x","Labels":{labels}}}}}"#);
        self.write(id, "hostconfig.json", &host);
        self.write(id, "config.v2.json", &config);
    }

    fn settings(&self, text: &str) {
        fs::write(self.root.path().join("etc/docker/daemon.json"), text).unwrap();
    }

    fn quiet_as(&self, shown: Option<(i32, String)>) -> bool {
        no_container_starts_itself([true, true], self.root.path(), &mut |line| match line[1]
            .as_str()
        {
            "is-active" => Some((0, "active\n".to_owned())),
            "show" => shown.clone(),
            _ => panic!("{line:?}"),
        })
    }

    fn quiet(&self) -> bool {
        self.quiet_as(Some((0, started_by(DOCKERD))))
    }
}

fn started_by(command: &str) -> String {
    let program = command.split_whitespace().next().unwrap();
    format!(
        concat!(
            "ExecStart={{ path={} ; argv[]={command} ; ignore_errors=no ; pid=1 }}\n",
            "User=\nGroup=\nDynamicUser=no\nPrivateUsers=no\nRootDirectory=\nRootImage=\n",
            "BindPaths=\nBindReadOnlyPaths=\nTemporaryFileSystem=\nMountImages=\nExtensionImages=\nExtensionDirectories=\n"
        ),
        program,
        command = command
    )
}

#[test]
fn a_boot_loads_no_model_only_when_no_container_starts_by_itself() {
    let docker = Docker::new("var/lib/docker");
    assert!(docker.quiet());
    docker.container("aaa", "no", "{}");
    docker.container("bbb", "", "null");
    docker.container("ccc", "no", r#"{"ragon.component":"engine"}"#);
    assert!(docker.quiet());
    for (policy, labels) in [
        ("unless-stopped", "{}"),
        ("always", "{}"),
        ("on-failure", "{}"),
        ("no", r#"{"ragon.restart":"unless-stopped"}"#),
    ] {
        // It may have changed since the last look.
        docker.container("bbb", policy, labels);
        assert!(!docker.quiet(), "{policy} {labels}");
        docker.container("bbb", "no", "{}");
        assert!(docker.quiet());
    }
    // What is missing, cut off or of another form proves nothing.
    for name in ["hostconfig.json", "config.v2.json"] {
        for text in ["", "{", "{}", "[]"] {
            docker.write("bbb", name, text);
            assert!(!docker.quiet(), "{name} {text}");
        }
        fs::remove_file(docker.containers.join("bbb").join(name)).unwrap();
        assert!(!docker.quiet(), "{name}");
        docker.container("bbb", "no", "{}");
    }
    assert!(docker.quiet());
    fs::remove_dir_all(&docker.containers).unwrap();
    assert!(!docker.quiet());
    let mut unasked = |_: &[String]| -> Option<(i32, String)> { panic!("nothing to ask") };
    let root = docker.root.path();
    assert!(no_container_starts_itself(
        [false, false],
        root,
        &mut unasked
    ));
    assert!(!no_container_starts_itself(
        [false, true],
        root,
        &mut unasked
    ));
}

#[test]
fn a_docker_that_may_keep_its_containers_elsewhere_proves_nothing() {
    let docker = Docker::new("var/lib/docker");
    let quiet = |command: &str| docker.quiet_as(Some((0, started_by(command))));
    assert!(quiet("/usr/bin/dockerd"));
    assert!(quiet(
        "/usr/bin/dockerd --host fd:// --host=unix:///x --containerd /c"
    ));
    for more in [
        "--data-root=/data",
        "--data-root /data",
        "-g /data",
        "--config-file=/x.json",
        "--userns-remap=default",
        "$DOCKER_OPTS",
        "-H",
    ] {
        assert!(!quiet(&format!("{DOCKERD} {more}")), "{more}");
    }
    for shown in [
        None,
        Some((1, started_by(DOCKERD))),
        Some((0, String::new())),
        Some((0, "ExecStart=\n".to_owned())),
        Some((0, started_by(DOCKERD).repeat(2))),
    ] {
        assert!(!docker.quiet_as(shown.clone()), "{shown:?}");
    }
    docker.settings(r#"{"runtimes":{"nvidia":{"path":"nvidia-container-runtime"}}}"#);
    assert!(docker.quiet());
    for settings in [
        "",
        "[]",
        r#"{"data-root":1}"#,
        r#"{"data-root":"data"}"#,
        r#"{"data-root":"/missing"}"#,
        r#"{"graph":"/var/lib/docker"}"#,
        r#"{"userns-remap":"default"}"#,
    ] {
        docker.settings(settings);
        assert!(!docker.quiet(), "{settings}");
    }

    let moved = Docker::new("data/docker");
    fs::create_dir_all(moved.root.path().join("var/lib/docker/containers")).unwrap();
    moved.settings(r#"{"data-root":"/data/docker"}"#);
    assert!(moved.quiet());
    moved.container("aaa", "always", "{}");
    assert!(!moved.quiet());
}

#[test]
fn docker_store_requires_the_expected_service_executable() {
    let docker = Docker::new("var/lib/docker");
    assert!(docker.quiet());
    for command in [
        started_by("/usr/bin/docker-service-wrapper"),
        started_by(DOCKERD).replace(
            "path=/usr/bin/dockerd",
            "path=/usr/bin/docker-service-wrapper",
        ),
    ] {
        assert!(!docker.quiet_as(Some((0, command))));
    }
}

#[test]
fn docker_store_requires_the_host_service_context() {
    let docker = Docker::new("var/lib/docker");
    assert!(docker.quiet());
    let standard = started_by(DOCKERD);
    for (default, custom) in [
        ("User=\n", "User=docker-service\n"),
        ("Group=\n", "Group=docker-service\n"),
        ("DynamicUser=no\n", "DynamicUser=yes\n"),
        ("PrivateUsers=no\n", "PrivateUsers=yes\n"),
        ("RootDirectory=\n", "RootDirectory=/service-root\n"),
        ("RootImage=\n", "RootImage=/service.img\n"),
        ("BindPaths=\n", "BindPaths=/service-data:/var/lib/docker\n"),
        (
            "TemporaryFileSystem=\n",
            "TemporaryFileSystem=/var/lib/docker\n",
        ),
        ("RootDirectory=\n", ""),
    ] {
        let shown = standard.replace(default, custom);
        assert!(!docker.quiet_as(Some((0, shown))), "{custom:?}");
    }
}

#[test]
fn dockers_files_count_only_while_its_service_runs() {
    let docker = Docker::new("var/lib/docker");
    for state in [
        None,
        Some((3, "inactive\n")),
        Some((3, "failed\n")),
        Some((3, "activating\n")),
        Some((0, "reloading\n")),
        Some((4, "unknown\n")),
    ] {
        let mut asked = Vec::new();
        let root = docker.root.path();
        let quiet = no_container_starts_itself([true, true], root, &mut |line| {
            asked.push(line.join(" "));
            if line[1] == "show" {
                return Some((0, started_by(DOCKERD)));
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
fn a_docker_that_stops_after_the_look_at_its_service_is_not_started_again() {
    let docker = Docker::new("var/lib/docker");
    let mut asked = Vec::new();
    no_container_starts_itself([true, true], docker.root.path(), &mut |line| {
        asked.push(line.join(" "));
        // The service ends right after this answer. Its socket stays and starts it for any client.
        (line[1] == "is-active").then(|| (0, "active\n".to_owned()))
    });
    assert!(
        !asked.iter().any(|line| line.starts_with(DOCKER)),
        "{asked:?}"
    );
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

/// No timer of the hardware resets the computer, and the page says so (W4).
#[test]
#[ignore = "bug #5182"]
fn the_page_says_that_there_is_no_hardware_reset_timer() {
    use crate::Probes;
    use crate::repair::Repairs;
    use crate::status::{Status, respond};
    let home = tempfile::tempdir().unwrap();
    let repairs = Repairs::new(Linux::new(home.path().to_owned()));
    (&repairs).observe();
    let status = Status {
        report: Probes::report(&&repairs),
        ..Status::default()
    };
    let bound = "127.0.0.1:3197".parse().unwrap();
    let request = b"GET / HTTP/1.1\r\nHost: 127.0.0.1:3197\r\n\r\n";
    let page = String::from_utf8(respond(bound, request, &status)).unwrap();
    let (_, unavailable) = page
        .split_once("<h2>Unavailable on this computer</h2>")
        .unwrap();
    let (unavailable, _) = unavailable.split_once("</ul>").unwrap();
    assert!(
        unavailable.contains("<li>hardware reset timer</li>"),
        "{page}"
    );
}
