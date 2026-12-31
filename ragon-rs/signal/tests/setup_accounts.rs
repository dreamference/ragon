#![cfg(target_os = "linux")]

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use ragon_signal::cli::{Host, Invocation, run};
use ragon_signal::setup;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn setup_checks_accounts_before_linking_and_starts_a_bound_bridge() {
    // The child runs the public CLI with a scratch host and only stand-in programs on PATH.
    if let Some(root) = std::env::var_os("SIGNAL_SETUP_TEST_ROOT") {
        let root = PathBuf::from(root);
        let invocation = Invocation {
            bridge: Some(root.join("bin/bridge")),
            bridge_commands: false,
            host: Host { root },
            home: None,
            service_home: None,
        };
        std::process::exit(run(&["setup".into()], &invocation));
    }
    let scratch = Scratch(setup::work_dir(
        &std::env::temp_dir(),
        "signal-account-test",
    ));
    setup::make_work_dir(&scratch.0).unwrap();
    let bin = scratch.0.join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(scratch.0.join("proc")).unwrap();
    // Setup locks the state folder's parent, which every node has.
    std::fs::create_dir_all(scratch.0.join("var/lib")).unwrap();
    std::fs::write(
        scratch.0.join("proc/meminfo"),
        "MemAvailable: 40000000 kB\n",
    )
    .unwrap();
    symlink("/bin/sh", bin.join("sh")).unwrap();
    for program in [
        "bridge",
        "curl",
        "sha256sum",
        "tar",
        "qrencode",
        "hostname",
        "id",
    ] {
        script(&bin.join(program), "exit 0");
    }
    script(
        &bin.join("ragon"),
        r#"
printf 'ragon %s\n' "$*" >> calls
case "$*" in
    "login status --json") printf 'Account status notice\n%s\n' "$ACCOUNT_STATUS" ;;
    "web status") printf 'running on port 3100\n' ;;
    "pair signal --identity +15550000 --out "*)
        printf '%s\n' '{"username":"fixture","identity":"+15550000","key":"sk-ragon-fixture"}' > "$6"
        ;;
    *) exit 2 ;;
esac
"#,
    );
    script(
        &bin.join("sudo"),
        r#"
printf 'sudo %s\n' "$*" >> calls
case " $* " in
    *" link -n "*) printf 'Associated with: +15550000\n' ;;
    *" listAccounts "*) printf '%s\n' '[{"number":"+15550000","aci":"fixture-aci"}]' ;;
    *" listDevices "*) printf '%s\n' '- Device 4 (this device):' ;;
    *" account-bind "*)
        IFS= read -r binding
        case "$binding" in *'"key":"sk-ragon-fixture"'*) ;; *) exit 2 ;; esac
        ;;
    " tee "*) while IFS= read -r line; do :; done ;;
esac
"#,
    );

    let answers = scratch.0.join("answers");
    std::fs::write(&answers, b"y\nn\n").unwrap();
    let run_setup = |status: &str| -> (Output, String) {
        let log = scratch.0.join("calls");
        std::fs::write(&log, "").unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "setup_checks_accounts_before_linking_and_starts_a_bound_bridge",
                "--nocapture",
            ])
            .current_dir(&scratch.0)
            .env_clear()
            .env("HOME", &scratch.0)
            .env("TMPDIR", &scratch.0)
            .env("PATH", &bin)
            .env("SIGNAL_SETUP_TEST_ROOT", &scratch.0)
            .env("ACCOUNT_STATUS", status)
            .stdin(std::fs::File::open(&answers).unwrap())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        (output, std::fs::read_to_string(log).unwrap())
    };

    for status in [
        r#"{"reachable":true,"accounts":false,"setup":false,"signedIn":false}"#,
        r#"{"reachable":true,"accounts":true,"setup":true,"signedIn":false}"#,
    ] {
        let (output, calls) = run_setup(status);
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            calls, "ragon login status --json\n",
            "setup reached a later command"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("ragon-admin node user add <name>")
        );
    }

    let (output, calls) =
        run_setup(r#"{"reachable":true,"accounts":true,"setup":false,"signedIn":true}"#);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(calls.starts_with("ragon login status --json\nragon web status\n"));
    let linked = calls.find(" link -n ").unwrap();
    let paired = calls
        .find("ragon pair signal --identity +15550000 --out ")
        .unwrap();
    let bound = calls.find(" account-bind ").unwrap();
    let started = calls
        .find("sudo systemctl enable --now ragon-signal.service")
        .unwrap();
    assert!(
        linked < paired && paired < bound && bound < started,
        "{calls}"
    );
    assert!(!calls.contains("ragon web pair"));
}
