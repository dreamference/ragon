//! A chain of Macs recorded on this box counts only while `[features] advisor_mac_chain` is on: without
//! it no hook is registered, nothing is handed to a session and no question is sent.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use ragon_advise::setup;
use ragon_advise::stub::{Mode, Stub};
use ragon_launcher::advise::{export_setup_env_for, register, run_cli};
use std::path::Path;

fn record(dir: &Path, url: &str) {
    let (key, peers) = (b"fixture local key", b"ssh-ed25519 fixture peer key");
    std::fs::write(dir.join("link.key"), key).unwrap();
    std::fs::write(dir.join("link.peers"), peers).unwrap();
    std::fs::write(dir.join("link.bind"), setup::binding_digest("mini-b", url, "", b"", key, peers)).unwrap();
    let machines = ["mini-a", "mini-b", "mini-c"].map(|name| serde_json::json!({"name": name, "node": name, "key": ""}));
    let state = serde_json::json!({"installed": true, "half": 0, "peer": "mini-b", "url": url, "ca_file": "", "machines": machines});
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
}

#[test]
fn a_recorded_chain_is_asked_only_while_its_switch_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let (state, codex, settings) = (dir.path().join("advisor"), dir.path().join("codex"), dir.path().join("dreamference.toml"));
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&codex).unwrap();
    // SAFETY: this test runs in its own process, and sets the variables before it starts the stub.
    unsafe {
        std::env::set_var("RAGON_ADVISOR_STATE_DIR", &state);
        std::env::set_var("RAGON_ADVISOR_HOME", codex.join("advisor"));
        std::env::set_var("DREAMFERENCE_CONFIG_PATH", &settings);
    }
    let stub = Stub::start(Mode::Normal, vec![]);
    record(&state, &stub.url());
    let ask = || run_cli(&["What changed?".to_string()]);
    let config = codex.join("config.toml");
    let start = |switch: &str| {
        std::fs::write(&settings, switch).unwrap();
        export_setup_env_for(Some("exec"));
        register(&codex, false);
        // Windows gets the hook's command in base64; the label beside it is plain everywhere.
        let hooked = std::fs::read_to_string(&config).unwrap_or_default().contains("is reviewing");
        (hooked, std::env::var("RAGON_ADVISOR_URL").ok())
    };

    for off in ["", "[features]\nadvisor_mac_chain = false\n", "[features]\nadvisor_mac_chain = \"true\"\n"] {
        assert_eq!(start(off), (false, None), "{off:?}");
        assert_eq!(ask(), 1);
        assert!(stub.requests().is_empty(), "{off:?}");
    }

    let on = "[features]\nadvisor_mac_chain = true\n";
    assert_eq!(start(on), (true, Some(stub.url())));
    assert_eq!((ask(), stub.completions()), (0, 1));

    assert_eq!(start(""), (false, None), "switched off again: the hooks of the earlier session go");
    assert_eq!((ask(), stub.completions()), (1, 1));
}
