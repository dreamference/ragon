//! `ragon signal start` and `stop` on a scratch node: `sudo` is a shell script that logs what it was
//! asked and is the only program on PATH, so no real unit is ever touched. One test, alone in its
//! binary, because it sets PATH for the whole process.

#![cfg(unix)] // This test exercises the systemd user interface.

use std::path::PathBuf;

use ragon_signal::cli::Host;
use ragon_signal::cli::Invocation;
use ragon_signal::cli::run;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn words(line: &[&str]) -> Vec<String> {
    line.iter().map(|word| word.to_string()).collect()
}

#[test]
fn stop_disables_the_unit_so_it_stays_off_and_start_enables_it_again() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch(std::env::temp_dir().join(format!("ragon-signal-start-stop-{}", std::process::id())));
    let bin = scratch.0.join("bin");
    let root = scratch.0.join("root");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(root.join("var/lib/ragon-signal")).unwrap();
    let log = scratch.0.join("sudo.log");
    let sudo = bin.join("sudo");
    std::fs::write(&sudo, format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n", log.display())).unwrap();
    std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: this binary has this one test, so no other thread reads the environment.
    unsafe { std::env::set_var("PATH", &bin) };
    let invocation = Invocation { bridge: None, bridge_commands: false, host: Host { root }, home: None, service_home: None };
    let asked = || std::fs::read_to_string(&log).unwrap_or_default();

    assert_eq!(run(&words(&["stop"]), &invocation), 0);
    assert_eq!(asked(), "systemctl disable --now ragon-signal.service\n");
    assert_eq!(run(&words(&["start"]), &invocation), 0);
    assert_eq!(asked(), "systemctl disable --now ragon-signal.service\nsystemctl enable --now ragon-signal.service\n");
    // A bridge this node does not have is refused before any sudo.
    assert_eq!(run(&words(&["stop", "--name", "work"]), &invocation), 2);
    assert_eq!(asked().lines().count(), 2);
    // The primary, with nodes or with none, starts it as before.
    let home = scratch.0.join("home");
    let role = home.join(".config/dreamference/node-advertise.json");
    std::fs::create_dir_all(role.parent().unwrap()).unwrap();
    let invocation = Invocation { home: Some(home), ..invocation };
    std::fs::write(&role, "{\"auth\": \"primary\"}\n").unwrap();
    assert_eq!(run(&words(&["start"]), &invocation), 0);
    assert_eq!(asked().lines().count(), 3);
    // A paired node refuses setup and start and runs nothing; stop still works.
    std::fs::write(&role, "{\"primary\": \"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\"}\n").unwrap();
    for line in [&["start"][..], &["setup"], &["setup", "--refresh"], &["setup", "--name", "work"]] {
        assert_eq!(run(&words(line), &invocation), 2, "{line:?}");
    }
    assert_eq!(asked().lines().count(), 3);
    assert_eq!(run(&words(&["stop"]), &invocation), 0);
    assert_eq!(asked().lines().count(), 4);
    // A Windows node's role is in its service's home only: the administrator's profile has none.
    let service = scratch.0.join("service");
    let paired = service.join(".config/dreamference/node-advertise.json");
    std::fs::create_dir_all(paired.parent().unwrap()).unwrap();
    std::fs::write(&paired, "{\"primary\": \"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\"}\n").unwrap();
    std::fs::remove_file(&role).unwrap();
    let invocation = Invocation { service_home: Some(service), ..invocation };
    for line in [&["start"][..], &["setup"]] {
        assert_eq!(run(&words(line), &invocation), 2, "{line:?}");
    }
    assert_eq!(asked().lines().count(), 4);
    // With no profile either (HOME and USERPROFILE unset), the service's home is still read.
    let invocation = Invocation { home: None, ..invocation };
    for line in [&["start"][..], &["setup"]] {
        assert_eq!(run(&words(line), &invocation), 2, "{line:?}");
    }
    assert_eq!(asked().lines().count(), 4);
    // A refused sudo is a failed stop, not a stopped bridge.
    std::fs::write(&sudo, "#!/bin/sh\nexit 1\n").unwrap();
    assert_eq!(run(&words(&["stop"]), &invocation), 1);
}
