//! `ragon signal migrate` through the command, on a scratch node: every program it runs (`sudo`,
//! `ragon`, `ragon-admin`, `install`, `cp`, `date`) is a shell stand-in that is alone on PATH, so
//! no unit, account or bridge of this machine is touched. The bridge's status file is the one the
//! command reads under the scratch root. One test, alone in its binary, because it sets PATH, HOME
//! and CODEX_HOME for the whole process.

#![cfg(unix)] // This test exercises the systemd user interface.

use std::path::Path;
use std::path::PathBuf;

use ragon_signal::cli::Host;
use ragon_signal::cli::Invocation;
use ragon_signal::cli::run;
use ragon_signal::unit::Instance;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn words(line: &[&str]) -> Vec<String> {
    line.iter().map(|word| word.to_string()).collect()
}

fn program(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn migrate_binds_the_bridge_and_revokes_its_device_and_a_failure_leaves_the_cookie() {
    let scratch = Scratch(std::env::temp_dir().join(format!("ragon-signal-migrate-{}", std::process::id())));
    let dir = &scratch.0;
    let (bin, root, home) = (dir.join("bin"), dir.join("root"), dir.join("home"));
    let instance = Instance::parse("work").unwrap();
    let status = Host { root: root.clone() }.path(&instance.runtime_dir()).join("status.json");
    for folder in [&bin, &home, &root.join(instance.state_dir().trim_start_matches('/')), &status.parent().unwrap().to_path_buf()] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let log = dir.join("ran.log");
    let stdin = dir.join("account-bind.stdin");
    let probe_fails = dir.join("probe-fails");
    let record = |name: &str| format!("printf '%s %s\\n' {name} \"$*\" >> '{}'\n", log.display());
    // The restarted bridge says it is connected with its binding key and has answered through it.
    program(
        &bin.join("sudo"),
        &format!(
            r#"{record}case "$*" in
  *" credential --state "*) echo '{{"binding":null,"cookie":true,"account":"+15550002","port":8787}}' ;;
  *" account-bind --state "*) /bin/cat > '{stdin}' ;;
  "systemctl start "*) now=$(($(/bin/date +%s) * 1000 + 3600000))
    echo "{{\"credential\":\"binding\",\"webConnected\":true,\"updatedMs\":$now,\"bindingAnsweredMs\":$now}}" > '{status}' ;;
  *" probe --state "*) [ ! -e '{probe_fails}' ] ;;
esac
"#,
            record = record("sudo"),
            stdin = stdin.display(),
            status = status.display(),
            probe_fails = probe_fails.display(),
        ),
    );
    program(
        &bin.join("ragon-admin"),
        &format!(
            "{}case \"$*\" in 'node user bind '*) echo '{{\"username\":\"erin\",\"key\":\"sk-scratch\",\"identity\":\"+15550002\",\"id\":\"b1\"}}' ;; esac\n",
            record("ragon-admin")
        ),
    );
    for name in ["ragon", "install", "cp"] {
        program(&bin.join(name), &record(name));
    }
    program(&bin.join("date"), "echo 20261222T000000Z\n");
    // SAFETY: this binary has this one test, so no other thread reads the environment.
    unsafe {
        std::env::set_var("PATH", &bin);
        std::env::set_var("HOME", &home);
        std::env::set_var("CODEX_HOME", home.join(".ragon"));
    }
    let invocation = Invocation { bridge: None, bridge_commands: false, host: Host { root }, home: None, service_home: None };
    let migrate = |extra: &[&str]| {
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_file(&stdin);
        let _ = std::fs::remove_file(&status);
        let mut line = words(&["migrate", "--name", "work", "--account", "erin", "--port", "8790", "--wait", "0"]);
        line.extend(words(extra));
        let code = run(&line, &invocation);
        (code, std::fs::read_to_string(&log).unwrap_or_default())
    };

    // A dry run reads the bridge's credential and changes nothing.
    let (code, ran) = migrate(&["--dry-run"]);
    assert_eq!(code, 0, "{ran}");
    assert_eq!(ran.lines().count(), 1, "{ran}");
    assert!(ran.contains(" credential --state /var/lib/ragon-signal-work"), "{ran}");
    assert!(!stdin.exists() && !status.exists());

    // The move: backed up, bound with the key on stdin, restarted, probed, the old device revoked.
    let (code, ran) = migrate(&[]);
    assert_eq!(code, 0, "{ran}");
    let at = |part: &str| ran.find(part).unwrap_or_else(|| panic!("no {part} in\n{ran}"));
    assert!(at("systemctl stop ragon-signal@work.service") < at("sudo cp -a /var/lib/ragon-signal-work "));
    assert!(at("sudo diff -r") < at("ragon-admin node user bind erin signal +15550002"));
    assert!(at("account-bind --state") < at("set-port --state /var/lib/ragon-signal-work --port 8790"));
    assert!(at("systemctl start ragon-signal@work.service") < at(" probe --state "));
    assert!(at(" probe --state ") < at("ragon web revoke signal-work"));
    assert!(at("ragon web revoke signal-work") < at("forget-cookie"));
    assert!(std::fs::read_to_string(&stdin).unwrap().contains("sk-scratch"));
    assert!(!ran.contains("sk-scratch"), "the key is never on a command line:\n{ran}");

    // A probe that fails puts the bridge back on its cookie and revokes nothing.
    std::fs::write(&probe_fails, "").unwrap();
    let (code, ran) = migrate(&[]);
    assert_eq!(code, 1, "{ran}");
    let after = &ran[ran.find(" probe --state ").unwrap()..];
    assert!(after.contains("/bridge.json /var/lib/ragon-signal-work/bridge.json"), "{ran}");
    assert!(after.contains("account-unbind --state /var/lib/ragon-signal-work"), "{ran}");
    assert!(after.contains("ragon-admin node user unbind erin signal +15550002"), "{ran}");
    assert!(ran.lines().last().unwrap().contains("systemctl start ragon-signal@work.service"), "{ran}");
    assert!(!ran.contains("web revoke") && !ran.contains("forget-cookie"), "{ran}");
}
