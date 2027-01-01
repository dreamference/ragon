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
    // The installer's private state folder: on Windows the CA refuses to make it itself.
    std::fs::create_dir_all(&dirs.state).unwrap();
    (home, dirs)
}

/// A node CA under `example.org` and the control plane's leaf for [`NAME`] (CA pem, leaf pem, key pem).
fn issued(name: &str) -> (PathBuf, Vec<u8>, Vec<u8>, Vec<u8>) {
    let (home, dirs) = scratch(name);
    crate::ca::ensure(&dirs, &["remote.example.org", "relay.example.org"]).unwrap();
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

/// A TLS server on loopback for one connection presenting `chain` (leaf first, DER) with `key`; its port.
fn serve_chain_once(chain: Vec<Vec<u8>>, key: Vec<u8>) -> u16 {
    let chain = chain.into_iter().map(rustls::pki_types::CertificateDer::from).collect();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(key.into());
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

/// A public-style PKI for the system-store tests: a root (the "system store"), an intermediate,
/// and leaves for [`NAME`] signed by the intermediate.
struct Pki {
    root: rcgen::Certificate,
    intermediate: rcgen::Certificate,
    issuer: rcgen::Issuer<'static, rcgen::KeyPair>,
}

fn pki() -> Pki {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
    let key = || KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let mut root_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    root_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let root_key = key();
    let root = root_params.self_signed(&root_key).unwrap();
    let root_issuer = Issuer::new(root_params, root_key);
    let mut mid_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    mid_params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    let mid_key = key();
    let intermediate = mid_params.signed_by(&mid_key, &root_issuer).unwrap();
    Pki { root, intermediate, issuer: Issuer::new(mid_params, mid_key) }
}

impl Pki {
    /// A leaf for `names`, valid now or (with `expired`) only until yesterday: (DER, key DER).
    fn leaf(&self, names: &[&str], expired: bool) -> (Vec<u8>, Vec<u8>) {
        let mut params = rcgen::CertificateParams::new(names.iter().map(|n| n.to_string()).collect::<Vec<_>>()).unwrap();
        if expired {
            let now = time::OffsetDateTime::now_utc();
            params.not_before = now - time::Duration::days(30);
            params.not_after = now - time::Duration::days(1);
        }
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = params.signed_by(&key, &self.issuer).unwrap();
        (cert.der().to_vec(), key.serialize_der())
    }

    fn system(&self) -> rustls::RootCertStore {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(self.root.der().clone()).unwrap();
        roots
    }

    /// One handshake with a server presenting `leaf` (and the intermediate unless `bare`), expecting `wanted`.
    fn shake(&self, leaf: &(Vec<u8>, Vec<u8>), bare: bool, name: &str, wanted: &str) -> Handshake {
        let mut chain = vec![leaf.0.clone()];
        if !bare {
            chain.push(self.intermediate.der().to_vec());
        }
        let port = serve_chain_once(chain, leaf.1.clone());
        handshake_under("127.0.0.1", port, name, Expect::Leaf(wanted), T, || self.system())
    }
}

#[test]
fn a_public_certificate_is_verified_by_the_system_store_and_its_own_leaf() {
    let pki = pki();
    let leaf = pki.leaf(&[NAME], false);
    let wanted = crate::public_cert::fingerprint(&leaf.0).unwrap();
    assert_eq!(pki.shake(&leaf, false, NAME, &wanted), Handshake::Verified);
    let other = pki.leaf(&[NAME], false);
    assert_eq!(pki.shake(&other, false, NAME, &wanted), Handshake::Foreign, "another leaf, however well signed");
    assert_eq!(pki.shake(&leaf, true, NAME, &wanted), Handshake::Foreign, "no intermediate: phones refuse it too");
    assert_eq!(pki.shake(&leaf, false, "other.example.org", &wanted), Handshake::Foreign, "not its name");
    let stale = pki.leaf(&[NAME], true);
    let stale_print = crate::public_cert::fingerprint(&stale.0).unwrap();
    assert_eq!(pki.shake(&stale, false, NAME, &stale_print), Handshake::Foreign, "expired");
}

#[test]
fn a_private_leaf_is_foreign_however_exactly_it_matches() {
    let (home, _, leaf, key) = issued("leaf");
    let wanted = crate::public_cert::fingerprint(&leaf).unwrap();
    let port = serve_once(&leaf, &key);
    let empty = rustls::RootCertStore::empty;
    assert_eq!(handshake_under("127.0.0.1", port, NAME, Expect::Leaf(&wanted), T, empty), Handshake::Foreign);
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn every_address_of_a_name_is_tried_in_turn() {
    // `localhost` resolves to ::1 and 127.0.0.1 on most systems; a server on one family alone
    // must still be reached whichever comes first.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((socket, _)) = listener.accept() {
            drop(socket);
        }
    });
    assert_eq!(handshake("localhost", port, NAME, Expect::Nothing, T), Handshake::Closed);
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
    // Port 1: no test beside this one can be given it, so the connection is refused.
    assert_eq!(handshake("127.0.0.1", 1, NAME, Expect::Nothing, T), Handshake::Unreachable);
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
    // The cards as `ragon_supervisor::fleet`'s `card` writes them: `state` says `running` only
    // once healthy; `running` is the live process; `reason` is set whenever it is held or down.
    let file = r#"[{"id":"netbird-server","state":"running","running":true,"enabled":true,"reason":null,"line":"NetBird server (netbird-server): running"},
                   {"id":"netbird-tunnel","state":"stopped","running":true,"enabled":true,"reason":null,"line":"NetBird tunnel (netbird-tunnel): starting"},
                   {"id":"sick","state":"stopped","running":true,"enabled":true,"reason":null,"line":"Sick (sick): not answering, port 1"},
                   {"id":"waiting","state":"stopped","running":false,"enabled":true,"reason":"restarting in 4 s (exit 1)","line":"W (waiting): restarting in 4 s (exit 1)"},
                   {"id":"held","state":"stopped","running":true,"enabled":true,"reason":"stopped (stop request)","line":"H (held): stopped (stop request)"},
                   {"id":"netbird","state":"stopped","running":false,"enabled":false,"reason":"off (switched off in the settings)","line":""},
                   {"id":"ending","state":"stopped","running":true,"enabled":false,"reason":"off (switched off in the settings)","line":""},
                   {"id":"odd","state":"stopped","running":false,"enabled":true,"reason":"run\u001bning","line":""},
                   {"id":"plain","state":"stopped","running":false,"enabled":true,"reason":null,"line":""}]"#;
    assert_eq!(sidecar_word(Some(file), "netbird-server"), "running");
    assert_eq!(sidecar_word(Some(file), "netbird-tunnel"), "starting");
    assert_eq!(sidecar_word(Some(file), "sick"), "not answering");
    assert_eq!(sidecar_word(Some(file), "waiting"), "restarting in 4 s (exit 1)");
    assert_eq!(sidecar_word(Some(file), "held"), "stopping");
    assert_eq!(sidecar_word(Some(file), "netbird"), "switched off");
    assert_eq!(sidecar_word(Some(file), "ending"), "switched off, stopping");
    assert_eq!(sidecar_word(Some(file), "odd"), "stopped", "a reason with control characters is not printed");
    assert_eq!(sidecar_word(Some(file), "plain"), "stopped");
    assert_eq!(sidecar_word(Some(file), "search"), "not installed");
    assert_eq!(sidecar_word(Some("not json"), "netbird-server"), "not installed");
    assert_eq!(sidecar_word(None, "netbird-server"), "not installed");
    let waiting = card(Some(file), "waiting").unwrap();
    assert!(waiting.enabled && !waiting.running && !waiting.healthy, "{waiting:?}");
    assert!(card(Some(file), "netbird-tunnel").unwrap().running, "a starting process is running");
}

#[test]
fn a_numeric_card_flag_is_as_true_as_its_f64() {
    for (flag, on) in [("0.0", false), ("-0", false), ("1e-400", false), ("0e99999999999999999999", false), ("1", true), ("9007199254740993", true)] {
        let file = format!(r#"[{{"id":"x","enabled":{flag},"running":{flag}}}]"#);
        let card = card(Some(&file), "x").unwrap();
        assert_eq!((card.enabled, card.running), (on, on), "{flag}");
    }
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
        ca_wide: false,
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

/// The relay of a box set up before the product's rename (tracker #7184): what runs is judged, and the
/// former service is told with what to do about it.
#[test]
#[ignore = "bug #7184: the product moves the relay by itself"]
fn the_relay_that_runs_is_judged_whatever_its_service() {
    let old = "formername-relay.service";
    for (new, former, healthy, advice) in [
        ("inactive", "active", true, true),
        ("active", "inactive", true, false),
        ("active", "active", false, true),
        ("inactive", "inactive", false, false),
    ] {
        let mut facts = healthy_facts();
        facts.units = Some([("haproxy", "active"), ("relay", new), (old, former)].map(|(name, state)| (name.into(), state.into())).to_vec());
        let (told, well) = lines(&facts);
        assert_eq!(well, healthy, "{new} {former}");
        assert_eq!(told[1], format!("Box units:  haproxy active, relay {new}, {old} {former}"));
        assert_eq!(told.iter().any(|line| line.contains("Ask whoever runs the relay box")), advice, "{told:?}");
    }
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

#[test]
fn a_wide_ca_gets_the_line_with_the_command_that_narrows_it() {
    let mut f = healthy_facts();
    assert!(!lines(&f).0.iter().any(|l| l.starts_with("Node CA:")), "a narrow CA says nothing");
    f.ca_wide = true;
    let (out, healthy) = lines(&f);
    assert!(healthy, "a wide CA is reported, not a failure");
    assert!(out.contains(&"Node CA:    ⚠️ remote-access CA is wide (pre-0.9.11): run `ragon node remote setup remote.example.org --narrow-ca`".to_string()), "{out:?}");
}

#[test]
fn a_box_that_drips_a_handshake_is_given_up_on_at_the_timeout_not_after_every_byte() {
    use std::io::{Read, Write};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
        let _ = stream.read(&mut [0u8; 4096]);
        // A handshake record that announces 16 KiB, then one byte every 100 ms for 8 s.
        let _ = stream.write_all(&[0x16, 0x03, 0x03, 0x40, 0x00]);
        for _ in 0..80 {
            if stream.write_all(&[0]).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let started = std::time::Instant::now();
    let answer = handshake_under("127.0.0.1", port, NAME, Expect::Nothing, Duration::from_secs(1), system_roots);
    assert_eq!(answer, Handshake::Closed);
    assert!(started.elapsed() < Duration::from_secs(4), "the handshake took {:?} for a 1 s timeout", started.elapsed());
}
