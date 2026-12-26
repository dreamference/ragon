//! `Environment::from_process` picks the local server's port: `RAGON_WEB_PORT` wins, else what
//! the running server wrote to `<codex_home>/web/server.json`, else 3100. This file holds ONE
//! test so that mutating the process environment cannot race another test in the binary.

use ragon_automations_cli::Environment;

#[test]
fn from_process_reads_the_port_from_server_json_unless_the_env_var_is_set() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("web")).unwrap();
    std::fs::write(home.path().join("web/server.json"), r#"{"pid": 7, "port": 8788}"#).unwrap();
    // SAFETY: this binary has a single test, so no other thread reads or writes the environment.
    unsafe {
        std::env::set_var("HOME", home.path());
        std::env::set_var("CODEX_HOME", home.path());
        std::env::remove_var("RAGON_WEB_PORT");
    }
    assert_eq!(Environment::from_process().unwrap().local_web_port, 8788);
    unsafe { std::env::set_var("RAGON_WEB_PORT", "4242") };
    assert_eq!(Environment::from_process().unwrap().local_web_port, 4242);
    std::fs::remove_file(home.path().join("web/server.json")).unwrap();
    unsafe { std::env::remove_var("RAGON_WEB_PORT") };
    assert_eq!(Environment::from_process().unwrap().local_web_port, 3100);
    // #3877: doctor reads the administrator's file where the scheduler reads it, wherever the test runs.
    unsafe { std::env::remove_var("RAGON_REQUIREMENTS_TOML") };
    let path = Environment::from_process().unwrap().system_requirements_path.unwrap();
    assert_eq!(path, ragon_automations_sched::host::system_requirements_path().unwrap());
    #[cfg(windows)]
    assert!(path.ends_with(r"OpenAI\Codex\requirements.toml"), "{}", path.display());
}
