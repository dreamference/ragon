use super::*;
use ragon_supervisor::json;

const NODE: &str = "01234567-89ab-cdef-0123-456789abcdef";

fn scratch(name: &str) -> (PathBuf, RemoteDirs) {
    let home = std::env::temp_dir().join(format!("ragon-setup-run-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let dirs = RemoteDirs::unix(&home);
    std::fs::create_dir_all(&dirs.state).unwrap();
    std::fs::create_dir_all(&dirs.server).unwrap();
    (home, dirs)
}

fn ok(dirs: &RemoteDirs, dns: &str, ssh: Option<&str>, existing: Option<&Value>) -> Inputs {
    inputs(dirs, dns, ssh, None, Some(NODE), existing).unwrap()
}

#[test]
fn the_inputs_are_checked_as_on_linux() {
    let (home, dirs) = scratch("inputs");
    let run = ok(&dirs, " Remote.Example.ORG. ", None, None);
    assert_eq!(run.dns_name, "remote.example.org");
    assert_eq!(run.scope, "example.org");
    assert_eq!(run.ssh_to, None);
    assert_eq!(run.overlay_name, format!("ragon-{NODE}.netbird.selfhosted"));
    assert_eq!(run.destination(), "remote.example.org");
    assert_eq!(inputs(&dirs, "localhost", None, None, Some(NODE), None).unwrap_err().0, 2);
    assert_eq!(inputs(&dirs, "bad_name.example.org", None, None, Some(NODE), None).unwrap_err().0, 2);
    let scope = inputs(&dirs, "remote.example.org", None, Some("other.org"), Some(NODE), None).unwrap_err();
    assert_eq!(scope, (2, "remote.example.org is not under the CA scope other.org.".into()));
    let no_node = inputs(&dirs, "remote.example.org", None, None, None, None).unwrap_err();
    assert_eq!(no_node.0, 1);
    assert!(no_node.1.contains("no node id"));
    assert_eq!(inputs(&dirs, "remote.example.org", None, None, Some("not-an-id"), None).unwrap_err().0, 1);
    assert_eq!(inputs(&dirs, "remote.example.org", None, None, Some(&NODE.to_uppercase()), None).unwrap_err().0, 1, "the canonical form only");
    assert_eq!(inputs(&dirs, "remote.example.org", Some("1.2.3.4"), None, Some(NODE), None).unwrap_err().0, 2, "an address is never written down");
    assert_eq!(ok(&dirs, "remote.example.org", Some("remote.example.org"), None).ssh_to, None);
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn a_rerun_keeps_the_ssh_alias_and_a_new_name_needs_a_ca_that_may_sign_it() {
    let (home, dirs) = scratch("rerun");
    let existing = json::parse(r#"{"dns_name": "remote.example.org", "ssh": "box-alias"}"#).unwrap();
    let run = ok(&dirs, "remote.example.org", None, Some(&existing));
    assert_eq!(run.ssh_to.as_deref(), Some("box-alias"));
    assert_eq!(run.destination(), "box-alias");
    assert_eq!(ok(&dirs, "remote.example.org", Some("other-alias"), Some(&existing)).ssh_to.as_deref(), Some("other-alias"));
    assert_eq!(ok(&dirs, "box.example.org", None, Some(&existing)).ssh_to, None, "the alias belongs to the old name");
    crate::ca::ensure(&dirs, &["remote.example.org", "relay.example.org"]).unwrap();
    assert!(inputs(&dirs, "relay.example.org", None, None, Some(NODE), Some(&existing)).is_ok(), "the CA may sign the relay's name");
    let sibling = inputs(&dirs, "box.example.org", None, None, Some(NODE), Some(&existing)).unwrap_err();
    assert_eq!(sibling.0, 1, "the narrowed CA no longer signs a sibling under the old scope");
    let moved = inputs(&dirs, "remote.other.org", None, None, Some(NODE), Some(&existing)).unwrap_err();
    assert_eq!(moved.0, 1);
    assert!(moved.1.contains("ragon node remote remove --purge, then ragon node remote setup remote.other.org"), "{}", moved.1);
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn the_plan_names_the_sidecars_the_box_and_the_alias() {
    let (home, dirs) = scratch("plan");
    let lines = plan_lines(&ok(&dirs, "remote.example.org", Some("box-alias"), None));
    assert_eq!(lines[0], "Remote access through remote.example.org (NetBird 0.80.0). This will:");
    assert!(lines.iter().any(|l| l.contains("sidecar netbird-server, on loopback")));
    assert!(lines.iter().any(|l| l.contains("SSH tunnel to remote.example.org (the node's sidecar netbird-tunnel)")));
    assert!(lines.iter().any(|l| l.contains(&format!("join the overlay as ragon-{NODE}.netbird.selfhosted"))));
    assert!(lines.iter().any(|l| l == "  On remote.example.org, over your SSH (ssh box-alias, root or passwordless sudo):"));
    assert!(lines.iter().any(|l| l.contains("name-constrained to remote.example.org and the relay")));
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn the_box_must_be_reachable_root_amd64_or_arm64_with_apt_or_dnf_and_an_ed25519_key() {
    let (home, dirs) = scratch("facts");
    let run = ok(&dirs, "remote.example.org", None, None);
    let facts = |text: &str| crate::box_deploy::parse_probe(text);
    let good = "arch=x86_64\nroot=yes\npackages=apt\nhost_key=ssh-ed25519 AAAA root@box\n";
    assert_eq!(box_problem(&facts(good), &run), None);
    assert_eq!(box_fact(&facts(good), "arch"), "amd64");
    assert_eq!(box_fact(&facts(good), "packages"), "apt");
    for (bad, says) in [
        (good.replace("root=yes", "root=no"), "neither root nor allowed passwordless sudo"),
        (good.replace("x86_64", "riscv64"), "neither amd64 nor arm64"),
        (good.replace("packages=apt", "packages="), "neither apt nor dnf"),
        (good.replace("ssh-ed25519 AAAA", "ssh-rsa AAAA"), "no ed25519 host key"),
    ] {
        assert!(box_problem(&facts(&bad), &run).unwrap().contains(says), "{says}");
    }
    let error = vec![("error".to_string(), "Permission denied (publickey).".to_string())];
    assert!(box_problem(&error, &run).unwrap().starts_with("`ssh remote.example.org` did not work: Permission denied"));
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn the_relay_keeps_its_public_certificate_once_it_has_one() {
    let (home, dirs) = scratch("relay");
    let node_ca = (dirs.state.join("certs/relay.crt"), dirs.state.join("certs/relay.key"));
    let existing = json::parse(r#"{"relay_name": "relay.example.org"}"#).unwrap();
    assert_eq!(relay_name(Some(&existing), "remote.example.org"), "relay.example.org");
    assert_eq!(relay_name(None, "remote.example.org"), "remote.example.org");
    assert_eq!(relay_files(&dirs, "remote.example.org", "remote.example.org", node_ca.clone()), node_ca);
    assert_eq!(relay_files(&dirs, "remote.example.org", "relay.example.org", node_ca.clone()), node_ca, "none issued yet");
    let public = crate::public_cert::files(&dirs, "relay.example.org", false);
    std::fs::create_dir_all(public.0.parent().unwrap()).unwrap();
    std::fs::write(&public.0, "c").unwrap();
    std::fs::write(&public.1, "k").unwrap();
    assert_eq!(relay_files(&dirs, "remote.example.org", "relay.example.org", node_ca), public);
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn only_one_of_the_nodes_own_names_counts_as_enrolled() {
    let record = |text: &str| json::parse(text).unwrap();
    let own = format!("ragon-{NODE}.netbird.selfhosted");
    let enrolled = record(&format!(r#"{{"node_peer": true, "overlay_name": "{}."}}"#, own.to_uppercase()));
    assert_eq!(enrolled_overlay_name(NODE, Some(&enrolled)), Some(own.clone()));
    let legacy = record(&format!(r#"{{"peer_check_pending": true, "overlay_name": "mightling-{NODE}.netbird.selfhosted"}}"#));
    assert_eq!(enrolled_overlay_name(NODE, Some(&legacy)), Some(format!("mightling-{NODE}.netbird.selfhosted")));
    let not_flagged = record(&format!(r#"{{"node_peer": "yes", "overlay_name": "{own}"}}"#));
    assert_eq!(enrolled_overlay_name(NODE, Some(&not_flagged)), None);
    let foreign = record(r#"{"node_peer": true, "overlay_name": "laptop.netbird.selfhosted"}"#);
    assert_eq!(enrolled_overlay_name(NODE, Some(&foreign)), None);
    assert_eq!(enrolled_overlay_name(NODE, None), None);
}

#[test]
fn the_record_keeps_what_a_rerun_must_and_says_how_far_the_peer_got() {
    let (home, dirs) = scratch("record");
    let existing = json::parse(
        r#"{"dns_name": "remote.example.org", "public_certificate": {"issued": "x"}, "relay_name": "relay.example.org",
            "relay_pushed": false, "node_peer": true, "overlay_name": "ragon-old.netbird.selfhosted", "stray": 1}"#,
    )
    .unwrap();
    let run = ok(&dirs, "remote.example.org", Some("box-alias"), Some(&existing));
    let own = run.overlay_name.clone();
    let confirmed = record(Some(&existing), &run, &PeerOutcome::Confirmed(own.clone()), "2026-12-18T10:00:00+0000");
    assert_eq!(confirmed.get("ssh").and_then(Value::as_str), Some("box-alias"));
    assert_eq!(confirmed.get("relay_name").and_then(Value::as_str), Some("relay.example.org"));
    assert!(confirmed.get("public_certificate").is_some());
    assert!(confirmed.get("relay_pushed").is_none(), "false is not kept");
    assert_eq!(confirmed.get("stray"), Some(&Value::num(1)), "a field this version does not know is kept");
    assert_eq!(confirmed.get("node_peer"), Some(&Value::Bool(true)));
    assert_eq!(confirmed.get("overlay_name").and_then(Value::as_str), Some(own.as_str()));
    assert_eq!(confirmed.get("netbird_version").and_then(Value::as_str), Some("0.80.0"));
    assert_eq!(confirmed.get("ca_scope").and_then(Value::as_str), Some("example.org"));
    let pending = record(Some(&existing), &run, &PeerOutcome::Pending(own.clone()), "t");
    assert_eq!(pending.get("peer_check_pending"), Some(&Value::Bool(true)));
    assert!(pending.get("node_peer").is_none());
    let kept = record(Some(&existing), &run, &PeerOutcome::NotJoined, "t");
    assert_eq!(kept.get("node_peer"), Some(&Value::Bool(true)), "a peer held before stays until a rerun says otherwise");
    assert_eq!(kept.get("overlay_name").and_then(Value::as_str), Some("ragon-old.netbird.selfhosted"));
    let fresh = record(None, &run, &PeerOutcome::NotJoined, "t");
    assert!(fresh.get("node_peer").is_none() && fresh.get("peer_check_pending").is_none());
    write_record(&dirs, &confirmed).unwrap();
    let back = json::parse(&std::fs::read_to_string(dirs.record()).unwrap()).unwrap();
    assert_eq!(back, confirmed);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dirs.record()).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn a_rerun_on_the_same_box_keeps_the_fields_it_does_not_write() {
    let (home, dirs) = scratch("unknown-fields");
    let others = [
        ("hooks_name", r#""hooks.example.org""#),
        ("hooks_cleanup", r#"{"active": true, "marker": "m", "name": "hooks.example.org", "removed": {"7": {"ttl": 300}}}"#),
        ("future_option", r#"{"values": [false, null, 0, 1234567890]}"#),
        ("future_off", "false"),
    ];
    let extra: String = others.iter().map(|(key, value)| format!(r#", "{key}": {value}"#)).collect();
    let existing = json::parse(&format!(
        r#"{{"dns_name": "remote.example.org", "ssh": "old-alias", "box_only": true, "peer_check_pending": true, "set_up": "before"{extra}}}"#
    ))
    .unwrap();
    let run = ok(&dirs, "remote.example.org", Some("remote.example.org"), Some(&existing));
    let own = run.overlay_name.clone();
    for peer in [PeerOutcome::NotJoined, PeerOutcome::Pending(own.clone()), PeerOutcome::Confirmed(own)] {
        write_record(&dirs, &record(Some(&existing), &run, &peer, "now")).unwrap();
        let back = json::parse(&std::fs::read_to_string(dirs.record()).unwrap()).unwrap();
        for (key, value) in others {
            assert_eq!(back.get(key), Some(&json::parse(value).unwrap()), "{key} after {peer:?}");
        }
        assert_eq!(back.get("set_up"), Some(&Value::str("now")));
        assert!(back.get("box_only").is_none() && back.get("ssh").is_none(), "setup's own fields are written anew");
        assert_eq!(back.get("peer_check_pending").is_some(), !matches!(peer, PeerOutcome::Confirmed(_)));
    }
    let text = std::fs::read_to_string(dirs.record()).unwrap();
    assert!(text.contains("1234567890") && !text.contains("1234567890.") && text.contains("300"), "{text}");
    let moved = ok(&dirs, "other.example.org", None, Some(&existing));
    let moved = record(Some(&existing), &moved, &PeerOutcome::NotJoined, "now");
    for (key, _) in others {
        assert!(moved.get(key).is_none(), "{key} belongs to the other box");
    }
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn a_rerun_writes_the_numbers_it_does_not_know_digit_for_digit() {
    let (home, dirs) = scratch("unknown-numbers");
    // Compared as text, not through the parser under test: an `f64` holds none of them.
    let numbers: Vec<_> = include_str!("../tests/fixtures/extension-numbers.txt")
        .lines()
        .collect();
    let fields: String = numbers.iter().enumerate().map(|(i, n)| format!(r#", "future_{i}": {n}"#)).collect();
    let text = format!(r#"{{"dns_name": "remote.example.org"{fields}, "nested": {{"ids": [{}]}}}}"#, numbers.join(", "));
    std::fs::create_dir_all(&dirs.state).unwrap();
    std::fs::write(dirs.record(), text).unwrap();
    for run in 1..=2 {
        let existing = json::parse(&std::fs::read_to_string(dirs.record()).unwrap()).unwrap();
        let inputs = ok(&dirs, "remote.example.org", None, Some(&existing));
        write_record(&dirs, &record(Some(&existing), &inputs, &PeerOutcome::NotJoined, "now")).unwrap();
        let written = std::fs::read_to_string(dirs.record()).unwrap();
        for (i, number) in numbers.iter().enumerate() {
            assert!(written.contains(&format!("\"future_{i}\": {number},\n")), "{number} after run {run}: {written}");
        }
        let nested: Vec<&str> = written.split_once("\"ids\": [").unwrap().1.split_once(']').unwrap().0.split(',').map(str::trim).collect();
        assert_eq!(nested, numbers, "after run {run}");
    }
    let _ = std::fs::remove_dir_all(home);
}

#[test]
#[ignore = "bug #4657"]
fn a_windows_rerun_preserves_or_refuses_an_unpaired_surrogate_in_an_extension() {
    use crate::record_fault::Records;

    let (home, _) = scratch("unknown-surrogate");
    let dirs = RemoteDirs::windows(&home);
    let original = r#"{"dns_name":"remote.example.org","set_up":"before","future":"\ud83d"}"#;
    std::fs::create_dir_all(&dirs.state).unwrap();
    std::fs::write(dirs.record(), original).unwrap();

    let found = Records::read(&dirs, &[]);
    let refused = if found.refusal().is_some() {
        true
    } else {
        let run = ok(&dirs, "remote.example.org", None, found.record.as_ref());
        let next = record(found.record.as_ref(), &run, &PeerOutcome::NotJoined, "now");
        write_record(&dirs, &next).is_err()
    };
    let written = std::fs::read_to_string(dirs.record()).unwrap();
    std::fs::remove_dir_all(home).unwrap();

    if refused {
        assert_eq!(written, original);
    } else {
        assert!(
            written.contains(r#""\ud83d""#),
            "setup changed the unknown extension's UTF-16 code unit: {written}"
        );
    }
}

#[test]
fn the_control_plane_serves_the_node_ca_leaf_unless_it_serves_the_public_certificate() {
    let (home, dirs) = scratch("serve");
    let leaf = (home.join("leaf.crt"), home.join("leaf.key"));
    std::fs::write(&leaf.0, "LEAF\n").unwrap();
    std::fs::write(&leaf.1, "KEY\n").unwrap();
    serve_certificate(&dirs, false, (&leaf.0, &leaf.1)).unwrap();
    let served = crate::public_cert::served_files(&dirs);
    assert_eq!(std::fs::read_to_string(&served.0).unwrap(), "LEAF\n");
    assert_eq!(std::fs::read_to_string(&served.1).unwrap(), "KEY\n");
    let mtime = std::fs::metadata(&served.1).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    serve_certificate(&dirs, false, (&leaf.0, &leaf.1)).unwrap();
    assert_eq!(std::fs::metadata(&served.1).unwrap().modified().unwrap(), mtime, "unchanged, unwritten");
    std::fs::write(&served.0, "PUBLIC\n").unwrap();
    serve_certificate(&dirs, true, (&leaf.0, &leaf.1)).unwrap();
    assert_eq!(std::fs::read_to_string(&served.0).unwrap(), "PUBLIC\n", "the public certificate stays");
    serve_certificate(&dirs, false, (&leaf.0, &leaf.1)).unwrap();
    assert_eq!(std::fs::read_to_string(&served.0).unwrap(), "LEAF\n");
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn a_box_name_the_clients_join_would_refuse_is_refused_before_anything_is_set_up() {
    let (home, dirs) = scratch("unsafe-host");
    for (name, rule) in [
        ("203.0.113.7", "not a DNS name"),
        ("1.2.3", "not a DNS name"),
        ("ragon-box.example.org", "starts with ragon- or mightling-"),
        ("mightling-box.example.org", "starts with ragon- or mightling-"),
        ("netbird.selfhosted", "is the overlay domain"),
        ("remote.netbird.selfhosted", "lies under the overlay domain"),
        ("selfhosted", "not a DNS name"),
    ] {
        let refused = inputs(&dirs, name, None, None, Some(NODE), None).unwrap_err();
        assert_eq!(refused.0, 2, "{name}: {}", refused.1);
        assert!(refused.1.contains(rule), "{name}: {}", refused.1);
    }
    assert!(inputs(&dirs, "remote.example.org", None, None, Some(NODE), None).is_ok());
    assert!(inputs(&dirs, "ragon.example.org", None, None, Some(NODE), None).is_ok(), "only the prefix `ragon-` is a node's");
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn a_key_that_cannot_be_replaced_leaves_the_served_certificate_as_it_was() {
    let (home, dirs) = scratch("serve-pair");
    let leaf = (home.join("leaf.crt"), home.join("leaf.key"));
    std::fs::write(&leaf.0, "NEW CERT\n").unwrap();
    std::fs::write(&leaf.1, "NEW KEY\n").unwrap();
    let served = crate::public_cert::served_files(&dirs);
    std::fs::write(&served.0, "OLD CERT\n").unwrap();
    // A folder where the key belongs: the key cannot be put in place.
    std::fs::create_dir_all(&served.1).unwrap();
    assert!(serve_certificate(&dirs, false, (&leaf.0, &leaf.1)).is_err());
    assert_eq!(std::fs::read_to_string(&served.0).unwrap(), "OLD CERT\n", "a certificate beside a key that is not its own is never left");
    let leftovers: Vec<_> = std::fs::read_dir(&dirs.server).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".new")).collect();
    assert!(leftovers.is_empty(), "half-made files are dropped: {leftovers:?}");
    let _ = std::fs::remove_dir_all(home);
}
