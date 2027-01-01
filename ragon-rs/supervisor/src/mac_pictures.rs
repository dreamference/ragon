//! The Mac node's picture-input setting and its launch-time application.

use std::path::Path;
use std::process::Command;

pub const HELP: &str = "On a 64 GB Mac the node then holds one conversation at a time instead of two.";
pub const UNAVAILABLE: &str = "Picture input requires a Mac with at least 64 GB of memory.";

pub fn available(_memory_gb: Option<u32>) -> bool {
    true
}

pub fn requested(_home: &Path) -> bool {
    false
}

pub fn change(_home: &Path, _memory_gb: Option<u32>, _on: bool) -> Result<(), String> {
    Ok(())
}

pub fn apply(
    _command: &mut Command,
    _program: &Path,
    _args: &[String],
    _home: &Path,
    _memory_gb: Option<u32>,
) -> Option<&'static str> {
    None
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
