//! The Mac node's picture-input setting and its launch-time application.

use std::fs;
#[cfg(unix)]
use std::fs::OpenOptions;
use std::io;
use std::path::Path;
use std::process::Command;

use serde_json::{Map, Value};

const KEY: &str = "picture_input";
const SETTINGS: &str = ".config/dreamference/node-advertise.json";
const MIN_MEMORY_GB: u32 = 64;
const FLAG: &str = "--vision";
const UPDATE: &str = "This Mac's engine does not support picture input yet. It will start with pictures off.";
pub const FIELD: &str = "pictureInput";
pub const HELP: &str = "On a 64 GB Mac the node then holds one conversation at a time instead of two.";
pub const RESTART: &str = "This change takes effect at the next engine start.";
pub const UNAVAILABLE: &str = "Picture input requires a Mac with at least 64 GB of memory.";

pub fn available(memory_gb: Option<u32>) -> bool {
    memory_gb.is_some_and(|gb| gb >= MIN_MEMORY_GB)
}

/// Installed memory, in the same GiB as the Metal recipe rows.
pub fn memory_gb() -> Option<u32> {
    let output = Command::new("/usr/sbin/sysctl").args(["-n", "hw.memsize"]).output().ok()?;
    output.status.success().then_some(())?;
    parse_memsize(std::str::from_utf8(&output.stdout).ok()?)
}

pub fn parse_memsize(text: &str) -> Option<u32> {
    let bytes: u64 = text.trim().parse().ok()?;
    u32::try_from(bytes >> 30).ok()
}

fn settings(path: &Path) -> io::Result<Map<String, Value>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(serde_json::from_str(&text)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Map::new()),
        Err(error) => Err(error),
    }
}

pub fn requested(home: &Path) -> bool {
    settings(&home.join(SETTINGS)).is_ok_and(|settings| settings.get(KEY) == Some(&Value::Bool(true)))
}

/// Merge using the same sibling lock as the other writers of node-advertise.json.
pub fn change(home: &Path, memory_gb: Option<u32>, on: bool) -> Result<(), String> {
    if !available(memory_gb) {
        return Err(UNAVAILABLE.into());
    }
    write(home, on).map_err(|error| format!("Could not save the node's picture input setting. {error}"))
}

#[cfg(unix)]
fn write(home: &Path, on: bool) -> io::Result<()> {
    let path = home.join(SETTINGS);
    fs::create_dir_all(path.parent().expect("settings have a parent directory"))?;
    let lock = OpenOptions::new().create(true).append(true).open(path.with_extension("lock"))?;
    lock.lock()?;
    let mut settings = settings(&path)?;
    settings.insert(KEY.into(), Value::Bool(on));
    let mut text = serde_json::to_vec_pretty(&settings)?;
    text.push(b'\n');
    crate::private_file::write_settings(&path, &text)
}

#[cfg(not(unix))]
fn write(_home: &Path, _on: bool) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, UNAVAILABLE))
}

/// Runs the local server command against the same settings the supervisor reads.
pub fn cli(home: &Path, memory_gb: Option<u32>, args: &[String]) -> Result<String, String> {
    if !available(memory_gb) {
        return Err(UNAVAILABLE.into());
    }
    match args {
        [] => {
            let saved = settings(&home.join(SETTINGS))
                .map_err(|error| format!("Could not read the node's picture input setting. {error}"))?;
            let state = if saved.get(KEY) == Some(&Value::Bool(true)) { "on" } else { "off" };
            Ok(format!("Picture input is {state}. {RESTART} {HELP}"))
        }
        [arg] if arg == "--help" => Ok(format!("Usage: ragon server pictures [on|off]\n{RESTART} {HELP}")),
        [arg] if arg == "on" || arg == "off" => {
            change(home, memory_gb, arg == "on")?;
            Ok(format!("Saved. {RESTART} {HELP}"))
        }
        _ => Err("Usage: ragon server pictures [on|off]".into()),
    }
}

/// Runs the picture command for a daemon node under an effective user ID.
pub fn daemon_cli(home: &Path, memory_gb: Option<u32>, caller: u32, role_uid: Option<u32>, args: &[String]) -> Result<String, String> {
    if !available(memory_gb) {
        return Err(UNAVAILABLE.into());
    }
    if role_uid != Some(caller) && let [arg] = args && matches!(arg.as_str(), "on" | "off") {
        return Err(format!(
            "sudo -u {} /usr/local/lib/ragon/bin/ragon server pictures {arg}",
            crate::macos_launchd::ROLE_ACCOUNT
        ));
    }
    cli(home, memory_gb, args)
}

/// Apply just before a child starts so changes also reach watchdog and model-swap restarts.
/// The built-in Mac command uses env with its projection setting, even in saved launchd plists.
pub fn apply(
    command: &mut Command,
    program: &Path,
    args: &[String],
    home: &Path,
    memory_gb: Option<u32>,
) -> Option<&'static str> {
    let [projection, rest @ ..] = args else { return None };
    if program != Path::new("/usr/bin/env") || !projection.starts_with("RAGON_METAL_PROJ=") {
        return None;
    }
    let rest = match rest {
        [ane, rest @ ..] if ane.starts_with("RAGON_METAL_ANE=") => rest,
        _ => rest,
    };
    let (binary, flags) = rest.split_first()?;
    if Path::new(binary).file_name()?.to_str()? != "ragon-serve"
        || flags.iter().any(|arg| arg == FLAG || arg.starts_with("--vision="))
        || !requested(home)
    {
        return None;
    }
    if !available(memory_gb) {
        return Some(UNAVAILABLE);
    }
    if !supports_vision(Path::new(binary)) {
        return Some(UPDATE);
    }
    command.args([FLAG, "on"]);
    None
}

fn supports_vision(binary: &Path) -> bool {
    // Older pinned Metal engines have no feature manifest. Their --help exits before model load.
    Command::new(binary).arg("--help").output().is_ok_and(|output| {
        output.status.success()
            && [output.stdout, output.stderr].iter().any(|stream| {
                String::from_utf8_lossy(stream)
                    .split_ascii_whitespace()
                    .any(|word| word.trim_start_matches('[') == FLAG)
            })
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{core::Engine, process::ChildEngine};
    use std::{fs, io::Read, os::unix::fs::PermissionsExt};

    fn fixture(home: &Path, vision_flag: bool) -> ChildEngine {
        let engine = home.join("ragon-serve");
        let help = if vision_flag { "[--vision on|off]" } else { "" };
        fs::write(&engine, format!(
            "#!/bin/sh\nif [ \"$1\" = --help ]; then echo 'Usage: ragon-serve {help}' >&2; exit 0; fi\nprintf '%s\\n' \"$@\"\n"
        )).unwrap();
        fs::set_permissions(&engine, fs::Permissions::from_mode(0o700)).unwrap();
        let args = vec!["RAGON_METAL_PROJ=q4".into(), engine.display().to_string(), "--model".into(), "fixture".into()];
        let mut child = ChildEngine::new("/usr/bin/env".into(), args, None).unwrap();
        child.capture = true;
        child
    }

    fn start(child: &mut ChildEngine, home: &Path, gb: u32) -> Vec<String> {
        child.mac_pictures = Some((home.to_path_buf(), Some(gb)));
        child.start().unwrap();
        let (mut out, _) = child.take_output().unwrap();
        let mut seen = String::new();
        out.read_to_string(&mut seen).unwrap();
        seen.lines().map(String::from).collect()
    }

    #[test]
    fn mac_pictures_preserve_the_node_settings_and_their_permissions() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(SETTINGS);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"advertise":true,"cluster_name":"test node"}"#).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        change(home.path(), Some(64), true).unwrap();
        assert_eq!(settings(&path).unwrap(), serde_json::json!({
            "advertise": true, "cluster_name": "test node", "picture_input": true
        }).as_object().unwrap().clone());
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o640);
    }

    #[test]
    fn mac_pictures_daemon_tells_root_and_other_accounts_the_command() {
        let home = tempfile::tempdir().unwrap();
        for (caller, role_uid, arg) in [(0, Some(401), "on"), (501, Some(401), "off"), (501, None, "on")] {
            assert_eq!(
                daemon_cli(home.path(), Some(64), caller, role_uid, &[arg.into()]).unwrap_err(),
                format!("sudo -u _ragon /usr/local/lib/ragon/bin/ragon server pictures {arg}"),
                "caller {caller}, role UID {role_uid:?}"
            );
        }
        assert!(!home.path().join(SETTINGS).exists());
    }

    #[test]
    fn mac_pictures_daemon_role_writes_and_the_owner_can_read_the_first_setting() {
        let home = tempfile::tempdir().unwrap();
        assert!(daemon_cli(home.path(), Some(64), 401, Some(401), &["on".into()]).unwrap().starts_with("Saved."));
        let mode = fs::metadata(home.path().join(SETTINGS)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644, "the owner can read, only the service account can write");
        assert!(daemon_cli(home.path(), Some(64), 501, Some(401), &[]).unwrap().starts_with("Picture input is on."));
    }

    #[test]
    fn mac_pictures_reach_the_engine_the_supervisor_starts() {
        use crate::cli::{self, NodeHooks};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        struct Mac(std::path::PathBuf);
        impl NodeHooks for Mac {
            fn mac_pictures(&self) -> Option<(std::path::PathBuf, Option<u32>)> {
                Some((self.0.clone(), Some(64)))
            }
        }

        let home = tempfile::tempdir().unwrap();
        change(home.path(), Some(64), true).unwrap();
        let engine = home.path().join("ragon-serve");
        let seen = home.path().join("argv");
        fs::write(&engine, r#"#!/bin/sh
if [ "$1" = --help ]; then echo '[--vision on|off]' >&2; exit 0; fi
printf '%s\n' "$@" > "$0.argv"
mv "$0.argv" "$(dirname "$0")/argv"
exec sleep 30
"#).unwrap();
        fs::set_permissions(&engine, fs::Permissions::from_mode(0o700)).unwrap();
        let state = home.path().join("state");
        let args = ["run", "--state-dir", state.to_str().unwrap(), "--", "/usr/bin/env",
            "RAGON_METAL_PROJ=q4", engine.to_str().unwrap(), "--model", "fixture"].map(String::from);
        let opts = cli::parse(&args).unwrap();
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let runner = scope.spawn(|| cli::supervise_with(&opts, &stop, &mut Mac(home.path().to_path_buf())));
            let until = Instant::now() + Duration::from_secs(10);
            while !seen.exists() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
            stop.store(true, Ordering::SeqCst);
            assert_eq!(runner.join().unwrap(), 0);
        });
        assert!(fs::read_to_string(&seen).unwrap().ends_with("--vision\non\n"));
    }

    #[test]
    fn mac_pictures_default_off_at_every_tier() {
        let home = tempfile::tempdir().unwrap();
        for gb in [32, 36, 48, 64, 96, 128, 256] {
            assert_eq!(start(&mut fixture(home.path(), true), home.path(), gb), ["--model", "fixture"]);
        }
    }

    #[test]
    fn mac_pictures_on_reaches_the_process() {
        let home = tempfile::tempdir().unwrap();
        change(home.path(), Some(64), true).unwrap();
        assert_eq!(start(&mut fixture(home.path(), true), home.path(), 64), ["--model", "fixture", "--vision", "on"]);
    }

    #[test]
    fn mac_pictures_small_mac_refuses_a_copied_setting_and_starts() {
        let home = tempfile::tempdir().unwrap();
        for gb in [32, 36, 48] {
            assert!(!available(Some(gb)));
            assert_eq!(change(home.path(), Some(gb), true).unwrap_err(), UNAVAILABLE);
        }
        change(home.path(), Some(64), true).unwrap();
        assert!(requested(home.path()));
        let mut child = fixture(home.path(), true);
        let mut command = Command::new(&child.program);
        assert_eq!(apply(&mut command, &child.program, &child.args, home.path(), Some(32)), Some(UNAVAILABLE));
        assert_eq!(start(&mut child, home.path(), 32), ["--model", "fixture"]);
    }

    #[test]
    fn mac_pictures_off_is_read_for_the_next_start() {
        let home = tempfile::tempdir().unwrap();
        change(home.path(), Some(64), true).unwrap();
        let mut child = fixture(home.path(), true);
        assert!(start(&mut child, home.path(), 64).ends_with(&["--vision".into(), "on".into()]));
        while child.try_wait().unwrap().is_none() {
            std::thread::yield_now();
        }
        change(home.path(), Some(64), false).unwrap();
        assert_eq!(start(&mut child, home.path(), 64), ["--model", "fixture"]);
    }

    #[test]
    fn mac_pictures_old_engine_receives_no_unknown_flag() {
        let home = tempfile::tempdir().unwrap();
        change(home.path(), Some(64), true).unwrap();
        let child = fixture(home.path(), false);
        let mut command = Command::new(&child.program);
        assert!(apply(&mut command, &child.program, &child.args, home.path(), Some(64)).is_some());
        assert_eq!(start(&mut fixture(home.path(), false), home.path(), 64), ["--model", "fixture"]);
    }
}
