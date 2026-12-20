//! Rows 6 and 7 of the 0.9.11 advisor plan: the exports and the off-by-default come from the setup
//! state: set up, not set up and removed.
use ragon_advise::setup::{self, Setup};
use ragon_advise::{Env, Event, run_hook};
use std::path::PathBuf;

fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-advise-setup-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn state(dir: &PathBuf, json: &str) {
    std::fs::write(dir.join("state.json"), json).unwrap();
}

fn paired(dir: &PathBuf) {
    std::fs::write(dir.join("link.key"), "k").unwrap();
    std::fs::write(dir.join("link.peers"), "p").unwrap();
}

const SET_UP: &str = r#"{"installed": true, "half": 0, "peer": "b", "link": "1 ms", "url": "https://10.0.0.2:8730", "ca_file": "/x/ca.pem"}"#;
const REMOVED: &str = r#"{"installed": false, "half": null, "peer": "b", "link": "1 ms", "url": "", "ca_file": ""}"#;

#[test]
fn a_set_up_advisor_exports_the_url_the_ca_and_paired() {
    let d = dir("up");
    state(&d, SET_UP);
    paired(&d);
    let vars = setup::exports(&setup::read(&d));
    assert_eq!(
        vars,
        vec![
            ("RAGON_ADVISOR_URL", "https://10.0.0.2:8730".to_string()),
            ("RAGON_ADVISOR_PAIRED", "1".to_string()),
            ("RAGON_ADVISOR_CA", "/x/ca.pem".to_string()),
        ]
    );
}

#[test]
fn a_box_that_was_never_set_up_exports_nothing() {
    let d = dir("never");
    assert_eq!(setup::read(&d), Setup::default());
    assert!(setup::exports(&setup::read(&d)).is_empty());
    state(&d, "not json");
    assert!(setup::exports(&setup::read(&d)).is_empty());
}

#[test]
fn a_removed_advisor_exports_nothing_even_with_a_stale_address() {
    let d = dir("removed");
    state(&d, REMOVED);
    assert!(setup::exports(&setup::read(&d)).is_empty());
    state(&d, r#"{"installed": false, "url": "https://10.0.0.2:8730"}"#);
    assert!(setup::exports(&setup::read(&d)).is_empty());
}

#[test]
fn an_address_without_a_ca_exports_no_ca() {
    let d = dir("noca");
    state(&d, r#"{"installed": true, "peer": "b", "url": "http://127.0.0.1:8730", "ca_file": ""}"#);
    paired(&d);
    let names: Vec<_> = setup::exports(&setup::read(&d)).into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["RAGON_ADVISOR_URL", "RAGON_ADVISOR_PAIRED"]);
}

#[test]
fn off_comes_from_the_setup_state_not_from_the_url_being_unset() {
    // An address is set, but the state says not set up: the hook consults nothing.
    let d = dir("gate");
    let mut env = Env::new(&d.join("advisor"));
    env.url = Some("http://127.0.0.1:9".to_string());
    env.set_up = false;
    let input = r#"{"hook_event_name":"Stop","transcript_path":"/nonexistent"}"#;
    let ledger = |_: &str, _: &std::path::Path| String::new();
    assert!(run_hook(Event::Stop, input, &env, &ledger).is_none());
    assert!(!d.join("advisor/calls.jsonl").exists(), "nothing is recorded: no consult was made");
}

#[test]
fn an_address_without_a_pairing_provenance_exports_nothing() {
    // AD1 F1: installed and a URL alone (a hand-written or copied state, or an environment-selected
    // folder) do not make the endpoint paired.
    let d = dir("noprov");
    state(&d, SET_UP);
    assert!(setup::exports(&setup::read(&d)).is_empty(), "no link files beside the state");
    std::fs::write(d.join("link.key"), "k").unwrap();
    assert!(setup::exports(&setup::read(&d)).is_empty(), "the peer's key file is missing");
    paired(&d);
    assert_eq!(setup::exports(&setup::read(&d)).len(), 3);
    state(&d, r#"{"installed": true, "url": "https://10.0.0.2:8730", "ca_file": "/x/ca.pem"}"#);
    assert!(setup::exports(&setup::read(&d)).is_empty(), "no peer recorded");
}
