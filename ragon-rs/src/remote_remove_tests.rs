use super::*;
use ragon_remote_node::public_cert::RunOutput;
use ragon_supervisor::json;

const NODE: &str = "01234567-89ab-cdef-0123-456789abcdef";

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

fn ca_pem(root: &Path) -> Vec<u8> {
    let dirs = RemoteDirs::unix(root);
    // The installer's private folders (on Windows the code refuses to make them itself).
    std::fs::create_dir_all(&dirs.state).unwrap();
    std::fs::create_dir_all(&dirs.server).unwrap();
    ca::ensure(&dirs, &["remote.example.org", "relay.example.org"]).unwrap();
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
    clear_contents(&dir, &[]).unwrap();
    assert!(dir.is_dir() && !has_contents(&dir), "the folder stays, empty");
    assert!(outside.join("kept").is_file(), "a link is removed, never followed");
    clear_contents(&root.path().join("never-made"), &[]).unwrap();
}

/// A supervisor that takes every request at once and reports `running` as given.
fn taking_supervisor(state: &Path, running: bool) -> (std::sync::Arc<std::sync::atomic::AtomicBool>, std::thread::JoinHandle<Vec<String>>) {
    use std::sync::atomic::Ordering;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (flag, state) = (stop.clone(), state.to_path_buf());
    let card = format!(r#"[{{"id": "netbird-tunnel", "state": "stopped", "running": {running}, "enabled": true, "reason": "restarting in 9 s (exit 1)"}}]"#);
    std::fs::write(state.join(ragon_remote_node::status::STATE_FILE), &card).unwrap();
    let thread = std::thread::spawn(move || {
        let mut taken = Vec::new();
        while !flag.load(Ordering::SeqCst) {
            for entry in std::fs::read_dir(&state).unwrap().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(switch::REQUEST_PREFIX) {
                    let _ = std::fs::remove_file(entry.path());
                    taken.push(name);
                }
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        taken
    });
    (stop, thread)
}

#[test]
fn the_sidecars_are_switched_off_and_each_is_asked_to_stop_whatever_its_state() {
    use std::sync::atomic::Ordering;
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("node");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(root.path().join(switch::SETTINGS_FILE), r#"{"netbird-tunnel": {"enabled": true}, "web": {"port": 1}}"#).unwrap();

    // Waiting to restart (not running, not healthy): the stop is still asked for, and taken.
    let (stop, thread) = taking_supervisor(&state, false);
    stop_sidecars(&state, &[TUNNEL_SIDECAR], Duration::from_secs(5)).unwrap();
    stop.store(true, Ordering::SeqCst);
    assert_eq!(thread.join().unwrap(), [format!("{}stop-{TUNNEL_SIDECAR}", switch::REQUEST_PREFIX)]);
    let settings = json::parse(&std::fs::read_to_string(root.path().join(switch::SETTINGS_FILE)).unwrap()).unwrap();
    assert_eq!(settings.get(TUNNEL_SIDECAR).and_then(|c| c.get("enabled")), Some(&Value::Bool(false)));
    assert!(settings.get("web").is_some(), "the other choices are kept");

    // A live process that does not end in time: named.
    let (stop, thread) = taking_supervisor(&state, true);
    let late = stop_sidecars(&state, &[TUNNEL_SIDECAR], Duration::from_millis(600)).unwrap_err();
    stop.store(true, Ordering::SeqCst);
    assert_eq!(thread.join().unwrap().len(), 1, "the stop was asked for");
    assert!(late.contains("is the node running?"), "{late}");

    // No supervisor, and its last state says the tunnel runs: not taken for stopped.
    let silent = stop_sidecars(&state, &[TUNNEL_SIDECAR], Duration::from_millis(300)).unwrap_err();
    assert!(silent.contains("its last state says it runs"), "{silent}");
    assert_eq!(state.read_dir().unwrap().count(), 1, "the request is taken back");
    // A supervisor that ended cleanly wrote every card not running: nothing runs.
    std::fs::write(state.join(ragon_remote_node::status::STATE_FILE), r#"[{"id": "netbird-tunnel", "state": "stopped", "running": false, "enabled": true}]"#).unwrap();
    stop_sidecars(&state, &[TUNNEL_SIDECAR], Duration::from_millis(300)).unwrap();
    assert_eq!(state.read_dir().unwrap().count(), 1, "only the state file is left");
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

    let win = Some(Path::new(r"D:\Win"));
    let (netbird, untrust) = leave_steps("windows", Some(r"C:\Program Files\NetBird\netbird.exe"), &ca_file, &pem, None, None, win).unwrap();
    assert_eq!(netbird[0], args(&[r"C:\Program Files\NetBird\netbird.exe", "down"]));
    assert_eq!(netbird[2], args(&[r"C:\Program Files\NetBird\netbird.exe", "service", "uninstall"]));
    let certutil = Path::new(r"D:\Win").join("System32").join("certutil.exe").display().to_string();
    assert_eq!(untrust, vec![args(&[&certutil, "-delstore", "Root", &print])], "from System32, never the search path");
    let (check, checked) = trust_check("windows", &ca_file, &pem, None, None, win).unwrap();
    assert_eq!(check, TrustCheck::Certutil(args(&[&certutil, "-store", "Root", &print])));
    assert_eq!(checked, print);

    let (netbird, untrust) = leave_steps("linux", Some("/usr/bin/netbird"), &ca_file, &pem, Some(NODE), Some("update-ca-certificates"), None).unwrap();
    assert_eq!(netbird[1], args(&["sudo", "/usr/bin/netbird", "service", "stop"]));
    let joined = super::super::super::trust_commands("linux", &ca_file, NODE, Some("update-ca-certificates")).unwrap();
    assert_eq!(untrust[0], args(&["sudo", "rm", "-f", joined[0].last().unwrap()]), "the anchor the join installed");
    assert_eq!(untrust[1..], joined[1..], "then the bundle rebuilt as the join did");
    let (check, _) = trust_check("linux", &ca_file, &pem, Some(NODE), Some("update-ca-certificates"), None).unwrap();
    assert_eq!(check, TrustCheck::Anchor(PathBuf::from(joined[0].last().unwrap())), "read back by the anchor's file");

    let (netbird, untrust) = leave_steps("darwin", None, &ca_file, &pem, Some(NODE), None, None).unwrap();
    assert!(netbird.is_empty(), "no client left: nothing to take down");
    assert_eq!(untrust[0][..5], args(&["sudo", "security", "delete-certificate", "-Z", &print]));

    assert!(leave_steps("windows", None, &ca_file, b"garbage", None, None, win).is_err());
    assert!(leave_steps("linux", None, &ca_file, &pem, Some(NODE), None, None).is_err(), "no trust-store tool");
    assert!(leave_steps("linux", None, &ca_file, &pem, None, Some("update-ca-certificates"), None).is_err(), "no node id, no anchor name");
}

#[test]
fn the_trust_store_is_read_back_by_the_thumbprint() {
    let print = "0123456789ABCDEF0123456789ABCDEF01234567";
    let certutil = "Root\n================ Certificate 0 ================\nSerial Number: 01\nCert Hash(sha1): 0123456789abcdef0123456789abcdef01234567\nCertUtil: -store command completed successfully.\n";
    assert!(names_thumbprint(certutil, print));
    let spaced = "Cert Hash(sha1): 01 23 45 67 89 ab cd ef 01 23 45 67 89 ab cd ef 01 23 45 67\n";
    assert!(names_thumbprint(spaced, print), "older certutil spaces the bytes");
    let other = "Cert Hash(sha1): ffffffffffffffffffffffffffffffffffffffff\n";
    assert!(!names_thumbprint(other, print));
    let none = "CertUtil: -store command FAILED: 0x80092004 (-2146885628 CRYPT_E_NOT_FOUND)\nCertUtil: Cannot find object or property.\n";
    assert!(!names_thumbprint(none, print), "nothing found");
    assert!(!names_thumbprint(&format!("Root {print}\n"), print), "the asked thumbprint echoed is not a match");
    let certutil_check = TrustCheck::Certutil(Vec::new());
    assert_eq!(trust_from(&certutil_check, true, certutil, print), Ok(true));
    assert_eq!(trust_from(&certutil_check, false, none, print), Ok(false), "certutil's not-found code");
    assert!(trust_from(&certutil_check, true, "CertUtil: -store command completed successfully.\n", print).is_err(), "an unknown answer keeps the folders");
    assert!(trust_from(&certutil_check, false, "", print).is_err());
    let keychain = TrustCheck::Keychain(Vec::new());
    assert_eq!(trust_from(&keychain, true, other, print), Ok(false), "the keychain's whole listing, without it");
    assert!(trust_from(&keychain, false, "", print).is_err(), "a failed listing proves nothing");
    let security = "keychain: \"/Library/Keychains/System.keychain\"\nSHA-256 hash: AA\nSHA-1 hash: 0123456789ABCDEF0123456789ABCDEF01234567\n";
    assert!(names_thumbprint(security, print));
}

#[test]
fn a_purge_takes_the_ca_out_whenever_its_file_is_here() {
    let none = undo(None);
    assert!(must_leave(&none, true), "no record (unreadable), CA file here: it may be trusted");
    assert!(!must_leave(&none, false), "nothing to take out");
    let joined = undo(Some(&json::parse(r#"{"node_peer": true}"#).unwrap()));
    assert!(must_leave(&joined, false), "a joined peer leaves even without the CA file");
    let failed = undo(Some(&json::parse(r#"{"dns_name": "remote.example.org"}"#).unwrap()));
    assert!(must_leave(&failed, true), "a setup that failed after the join trusted the CA");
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

#[test]
fn remove_refuses_up_front_off_windows() {
    assert_eq!(unsupported_platform("windows"), None);
    for os in ["linux", "macos"] {
        let why = unsupported_platform(os).unwrap();
        assert!(why.contains(os) && why.contains("Nothing was changed") && why.contains("ragon-admin remote remove"), "{why}");
    }
}

#[test]
fn a_program_is_named_in_the_system_folder_of_the_given_root_or_the_default() {
    let root = Path::new("custom-root");
    let default_root = Path::new(r"C:\Windows");
    let certutil = |root: &Path| root.join("System32").join("certutil.exe").display().to_string();

    assert_eq!(system32(Some(root), "certutil.exe"), certutil(root));
    assert_eq!(system32(None, "certutil.exe"), certutil(default_root));
}

#[cfg(unix)]
#[test]
fn the_listing_command_is_run_and_its_answer_read_for_the_thumbprint() {
    let print = "0123456789ABCDEF0123456789ABCDEF01234567";
    let sh = |script: &str| vec!["/bin/sh".to_string(), "-c".to_string(), script.to_string()];
    // An anchor is read by its file alone.
    let dir = tempfile::tempdir().expect("private fixture directory");
    let anchor = dir.path().join("ca.crt");
    assert_eq!(still_trusted(&TrustCheck::Anchor(anchor.clone()), print), Ok(false));
    std::fs::write(&anchor, b"x").unwrap();
    assert_eq!(still_trusted(&TrustCheck::Anchor(anchor), print), Ok(true));
    // The keychain's listing: named on stdout, absent when the command succeeded, unknown when it failed.
    assert_eq!(still_trusted(&TrustCheck::Keychain(sh(&format!("echo 'SHA-1 hash: {print}'"))), print), Ok(true));
    assert_eq!(still_trusted(&TrustCheck::Keychain(sh("echo 'SHA-1 hash: FF'")), print), Ok(false));
    assert!(still_trusted(&TrustCheck::Keychain(sh("exit 1")), print).is_err());
    // certutil's not-found code arrives on stderr as well as stdout; any other failure proves nothing.
    assert_eq!(still_trusted(&TrustCheck::Certutil(sh("echo 'FAILED: 0x80092004' >&2; exit 1")), print), Ok(false));
    assert!(still_trusted(&TrustCheck::Certutil(sh("echo 'access denied' >&2; exit 5")), print).is_err());
    // A program that cannot start is named in the error, and the folders stay.
    let program = dir.path().join("certutil.exe").display().to_string();
    let missing = still_trusted(&TrustCheck::Certutil(vec![program.clone(), "-store".into()]), print).unwrap_err();
    assert!(missing.starts_with(&format!("{program}: ")), "{missing}");
}

/// An ssh that writes down every command and answers as given. The look before a change stands apart.
#[derive(Default)]
pub(crate) struct Asked {
    pub commands: Vec<String>,
    pub looks: usize,
    pub answer: RunOutput,
}

impl Ssh for Asked {
    fn run(&mut self, argv: &[String], input: Option<&[u8]>, _timeout: Duration) -> RunOutput {
        if [false, true].iter().any(|removal| input == Some(ragon_remote_node::former_relay::look_script(*removal).as_bytes())) {
            self.looks += 1;
        } else {
            self.commands.push(argv.join(" "));
        }
        self.answer.clone()
    }
}

/// Records with something of a hooks name, or with nothing this version can use: each by what the
/// refusal has to name, then `remote.json` and `hooks.json` (None: there is none).
pub(crate) const NOT_USABLE: [(&str, Option<&str>, Option<&str>); 24] = [
    ("hooks_name", Some(r#"{"dns_name": "remote.example.org", "hooks_name": "hooks.example.org"}"#), None),
    (
        "hooks_name",
        Some(
            r#"{"dns_name": "remote.example.org", "hooks_name": "hooks.example.org", "hooks_cleanup": {"name": "hooks.example.org", "marker": "m", "active": true, "removed": {}}}"#,
        ),
        Some(r#"{"enabled": true, "name": "hooks.example.org", "port": 3110}"#),
    ),
    (
        "hooks_cleanup",
        Some(r#"{"dns_name": "remote.example.org", "hooks_cleanup": {"name": "hooks.example.org", "marker": "m", "active": false, "removed": {}}}"#),
        Some(r#"{"enabled": false}"#),
    ),
    (
        "hooks_cleanup",
        Some(r#"{"dns_name": "remote.example.org", "hooks_cleanup": {"name": "hooks.example.org", "marker": "m", "active": "odd", "removed": {}}}"#),
        None,
    ),
    (
        "hooks_cleanup",
        Some(r#"{"dns_name": "remote.example.org", "hooks_cleanup": {"name": "hooks.example.org", "marker": "m", "active": 2, "removed": {}}}"#),
        Some(r#"{"enabled": false}"#),
    ),
    (
        "hooks_cleanup",
        Some(r#"{"dns_name": "remote.example.org", "hooks_cleanup": {"name": "hooks.example.org", "marker": "m", "active": null, "removed": {}}}"#),
        Some(r#"{"enabled": false}"#),
    ),
    (
        "hooks_cleanup",
        Some(
            r#"{"dns_name": "remote.example.org", "hooks_name": "hooks.example.org", "hooks_cleanup": {"name": "hooks.example.org", "marker": "m", "active": "odd", "removed": {}}}"#,
        ),
        Some(r#"{"enabled": false}"#),
    ),
    (
        "hooks_cleanup",
        Some(r#"{"dns_name": "remote.example.org", "hooks_cleanup": {"name": "hooks.example.org", "marker": "m"}}"#),
        None,
    ),
    ("hooks_cleanup", Some(r#"{"dns_name": "remote.example.org", "hooks_cleanup": []}"#), None),
    ("hooks_cleanup", Some(r#"{"dns_name": "remote.example.org", "hooks_cleanup": null}"#), None),
    ("hooks_cleanup", Some(r#"{"dns_name": "remote.example.org", "hooks_cleanup": "odd"}"#), None),
    ("hooks_name", Some(r#"{"dns_name": "remote.example.org", "hooks_name": false}"#), None),
    ("hooks.json", Some(r#"{"dns_name": "remote.example.org"}"#), Some(r#"{"enabled": true, "name": "hooks.example.org", "port": 3110}"#)),
    ("hooks.json", Some(r#"{"dns_name": "remote.example.org"}"#), Some(r#"{"enabled": 0}"#)),
    ("hooks.json", Some(r#"{"dns_name": "remote.example.org"}"#), Some("[]")),
    ("hooks.json", Some(r#"{"dns_name": "remote.example.org"}"#), Some("{")),
    ("hooks.json", None, Some(r#"{"enabled": true, "name": "hooks.example.org", "port": 3110}"#)),
    ("hooks.json", None, Some(r#"{"enabled": false}"#)),
    ("remote.json", Some("{"), None),
    ("remote.json", Some("[]"), None),
    ("dns_name", Some("{}"), None),
    ("dns_name", Some(r#"{"dns_name": 7}"#), None),
    ("ssh", Some(r#"{"dns_name": "remote.example.org", "ssh": ["box"]}"#), None),
    ("node_peer", Some(r#"{"dns_name": "remote.example.org", "node_peer": "yes"}"#), None),
];

/// Puts the two files down and gives the bytes of the whole remote folder.
pub(crate) fn placed(dirs: &RemoteDirs, record: Option<&str>, switch: Option<&str>) -> Vec<(String, Vec<u8>)> {
    std::fs::create_dir_all(&dirs.state).unwrap();
    std::fs::create_dir_all(&dirs.server).unwrap();
    for (path, text) in [(dirs.record(), record), (dirs.state.join("hooks.json"), switch)] {
        if let Some(text) = text {
            std::fs::write(path, text).unwrap();
        }
    }
    held(dirs)
}

pub(crate) fn held(dirs: &RemoteDirs) -> Vec<(String, Vec<u8>)> {
    let mut found: Vec<_> = std::fs::read_dir(&dirs.state)
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_file())
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), std::fs::read(entry.path()).unwrap()))
        .collect();
    found.sort();
    found
}

/// A box that removed everything.
fn cleared() -> RunOutput {
    RunOutput { code: 0, stdout: format!("{}\n", box_deploy::REMOVED_MARK), stderr: String::new() }
}

pub(crate) fn removed_with(dirs: &RemoteDirs, switches: &[PathBuf], supervisor: PathBuf, args: &RemoveArgs) -> (Result<(), Failure>, Vec<String>, bool) {
    removed_answering(dirs, switches, supervisor, args, cleared())
}

/// [`removed_with`] where every box answers `answer`.
pub(crate) fn removed_answering(dirs: &RemoteDirs, switches: &[PathBuf], supervisor: PathBuf, args: &RemoveArgs, answer: RunOutput) -> (Result<(), Failure>, Vec<String>, bool) {
    let settings = switch::data_root(&supervisor).join(switch::SETTINGS_FILE);
    let (outcome, asked) = removed_by(dirs, switches, Ok(supervisor), args, answer);
    (outcome, asked, settings.exists())
}

/// The same with what is known of the installed service.
fn removed_by(dirs: &RemoteDirs, switches: &[PathBuf], supervisor: Result<PathBuf, Unsure>, args: &RemoveArgs, answer: RunOutput) -> (Result<(), Failure>, Vec<String>) {
    let mut ssh = Asked { answer, ..Default::default() };
    let machine = Machine {
        dirs,
        switches,
        supervisor,
        program: PathBuf::from("ssh"),
        ssh: &mut ssh,
        remove_renewal: &mut || Ok(()),
        leave: &mut |_| Ok(()),
    };
    let outcome = remove_here(args, machine);
    (outcome, ssh.commands)
}

/// `remove` on a machine of its own: the outcome, the ssh commands, and whether the supervisor's
/// settings were written.
fn removed_on(root: &Path, args: &RemoveArgs) -> (Result<(), Failure>, Vec<String>, bool) {
    let dirs = RemoteDirs::unix(root);
    let switches = [dirs.state.join("hooks.json")];
    removed_with(&dirs, &switches, root.join("supervisor").join("node"), args)
}

#[test]
fn remove_changes_nothing_when_the_records_cannot_be_used_or_name_hooks() {
    for (named, record, switch) in NOT_USABLE {
        let root = tempfile::tempdir().unwrap();
        let dirs = RemoteDirs::unix(root.path());
        let before = placed(&dirs, record, switch);
        let (outcome, asked, switched) = removed_on(root.path(), &RemoveArgs { purge: false, yes: true });
        let (code, why) = outcome.expect_err(&format!("{record:?} {switch:?}"));
        assert_eq!(code, 1);
        assert!(why.contains(named) && why.contains("Nothing was changed"), "{record:?} {switch:?}: {why}");
        assert!(asked.is_empty() && !switched, "{record:?} {switch:?}: the box or the tunnel was touched");
        assert_eq!(held(&dirs), before, "{record:?} {switch:?}");
    }
    // Windows split layout: node state under ProgramData, listener switch under USERPROFILE.
    for switch in [r#"{"enabled": true, "name": "hooks.example.org", "port": 3110}"#, r#"{"enabled": "odd"}"#] {
        let root = tempfile::tempdir().unwrap();
        let node = RemoteDirs::windows(&root.path().join("node"));
        let profile = RemoteDirs::unix(&root.path().join("profile"));
        let node_before = placed(&node, Some(r#"{"dns_name": "remote.example.org"}"#), None);
        let profile_before = placed(&profile, None, Some(switch));
        let switches = record_fault::switches(&node, true, |name| {
            (name == "USERPROFILE").then(|| root.path().join("profile").into_os_string())
        });
        let (outcome, asked, switched) = removed_with(&node, &switches, root.path().join("supervisor").join("node"), &RemoveArgs { purge: false, yes: true });
        let (code, why) = outcome.expect_err(switch);
        assert_eq!(code, 1);
        assert!(why.contains("hooks.json") && why.contains("Nothing was changed"), "{switch}: {why}");
        assert!(asked.is_empty() && !switched, "{switch}: the box or the tunnel was touched");
        assert_eq!(held(&node), node_before);
        assert_eq!(held(&profile), profile_before);
    }
}

#[test]
fn a_purge_goes_on_and_says_what_it_could_not_undo() {
    for (named, record, switch) in NOT_USABLE {
        let root = tempfile::tempdir().unwrap();
        let dirs = RemoteDirs::unix(root.path());
        let before = placed(&dirs, record, switch);
        let (outcome, _, switched) = removed_on(root.path(), &RemoveArgs { purge: true, yes: true });
        let (code, why) = outcome.expect_err(&format!("{record:?} {switch:?}"));
        assert_eq!(code, 1);
        assert!(switched && why.contains(named), "{record:?} {switch:?}: {why}");
        // What says how to put the DNS records back stays, and the commands' empty lock, as after a purge
        // by `ragon-admin remote`; everything else goes.
        let kept = record.is_some_and(|text| text.contains("hooks_"));
        let mut wanted = vec![("hooks.lock".to_string(), Vec::new())];
        wanted.extend(before.into_iter().filter(|(name, _)| kept && name == "remote.json"));
        assert_eq!(held(&dirs), wanted, "{record:?} {switch:?}");
    }
}

#[test]
fn a_record_without_hooks_is_removed_as_before() {
    let sound = r#"{"dns_name": "remote.example.org", "ssh": "the-box", "public_certificate": {"issued": "x"}, "relay_pushed": false}"#;
    for switch in [None, Some(r#"{"enabled": false}"#)] {
        for purge in [false, true] {
            let root = tempfile::tempdir().unwrap();
            placed(&RemoteDirs::unix(root.path()), Some(sound), switch);
            let (outcome, asked, switched) = removed_on(root.path(), &RemoveArgs { purge, yes: true });
            assert_eq!(outcome, Ok(()), "{switch:?} {purge}");
            assert!(asked.len() == 1 && asked[0].contains("the-box") && switched, "{asked:?}");
        }
    }
}

/// Why it may not be known which service is this machine's node.
fn not_known() -> [Unsure; 2] {
    [Unsure::Unread("the services may not be listed".into()), Unsure::Several { reason: "one service may not be read".into(), nodes: None }]
}

/// Tracker #4937: with the service not known, an absent or empty usual folder was taken for a stopped node,
/// and the control plane's data went from under it.
#[test]
fn a_purge_keeps_the_data_when_the_service_is_not_known() {
    for unsure in not_known() {
        for made in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let dirs = RemoteDirs::unix(root.path());
            let before = placed(&dirs, Some(r#"{"dns_name": "remote.example.org"}"#), None);
            let store = dirs.server.join("store.db");
            std::fs::write(&store, "every enrolment").unwrap();
            if made {
                // The usual folder, there and empty: `remove` is not told of it, as it proves nothing.
                std::fs::create_dir_all(root.path().join("supervisor").join("node")).unwrap();
            }
            let (outcome, asked) = removed_by(&dirs, &[], Err(unsure.clone()), &RemoveArgs { purge: true, yes: true }, cleared());
            let (code, why) = outcome.expect_err("the stop is not confirmed");
            assert_eq!(code, 1);
            for part in ["the tunnel", "the control plane"] {
                assert!(why.contains(&format!("{part} (its stop is not confirmed: {unsure})")), "{part}: {why}");
            }
            assert!(why.contains("kept for a rerun of remove --purge") && why.contains("RAGON_NODE_STATE_DIR"), "{why}");
            // The command's lock file is the one new file.
            let mut wanted = before.clone();
            wanted.push(("hooks.lock".to_string(), Vec::new()));
            wanted.sort();
            assert_eq!(held(&dirs), wanted);
            assert!(store.is_file(), "the control plane's data stays");
            assert_eq!(asked.len(), 1, "the box is still cleared: {asked:?}");
        }
    }
}

#[test]
fn remove_without_purge_changes_nothing_when_the_service_is_not_known() {
    for unsure in not_known() {
        let root = tempfile::tempdir().unwrap();
        let dirs = RemoteDirs::unix(root.path());
        let before = placed(&dirs, Some(r#"{"dns_name": "remote.example.org"}"#), None);
        let (outcome, asked) = removed_by(&dirs, &[], Err(unsure.clone()), &RemoveArgs { purge: false, yes: true }, cleared());
        assert_eq!(outcome, Err((1, format!("❌ {unsure}"))));
        assert!(asked.is_empty(), "{asked:?}");
        assert_eq!(held(&dirs), before);
    }
}

/// The Windows split layout: the node's folders, and the profile's switch where `ragon chat` reads it.
pub(crate) fn split_layout(root: &Path, record: &str, switch: &str) -> (RemoteDirs, RemoteDirs, Vec<PathBuf>) {
    let node = RemoteDirs::windows(&root.join("node"));
    let profile = RemoteDirs::unix(&root.join("profile"));
    placed(&node, Some(record), None);
    placed(&profile, None, Some(switch));
    let switches = record_fault::switches(&node, true, |name| (name == "USERPROFILE").then(|| root.join("profile").into_os_string()));
    (node, profile, switches)
}

#[test]
fn a_purge_keeps_a_profile_switch_that_is_not_closed_or_still_has_its_record() {
    let sound = r#"{"dns_name": "remote.example.org"}"#;
    let journal = r#"{"dns_name": "remote.example.org", "hooks_cleanup": {"name": "hooks.example.org", "marker": "m", "active": false, "removed": {}}}"#;
    for (record, switch) in [(sound, r#"{"enabled": true}"#), (sound, r#"{"enabled": 0}"#), (sound, "not json"), (journal, r#"{"enabled": false}"#)] {
        let root = tempfile::tempdir().unwrap();
        let (node, profile, switches) = split_layout(root.path(), record, switch);
        let before = held(&profile);
        let (outcome, _, _) = removed_with(&node, &switches, root.path().join("supervisor").join("node"), &RemoveArgs { purge: true, yes: true });
        outcome.expect_err(&format!("{record} {switch}"));
        assert_eq!(held(&profile), before, "{record} {switch}");
    }
}

#[test]
fn certutil_nte_not_found_means_the_certificate_is_absent() {
    let print = "0123456789ABCDEF0123456789ABCDEF01234567";
    let check = TrustCheck::Certutil(Vec::new());
    let output = concat!(
        "CertUtil: -store command FAILED: 0x80090011 (-2146893807 NTE_NOT_FOUND)\n",
        "CertUtil: Object was not found.\n",
    );

    assert_eq!(trust_from(&check, false, output, print), Ok(false));
}

#[test]
fn an_enrolled_windows_purge_can_retry_after_the_box_answers() {
    let root = tempfile::tempdir().unwrap();
    let dirs = RemoteDirs::windows(&root.path().join("node"));
    let record = r#"{"dns_name":"remote.example.org","ssh":"the-box","node_peer":true}"#;
    placed(&dirs, Some(record), None);
    let certificate = ca::ca_certificate(&dirs);
    std::fs::create_dir_all(certificate.parent().unwrap()).unwrap();
    std::fs::write(&certificate, "fixture CA").unwrap();
    let key = ca::ca_key(&dirs);
    std::fs::write(&key, "fixture key").unwrap();
    let mut ssh = Asked {
        answer: RunOutput { code: 255, stdout: String::new(), stderr: String::new() },
        ..Default::default()
    };
    let mut left = Vec::new();
    let mut leave = |enrolled: bool| {
        std::fs::read(&certificate).map_err(|why| why.to_string())?;
        left.push(enrolled);
        Ok(())
    };
    let purge = |ssh: &mut Asked, leave: &mut dyn FnMut(bool) -> Result<(), String>| {
        remove_here(
            &RemoveArgs { purge: true, yes: true },
            Machine {
                dirs: &dirs,
                switches: &[],
                supervisor: Ok(root.path().join("supervisor").join("node")),
                program: PathBuf::from("ssh"),
                ssh,
                remove_renewal: &mut || Ok(()),
                leave,
            },
        )
    };
    purge(&mut ssh, &mut leave).unwrap_err();
    assert!(setup_run::unfinished_box(&dirs).is_file());
    assert!(!dirs.record().exists(), "the unfinished note already names the box");
    assert!(certificate.is_file(), "the next purge still needs the public CA");
    assert!(!key.exists(), "only the public CA certificate is needed for retry");
    ssh.answer.code = 0;
    ssh.answer.stdout = box_deploy::REMOVED_MARK.to_string();
    assert_eq!(purge(&mut ssh, &mut leave), Ok(()));
    assert_eq!(left, [true, false]);
    assert_eq!(ssh.commands.len(), 2);
    assert!(!dirs.record().exists() && !certificate.exists());
}

/// What a box whose relay was not moved answers to everything (tracker #7184).
pub(crate) fn refused() -> RunOutput {
    let sentence = "The relay on the box was left as it is because it was set up under its former service, formername-relay.service, and was not moved: ask the administrator of the relay box to move it first.";
    RunOutput { code: 1, stdout: format!("ragon-box-refused {sentence}\n"), stderr: String::new() }
}

#[test]
fn a_removal_changes_nothing_while_the_old_relay_runs() {
    for purge in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let dirs = RemoteDirs::unix(root.path());
        let before = placed(&dirs, Some(r#"{"dns_name": "remote.example.org", "ssh": "the-box"}"#), None);
        std::fs::write(dirs.server.join("config.yaml"), "x").unwrap();
        let switches = [dirs.state.join("hooks.json")];
        let (outcome, _, switched) = removed_answering(&dirs, &switches, root.path().join("supervisor").join("node"), &RemoveArgs { purge, yes: true }, refused());
        let (code, why) = outcome.unwrap_err();
        assert!(code == 1 && why.contains("former service, formername-relay.service, and was not moved: ask the administrator of the relay box"), "purge {purge}: {why}");
        assert!(!switched && dirs.server.join("config.yaml").is_file(), "purge {purge}");
        let left: Vec<_> = held(&dirs).into_iter().filter(|(name, _)| !name.ends_with(".lock")).collect();
        assert_eq!(left, before, "purge {purge}");
    }
}

/// A box whose first look finds nothing, and which refuses when the change itself looks again.
#[derive(Default)]
struct RefusesLate(Vec<String>);

impl Ssh for RefusesLate {
    fn run(&mut self, argv: &[String], input: Option<&[u8]>, _timeout: Duration) -> RunOutput {
        if input.is_some_and(|script| script.ends_with(b"\nlook\n") || script.ends_with(b"\nlook removal\n")) {
            return RunOutput { code: 0, stdout: String::new(), stderr: String::new() };
        }
        self.0.push(argv.join(" "));
        refused()
    }
}

#[test]
fn a_removal_that_is_refused_late_stops_and_clears_nothing() {
    for purge in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let dirs = RemoteDirs::unix(root.path());
        placed(&dirs, Some(r#"{"dns_name": "remote.example.org", "ssh": "the-box"}"#), None);
        setup_run::keep_unfinished(&dirs, vec![setup_run::named_box("other.example.org", Some("other-box"))]).unwrap();
        std::fs::write(dirs.server.join("config.yaml"), "x").unwrap();
        let before = held(&dirs);
        let supervisor = root.path().join("supervisor").join("node");
        let settings = switch::data_root(&supervisor).join(switch::SETTINGS_FILE);
        let (mut ssh, mut renewal, mut left) = (RefusesLate::default(), 0, 0);
        let outcome = remove_here(
            &RemoveArgs { purge, yes: true },
            Machine {
                dirs: &dirs,
                switches: &[],
                supervisor: Ok(supervisor),
                program: PathBuf::from("ssh"),
                ssh: &mut ssh,
                remove_renewal: &mut || {
                    renewal += 1;
                    Ok(())
                },
                leave: &mut |_| {
                    left += 1;
                    Ok(())
                },
            },
        );
        let (code, why) = outcome.unwrap_err();
        assert!(code == 1 && why.contains("former service, formername-relay.service"), "purge {purge}: {why}");
        assert_eq!((ssh.0.len(), renewal, left), (1, 0, 0), "purge {purge}: it went on after the refusal");
        assert!(!settings.exists() && dirs.server.join("config.yaml").is_file(), "purge {purge}");
        let now: Vec<_> = held(&dirs).into_iter().filter(|(name, _)| !name.ends_with(".lock")).collect();
        assert_eq!(now, before, "purge {purge}");
    }
}
