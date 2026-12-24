//! Which model server a scheduler takes that is given a saved `vllm_host`, or that finds it in the file. The
//! tests here set this process's environment, as the scheduler reads it, so they have a program of their own.
#![cfg(unix)]

mod common;

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ragon_automations::{AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, NightRole, RunRecord, Sidecar, SidecarKind};
use ragon_automations_sched::engine::Machine;
use ragon_automations_sched::host::HostMachine;

const OWN: &str = "http://127.0.0.1:8000";
const PRIMARY: &str = "http://192.0.2.10:8000";

/// Held by the test that uses the environment.
static ENVIRONMENT: Mutex<()> = Mutex::new(());

/// The environment of a scheduler of the person at `home`, with `more` in it.
fn environment(home: &Path, more: &[(&str, &str)]) {
    // SAFETY: each test holds ENVIRONMENT, and nothing else in this program reads the environment now.
    unsafe {
        for name in ["RAGON_NODE", "RAGON_SESSION_NODE", "RAGON_SAVED_VLLM_HOST", "DREAMFERENCE_VLLM_HOST", "DREAMFERENCE_CONFIG_PATH"] {
            std::env::remove_var(name);
        }
        std::env::set_var("HOME", home);
        std::env::set_var("CODEX_HOME", home.join(".ragon"));
        for (name, value) in more {
            std::env::set_var(name, value);
        }
    }
}

/// The model server that a Night Shift window is started with: the one run a paired machine still does.
fn the_window_calls(home: &Path) -> String {
    let told = home.join("told");
    let _ = std::fs::remove_file(&told);
    let admin = home.join("ragon-admin");
    common::script(&admin, 0o755, &format!("#!/bin/sh\nprintf %s \"$DREAMFERENCE_VLLM_HOST\" > '{}'\n", told.display()));
    let mut machine = HostMachine::new(home, &home.join(".ragon")).with_night_admin(vec![admin.into_os_string()]);
    let file = AutomationFile::new(
        AutomationCreate {
            id: Some("night-shift".to_string()),
            kind: AutomationKind::Cron,
            name: "Night Shift".to_string(),
            prompt: "Run the queue.".to_string(),
            status: AutomationStatus::Active,
            rrule: "FREQ=DAILY;BYHOUR=1;BYMINUTE=0".to_string(),
            cwds: Vec::new(),
            model: None,
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: Default::default(),
        },
        0,
    )
    .unwrap();
    let window = Sidecar { kind: Some(SidecarKind::Night), role: Some(NightRole::Window), ..Sidecar::default() };
    machine.start(&file, &window, &RunRecord::starting("run-1", "night-shift", 0, 0, None)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while machine.running(true) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
        machine.refresh();
    }
    std::fs::read_to_string(&told).unwrap()
}

/// Tracker #1745.
#[test]
fn a_saved_address_of_a_paired_machine_leads_to_its_primary_and_a_typed_one_stays() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let home = dir.path();
    let (config, ragon) = (home.join(".config/dreamference"), home.join(".ragon"));
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&ragon).unwrap();
    std::fs::write(config.join("node-id"), "this-node\n").unwrap();
    let given = |host: &str, saved: bool| {
        let typed = ("DREAMFERENCE_VLLM_HOST", host);
        let both = [typed, ("RAGON_SAVED_VLLM_HOST", host)];
        environment(home, if saved { &both } else { &both[..1] });
        the_window_calls(home)
    };
    assert_eq!(given(OWN, true), OWN, "a machine that follows nobody serves itself");

    let pin = config.join("primary-jwt.pub.pem");
    if cfg!(target_os = "macos") {
        std::fs::write(&pin, "damaged").unwrap();
        assert!(given(OWN, true).contains("primary-not-known.invalid"), "the pin names nobody");
        assert_eq!(given(OWN, false), OWN, "typed");
        std::fs::remove_file(&pin).unwrap();
    }

    std::fs::write(config.join("node-advertise.json"), r#"{"primary": "primary-id"}"#).unwrap();
    assert!(given(OWN, true).contains("primary-not-known.invalid"), "its address is not known here yet");
    std::fs::write(ragon.join("node.json"), r#"{"node": "primary-id", "address": "192.0.2.10", "model_port": 8000}"#).unwrap();
    for saved in [OWN, "http://localhost:8000", "http://localhost.:8000"] {
        assert_eq!(given(saved, true), PRIMARY, "{saved}");
    }
    assert_eq!(given(OWN, false), OWN, "typed");
}

/// Tracker #1805: the service of `ragon automations enable` gets no address from a launcher.
#[test]
fn a_scheduler_that_is_given_no_address_reads_the_saved_one() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let home = dir.path();
    let config = home.join(".config/dreamference");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(home.join(".ragon")).unwrap();
    let save = |text: &str| std::fs::write(config.join("config.toml"), text).unwrap();
    let calls = |more: &[(&str, &str)]| {
        environment(home, more);
        the_window_calls(home)
    };
    let own = calls(&[]);
    assert!(own.starts_with("http://127.0.0.1:"), "nothing is saved: {own}");
    save("vllm_host = \"http://192.0.2.7:9000\"\n");
    assert_eq!(calls(&[]), "http://192.0.2.7:9000");
    assert_eq!(calls(&[("DREAMFERENCE_VLLM_HOST", OWN)]), OWN, "typed");
    save("vllm_host = \"192.0.2.7\"\n");
    assert_eq!(calls(&[]), "http://192.0.2.7:8000", "an address alone, as the launcher reads it");
    for nothing in ["vllm_host = \" \"\n", "vllm_host = 7\n", "vllm_host = \n"] {
        save(nothing);
        assert_eq!(calls(&[]), own, "{nothing}");
    }
    let named = home.join("named.toml");
    std::fs::write(&named, format!("vllm_host = \"{PRIMARY}\"\n")).unwrap();
    assert_eq!(calls(&[("DREAMFERENCE_CONFIG_PATH", named.to_str().unwrap())]), PRIMARY);

    // On a paired machine a saved address of its own is its primary's.
    save("vllm_host = \"http://localhost:8000\"\n");
    std::fs::write(config.join("node-id"), "this-node\n").unwrap();
    std::fs::write(config.join("node-advertise.json"), r#"{"primary": "primary-id"}"#).unwrap();
    std::fs::write(home.join(".ragon/node.json"), r#"{"node": "primary-id", "address": "192.0.2.10", "model_port": 8000}"#).unwrap();
    assert_eq!(calls(&[]), PRIMARY);
}
