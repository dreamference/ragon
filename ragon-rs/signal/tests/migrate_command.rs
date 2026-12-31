//! `ragon signal migrate` through the command, on a scratch node: every program it runs (`sudo`,
//! `ragon`, `ragon-admin`, `install`, `cp`, `date`) is a shell stand-in that is alone on PATH, so
//! no unit, account or bridge of this machine is touched. The bridge's status file is the one the
//! command reads under the scratch root. One test, alone in its binary, because it sets PATH, HOME
//! and CODEX_HOME for the whole process.

#![cfg(unix)] // This test exercises the systemd user interface.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use ragon_signal::cli::Host;
use ragon_signal::cli::Invocation;
use ragon_signal::cli::run;
use ragon_signal::unit::Instance;
use serde_json::json;

static ENV_LOCK: Mutex<()> = Mutex::new(());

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
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
  *" credential --state "*)
    if [ -e '{stdin}' ]; then
        echo '{{"binding":{{"username":"erin"}},"bindingGeneration":"fixture-generation","cookie":true,"account":"+15550002","port":8790}}'
    else
        echo '{{"binding":null,"cookie":true,"account":"+15550002","port":8787}}'
    fi ;;
  *" account-bind --state "*) /bin/cat > '{stdin}' ;;
  "systemctl start "*) now=$(($(/bin/date +%s) * 1000 + 3600000))
    echo "{{\"credential\":\"binding\",\"webConnected\":true,\"updatedMs\":$now,\"bindingAnsweredMs\":$now,\"bindingGeneration\":\"fixture-generation\"}}" > '{status}' ;;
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

#[test]
fn retry_accepts_answer_between_runs() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "ragon-signal-migrate-retry-{}",
        std::process::id()
    )));
    let dir = &scratch.0;
    let (bin, root, home) = (dir.join("bin"), dir.join("root"), dir.join("home"));
    let instance = Instance::parse("work").unwrap();
    let host = Host { root: root.clone() };
    let state_dir = host.path(&instance.state_dir());
    let runtime_dir = host.path(&instance.runtime_dir());
    let status = runtime_dir.join("status.json");
    for folder in [&bin, &home, &state_dir, &runtime_dir, &home.join(".ragon/web")] {
        std::fs::create_dir_all(folder).unwrap();
    }
    std::fs::write(
        state_dir.join("bridge.json"),
        r#"{"mode":{"kind":"linked","ownDevice":2},"account":"+15550002","port":8787,"signalCli":"/bin/true"}"#,
    )
    .unwrap();
    ragon_signal::state::save_cookie(&state_dir, "ragon_device=scratch").unwrap();

    let now_ms = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
    };
    let before_switch = now_ms() - 60_000;
    let log = dir.join("ran.log");
    let bridge_exe = env!("CARGO_BIN_EXE_ragon-signal");
    let record = |name: &str| format!("printf '%s %s\\n' {name} \"$*\" >> '{}'\n", log.display());
    program(
        &bin.join("sudo"),
        &format!(
            r#"{record}case "$*" in
  *" probe --state "*) echo '{{"ok":true}}' ;;
  *" credential --state "*) exec '{bridge_exe}' credential --state '{state_dir}' ;;
  *" account-bind --state "*) exec '{bridge_exe}' account-bind --state '{state_dir}' ;;
  *" account-unbind --state "*) exec '{bridge_exe}' account-unbind --state '{state_dir}' ;;
  *" forget-cookie --state "*) exec '{bridge_exe}' forget-cookie --state '{state_dir}' ;;
  "systemctl start "*) now=$(($(/bin/date +%s) * 1000 + 3600000))
    echo "{{\"credential\":\"binding\",\"webConnected\":true,\"updatedMs\":$now,\"bindingAnsweredMs\":{before_switch}}}" > '{status}' ;;
esac
"#,
            record = record("sudo"),
            bridge_exe = bridge_exe,
            state_dir = state_dir.display(),
            status = status.display(),
            before_switch = before_switch,
        ),
    );
    program(
        &bin.join("ragon-admin"),
        &format!(
            "{}case \"$*\" in 'node user bind '*) echo '{{\"username\":\"erin\",\"key\":\"sk-scratch\",\"identity\":\"+15550002\",\"id\":\"b1\"}}' ;; esac\n",
            record("ragon-admin")
        ),
    );
    for name in ["ragon", "install", "cp", "diff"] {
        program(&bin.join(name), &record(name));
    }
    program(&bin.join("date"), "echo 20261222T000000Z\n");
    unsafe {
        std::env::set_var("PATH", &bin);
        std::env::set_var("HOME", &home);
        std::env::set_var("CODEX_HOME", home.join(".ragon"));
    }

    let invocation = Invocation {
        bridge: None,
        bridge_commands: false,
        host,
        home: None,
        service_home: None,
    };
    let migrate_once = || {
        let _ = std::fs::remove_file(&log);
        let line = words(&["migrate", "--name", "work", "--account", "erin", "--wait", "0"]);
        let code = run(&line, &invocation);
        (code, std::fs::read_to_string(&log).unwrap_or_default())
    };

    // Initial run installs the binding; an answer predating the switch does not retire the cookie.
    let (code, ran) = migrate_once();
    assert_eq!(code, ragon_signal::migrate::WAITING, "{ran}");
    assert_eq!(
        ragon_signal::state::load_binding(&state_dir).unwrap().username,
        "erin"
    );
    assert!(ragon_signal::state::load_cookie(&state_dir).is_some());
    assert!(!ran.contains("web revoke") && !ran.contains("forget-cookie"), "{ran}");

    // A retry while the only recorded answer still predates the switch keeps waiting.
    std::thread::sleep(Duration::from_millis(10));
    let (code, ran) = migrate_once();
    assert_eq!(code, ragon_signal::migrate::WAITING, "{ran}");
    assert!(ragon_signal::state::load_cookie(&state_dir).is_some());
    assert!(!ran.contains("web revoke") && !ran.contains("forget-cookie"), "{ran}");

    // The owner sends Note to Self and gets an answer after the switch, before the next retry.
    std::thread::sleep(Duration::from_millis(20));
    let answered_between_runs = now_ms();
    let original_binding = std::fs::read(state_dir.join("binding.json")).unwrap();
    let original_config = std::fs::read(state_dir.join("bridge.json")).unwrap();
    let credential = || {
        let output = std::process::Command::new(bridge_exe)
            .arg("credential").arg("--state").arg(&state_dir).output().unwrap();
        assert!(output.status.success());
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let answer = json!({
        "credential": "binding",
        "webConnected": true,
        "updatedMs": answered_between_runs,
        "bindingAnsweredMs": answered_between_runs,
        "bindingGeneration": credential()["bindingGeneration"],
    });
    ragon_signal::state::write_status(&runtime_dir, &answer).unwrap();
    std::thread::sleep(Duration::from_millis(20));

    // A replacement binding can have the same account and port, but its process must answer
    // for the replacement. A late status write by the previous process cannot retire the cookie.
    let old_binding = ragon_signal::state::load_binding(&state_dir).unwrap();
    ragon_signal::state::save_binding(&state_dir, &old_binding).unwrap();
    let mut stale: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&status).unwrap()).unwrap();
    stale["bindingAnsweredMs"] = json!(now_ms() + 60_000);
    ragon_signal::state::write_status(&runtime_dir, &stale).unwrap();
    let assert_waits = |what: &str| {
        let (code, ran) = migrate_once();
        assert_eq!(code, ragon_signal::migrate::WAITING, "{what}:\n{ran}");
        assert!(ragon_signal::state::load_cookie(&state_dir).is_some());
        assert!(!ran.contains("web revoke") && !ran.contains("forget-cookie"), "{ran}");
    };
    assert_waits("previous binding's answer was accepted");

    std::fs::write(state_dir.join("binding.json"), &original_binding).unwrap();
    let mut config = ragon_signal::state::Config::load(&state_dir).unwrap();
    config.port += 1;
    config.save(&state_dir).unwrap();
    config.port -= 1;
    config.save(&state_dir).unwrap();
    assert_waits("answer from before the port switched away and back was accepted");

    // Rollback restores both generation components, so the original answer is valid again.
    std::fs::write(state_dir.join("binding.json"), &original_binding).unwrap();
    std::fs::write(state_dir.join("bridge.json"), &original_config).unwrap();
    ragon_signal::state::write_status(&runtime_dir, &answer).unwrap();
    let (code, ran) = migrate_once();
    assert_eq!(code, 0, "rollback did not restore the answer's generation:\n{ran}");
    assert_eq!(ragon_signal::state::load_cookie(&state_dir), None);

    // A prior release's binding has no revision or date. An untagged status is unsafe,
    // but after the upgraded daemon answers, a subsequent retry can finish it.
    ragon_signal::state::save_cookie(&state_dir, "ragon_device=scratch").unwrap();
    std::fs::write(state_dir.join("binding.json"), old_binding.to_json().to_string()).unwrap();
    if state_dir.join("binding-since").exists() {
        std::fs::remove_file(state_dir.join("binding-since")).unwrap();
    }
    let mut legacy_answer = stale;
    legacy_answer.as_object_mut().unwrap().remove("bindingGeneration");
    ragon_signal::state::write_status(&runtime_dir, &legacy_answer).unwrap();
    assert_waits("untagged answer for an older installation was accepted");
    legacy_answer["bindingGeneration"] = credential()["bindingGeneration"].clone();
    legacy_answer["bindingAnsweredMs"] = json!(answered_between_runs);
    ragon_signal::state::write_status(&runtime_dir, &legacy_answer).unwrap();

    let (code, ran) = migrate_once();
    assert_eq!(code, 0, "retry ignored answer sent between runs:\n{ran}");
    assert!(!ran.contains("account-bind") && !ran.contains("systemctl"), "{ran}");
    assert!(
        ran.contains("ragon web revoke signal-work") && ran.contains("forget-cookie"),
        "{ran}"
    );
    assert_eq!(ragon_signal::state::load_cookie(&state_dir), None);
}


#[test]
fn replacing_a_binding_does_not_depend_on_the_old_date_sidecar() {
    use ragon_signal::state::{AccountBinding, load_binding, save_binding};
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "ragon-signal-binding-save-{}", std::process::id()
    )));
    let dir = &scratch.0;
    let binding = AccountBinding {
        username: "example".into(), key: "fixture-key".into(), identity: "+15550002".into(),
    };
    save_binding(dir, &binding).unwrap();
    let sidecar = dir.join("binding-since");
    if sidecar.exists() {
        std::fs::remove_file(&sidecar).unwrap();
    }
    std::fs::create_dir(&sidecar).unwrap();
    let new = AccountBinding { key: "replacement-key".into(), ..binding };
    save_binding(dir, &new).expect("one atomic binding save");
    assert_eq!(load_binding(dir), Some(new));
}
