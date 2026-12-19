use super::*;
use ragon_supervisor::json;

const NODE: &str = "01234567-89ab-cdef-0123-456789abcdef";

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

fn ca_pem(root: &Path) -> Vec<u8> {
    let dirs = RemoteDirs::unix(root);
    ca::ensure(&dirs, "example.org").unwrap();
    std::fs::read(ca::ca_certificate(&dirs)).unwrap()
}

#[test]
fn remove_takes_purge_and_yes_once_each_in_any_order() {
    assert_eq!(RemoveArgs::parse(&[]), Some(RemoveArgs::default()));
    assert_eq!(RemoveArgs::parse(&args(&["--yes", "--purge"])), Some(RemoveArgs { purge: true, yes: true }));
    assert_eq!(RemoveArgs::parse(&args(&["-y"])), Some(RemoveArgs { purge: false, yes: true }));
    for refused in [&["--purge", "--purge"][..], &["--force"], &["remote.example.org"], &["--yes", "--yes"]] {
        assert_eq!(RemoveArgs::parse(&args(refused)), None, "{refused:?}");
    }
    let routed = super::super::super::Request::from_args(&args(&["remove", "--purge"]));
    assert_eq!(routed, super::super::super::Request::Primary(super::super::Command::Remove(RemoveArgs { purge: true, yes: false })));
    assert_eq!(super::super::super::Request::from_args(&args(&["remove", "now"])), super::super::super::Request::Usage);
}

#[test]
fn an_empty_private_folder_is_not_a_setup_and_clearing_keeps_the_folder() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("netbird");
    assert!(!has_contents(&dir), "missing");
    std::fs::create_dir_all(&dir).unwrap();
    assert!(!has_contents(&dir), "made empty by the installer");
    std::fs::create_dir_all(dir.join("server").join("data")).unwrap();
    std::fs::write(dir.join("remote.json"), "{}").unwrap();
    std::fs::write(dir.join("server").join("data").join("store.db"), "x").unwrap();
    let outside = root.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("kept"), "x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();
    assert!(has_contents(&dir));
    clear_contents(&dir).unwrap();
    assert!(dir.is_dir() && !has_contents(&dir), "the folder stays, empty");
    assert!(outside.join("kept").is_file(), "a link is removed, never followed");
    clear_contents(&root.path().join("never-made")).unwrap();
}

#[test]
fn the_sidecars_are_switched_off_and_a_running_one_must_stop() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("node");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(root.path().join(switch::SETTINGS_FILE), r#"{"netbird-tunnel": {"enabled": true}, "web": {"port": 1}}"#).unwrap();
    let cards = |tunnel: &str| format!(r#"[{{"id": "netbird-tunnel", "state": "{tunnel}", "enabled": true}}]"#);
    std::fs::write(state.join(ragon_remote_node::status::STATE_FILE), cards("stopped")).unwrap();
    stop_sidecars(&state, &[TUNNEL_SIDECAR], Duration::from_millis(300)).unwrap();
    let settings = json::parse(&std::fs::read_to_string(root.path().join(switch::SETTINGS_FILE)).unwrap()).unwrap();
    assert_eq!(settings.get(TUNNEL_SIDECAR).and_then(|c| c.get("enabled")), Some(&Value::Bool(false)));
    assert!(settings.get("web").is_some(), "the other choices are kept");
    assert_eq!(state.read_dir().unwrap().count(), 1, "nothing to stop, no request");

    std::fs::write(state.join(ragon_remote_node::status::STATE_FILE), cards("running")).unwrap();
    let late = stop_sidecars(&state, &[TUNNEL_SIDECAR], Duration::from_millis(300)).unwrap_err();
    assert!(late.contains("is the node running?"), "{late}");
    assert!(state.join(format!("{}stop-{TUNNEL_SIDECAR}", switch::REQUEST_PREFIX)).is_file(), "the stop was asked for");
}

#[test]
fn the_thumbprint_is_the_sha1_of_the_certificates_der() {
    let root = tempfile::tempdir().unwrap();
    let pem = ca_pem(root.path());
    let print = thumbprint(&pem).unwrap();
    assert_eq!(print.len(), 40);
    assert!(print.chars().all(|c| c.is_ascii_digit() || ('A'..='F').contains(&c)), "{print}");
    let der = x509_der(&pem);
    assert_eq!(print, sha1::Sha1::digest(&der).iter().map(|b| format!("{b:02X}")).collect::<String>());
    assert_eq!(thumbprint(b"not a certificate"), None);
    assert_eq!(thumbprint(&[pem.clone(), pem].concat()), None, "exactly one certificate");
}

fn x509_der(pem: &[u8]) -> Vec<u8> {
    let text = std::str::from_utf8(pem).unwrap();
    let body: String = text.lines().filter(|l| !l.starts_with("-----")).collect();
    base64::engine::general_purpose::STANDARD.decode(body).unwrap()
}

#[test]
fn the_node_leaves_as_on_linux_and_its_ca_goes_by_the_name_it_came_in_under() {
    let root = tempfile::tempdir().unwrap();
    let pem = ca_pem(root.path());
    let ca_file = root.path().join("ca.crt");
    let print = thumbprint(&pem).unwrap();

    let (netbird, untrust) = leave_steps("windows", Some(r"C:\Program Files\NetBird\netbird.exe"), &ca_file, &pem, NODE, None).unwrap();
    assert_eq!(netbird[0], args(&[r"C:\Program Files\NetBird\netbird.exe", "down"]));
    assert_eq!(netbird[2], args(&[r"C:\Program Files\NetBird\netbird.exe", "service", "uninstall"]));
    assert_eq!(untrust, vec![args(&["certutil", "-delstore", "Root", &print])]);

    let (netbird, untrust) = leave_steps("linux", Some("/usr/bin/netbird"), &ca_file, &pem, NODE, Some("update-ca-certificates")).unwrap();
    assert_eq!(netbird[1], args(&["sudo", "/usr/bin/netbird", "service", "stop"]));
    let joined = super::super::super::trust_commands("linux", &ca_file, NODE, Some("update-ca-certificates")).unwrap();
    assert_eq!(untrust[0], args(&["sudo", "rm", "-f", joined[0].last().unwrap()]), "the anchor the join installed");
    assert_eq!(untrust[1..], joined[1..], "then the bundle rebuilt as the join did");

    let (netbird, untrust) = leave_steps("darwin", None, &ca_file, &pem, NODE, None).unwrap();
    assert!(netbird.is_empty(), "no client left: nothing to take down");
    assert_eq!(untrust[0][..5], args(&["sudo", "security", "delete-certificate", "-Z", &print]));

    assert!(leave_steps("windows", None, &ca_file, b"garbage", NODE, None).is_err());
    assert!(leave_steps("linux", None, &ca_file, &pem, NODE, None).is_err(), "no trust-store tool");
}

#[test]
fn the_record_says_what_to_undo() {
    let record = json::parse(r#"{"dns_name": " remote.example.org ", "ssh": "", "node_peer": true}"#).unwrap();
    let u = undo(Some(&record));
    assert_eq!((u.dns_name.as_deref(), u.ssh_to.as_deref(), u.enrolled), (Some("remote.example.org"), None, true));
    let record = json::parse(r#"{"dns_name": "remote.example.org", "ssh": "admin@box", "peer_check_pending": true}"#).unwrap();
    let u = undo(Some(&record));
    assert_eq!((u.ssh_to.as_deref(), u.enrolled), (Some("admin@box"), true));
    let u = undo(None);
    assert_eq!((u.dns_name, u.ssh_to, u.enrolled), (None, None, false), "a folder without a record: no box, no peer");
}
