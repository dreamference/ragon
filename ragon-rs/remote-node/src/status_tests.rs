use super::*;
use crate::paths::RemoteDirs;
use std::net::TcpListener;
use std::path::PathBuf;

const NAME: &str = "remote.example.org";

fn scratch(name: &str) -> (PathBuf, RemoteDirs) {
    let home = std::env::temp_dir().join(format!("ragon-status-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let dirs = RemoteDirs::unix(&home);
    (home, dirs)
}

/// A node CA under `example.org` and the control plane's leaf for [`NAME`] (CA pem, leaf pem, key pem).
fn issued(name: &str) -> (PathBuf, Vec<u8>, Vec<u8>, Vec<u8>) {
    let (home, dirs) = scratch(name);
    crate::ca::ensure(&dirs, "example.org").unwrap();
    let (leaf, key) = crate::ca::issue(&dirs, "control-plane", &[NAME]).unwrap();
    let read = |p: &std::path::Path| std::fs::read(p).unwrap();
    (home.clone(), read(&crate::ca::ca_certificate(&dirs)), read(&leaf), read(&key))
}

/// A TLS server on loopback for one connection with `leaf`; its port.
fn serve_once(leaf: &[u8], key: &[u8]) -> u16 {
    let chain = vec![rustls::pki_types::CertificateDer::from(crate::ca::pem_der(leaf, "CERTIFICATE").unwrap())];
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(crate::ca::pem_der(key, "PRIVATE KEY").unwrap().into());
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut socket, _)) = listener.accept() {
            let mut tls = rustls::ServerConnection::new(Arc::new(config)).unwrap();
            while tls.is_handshaking() {
                if tls.complete_io(&mut socket).is_err() {
                    return;
                }
            }
            let _ = tls.complete_io(&mut socket);
        }
    });
    port
}

const T: Duration = Duration::from_secs(5);

#[test]
fn a_handshake_under_the_node_ca_is_verified_and_under_another_ca_foreign() {
    let (home, ca, leaf, key) = issued("own");
    let port = serve_once(&leaf, &key);
    assert_eq!(handshake("127.0.0.1", port, NAME, Expect::Ca(&ca), T), Handshake::Verified);
    let (other_home, other_ca, _, _) = issued("other");
    let port = serve_once(&leaf, &key);
    assert_eq!(handshake("127.0.0.1", port, NAME, Expect::Ca(&other_ca), T), Handshake::Foreign);
    let port = serve_once(&leaf, &key);
    assert_eq!(handshake("127.0.0.1", port, OTHER_NAME, Expect::Nothing, T), Handshake::Answered);
    let _ = std::fs::remove_dir_all(home);
    let _ = std::fs::remove_dir_all(other_home);
}

#[test]
fn a_public_certificate_is_verified_only_by_its_own_leaf() {
    let (home, _, leaf, key) = issued("leaf");
    let wanted = crate::public_cert::fingerprint(&leaf).unwrap();
    let port = serve_once(&leaf, &key);
    assert_eq!(handshake("127.0.0.1", port, NAME, Expect::Leaf(&wanted), T), Handshake::Verified);
    let port = serve_once(&leaf, &key);
    let wrong = "0".repeat(64);
    assert_eq!(handshake("127.0.0.1", port, NAME, Expect::Leaf(&wrong), T), Handshake::Foreign);
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn a_box_that_closes_is_closed_and_a_port_nobody_takes_unreachable() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((socket, _)) = listener.accept() {
            drop(socket);
        }
    });
    assert_eq!(handshake("127.0.0.1", port, NAME, Expect::Nothing, T), Handshake::Closed);
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    assert_eq!(handshake("127.0.0.1", free, NAME, Expect::Nothing, T), Handshake::Unreachable);
}

#[test]
fn the_port_line_is_the_linux_one() {
    use Handshake::*;
    assert_eq!(
        port_line(Verified, Closed, false),
        "the box's name reaches this node's control plane (TLS under the node's CA); other names refused"
    );
    assert_eq!(
        port_line(Verified, Answered, true),
        "the box's name reaches this node's control plane (its public certificate); ⚠️ ANOTHER NAME GOT A TLS ANSWER: the box passes more than its own name"
    );
    assert_eq!(
        port_line(Foreign, Closed, false),
        "❌ something other than this node answers for the box's name (a certificate the node's CA did not sign)"
    );
    assert_eq!(
        port_line(Unreachable, Closed, false),
        "port 443 does not take a connection (haproxy down, or a firewall in front of the box)"
    );
    assert_eq!(
        port_line(Closed, Closed, false),
        "the box takes the connection and nothing answers behind it (the tunnel is not up); other names refused"
    );
}

#[test]
fn a_sidecar_is_read_from_the_supervisors_state_file_alone() {
    let file = r#"[{"id":"netbird-server","state":"running","enabled":true},
                   {"id":"netbird-tunnel","state":"stopped","enabled":true},
                   {"id":"netbird","state":"stopped","enabled":false},
                   {"id":"odd","state":"run\u001bning","enabled":true}]"#;
    assert_eq!(sidecar_word(Some(file), "netbird-server"), "running");
    assert_eq!(sidecar_word(Some(file), "netbird-tunnel"), "stopped");
    assert_eq!(sidecar_word(Some(file), "netbird"), "switched off");
    assert_eq!(sidecar_word(Some(file), "odd"), "stopped", "a state word with control characters is not printed");
    assert_eq!(sidecar_word(Some(file), "search"), "not installed");
    assert_eq!(sidecar_word(Some("not json"), "netbird-server"), "not installed");
    assert_eq!(sidecar_word(None, "netbird-server"), "not installed");
}

fn healthy_facts() -> Facts {
    Facts {
        dns_name: NAME.into(),
        ssh: None,
        units: Some(vec![("haproxy".into(), "active".into()), ("relay".into(), "active".into())]),
        own: Handshake::Verified,
        other: Handshake::Closed,
        ca_days: Some(800),
        public: None,
        relay: None,
        box_only: false,
        overlay_name: "ragon-node-0123.netbird.selfhosted".into(),
        overlay_domain: "netbird.selfhosted".into(),
        tunnel: "running".into(),
        control: "running".into(),
        peers: Some((3, 2)),
        squatters: Vec::new(),
    }
}

#[test]
fn everything_answering_is_healthy_and_prints_the_linux_lines() {
    let (lines, healthy) = lines(&healthy_facts());
    assert!(healthy);
    assert_eq!(
        lines,
        [
            "Box:        remote.example.org",
            "Box units:  haproxy active, relay active",
            "Port 443:   the box's name reaches this node's control plane (TLS under the node's CA); other names refused",
            "Certificates: valid 800 more days",
            "This node:  ragon-node-0123.netbird.selfhosted (overlay netbird.selfhosted)",
            "Tunnel:     running (sidecar netbird-tunnel)",
            "Control:    running (sidecar netbird-server)",
            "Peers:      3 enrolled, 2 connected (ragon node remote peers)",
        ]
    );
}

#[test]
fn each_failing_part_makes_status_unhealthy() {
    let cases: Vec<(&str, Box<dyn Fn(&mut Facts)>)> = vec![
        ("box units", Box::new(|f| f.units = None)),
        ("relay down", Box::new(|f| f.units = Some(vec![("haproxy".into(), "active".into()), ("relay".into(), "failed".into())]))),
        ("own name", Box::new(|f| f.own = Handshake::Foreign)),
        ("other name", Box::new(|f| f.other = Handshake::Answered)),
        ("tunnel", Box::new(|f| f.tunnel = "stopped".into())),
        ("control", Box::new(|f| f.control = "switched off".into())),
        ("management", Box::new(|f| f.peers = None)),
        ("squatter", Box::new(|f| f.squatters = vec!["x claims this node's name".into()])),
        ("box only", Box::new(|f| f.box_only = true)),
        (
            "public cert unreadable",
            Box::new(|f| f.public = Some(PublicFacts { described: None, renewal: "active".into() })),
        ),
        (
            "renewal off",
            Box::new(|f| f.public = Some(PublicFacts { described: Some(("Let's Encrypt E6".into(), 70)), renewal: "inactive".into() })),
        ),
        (
            "relay cert not presented",
            Box::new(|f| {
                f.relay = Some(RelayFacts { name: "relay.example.org".into(), described: Some(("Let's Encrypt E6".into(), 70)), presented: Handshake::Foreign })
            }),
        ),
    ];
    for (what, change) in cases {
        let mut facts = healthy_facts();
        change(&mut facts);
        assert!(!lines(&facts).1, "{what} must make status unhealthy");
    }
}

#[test]
fn the_lines_name_the_ssh_alias_the_renewal_and_a_squatter() {
    let mut f = healthy_facts();
    f.ssh = Some("box-alias".into());
    f.units = None;
    f.ca_days = Some(12);
    f.public = Some(PublicFacts { described: Some(("Let's Encrypt E6".into(), 20)), renewal: "active".into() });
    f.squatters = vec!["laptop claims this node's name; revoke it: ragon node remote revoke x".into()];
    let (lines, healthy) = lines(&f);
    assert!(!healthy);
    assert_eq!(lines[0], "Box:        remote.example.org (ssh box-alias)");
    assert_eq!(lines[1], "Box units:  `ssh box-alias` did not answer");
    assert!(lines[2].contains("(its public certificate)"));
    assert_eq!(lines[3], "Node CA certificates (the relay's): valid 12 more days  ⚠️ run `ragon node remote setup` to reissue");
    assert_eq!(lines[4], "Public cert: Let's Encrypt E6, valid 20 more days  ⚠️ due: ragon node remote certificate renew");
    assert_eq!(lines[5], "Renewal:    active (scheduled task, daily)");
    assert_eq!(lines.last().unwrap(), "laptop claims this node's name; revoke it: ragon node remote revoke x");
    f.box_only = true;
    let (lines, _) = super::lines(&f);
    assert_eq!(lines.last().unwrap(), "            ragon node remote setup remote.example.org --ssh box-alias finishes it.");
}
