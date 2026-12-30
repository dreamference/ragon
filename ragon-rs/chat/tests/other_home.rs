//! `ragon chat start` and `stop` under a `CODEX_HOME` that is not the user's own `.ragon`: the one
//! service of the account belongs to the own folder. A file of its own: it changes `PATH`.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;

use ragon_chat::Environment;
use ragon_chat::run_cli_with_browse;

#[tokio::test]
#[ignore = "bug #6484"]
async fn start_and_stop_from_another_home_leave_the_main_unit() {
    let scratch = tempfile::tempdir().unwrap();
    let bin = scratch.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = scratch.path().join("systemctl.log");
    let systemctl = bin.join("systemctl");
    std::fs::write(&systemctl, format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n", log.display())).unwrap();
    std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: this binary has only this test.
    unsafe { std::env::set_var("PATH", &bin) };

    let home = scratch.path().join("home");
    let other = scratch.path().join("other");
    let unit = home.join(".config/systemd/user/ragon-chat.service");
    std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
    std::fs::write(&unit, "main account's unit").unwrap();
    ragon_chat::store::TelegramConfig::new("123:token".to_string()).save(&other.join("chat")).unwrap();
    let environment = Environment { codex_home: other, home, ragon: bin.join("ragon"), accounts: None };

    for command in ["start", "stop"] {
        let code = run_cli_with_browse(&[command.to_string()], environment.clone(), &|_| None).await;
        assert_eq!(code, 1, "{command} must say that it did nothing");
        assert_eq!(std::fs::read_to_string(&unit).unwrap(), "main account's unit", "{command}");
        assert!(!log.exists(), "{command} asked systemd: {}", std::fs::read_to_string(&log).unwrap_or_default());
    }
}
