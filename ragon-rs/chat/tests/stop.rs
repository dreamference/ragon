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
            codex_home: scratch.0.join("codex-home"),
            home: scratch.0.join("home"),
            ragon: scratch.0.join("bin/ragon"),
            accounts: None,
            chat_dir_override: None,
            node_dir: None,
            state_dir: None,
        };
        let asked = || std::fs::read_to_string(&log).unwrap_or_default();

        assert_eq!(run_cli(&["stop".to_string()], environment.clone()).await, 0);
        assert_eq!(asked(), "--user disable --now ragon-chat.service\n");
        // `stop now` is refused, not run as `stop`.
        assert_eq!(run_cli(&["stop".to_string(), "now".to_string()], environment).await, 2);
        assert_eq!(asked().lines().count(), 1);
    }
}

#[tokio::test]
async fn supervised_start_stop_and_status_use_sidecar_state_instead_of_systemctl() {
    let scratch = std::env::temp_dir().join(format!("ragon-chat-win-sup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let node_dir = scratch.join("ProgramData/Ragon");
    let data_dir = node_dir.join("bridge-telegram");
    let state_dir = node_dir.join("state");
    std::fs::create_dir_all(&state_dir).unwrap();

    let env = ragon_chat::Environment {
        codex_home: scratch.join("codex-home"),
        home: scratch.join("home"),
        ragon: scratch.join("bin/ragon.exe"),
        accounts: Some(false),
        chat_dir_override: Some(data_dir.clone()),
        node_dir: Some(node_dir.clone()),
        state_dir: Some(state_dir.clone()),
    };

    // Unconfigured `start` refuses before writing a sidecar start request.
    assert_eq!(ragon_chat::run_cli(&["start".to_string()], env.clone()).await, 1);
    assert!(!state_dir.join("sidecar-start-bridge-telegram").exists());

    // Configure via node secret store (`ProgramData\Ragon\secrets\telegram-bot-token`).
    ragon_chat::store::write_private(
        &node_dir.join("secrets/telegram-bot-token"),
        "123456:win-token\n",
    )
    .unwrap();
    assert_eq!(ragon_chat::run_cli(&["start".to_string()], env.clone()).await, 0);
    assert!(state_dir.join("sidecar-start-bridge-telegram").is_file());

    std::fs::write(
        state_dir.join("sidecars.json"),
        r#"[{"id":"bridge-telegram","port":3192,"state":"running","pid":1234}]"#,
    )
    .unwrap();
    assert_eq!(ragon_chat::run_cli(&["status".to_string()], env.clone()).await, 0);

    assert_eq!(ragon_chat::run_cli(&["stop".to_string()], env).await, 0);
    assert!(state_dir.join("sidecar-stop-bridge-telegram").is_file());
    let _ = std::fs::remove_dir_all(&scratch);
}
