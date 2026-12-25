//! Every part that a Windows node's service starts reads the air gap that Admin writes, in the node's
//! web home, and the service profile's beside it (tracker #2985). A test binary of its own, since the
//! choice holds for the whole process.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// One test: the choice is the process's, made once, as at the start of the service.
#[test]
#[ignore = "bug #2985"]
fn every_part_of_a_windows_node_is_given_the_home_that_admin_writes_to() {
    let top: PathBuf = std::env::temp_dir().join(format!("rnh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let (root, profile) = (top.join("ProgramData").join("Ragon"), top.join("service-profile"));
    let state = root.join("node");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&profile).unwrap();

    ragon_supervisor::node_home::enter(&state, Some(profile.clone()));

    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("sidecars");
    let plans = ragon_supervisor::sidecar_run::plans(&state, &shipped).unwrap();
    let mut seen = Vec::new();
    let mut wrong = Vec::new();
    for plan in &plans {
        let given: BTreeMap<String, String> = ragon_supervisor::sidecar_run::base_env(plan).into_iter().collect();
        seen.push(plan.id.as_str());
        if !is_the_nodes(|name| given.get(name).map(OsString::from), &root, &profile) {
            wrong.push(plan.id.as_str());
        }
    }
    for part in ["search", "bridge-telegram", "netbird-tunnel", "web"] {
        assert!(seen.contains(&part), "{part} is not among the shipped parts: {seen:?}");
    }
    #[cfg(unix)]
    if !the_exporter_is_given_it(&root, &profile) {
        wrong.push("telemetry-export");
    }
    std::fs::remove_dir_all(&top).unwrap();
    assert_eq!(wrong, Vec::<&str>::new(), "these read the service profile alone");
}

/// On Windows `USERPROFILE` is the home folder, and another folder in `HOME` is read beside it, the
/// strictest air gap of both (`ragon_airgapped::with_old_home`).
fn is_the_nodes(given: impl Fn(&str) -> Option<OsString>, root: &Path, profile: &Path) -> bool {
    let web = root.join("web");
    given("USERPROFILE").as_deref() == Some(web.as_os_str())
        && given("HOME").as_deref() == Some(profile.as_os_str())
        && given("CODEX_HOME").as_deref() == Some(web.join(".ragon").as_os_str())
}

/// A stand-in exporter writes down what it was started with.
#[cfg(unix)]
fn the_exporter_is_given_it(root: &Path, profile: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let (program, given) = (root.join("exporter"), root.join("given"));
    let script = format!("#!/bin/sh\nprintf '%s\\n' \"$USERPROFILE\" \"$HOME\" \"$CODEX_HOME\" > '{}'\necho done\n", given.display());
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let writer = ragon_log::telemetry::Writer::start(true, &root.join("t")).unwrap().unwrap();
    let exporter = ragon_supervisor::telemetry_export::Exporter::start(&program, &writer).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while exporter.says().next().is_none() {
        assert!(std::time::Instant::now() < end, "the stand-in said nothing");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let text = std::fs::read_to_string(given).unwrap();
    let values: BTreeMap<&str, &str> = ["USERPROFILE", "HOME", "CODEX_HOME"].into_iter().zip(text.lines()).collect();
    is_the_nodes(|name| values.get(name).map(OsString::from), root, profile)
}
