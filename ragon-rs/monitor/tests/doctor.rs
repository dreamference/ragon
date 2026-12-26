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
        self.run("doctor", notify_command, Some(std::env::var_os("PATH").unwrap_or_default()))
    }

    /// `command` with this notify command in the user's configuration and this `PATH`, in the home.
    fn run(&self, command: &str, notify_command: &str, path: Option<std::ffi::OsString>) -> Output {
        let config = format!("[monitor]\nnotify_command = '{notify_command}'\n");
        std::fs::write(self.0.join(".config/dreamference/config.toml"), config).unwrap();
        let mut monitor = Command::new(env!("CARGO_BIN_EXE_ragon-monitor"));
        match path {
            Some(path) => monitor.env("PATH", path),
            None => monitor.env_remove("PATH"),
        };
        monitor
            .arg(command)
            .current_dir(&self.0)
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

/// Without a `PATH` a system program is still started; an empty one names the current folder on Unix
/// and nothing on Windows, which looks into its own folders each time.
#[test]
fn doctor_and_the_notifier_look_in_the_same_places() {
    let home = Home::new("doctor-path");
    let (tools, none) = (home.0.join("tools"), home.0.join("none"));
    for folder in [&tools, &none] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let own = format!("rel-notify{}", std::env::consts::EXE_SUFFIX);
    for folder in [&home.0, &tools] {
        put_program(&folder.join(&own));
    }
    // A file of that name that is no program is passed over.
    std::fs::write(none.join("rel-notify"), "text").unwrap();
    let system = if cfg!(windows) { "cmd" } else { "true" };
    let both = std::env::join_paths([&none, &tools]).unwrap();
    for (path, command, starts) in [
        (None, system, true),
        (None, "rel-notify", false),
        (Some("".into()), system, cfg!(windows)),
        (Some("".into()), "rel-notify", cfg!(unix)),
        (Some(tools.clone().into_os_string()), "rel-notify", true),
        (Some(tools.clone().into_os_string()), system, cfg!(windows)),
        (Some(both), "rel-notify", true),
        (Some(none.clone().into_os_string()), "rel-notify", false),
    ] {
        let said = home.run("doctor", command, path.clone());
        let sent = home.run("notify-test", command, path.clone());
        let codes = (said.status.code(), sent.status.code());
        let wanted = if starts { 0 } else { 1 };
        assert_eq!(codes, (Some(wanted), Some(wanted)), "doctor, notifier: {command} with PATH {path:?}");
    }
}

#[cfg(unix)]
#[test]
fn notify_continues_after_an_unavailable_interpreter() {
    let home = Home::new("notify-interpreter");
    let later = home.0.join("later");
    std::fs::create_dir(&later).unwrap();
    let first = home.0.join("notify");
    put_program(&first);
    std::fs::write(&first, "#!/no/such/interpreter\n").unwrap();
    let second = later.join("notify");
    put_program(&second);
    std::fs::write(second, "#!/bin/sh\n: > called\n").unwrap();
    let path = std::env::join_paths([&home.0, &later]).unwrap();
    let sent = home.run("notify-test", "notify", Some(path));
    assert!(sent.status.success() && home.0.join("called").exists(), "{sent:?}");
}

/// A program that takes any argument and succeeds.
fn put_program(file: &Path) {
    #[cfg(windows)]
    std::fs::copy(std::env::var_os("ComSpec").unwrap(), file).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(file, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}
