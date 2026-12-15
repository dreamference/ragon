//! T3 & T4 (`specs/DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md` §8): `ragon chat` on a secondary
//! refuses `start`, `serve`, `telegram setup`, and `discord setup` on stderr with exit code 2
//! without touching systemd or state files, while `status` and `stop` continue to work.

use std::path::PathBuf;

use ragon_chat::Environment;
use ragon_chat::run_cli_with_browse;

const CHILD_MODE_ENV: &str = "RAGON_CHAT_SECONDARY_TEST_CHILD";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn serve_and_bridge_commands_exit_2_with_exact_stderr_line_and_stop_status_work() {
    if let Ok(mode) = std::env::var(CHILD_MODE_ENV) {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("ragon-chat-sec-child-{}", std::process::id())),
        );
        let home = scratch.0.join("home");
        let file = home.join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            "{\"primary\": \"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\"}\n",
        )
        .unwrap();
        let env = Environment {
            codex_home: scratch.0.join("codex-home"),
            home,
            ragon: scratch.0.join("bin/ragon"),
            accounts: None,
            chat_dir_override: None,
            node_dir: None,
            state_dir: None,
        };
        let (args, name): (Vec<String>, Option<&str>) = match mode.as_str() {
            "serve-named" => (vec!["serve".to_string()], Some("primary-box")),
            "serve-short" => (vec!["serve".to_string()], None),
            "start-named" => (vec!["start".to_string()], Some("primary-box")),
            "tg-setup-short" => (
                vec!["telegram".to_string(), "setup".to_string()],
                None,
            ),
            "dc-setup-named" => (
                vec!["discord".to_string(), "setup".to_string()],
                Some("primary-box"),
            ),
            other => panic!("unknown mode: {other}"),
        };
        let code =
            run_cli_with_browse(&args, env, &move |_| name.map(ToOwned::to_owned)).await;
        drop(scratch);
        std::process::exit(code);
    }

    let exe = std::env::current_exe().unwrap();
    for (mode, expected) in [
        (
            "serve-named",
            "Phone bridges run only on the primary node, primary-box; run `ragon chat serve` there.\n",
        ),
        (
            "serve-short",
            "Phone bridges run only on the primary node, node-7c1e0c7a; run `ragon chat serve` there.\n",
        ),
        (
            "start-named",
            "Phone bridges run only on the primary node, primary-box; run `ragon chat start` there.\n",
        ),
        (
            "tg-setup-short",
            "Phone bridges run only on the primary node, node-7c1e0c7a; run `ragon chat telegram setup` there.\n",
        ),
        (
            "dc-setup-named",
            "Phone bridges run only on the primary node, primary-box; run `ragon chat discord setup` there.\n",
        ),
    ] {
        let out = std::process::Command::new(&exe)
            .arg("--exact")
            .arg("serve_and_bridge_commands_exit_2_with_exact_stderr_line_and_stop_status_work")
            .arg("--nocapture")
            .env(CHILD_MODE_ENV, mode)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{mode}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(stderr, expected, "{mode}");
    }

    // Even with a configured token on disk, `serve` and `start` on a secondary exit 2 without
    // touching systemd, while `stop` and `status` succeed against a stand-in `systemctl`.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let scratch =
            Scratch(std::env::temp_dir().join(format!("ragon-chat-sec-{}", std::process::id())));
        let bin = scratch.0.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = scratch.0.join("systemctl.log");
        let systemctl = bin.join("systemctl");
        std::fs::write(
            &systemctl,
            format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n", log.display()),
        )
        .unwrap();
        std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: this binary has only this test and updates PATH after child spawns finished.
        unsafe { std::env::set_var("PATH", &bin) };

        let home = scratch.0.join("home");
        let codex_home = scratch.0.join("codex-home");
        let file = home.join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            "{\"primary\": \"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\"}\n",
        )
        .unwrap();
        ragon_chat::store::TelegramConfig::new("123:token".to_string())
            .save(&codex_home.join("chat"))
            .unwrap();
        let env = Environment {
            codex_home,
            home: home.clone(),
            ragon: bin.join("ragon"),
            accounts: None,
            chat_dir_override: None,
            node_dir: None,
            state_dir: None,
        };
        assert_eq!(
            run_cli_with_browse(&["serve".to_string()], env.clone(), &|_| None).await,
            2
        );
        assert_eq!(
            run_cli_with_browse(&["start".to_string()], env.clone(), &|_| None).await,
            2
        );
        assert!(!home.join(".config/systemd/user/ragon-chat.service").exists());
        assert!(!log.exists());

        assert_eq!(
            run_cli_with_browse(&["status".to_string()], env.clone(), &|_| None).await,
            0
        );
        assert_eq!(
            run_cli_with_browse(&["stop".to_string()], env, &|_| None).await,
            0
        );
        let asked = std::fs::read_to_string(&log).unwrap();
        assert!(asked.contains("--user disable --now ragon-chat.service"));
    }
}
