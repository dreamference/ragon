//! More of the level as this process resolves it from its environment: the temporary folders that
//! count as writable, a relative runtime folder, seal ids, which session file wins, the variables
//! read for a command and the refusals of a permission profile. One test, alone in its binary,
//! because it sets the process's environment and working directory.

#![cfg(unix)]

use ragon_airgapped::*;
use std::path::{Path, PathBuf};

fn set(key: &str, value: Option<&Path>) {
    // SAFETY: the only test in this binary, so no other thread reads the environment.
    unsafe {
        match value {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn the_process_environment_is_read_as_the_command_would_see_it() {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "airgapped-environment-edges-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    if base.starts_with("/tmp") {
        // Commands can write all of /tmp: every file here would be exposed.
        eprintln!("skipped: {} lies under /tmp", base.display());
        return;
    }
    let home = base.join("home");
    let work = base.join("work");
    let run = base.join("run");
    let codex = base.join("codex");
    let tmp = base.join("tmp");
    for dir in [&home, &work, &run, &codex, &tmp] {
        std::fs::create_dir_all(dir).unwrap();
    }
    for var in [
        "DREAMFERENCE_CONFIG_PATH",
        ENV_VAR,
        READ_ONLY_NETWORK_ENV_VAR,
        "CODEX_THREAD_ID",
        "CODEX_SESSION_ID",
        "USERPROFILE",
    ] {
        set(var, None);
    }
    set("HOME", Some(&home));
    set("CODEX_HOME", Some(&codex));
    set("TMPDIR", Some(&tmp));
    set("XDG_RUNTIME_DIR", Some(&run));
    std::env::set_current_dir(&work).unwrap();
    assert_eq!(seal_dir(), Some(run.join(SEAL_DIR)));
    assert!(!level_files_exposed());

    // An empty TMPDIR names no folder; one naming the runtime folder leaves no place for seals.
    set("TMPDIR", Some(Path::new("")));
    assert_eq!(seal_dir(), Some(run.join(SEAL_DIR)));
    assert!(!level_files_exposed());
    set("TMPDIR", Some(&run));
    assert_eq!(seal_dir(), None);
    set("TMPDIR", Some(&tmp));

    // A seal id is a file name in the seals' folder, never a path out of it.
    std::fs::create_dir_all(run.join(SEAL_DIR)).unwrap();
    write(&run.join("stray"), "");
    assert!(!sealed(&["../stray"]));
    // One that cannot be read is a seal: only a missing one is none.
    let unread = "3e4f5a6b-0000-4000-8000-000000000000";
    assert!(!sealed(&[unread]));
    let seal = run.join(SEAL_DIR).join(unread);
    std::os::unix::fs::symlink(base.join("gone"), &seal).unwrap();
    assert!(sealed(&[unread]));
    std::fs::remove_file(&seal).unwrap();

    // The first id with a session file decides, as the thread's own comes before its root's.
    let (thread, root) = (
        "0b6e5c1a-7f43-4d1e-9c2a-5d8e3f0a1b2c",
        "1c2d3e4f-0000-4000-8000-000000000000",
    );
    write(&codex.join(SESSION_DIR).join(thread), "off\n");
    write(&codex.join(SESSION_DIR).join(root), "on\n");
    assert_eq!(resolve_in(&[thread, root], None, &work).level, Level::Off);
    assert_eq!(resolve_in(&[root, thread], None, &work).level, Level::On);
    set("CODEX_THREAD_ID", Some(Path::new(thread)));
    set("CODEX_SESSION_ID", Some(Path::new(root)));
    assert_eq!(resolve_for_command().level, Level::Off);
    set("CODEX_THREAD_ID", None);
    set("CODEX_SESSION_ID", None);

    // This process's level variable is a tier of its own resolution.
    set(ENV_VAR, Some(Path::new("on")));
    let resolved = resolve(&[]);
    assert_eq!(
        (resolved.level, resolved.source),
        (Level::On, Source::Environment)
    );
    // Full Access is refused at a configured `on`, and only then.
    assert_eq!(
        permission_refusal(true, &[]).map(|(field, _, _)| field),
        Some("sandbox_mode")
    );
    set(ENV_VAR, None);
    assert_eq!(permission_refusal(true, &[]), None);

    // A root holding the seals is refused once a session is sealed, not for an empty folder.
    assert_eq!(permission_refusal(false, std::slice::from_ref(&run)), None);
    write(&run.join(SEAL_DIR).join(root), "");
    assert_eq!(
        permission_refusal(false, std::slice::from_ref(&run)).map(|(field, _, _)| field),
        Some("writable_roots")
    );
    std::fs::remove_file(run.join(SEAL_DIR).join(root)).unwrap();

    // The user can keep the network from the read-only sandbox.
    assert!(read_only_network(|_| None));
    set(READ_ONLY_NETWORK_ENV_VAR, Some(Path::new("off")));
    assert!(!read_only_network(|_| None));
    set(READ_ONLY_NETWORK_ENV_VAR, None);

    // The sockets of the runtime folder and of the home are found, and denied at `on` only.
    write(&run.join("bus"), "");
    let gate = home.join(".local/state/dreamference/model-gate/runtime");
    write(&gate.join("app-server.sock"), "");
    assert!(host_sockets_at(true).contains(&gate), "#2166");
    let door = home.join(".local/state/dreamference/door");
    write(&door.join("web.sock"), "");
    assert!(host_sockets_at(true).contains(&door), "#2409");
    // #3563: the browser pairing's folder, the job supervisor's socket and the app-servers' sockets in
    // the Ragon home. The jobs' own files and the rest of the browser's folder stay readable.
    for path in [
        "browser/ext/link.sock",
        "browser/settings.json",
        "jobs/supervisor.sock",
        "jobs/one/log.txt",
        "app-server-control/app-server-control.sock",
        "web/run/app-server.sock",
    ] {
        write(&codex.join(path), "");
    }
    let masked = host_sockets_at(true);
    for path in [
        "browser/ext",
        "jobs/supervisor.sock",
        "app-server-control/app-server-control.sock",
        "web/run/app-server.sock",
    ] {
        assert!(masked.contains(&codex.join(path)), "{path} is not masked: {masked:?}");
    }
    for path in ["browser", "jobs", "web", "app-server-control"] {
        assert!(!masked.contains(&codex.join(path)), "{path} holds more than a socket");
    }
    // A jobs folder of its own is the supervisor's too.
    let jobs = base.join("own-jobs");
    write(&jobs.join("supervisor.sock"), "");
    set("RAGON_JOBS_DIR", Some(&jobs));
    assert!(host_sockets_at(true).contains(&jobs.join("supervisor.sock")));
    set("RAGON_JOBS_DIR", None);
    assert!(host_sockets().contains(&run.join("bus")));
    assert!(host_sockets_at(true).contains(&run.join("bus")));
    assert_eq!(host_sockets_at(false), Vec::<PathBuf>::new());

    // A named configuration file that is the user's own is read once.
    let user_config = home.join(".config/dreamference/config.toml");
    set("DREAMFERENCE_CONFIG_PATH", Some(&user_config));
    assert_eq!(config_files(&work), vec![user_config]);
    set("DREAMFERENCE_CONFIG_PATH", None);

    // A relative runtime folder is not taken: its seals would be wherever the command works.
    // (The real `/run/user/<uid>` may be taken instead; a made-up id has no seal there.)
    let id = "2d3e4f5a-0000-4000-8000-000000000000";
    write(&work.join("rel").join(SEAL_DIR).join(id), "");
    set("XDG_RUNTIME_DIR", Some(Path::new("rel")));
    assert!(!sealed(&[id]));

    let _ = std::fs::remove_dir_all(&base);
}

/// #6315: whoever changes the user's settings file waits for the one that is changing it.
#[test]
#[ignore = "bug #7092: the environment test can remove this test’s temporary home"]
fn the_users_settings_file_is_held_by_one_at_a_time() {
    let home = std::env::temp_dir().join(format!("ragon-airgapped-hold-{}", std::process::id()));
    let file = home.join(".config/dreamference/config.toml");
    let held = ragon_airgapped::hold_user_config(&file).expect("the lock is free");
    let (sender, receiver) = std::sync::mpsc::channel();
    let second = file.clone();
    let waiting = std::thread::spawn(move || sender.send(ragon_airgapped::hold_user_config(&second).is_some()));
    assert!(receiver.recv_timeout(std::time::Duration::from_millis(300)).is_err());
    drop(held);
    assert_eq!(receiver.recv_timeout(std::time::Duration::from_secs(5)), Ok(true));
    waiting.join().unwrap().unwrap();
    // Any other file, a repository's for one, has no lock and gets none beside it.
    let other = home.join("work/config.toml");
    assert!(ragon_airgapped::hold_user_config(&other).is_none() && !home.join("work").exists());
    std::fs::remove_dir_all(&home).unwrap();
}
