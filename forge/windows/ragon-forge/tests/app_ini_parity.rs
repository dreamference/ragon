//! The native `app.ini` is the Linux nodes' file but for a closed list of keys
//! (`NATIVE_KEYS`, `NATIVE_ADDED`). The Linux renders are recorded in tests/fixtures/ (same host,
//! role and secrets); tests/test_forge_native.py fails when Python's render drifts from them.

use std::collections::BTreeMap;

use ragon_forge_native::app_ini::{NATIVE_ADDED, NATIVE_KEYS, SECRET_KEYS, parse, render};
use ragon_forge_native::settings::Paths;

fn check(role: &str, linux: &str) {
    let secrets: BTreeMap<String, String> =
        SECRET_KEYS.iter().map(|(s, k)| (format!("{s}.{k}"), format!("{k}-value"))).collect();
    let native = parse(&render(&Paths::at(r"C:\ProgramData\Ragon\forge"), "node", role, "ragon", &secrets));
    let linux = parse(linux);
    for (key, value) in &linux {
        if NATIVE_KEYS.contains(&key.as_str()) {
            assert!(native.contains_key(key), "{role}: {key} missing natively");
        } else {
            assert_eq!(native.get(key), Some(value), "{role}: {key} differs from the Linux file");
        }
    }
    let added: Vec<String> = native.keys().filter(|k| !linux.contains_key(*k)).cloned().collect();
    let mut allowed: Vec<String> = NATIVE_ADDED.iter().map(|(s, k, _)| format!("{s}.{k}")).collect();
    allowed.sort();
    assert_eq!(added, allowed, "{role}: only the named native settings are added");
    for (s, k, v) in NATIVE_ADDED {
        assert_eq!(native[&format!("{s}.{k}")], v);
    }
}

#[test]
fn the_record_file_matches_linux_but_for_the_named_keys() {
    check("record", include_str!("fixtures/linux-record-app.ini"));
}

#[test]
fn the_mirror_file_matches_linux_but_for_the_named_keys() {
    check("mirror", include_str!("fixtures/linux-mirror-app.ini"));
}
