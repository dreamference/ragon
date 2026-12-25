//! The benchmark gate when `systemctl` cannot answer (§4.5). One test: it sets this process's
//! environment.
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;

use ragon_automations_sched::host::benchmark_reason;

#[test]
fn a_service_manager_that_does_not_answer_holds_the_machine() {
    let dir = tempfile::TempDir::new().unwrap();
    let (home, night, run, bin) = (dir.path().join("home"), dir.path().join("night"), dir.path().join("run"), dir.path().join("bin"));
    for folder in [&home, &night, &run.join("systemd"), &bin] {
        std::fs::create_dir_all(folder).unwrap();
    }
    // The socket by which a user service manager is known to run.
    std::fs::write(run.join("systemd/private"), "").unwrap();
    // SAFETY: the only test of this process, before any thread reads the environment.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_RUNTIME_DIR", &run);
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    }
    let systemctl = |script: &str| {
        let path = bin.join("systemctl");
        let new = bin.join("new");
        std::fs::write(&new, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(new, path).unwrap();
        benchmark_reason(&night, &home, false)
    };
    let unknown = Some("cannot tell whether a benchmark runs".to_string());
    assert_eq!(systemctl("echo 'Failed to connect to bus' >&2; exit 1"), unknown);
    assert_eq!(systemctl("exec sleep 60"), unknown, "one that hangs");
    assert_eq!(systemctl("exit 0"), None);
    assert_eq!(systemctl("echo 'ragon-swe-night.service loaded active running x'").as_deref(), Some("a ragon-swe-* unit is active"));
}
