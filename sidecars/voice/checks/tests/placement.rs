//! Linux launch drill for the voice descriptor. A child records its arguments and environment.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ragon_supervisor::fleet::{Answer, Fleet};
use ragon_supervisor::sidecar::{Descriptor, Folders, Policy, Settings, Tier};
use ragon_supervisor::sidecar_run::{Alive, make};

const VOICE: &str = include_str!("../../../../ragon-rs/supervisor/sidecars/voice.json");
const POLICY: &str = include_str!("../../../../ragon-rs/supervisor/sidecars/policy.json");

#[test]
fn the_voice_child_receives_its_device_and_start_mode_at_launch() {
    let policy = Policy::parse(POLICY, "policy.json").unwrap();
    let descriptor = Descriptor::parse(VOICE, "voice.json").unwrap();
    for (tier, budget_mb, decision, device, mode) in [
        (Tier::Small, 1279, "denied", "cpu", "on_demand"),
        (Tier::Small, 1280, "granted", "auto", "on_demand"),
        (Tier::Large, 1280, "granted", "auto", "always"),
    ] {
        let root = std::env::temp_dir().join(format!(
            "voice-launch-{}-{budget_mb}-{mode}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        let folders = Folders {
            install: root.join("bin"),
            data_root: root.join("data"),
            state: root.join("state"),
        };
        let plan = descriptor
            .plan(&policy, &Settings::default(), tier, &folders)
            .unwrap();
        fs::create_dir_all(plan.program.parent().unwrap()).unwrap();
        let script = r#"#!/bin/sh
set -eu
printf '%s\n' "$RAGON_SIDECAR_GPU" "$RAGON_SIDECAR_START_MODE" "$@" > "$0.part"
mv "$0.part" "$0.seen"
"#;
        fs::write(&plan.program, script).unwrap();
        fs::set_permissions(&plan.program, fs::Permissions::from_mode(0o700)).unwrap();
        let seen = plan.program.with_extension("exe.seen");
        let mut fleet = Fleet::new(
            vec![plan],
            |p| {
                (
                    make(p, &Arc::new(AtomicBool::new(false))).0,
                    Box::new(Alive),
                )
            },
            Arc::new(|_, _| None),
        )
        .with_gpu_budget(Some(budget_mb));
        if tier == Tier::Small {
            assert_eq!(fleet.request_start("voice"), Answer::Done);
        }
        let start = Instant::now();
        fleet.tick(start);
        while !seen.exists() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let observed = fs::read_to_string(seen);
        fleet.stop_all();
        fs::remove_dir_all(&root).unwrap();
        let observed = observed.expect("voice child did not report its launch arguments");
        let mut lines = observed.lines();
        assert_eq!(lines.next(), Some(decision));
        assert_eq!(lines.next(), Some(mode));
        let args: Vec<_> = lines.collect();
        let devices: Vec<_> = args
            .windows(2)
            .filter(|pair| pair[0] == "--device")
            .map(|pair| pair[1])
            .collect();
        assert_eq!(devices, [device]);
    }
}
