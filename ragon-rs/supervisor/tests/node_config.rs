//! The Windows node's service reads the switches in the file Admin reads: the one in the node's web home
//! (tracker #2527). A test binary of its own, since the choice holds for the whole process.

use std::path::PathBuf;

/// One test: the choice is the process's, made once, as at the start of the service.
#[test]
fn the_node_service_and_its_exporter_read_the_config_that_admin_writes() {
    let top: PathBuf = std::env::temp_dir().join(format!("rnc-{}", std::process::id()));
    let root = top.join("ProgramData").join("Ragon");
    let _ = std::fs::remove_dir_all(&top);
    // As under `%ProgramData%\Ragon`: the web sidecar's `--node-home` is `web` beside the state folder.
    let web_home = root.join("web").join(".ragon");
    std::fs::create_dir_all(&web_home).unwrap();
    std::fs::write(web_home.join("config.toml"), "[features]\ntelemetry = true\n").unwrap();

    ragon_supervisor::telemetry::use_node_config(&root.join("node"));

    assert_eq!(ragon_log::telemetry::default_config(), Some(web_home.join("config.toml")));
    assert!(ragon_supervisor::telemetry::on());
    #[cfg(unix)]
    the_exporter_is_given_it(&root, &web_home);
    std::fs::remove_dir_all(&top).unwrap();
}

/// A stand-in exporter writes down the `CODEX_HOME` it was started with.
#[cfg(unix)]
fn the_exporter_is_given_it(root: &std::path::Path, web_home: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let (program, given) = (root.join("exporter"), root.join("given"));
    let script = format!("#!/bin/sh\nprintf %s \"$CODEX_HOME\" > '{}'\necho done\n", given.display());
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let writer = ragon_log::telemetry::Writer::start(true, &root.join("t")).unwrap().unwrap();
    let exporter = ragon_supervisor::telemetry_export::Exporter::start(&program, &writer).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while exporter.says().next().is_none() {
        assert!(std::time::Instant::now() < end, "the stand-in said nothing");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(std::fs::read_to_string(given).unwrap(), web_home.display().to_string());
}
