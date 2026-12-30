//! `ragon chat stop` with a `systemctl` that is a shell script logging what it was asked, the only
//! program on PATH, so the user's real unit is never touched. One test, alone in its binary,
//! because it sets PATH for the whole process.

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use ragon_chat::Environment;
    use ragon_chat::run_cli;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn stop_disables_the_unit_so_it_stays_off_until_start() {
        let scratch = Scratch(std::env::temp_dir().join(format!("ragon-chat-stop-{}", std::process::id())));
        let bin = scratch.0.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = scratch.0.join("systemctl.log");
        let systemctl = bin.join("systemctl");
        std::fs::write(&systemctl, format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n", log.display())).unwrap();
        std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: this binary has this one test and sets PATH before anything else runs.
        unsafe { std::env::set_var("PATH", &bin) };
        let environment = Environment {
            codex_home: scratch.0.join("home/.ragon"),
            home: scratch.0.join("home"),
            ragon: scratch.0.join("bin/ragon"),
            accounts: None,
        };
        let asked = || std::fs::read_to_string(&log).unwrap_or_default();

        assert_eq!(run_cli(&["stop".to_string()], environment.clone()).await, 0);
        assert_eq!(asked(), "--user disable --now ragon-chat.service\n");
        // `stop now` is refused, not run as `stop`.
        assert_eq!(run_cli(&["stop".to_string(), "now".to_string()], environment).await, 2);
        assert_eq!(asked().lines().count(), 1);
    }
}

fn standin_ragon(dir: &std::path::Path, log: &std::path::Path, fail_flag: &std::path::Path) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    #[cfg(windows)]
    {
        let path = dir.join("ragon.cmd");
        std::fs::write(
            &path,
            format!(
                "@echo off\r\necho %*>>\"{}\"\r\nif exist \"{}\" exit /b 1\r\nexit /b 0\r\n",
                log.display(),
                fail_flag.display()
            ),
        )
        .unwrap();
        path
    }
    #[cfg(not(windows))]
    {
        let path = dir.join("ragon.exe");
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ -e '{}' ]; then exit 1; fi\nexit 0\n",
                log.display(),
                fail_flag.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }
}

#[tokio::test]
async fn supervised_start_stop_and_status_invoke_server_sidecar_command_and_propagate_failures() {
    let scratch = std::env::temp_dir().join(format!("ragon-chat-win-sup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let node_dir = scratch.join("ProgramData/Ragon");
    let data_dir = node_dir.join("bridge-telegram");
    let state_dir = node_dir.join("node");
    std::fs::create_dir_all(&state_dir).unwrap();
    let log = scratch.join("ragon-sidecar.log");
    let fail_flag = scratch.join("fail.flag");
    let ragon = standin_ragon(&scratch.join("install"), &log, &fail_flag);

    let env = ragon_chat::Environment {
        codex_home: scratch.join("codex-home"),
        home: scratch.join("home"),
        ragon,
        accounts: Some(false),
    };
    let dirs = ragon_chat::SupervisedDirs {
        chat_dir: Some(data_dir.clone()),
        node_dir: Some(node_dir.clone()),
        state_dir: Some(state_dir.clone()),
    };

    // Unconfigured `start` refuses before invoking `ragon server sidecar start`.
    assert_eq!(ragon_chat::run_cli_supervised(&["start".to_string()], env.clone(), dirs.clone()).await, 1);
    assert!(!log.exists());

    // Configure via node secret store (`ProgramData\Ragon\secrets\telegram-bot-token`).
    ragon_chat::store::write_private(
        &node_dir.join("secrets/telegram-bot-token"),
        "123456:win-token\n",
    )
    .unwrap();
    assert_eq!(ragon_chat::run_cli_supervised(&["start".to_string()], env.clone(), dirs.clone()).await, 0);
    let expected_start = format!("server sidecar start bridge-telegram --state-dir {}", state_dir.display());
    let expected_stop = format!("server sidecar stop bridge-telegram --state-dir {}", state_dir.display());
    let lines = || {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(lines(), vec![expected_start.clone()]);

    std::fs::write(
        state_dir.join("sidecars-state.json"),
        r#"[{"id":"bridge-telegram","port":3192,"running":true,"state":"running","pid":1234}]"#,
    )
    .unwrap();
    assert_eq!(ragon_chat::run_cli_supervised(&["status".to_string()], env.clone(), dirs.clone()).await, 0);

    assert_eq!(ragon_chat::run_cli_supervised(&["stop".to_string()], env.clone(), dirs.clone()).await, 0);
    assert_eq!(lines(), vec![expected_start, expected_stop]);

    // Non-zero exit from `ragon server sidecar start|stop` propagates failure (exit 1).
    std::fs::write(&fail_flag, "1\n").unwrap();
    assert_eq!(ragon_chat::run_cli_supervised(&["start".to_string()], env.clone(), dirs.clone()).await, 1);
    assert_eq!(ragon_chat::run_cli_supervised(&["stop".to_string()], env.clone(), dirs.clone()).await, 1);

    // Missing executable also fails cleanly without writing any ad-hoc request files in `state_dir`.
    let mut missing_env = env;
    missing_env.ragon = scratch.join("missing/ragon.exe");
    assert_eq!(ragon_chat::run_cli_supervised(&["start".to_string()], missing_env.clone(), dirs.clone()).await, 1);
    assert_eq!(ragon_chat::run_cli_supervised(&["stop".to_string()], missing_env, dirs).await, 1);
    assert!(!state_dir.join("sidecar-start-bridge-telegram").exists());
    assert!(!state_dir.join("sidecar-stop-bridge-telegram").exists());
    let _ = std::fs::remove_dir_all(&scratch);
}
