//! The macOS and Windows service definitions (AU-8), as golden strings, and the pieces of the loop a
//! service host drives. Stand-ins only: nothing here registers a unit or needs the other platform.

use std::ffi::OsString;
use std::path::PathBuf;

use ragon_automations_sched::host::home_dir_from;
use ragon_automations_sched::service::*;

fn mac_spec() -> ServiceSpec {
    ServiceSpec {
        program: "/usr/local/bin/ragon-automations-serve".into(),
        args: vec![],
        codex_home: "/Users/user/.ragon".into(),
        home: "/Users/user".into(),
        account: Some("_ragon".into()),
        log_dir: "/Users/user/Library/Logs/".into(),
    }
}

fn win_spec() -> ServiceSpec {
    ServiceSpec {
        program: r"C:\Program Files\Ragon\ragon-automations-serve.exe".into(),
        args: vec!["--label".into(), "a b".into()],
        codex_home: r"C:\ProgramData\Ragon".into(),
        home: r"C:\Users\user".into(),
        account: Some(r".\ragon-svc".into()),
        log_dir: String::new(),
    }
}

const AGENT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>ai.dreamference.ragon-automations</string>
    <key>ProgramArguments</key>
    <array>
        <string>/usr/local/bin/ragon-automations-serve</string>
    </array>
    <key>EnvironmentVariables</key>
    <dict>
        <key>CODEX_HOME</key>
        <string>/Users/user/.ragon</string>
        <key>HOME</key>
        <string>/Users/user</string>
    </dict>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ThrottleInterval</key>
    <integer>10</integer>
    <key>ProcessType</key>
    <string>Background</string>
    <key>StandardOutPath</key>
    <string>/Users/user/Library/Logs/ragon-automations.out.log</string>
    <key>StandardErrorPath</key>
    <string>/Users/user/Library/Logs/ragon-automations.err.log</string>
</dict>
</plist>
"#;

#[test]
fn the_launch_agent_is_the_golden_plist() {
    assert_eq!(launchd_agent_plist(&mac_spec()), AGENT);
}

#[test]
fn the_launch_daemon_differs_only_by_its_user_and_runs_without_a_login() {
    let daemon = launchd_daemon_plist(&mac_spec()).unwrap();
    let expected = AGENT.replacen(
        "    <key>ProgramArguments</key>",
        "    <key>UserName</key>\n    <string>_ragon</string>\n    <key>ProgramArguments</key>",
        1,
    );
    assert_eq!(daemon, expected);
    // Started at boot by launchd and never tied to a GUI session.
    assert!(daemon.contains("<key>RunAtLoad</key>\n    <true/>"));
    assert!(daemon.contains("<key>KeepAlive</key>\n    <true/>"));
    assert!(!daemon.contains("LimitLoadToSessionType"));
}

#[test]
fn a_daemon_never_runs_as_root_or_as_nobody_in_particular() {
    for account in [None, Some(""), Some("  "), Some("root")] {
        let spec = ServiceSpec { account: account.map(String::from), ..mac_spec() };
        assert!(launchd_daemon_plist(&spec).is_err(), "{account:?}");
    }
}

#[test]
fn plist_text_is_escaped() {
    let spec = ServiceSpec { program: "/opt/a&b/<serve>".into(), ..mac_spec() };
    let plist = launchd_agent_plist(&spec);
    assert!(plist.contains("<string>/opt/a&amp;b/&lt;serve&gt;</string>"));
}

#[test]
fn the_windows_task_is_at_logon_limited_and_restarts_on_failure() {
    let xml = windows_task_xml(&win_spec(), r"HOST\node");
    let expected = r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <URI>\Ragon automations</URI>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>HOST\node</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>HOST\node</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>999</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>C:\Program Files\Ragon\ragon-automations-serve.exe</Command>
      <Arguments>--label &quot;a b&quot;</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    .replace('\n', "\r\n");
    assert_eq!(xml, expected);
    let bytes = utf16le_with_bom(&xml);
    assert_eq!(&bytes[..4], &[0xFF, 0xFE, b'<', 0]);
    assert_eq!(bytes.len(), 2 + 2 * xml.encode_utf16().count());
}

#[test]
fn the_windows_service_starts_at_boot_under_its_account_and_is_restarted() {
    let commands = windows_service_commands(&win_spec()).unwrap();
    assert_eq!(
        commands,
        vec![
            vec![
                "create", "RagonAutomations", "binPath=", r#""C:\Program Files\Ragon\ragon-automations-serve.exe" --service C:\Users\user C:\ProgramData\Ragon --label "a b""#,
                "start=", "delayed-auto", "obj=", r".\ragon-svc", "DisplayName=", "Ragon automations",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>(),
            vec!["description", "RagonAutomations", "Runs scheduled Ragon automations"].into_iter().map(String::from).collect(),
            vec!["failure", "RagonAutomations", "reset=", "86400", "actions=", "restart/5000/restart/5000/restart/30000"]
                .into_iter()
                .map(String::from)
                .collect(),
            vec!["failureflag", "RagonAutomations", "1"].into_iter().map(String::from).collect(),
        ]
    );
}

#[test]
fn a_windows_service_needs_a_dedicated_account() {
    for account in [None, Some(""), Some("LocalSystem"), Some("NT AUTHORITY\\SYSTEM"), Some("system")] {
        let spec = ServiceSpec { account: account.map(String::from), ..win_spec() };
        assert!(windows_service_commands(&spec).is_err(), "{account:?}");
    }
}

#[test]
fn windows_arguments_are_quoted_like_the_command_line_parser_reads_them() {
    assert_eq!(windows_quote("plain"), "plain");
    assert_eq!(windows_quote(""), "\"\"");
    assert_eq!(windows_quote("a b"), "\"a b\"");
    assert_eq!(windows_quote(r#"say "hi""#), r#""say \"hi\"""#);
    assert_eq!(windows_quote(r"C:\dir with space\"), r#""C:\dir with space\\""#);
}

#[test]
fn the_home_directory_falls_back_to_the_windows_profile() {
    let os = |text: &str| Some(OsString::from(text));
    assert_eq!(home_dir_from(os("/home/a"), os(r"C:\Users\a")), Some(PathBuf::from("/home/a")));
    assert_eq!(home_dir_from(None, os(r"C:\Users\a")), Some(PathBuf::from(r"C:\Users\a")));
    assert_eq!(home_dir_from(os(""), os(r"C:\Users\a")), Some(PathBuf::from(r"C:\Users\a")));
    assert_eq!(home_dir_from(None, None), None);
}

#[cfg(windows)]
#[test]
fn the_service_entry_refuses_to_run_outside_the_service_manager() {
    let home = tempfile::TempDir::new().unwrap();
    let store = home.path().join("store");
    std::fs::create_dir(&store).unwrap();
    std::fs::write(store.join("config.toml"), "[features]\nautomations_wave2 = true\n").unwrap();
    let mut process = std::process::Command::new(env!("CARGO_BIN_EXE_ragon-automations-serve"))
        .arg("--service").arg(home.path()).arg(&store).spawn().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        if let Some(status) = process.try_wait().unwrap() {
            assert_eq!(status.code(), Some(1));
            assert!(!store.join("automations").exists());
            break;
        }
        if std::time::Instant::now() >= deadline {
            process.kill().unwrap();
            process.wait().unwrap();
            panic!("console launch entered the loop without an SCM connection");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn the_linux_user_unit_restarts_on_failure_and_quotes_what_systemd_would_expand() {
    let spec = ServiceSpec {
        program: "/home/u/.local/bin/ragon-automations-serve".into(),
        args: vec![],
        codex_home: "/home/u/.ragon".into(),
        home: "/home/u".into(),
        account: None,
        log_dir: String::new(),
    };
    let unit = systemd_user_unit(&spec).unwrap();
    assert_eq!(
        unit,
        "[Unit]\nDescription=Ragon automations scheduler\nAfter=network.target\n\n[Service]\nSyslogIdentifier=ragon-automations\nEnvironmentFile=-%h/.config/dreamference/log.env\nLogExtraFields=RAGON_COMPONENT=automations\nLogRateLimitIntervalSec=30s\nLogRateLimitBurst=20000\nLimitCORE=0\nType=simple\nExecStart=/home/u/.local/bin/ragon-automations-serve\nEnvironment=CODEX_HOME=/home/u/.ragon\nEnvironment=HOME=/home/u\nRestart=on-failure\nRestartSec=10\n\n[Install]\nWantedBy=default.target\n"
    );
    assert_eq!(SYSTEMD_UNIT_NAME, "ragon-automations.service");

    let odd = ServiceSpec { program: "/opt/my 100%/serve$x".into(), args: vec!["a b".into()], codex_home: "/h/a b".into(), ..spec.clone() };
    let unit = systemd_user_unit(&odd).unwrap();
    assert!(unit.contains("ExecStart=\"/opt/my 100%%/serve$$x\" \"a b\"\n"), "{unit}");
    assert!(unit.contains("Environment=\"CODEX_HOME=/h/a b\"\n"), "{unit}");

    // A dollar is a variable reference in ExecStart= but literal in Environment=.
    let money = ServiceSpec { program: "/opt/s$x/serve".into(), codex_home: "/h/$CODEX".into(), home: "/h/a$b%c".into(), ..spec.clone() };
    let unit = systemd_user_unit(&money).unwrap();
    assert!(unit.contains("ExecStart=/opt/s$$x/serve\n"), "{unit}");
    assert!(unit.contains("Environment=CODEX_HOME=/h/$CODEX\n"), "{unit}");
    assert!(unit.contains("Environment=HOME=/h/a$b%%c\n"), "{unit}");
    let spaced = ServiceSpec { codex_home: "/h/a b$c".into(), ..spec.clone() };
    assert!(systemd_user_unit(&spaced).unwrap().contains("Environment=\"CODEX_HOME=/h/a b$c\"\n"));

    // A path cannot add a line to the unit.
    for bad in ["/x\nExecStartPre=/bin/evil", ""] {
        let bad = ServiceSpec { program: bad.into(), ..spec.clone() };
        assert!(systemd_user_unit(&bad).is_err());
    }
    let bad = ServiceSpec { home: "/h\r\nUser=root".into(), ..spec };
    assert!(systemd_user_unit(&bad).is_err());
}

#[test]
fn automations_wave2_is_off_unless_the_config_says_true() {
    let store = tempfile::TempDir::new().unwrap();
    let config = store.path().join("config.toml");
    assert!(!wave2_enabled(store.path()), "no config");
    for off in ["", "[features]\n", "[features]\nautomations_wave2 = false\n", "[features]\nautomations_wave2 = \"true\"\n",
        "automations_wave2 = true\n", "[features\n"] {
        std::fs::write(&config, off).unwrap();
        assert!(!wave2_enabled(store.path()), "{off:?}");
    }
    for on in ["[features]\nautomations_wave2 = true\n", "features = { automations_wave2 = true }\n", "features.automations_wave2 = true\n"] {
        std::fs::write(&config, on).unwrap();
        assert!(wave2_enabled(store.path()), "{on:?}");
    }
}
