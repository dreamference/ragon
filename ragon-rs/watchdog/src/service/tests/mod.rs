use super::*;
use std::collections::BTreeSet;

const PLATFORMS: [Platform; 3] = [Platform::Linux, Platform::MacOs, Platform::Windows];
/// The services the watchdog repairs, and the parents it must not hang on (spec W10).
const REPAIRED: [&str; 8] = [
    "ragon-web",
    "ragon-code-index",
    "ragon-node",
    "ragon-chat",
    "ragon-signal",
    "ragon-model",
    "docker",
    "user@",
];

fn executable(platform: Platform) -> &'static str {
    match platform {
        Platform::Windows => r"C:\Program Files\Ragon Watchdog\ragon-primary-watchdog.exe",
        _ => "/usr/local/lib/ragon-watchdog/ragon-primary-watchdog",
    }
}

fn settings(on: bool) -> Settings {
    Settings::from_toml(&format!("[features]\nprimary_watchdog = {on}\n")).unwrap()
}

/// Files that exist, every operation in order, and the operation that fails.
#[derive(Default)]
struct Machine {
    files: BTreeSet<String>,
    done: Vec<Operation>,
    fail_at: Option<usize>,
}

impl Machine {
    fn with_program(platform: Platform) -> Self {
        Self {
            files: [executable(platform).to_owned()].into(),
            ..Self::default()
        }
    }

    fn commands(&self) -> Vec<String> {
        self.done
            .iter()
            .filter_map(|operation| match operation {
                Operation::Run(command) => Some(command.join(" ")),
                _ => None,
            })
            .collect()
    }

    fn text(&self, name: &str) -> &str {
        self.done
            .iter()
            .find_map(|operation| match operation {
                Operation::Create { path, text } if path.ends_with(name) => Some(text.as_str()),
                _ => None,
            })
            .unwrap()
    }
}

impl Host for Machine {
    fn exists(&self, path: &str) -> bool {
        self.files.contains(path)
    }

    fn perform(&mut self, operation: &Operation) -> io::Result<()> {
        self.done.push(operation.clone());
        if self.fail_at == Some(self.done.len()) {
            return Err(io::Error::other("planted"));
        }
        match operation {
            Operation::Create { path, .. } if !self.files.insert(path.clone()) => {
                Err(io::ErrorKind::AlreadyExists.into())
            }
            Operation::Remove { path } if !self.files.remove(path) => {
                Err(io::ErrorKind::NotFound.into())
            }
            _ => Ok(()),
        }
    }
}

fn installed(platform: Platform) -> Machine {
    let mut machine = Machine::with_program(platform);
    let result = install(
        settings(true),
        Role::Primary,
        platform,
        executable(platform),
        &mut machine,
    );
    assert_eq!(result.unwrap(), Installed::Service);
    machine
}

fn has_line(text: &str, line: &str) {
    assert!(
        text.lines().any(|found| found == line),
        "{line} is missing in\n{text}"
    );
}

/// The value after a key of a flat plist, without whitespace.
fn plist_value(text: &str, key: &str) -> String {
    let after = text.split_once(&format!("<key>{key}</key>")).unwrap().1;
    let value = after.split("\n\t<key>").next().unwrap();
    value
        .split("\n</dict>")
        .next()
        .unwrap()
        .split_whitespace()
        .collect()
}

#[test]
fn nothing_is_installed_while_the_switch_is_off_or_away_from_the_primary() {
    for platform in PLATFORMS {
        for (switch, role) in [
            (Settings::from_toml("").unwrap(), Role::Primary),
            (settings(false), Role::Primary),
            (settings(true), Role::NonPrimary),
            (settings(true), Role::Unknown),
        ] {
            let mut machine = Machine::with_program(platform);
            let result = install(switch, role, platform, executable(platform), &mut machine);
            assert_eq!(result.unwrap(), Installed::Nothing);
            assert!(machine.done.is_empty());
        }
    }
}

#[test]
#[ignore = "bug #164: systemd does not time out an unresponsive watchdog"]
fn linux_restarts_an_unresponsive_watchdog() {
    let machine = installed(Platform::Linux);
    let unit = machine.text(SYSTEMD_UNIT);
    for line in ["WatchdogSec=300", "NotifyAccess=main", "Restart=always"] {
        has_line(unit, line);
    }
}

#[test]
fn linux_restarts_always_and_keeps_its_memory() {
    let machine = installed(Platform::Linux);
    let unit = machine.text(SYSTEMD_UNIT);
    for line in [
        "ExecStart=\"/usr/local/lib/ragon-watchdog/ragon-primary-watchdog\" run",
        "Restart=always",
        "StartLimitIntervalSec=0",
        "WantedBy=multi-user.target",
        "Slice=ragonwatchdog.slice",
        "MemoryMin=16777216",
        "MemoryMax=16777216",
        "MemorySwapMax=0",
        "LimitMEMLOCK=16777216",
        "OOMScoreAdjust=-1000",
        "ManagedOOMPreference=omit",
    ] {
        has_line(unit, line);
    }
    // The start limit counts only in [Unit]; the slice grants what the unit asks for.
    assert!(unit.find("StartLimitIntervalSec").unwrap() < unit.find("[Service]").unwrap());
    has_line(machine.text(SYSTEMD_SLICE), "MemoryMin=16777216");
    assert!(
        !SYSTEMD_SLICE.contains('-'),
        "a dash nests the slice under an unprotected parent"
    );
    assert_eq!(
        machine.commands(),
        [
            "systemctl daemon-reload",
            "systemctl enable ragon-primary-watchdog.service",
            "systemctl start ragon-primary-watchdog.service",
        ]
    );
}

#[test]
fn linux_service_logs_follow_the_system_unit_policy() {
    let machine = installed(Platform::Linux);
    let unit = machine.text(SYSTEMD_UNIT);
    let (_, service) = unit.split_once("[Service]\n").unwrap();
    let (service, _) = service.split_once("\n[Install]").unwrap();
    for line in [
        "SyslogIdentifier=ragon-primary-watchdog",
        "EnvironmentFile=-/etc/dreamference/log.env",
        "LogExtraFields=RAGON_COMPONENT=primary-watchdog",
        "LogRateLimitIntervalSec=30s",
        "LogRateLimitBurst=20000",
        "LimitCORE=0",
    ] {
        has_line(service, line);
    }
}

#[test]
fn macos_keeps_the_daemon_alive_and_keeps_its_memory() {
    let machine = installed(Platform::MacOs);
    let plist = machine.text("ai.dreamference.ragon-primary-watchdog.plist");
    assert_eq!(plist_value(plist, "KeepAlive"), "<true/>");
    assert_eq!(plist_value(plist, "RunAtLoad"), "<true/>");
    assert_eq!(plist_value(plist, "EnablePressuredExit"), "<false/>");
    assert_eq!(plist_value(plist, "UserName"), "<string>root</string>");
    for limits in ["SoftResourceLimits", "HardResourceLimits"] {
        assert_eq!(
            plist_value(plist, limits),
            "<dict><key>MemoryLock</key><integer>16777216</integer>\
             <key>ResidentSetSize</key><integer>16777216</integer></dict>"
        );
    }
    assert_eq!(
        machine.commands()[1],
        "launchctl bootstrap system \
         /Library/LaunchDaemons/ai.dreamference.ragon-primary-watchdog.plist"
    );
}

#[test]
fn windows_restarts_after_every_failure_and_may_keep_its_memory() {
    let commands = installed(Platform::Windows).commands();
    let of = |verb: &str| {
        let start = format!("sc.exe {verb} ragon-primary-watchdog ");
        commands
            .iter()
            .find(|command| command.starts_with(&start))
            .unwrap()[start.len()..]
            .to_owned()
    };
    let create = of("create");
    assert!(create.contains("start= auto") && create.contains("obj= LocalSystem"));
    assert!(create.ends_with(
        "binPath= \"C:\\Program Files\\Ragon Watchdog\\ragon-primary-watchdog.exe\" run"
    ));
    assert_eq!(
        of("failure"),
        "reset= 86400 actions= restart/5000/restart/5000/restart/5000"
    );
    assert_eq!(of("failureflag"), "1");
    let privileges = of("privs");
    assert!(privileges.contains("SeIncreaseWorkingSetPrivilege"));
    assert!(privileges.contains("SeShutdownPrivilege"));
    // Fully set up before it starts.
    assert_eq!(
        commands.last().unwrap(),
        "sc.exe start ragon-primary-watchdog"
    );
}

#[test]
fn the_repaired_services_cannot_stop_the_watchdog() {
    for platform in PLATFORMS {
        let all = format!("{:?}", installed(platform).done);
        for name in REPAIRED {
            assert!(!all.contains(name), "{platform:?} names {name}");
        }
    }
    let unit = installed(Platform::Linux).text(SYSTEMD_UNIT).to_owned();
    for tie in [
        "Requires",
        "Requisite",
        "BindsTo",
        "PartOf",
        "Conflicts",
        "Wants",
        "After",
        "Upholds",
    ] {
        assert!(
            !unit
                .lines()
                .any(|line| line.starts_with(&format!("{tie}="))),
            "{tie}"
        );
    }
    let windows = installed(Platform::Windows).commands();
    assert!(!windows.iter().any(|command| command.contains("depend=")));
    // Stop is WP, pause DT, change CC DC, delete SD, take over WD WO; all held by SY and BA only.
    let sddl = windows
        .iter()
        .find(|command| command.contains(" sdset "))
        .unwrap();
    for entry in sddl.split('(').skip(1) {
        let fields: Vec<&str> = entry.trim_end_matches(')').split(';').collect();
        assert_eq!(fields[0], "A");
        let codes: BTreeSet<&str> = (0..fields[2].len())
            .step_by(2)
            .map(|at| &fields[2][at..at + 2])
            .collect();
        let strong = ["WP", "DT", "DC", "SD", "WD", "WO"]
            .iter()
            .any(|code| codes.contains(code));
        assert_eq!(strong, ["SY", "BA"].contains(&fields[5]), "{entry}");
    }
}

#[test]
fn uninstall_takes_back_every_step_and_nothing_else() {
    for platform in PLATFORMS {
        let mut machine = installed(platform);
        machine
            .files
            .insert("/etc/systemd/system/other.service".to_owned());
        machine.done.clear();
        uninstall(platform, executable(platform), &mut machine).unwrap();
        let left: Vec<&str> = machine.files.iter().map(String::as_str).collect();
        assert_eq!(
            left,
            ["/etc/systemd/system/other.service", executable(platform)]
        );
        let expected: &[&str] = match platform {
            Platform::Linux => &[
                "systemctl disable --now ragon-primary-watchdog.service",
                "systemctl daemon-reload",
            ],
            Platform::MacOs => &["launchctl bootout system/ai.dreamference.ragon-primary-watchdog"],
            Platform::Windows => &[
                "sc.exe stop ragon-primary-watchdog",
                "sc.exe delete ragon-primary-watchdog",
            ],
        };
        assert_eq!(machine.commands(), expected);
    }
}

#[test]
fn a_failed_step_takes_back_the_steps_before_it() {
    for platform in PLATFORMS {
        for fail_at in 1..=installed(platform).done.len() {
            let mut machine = Machine {
                fail_at: Some(fail_at),
                ..Machine::with_program(platform)
            };
            let result = install(
                settings(true),
                Role::Primary,
                platform,
                executable(platform),
                &mut machine,
            );
            assert_eq!(result.unwrap_err().to_string(), "planted");
            assert_eq!(
                machine.files.len(),
                1,
                "{platform:?} step {fail_at} left a file"
            );
            let commands = machine.commands();
            let ran = |part: &str| commands.iter().any(|command| command.contains(part));
            let last = fail_at == installed(platform).done.len();
            assert_eq!(ran(" disable --now "), platform == Platform::Linux && last);
            assert_eq!(
                ran(" delete "),
                platform == Platform::Windows && fail_at > 1
            );
        }
    }
}

#[test]
fn an_existing_watchdog_is_left_alone() {
    let mut machine = installed(Platform::Linux);
    let before = machine.files.clone();
    machine.done.clear();
    let again = install(
        settings(true),
        Role::Primary,
        Platform::Linux,
        executable(Platform::Linux),
        &mut machine,
    );
    assert_eq!(again.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(machine.files, before);
    assert_eq!(machine.commands(), ["systemctl daemon-reload"]);
}

#[test]
fn a_missing_or_unprotected_program_is_refused_before_any_step() {
    for (platform, program, kind) in [
        (
            Platform::Linux,
            executable(Platform::Linux),
            io::ErrorKind::NotFound,
        ),
        (
            Platform::Linux,
            "/opt/x/watchdog",
            io::ErrorKind::InvalidInput,
        ),
        (
            Platform::Linux,
            "/usr/local/lib/../../../tmp/watchdog",
            io::ErrorKind::InvalidInput,
        ),
        (
            Platform::Linux,
            "/usr/local/lib/a%n/watchdog",
            io::ErrorKind::InvalidInput,
        ),
        (
            Platform::MacOs,
            "/usr/local/lib/a<b/watchdog",
            io::ErrorKind::InvalidInput,
        ),
        (
            Platform::MacOs,
            "/usr/local/lib/",
            io::ErrorKind::InvalidInput,
        ),
        (
            Platform::Windows,
            r"C:\Users\x\watchdog.exe",
            io::ErrorKind::InvalidInput,
        ),
        (
            Platform::Windows,
            r"C:\Program Files\..\x.exe",
            io::ErrorKind::InvalidInput,
        ),
        (
            Platform::Windows,
            "C:\\Program Files\\a\" b\\x.exe",
            io::ErrorKind::InvalidInput,
        ),
    ] {
        let mut machine = Machine::default();
        let error = install(
            settings(true),
            Role::Primary,
            platform,
            program,
            &mut machine,
        );
        assert_eq!(error.unwrap_err().kind(), kind, "{program}");
        assert!(machine.done.is_empty());
    }
}

#[test]
fn the_restart_of_the_computer_is_one_fixed_command() {
    assert_eq!(
        software_reboot_command(Platform::Linux),
        ["/usr/bin/systemctl", "reboot"]
    );
    assert_eq!(
        software_reboot_command(Platform::MacOs),
        ["/sbin/shutdown", "-r", "now"]
    );
    assert_eq!(
        software_reboot_command(Platform::Windows),
        ["shutdown.exe", "/r", "/t", "0"]
    );
}
