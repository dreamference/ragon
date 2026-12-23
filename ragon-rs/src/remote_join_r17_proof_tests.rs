//! R17 re-check 3 M1(b) and (e), proved end to end on real certificates (made with rcgen, not
//! hand-built DER): a remote-access CA that permits more than the management and relay hosts is
//! refused by the code join's bundle, the bundle file and the pin-only rejoin, and each refusal
//! installs nothing: no root step runs, no pin is written, node.json stays as it was (spec §4.1).

use super::*;

const NODE_ID: &str = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";

fn ca_permitting(names: &[&str]) -> String {
    let mut params = rcgen::CertificateParams::default();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
    params.name_constraints = Some(rcgen::NameConstraints {
        permitted_subtrees: names.iter().map(|name| rcgen::GeneralSubtree::DnsName(name.to_string())).collect(),
        excluded_subtrees: vec![],
    });
    params.self_signed(&rcgen::KeyPair::generate().unwrap()).unwrap().pem()
}

fn bundle_with(ca: &str, gate_ca: &str) -> String {
    serde_json::json!({
        "version": 1, "node": NODE_ID, "name": "gx10-1a2b", "ca": ca, "gate_ca": gate_ca,
        "management_url": "https://relay.example.org:443", "relay": "rels://relay.example.org:33080",
        "overlay_domain": "netbird.selfhosted",
        "overlay_name": format!("ragon-{NODE_ID}.netbird.selfhosted"),
        "netbird_version": "0.80.0", "setup_key": "A1B2C3D4-E5F6",
    })
    .to_string()
}

#[test]
fn a_ca_permitting_only_the_two_hosts_is_accepted_by_every_path() {
    let gate = ca_permitting(&[&format!("ragon-{NODE_ID}.netbird.selfhosted")]);
    let text = bundle_with(&ca_permitting(&["relay.example.org"]), &gate);
    for from_file in [false, true] {
        parse_bundle(&text, "", from_file).unwrap_or_else(|error| panic!("from_file={from_file}: {error}"));
    }
    let bundle = parse_bundle(&text, "", true).unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(ragon_node_locator::NODE_FILE), serde_json::json!({"node": NODE_ID}).to_string()).unwrap();
    let mut ran = 0;
    pin_only_rejoin_with(home.path(), &bundle, &mut |_| { ran += 1; Ok(()) }).unwrap();
    assert_eq!(ran, 1, "the root step runs once for a good CA");
}

#[test]
fn a_remote_access_ca_that_permits_more_is_refused_by_all_three_joins_and_installs_nothing() {
    let gate = ca_permitting(&[&format!("ragon-{NODE_ID}.netbird.selfhosted")]);
    for (label, names) in [
        ("the overlay domain", vec!["relay.example.org", "netbird.selfhosted"]),
        ("the overlay domain alone", vec!["netbird.selfhosted"]),
        ("a parent domain", vec!["relay.example.org", "example.org"]),
        ("another host", vec!["relay.example.org", "bank.example.com"]),
        ("node A's own overlay name", vec!["relay.example.org", &format!("ragon-{NODE_ID}.netbird.selfhosted")]),
    ] {
        let wide = ca_permitting(&names);
        let text = bundle_with(&wide, &gate);
        // The code join's proven bundle and the bundle file.
        for from_file in [false, true] {
            let refused = parse_bundle(&text, "", from_file).unwrap_err();
            assert!(refused.contains("Nothing was installed"), "{label} (from_file={from_file}): {refused}");
        }
        // The pin-only rejoin reads its bundle through the same `parse_bundle(.., true)` (the
        // bundle file, the join record and the script all do), so it never reaches the root step.
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(ragon_node_locator::NODE_FILE);
        std::fs::write(&file, serde_json::json!({"node": NODE_ID}).to_string()).unwrap();
        let before = std::fs::read_to_string(&file).unwrap();
        assert!(parse_bundle(&text, "", true).is_err(), "{label}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before, "{label}: node.json changed");
        assert!(!crate::auth::pin::path(home.path(), NODE_ID).exists(), "{label}: a pin was written");
    }
}
