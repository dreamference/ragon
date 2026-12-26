//! `ragon monitor doctor` run as a user runs it: the built program over a home of its own.

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Output;

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("ragon-monitor-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".config/dreamference")).unwrap();
        Home(dir)
    }

    /// `doctor` with this notify command in the user's configuration.
    fn doctor(&self, notify_command: &str) -> Output {
        let config = format!("[monitor]\nnotify_command = '{notify_command}'\n");
        std::fs::write(self.0.join(".config/dreamference/config.toml"), config).unwrap();
        Command::new(env!("CARGO_BIN_EXE_ragon-monitor"))
            .arg("doctor")
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap()
    }

    /// `doctor` fails and says that this command is the fault.
    fn assert_named(&self, command: &str) {
        let ran = self.doctor(command);
        let (out, err) = (String::from_utf8_lossy(&ran.stdout), String::from_utf8_lossy(&ran.stderr));
        assert_eq!(ran.status.code(), Some(1), "{command}: {out}{err}");
        assert!(err.contains(&format!("the notify command cannot be run: {command} ")), "{command}: {err}");
        assert!(out.contains(&format!("{command} (cannot be run)")), "{command}: {out}");
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn doctor_names_the_notify_command_that_is_not_there_and_fails() {
    let home = Home::new("doctor");
    let works = home.doctor(env!("CARGO_BIN_EXE_ragon-monitor"));
    assert_eq!(works.status.code(), Some(0), "{}", String::from_utf8_lossy(&works.stderr));
    assert!(!String::from_utf8_lossy(&works.stdout).contains("cannot be run"));
    home.assert_named(&text(&home.0.join("none").join("notify")));
    home.assert_named("ragon-no-such-program");
}

/// The notifier starts exactly `notify.xyz`; a `notify.exe` beside it is another program.
#[test]
fn doctor_does_not_take_another_program_for_the_notify_command() {
    let home = Home::new("doctor-extension");
    std::fs::copy(env!("CARGO_BIN_EXE_ragon-monitor"), home.0.join("notify.exe")).unwrap();
    home.assert_named(&text(&home.0.join("notify.xyz")));
    let named = home.doctor(&text(&home.0.join("notify.exe")));
    assert_eq!(named.status.code(), Some(0), "{}", String::from_utf8_lossy(&named.stderr));
    let without = home.doctor(&text(&home.0.join("notify")));
    assert_eq!(without.status.code(), Some(if cfg!(windows) { 0 } else { 1 }));
}
