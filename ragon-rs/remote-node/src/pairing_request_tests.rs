//! The request against a primary that is a table of answers, and the first contact against a real
//! TLS gate. The run against the real primary is tests/test_secondary_pairing_native.py.

use crate::primary_pin::Pin;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::net::TcpListener;
use std::sync::atomic::AtomicUsize;

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair as _};
use rcgen::{BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use rustls::pki_types::PrivatePkcs8KeyDer;

use super::*;

const NODE: &str = "11111111-2222-4333-8444-555555555555";
const PRIMARY: &str = "5f0c1f5e-3f2b-4c4d-9f43-0d4a8f1f7c11";
const CODE: &str = "ABCD-EFGH-JKMN-PQRS";
const REQUEST: &str = "cccccccccccccccccccccccccccccccc";
const HOST_KEY: &str = "ssh-ed25519 AAAAhost";
/// What the Linux node signs (`PairingProof.sign`) with the key of [`key_file`], over the fields of
/// `the_proof_is_the_one_the_linux_node_makes`: without an overlay name, then with one.
const PROOFS: [&str; 2] = [
    "cc09f2d4e39c61b48797cad40efd45537445eb36863101b55bb0fa333c7cef5803d91ff565776e0c7a6eb150391fa2165648ba386649be6db66133fb73df6506",
    "7c84deeecab5310c3d35a238424418d350902b4eeba777d435b59e199d9a31fb447768673b28da2304fd11a7d7580abc2866f2af0503fc692d9fb923caf11b02",
];

/// The OpenSSH file of an Ed25519 key whose seed is 32 times 7: it opens nothing.
fn key_file() -> String {
    let seed = [7u8; 32];
    let pair = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
    let public = pair.public_key().as_ref();
    let field = |bytes: &[u8]| [&(bytes.len() as u32).to_be_bytes()[..], bytes].concat();
    let shown = [field(b"ssh-ed25519"), field(public)].concat();
    let mut private = [&[0u8; 8][..], &shown, &field(&[&seed[..], public].concat()), &field(b"ragon-node")].concat();
    private.extend((1u8..).take((8 - private.len() % 8) % 8));
    let whole = [&b"openssh-key-v1\0"[..], &field(b"none"), &field(b"none"), &field(b""), &1u32.to_be_bytes(), &field(&shown), &field(&private)].concat();
    let encoded = base64(&whole);
    let lines: Vec<&str> = encoded.as_bytes().chunks(70).map(|line| std::str::from_utf8(line).unwrap()).collect();
    let label = "OPENSSH PRIVATE KEY";
    format!("-----BEGIN {label}-----\n{}\n-----END {label}-----\n", lines.join("\n"))
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let word = chunk.iter().enumerate().fold(0u32, |word, (i, byte)| word | u32::from(*byte) << (16 - 8 * i));
        (0..4).for_each(|i| out.push(if i <= chunk.len() { DIGITS[(word >> (18 - 6 * i) & 63) as usize] as char } else { '=' }));
    }
    out
}

static COUNT: AtomicUsize = AtomicUsize::new(0);

/// A machine whose folder is new; every step on its authorized keys is recorded.
struct Machine {
    home: PathBuf,
    id: Option<String>,
    enabled: bool,
    /// Turned off while the questions stand there: on for the first look only.
    turned_off: bool,
    looks: std::cell::Cell<u32>,
    terminal: bool,
    ssh: bool,
    primaries: Vec<Primary>,
    /// The service that keeps this node's files; None: this account does.
    service: Option<NodeFiles>,
    steps: RefCell<Vec<String>>,
    /// The authorized keys hold no key of the primary, and take none.
    gone: bool,
    /// They cannot be written.
    full_disk: bool,
}

impl Machine {
    fn new() -> Machine {
        let home = std::env::temp_dir().join(format!("ragon-request-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/key"), key_file()).unwrap();
        Machine { home, id: Some(NODE.into()), enabled: true, turned_off: false, looks: std::cell::Cell::new(0), terminal: true, ssh: true, primaries: Vec::new(), service: None, steps: RefCell::default(), gone: false, full_disk: false }
    }

    fn steps(&self) -> Vec<String> {
        self.steps.borrow().clone()
    }

    fn record(&self) -> Record {
        Record {
            address: "primary.example".into(),
            port: 8000,
            primary_id: PRIMARY.into(),
            ca_fingerprint: "AB".into(),
            node_id: NODE.into(),
            request_id: REQUEST.into(),
            receipt: "a".repeat(64),
            public_key: "ssh-ed25519 AAAAmine ragon-node".into(),
            host_key: HOST_KEY.into(),
            ssh_user: "fixture".into(),
            ..Record::default()
        }
    }

    fn saved(&self) -> Option<Record> {
        Record::read(&self.home, NODE)
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

impl ThisNode for Machine {
    fn enabled(&self) -> bool {
        self.looks.set(self.looks.get() + 1);
        self.enabled && !(self.turned_off && self.looks.get() > 1)
    }
    fn terminal(&self) -> bool {
        self.terminal
    }
    fn home(&self) -> &Path {
        &self.home
    }
    fn node_id(&self) -> Option<String> {
        self.id.clone()
    }
    fn files(&self) -> Result<NodeFiles, String> {
        Ok(self.service.clone().unwrap_or_else(|| NodeFiles::Own(self.home.clone(), self.node_id())))
    }
    fn primaries(&self) -> Vec<Primary> {
        self.steps.borrow_mut().push("browse".into());
        self.primaries.clone()
    }
    fn pinned_ca(&self, primary: &str) -> Option<Vec<u8>> {
        std::fs::read(self.home.join(format!("{primary}.pem"))).ok()
    }
    fn refresh_ca(&self, primary: &str, certificate: &[u8]) -> Result<(), String> {
        let pin = self.home.join(format!("{primary}.pem"));
        let staging = pin.with_extension("tmp");
        std::fs::write(&staging, certificate).and_then(|()| std::fs::rename(staging, pin)).map_err(|error| error.to_string())
    }
    fn host_key(&self) -> Option<String> {
        self.ssh.then(|| HOST_KEY.into())
    }
    fn no_ssh_server(&self) -> String {
        "Turn on the SSH server.".into()
    }
    fn key(&self) -> Option<(String, PathBuf)> {
        Some(("ssh-ed25519 AAAAmine ragon-node".into(), self.home.join(".ssh/key")))
    }
    fn account(&self) -> String {
        "fixture".into()
    }
    fn overlay_name(&self) -> Option<String> {
        None
    }
    fn key_tag(&self, _key: &str) -> Result<String, String> {
        Ok("0123456789abcdef".into())
    }
    fn stage(&self, _key: &str) -> Result<(), String> {
        self.steps.borrow_mut().push("stage".into());
        Ok(())
    }
    fn promote(&self, _key: &str) -> Result<(), String> {
        self.steps.borrow_mut().push("promote".into());
        if self.gone || self.full_disk { Err("the key was not written".into()) } else { Ok(()) }
    }
    fn holds(&self, _key: &str) -> Result<bool, String> {
        Ok(!self.gone)
    }
    fn lets_in(&self, _primary: &str) -> Result<bool, String> {
        Ok(!self.gone)
    }
    fn unstage(&self, tag: &str) {
        self.steps.borrow_mut().push(format!("unstage {tag}"));
    }
}

type Answer = Result<(u16, String), Fault>;

/// A primary that gives these answers in turn, and presses Ctrl-C before the ones that say so.
#[derive(Default)]
struct Table {
    /// Runs as the answer to `/complete` arrives.
    at_complete: Option<Box<dyn Fn()>>,
    answers: RefCell<VecDeque<(&'static str, Answer)>>,
    calls: RefCell<Vec<(String, Value)>>,
}

impl Table {
    fn new(answers: Vec<(&'static str, Answer)>) -> Table {
        Table { at_complete: None, answers: RefCell::new(answers.into()), calls: RefCell::default() }
    }

    fn sent(&self, path: &str) -> Vec<Value> {
        self.calls.borrow().iter().filter(|(called, _)| called.ends_with(path)).map(|(_, fields)| fields.clone()).collect()
    }
}

impl Wire for Table {
    fn call(&self, method: &str, path: &str, fields: &Value) -> Result<(u16, Value), Fault> {
        self.calls.borrow_mut().push((format!("{method} {path}"), fields.clone()));
        let (expected, answer) = self.answers.borrow_mut().pop_front().unwrap_or_else(|| panic!("no answer for {method} {path}"));
        assert!(format!("{method} {path}").ends_with(expected), "{method} {path} is not {expected}");
        if let Some(change) = self.at_complete.as_ref().filter(|_| path.ends_with("/complete")) {
            change();
        }
        answer.map(|(status, body)| (status, json::parse(&body).unwrap()))
    }
}

fn ok(status: u16, body: impl Into<String>) -> Answer {
    Ok((status, body.into()))
}

fn pending() -> String {
    format!(r#"{{"status":"pending","id":"{REQUEST}","code":"{CODE}"}}"#)
}

fn approved() -> String {
    format!(r#"{{"status":"approved","id":"{REQUEST}"}}"#)
}

/// The key a primary answers `prepare` with; its signer is a real RSA key.
fn primary_key(primary: &str, member: &str) -> String {
    let signer = include_str!("../tests/fixtures/pairing_signer.b64").trim();
    format!("ssh-ed25519 AAAAprimary ragon-node ragon-admin-primary-v1:{primary}:{member}:{signer}")
}

fn prepared(status: &str, key: &str) -> String {
    format!(r#"{{"status":"{status}","id":"{REQUEST}","key":"{key}"}}"#)
}

/// Runs one part of the flow; what it said and what it answered.
fn part<T>(machine: &Machine, input: &str, stop: bool, run: impl FnOnce(Flow<'_>) -> T) -> (T, String) {
    let mut out = Vec::new();
    let mut input = input.as_bytes();
    let console = Console { input: &mut input, out: &mut out, stop: Arc::new(AtomicBool::new(stop)) };
    let answer = run(Flow::new(machine, console).waiting(Duration::from_millis(5), Duration::from_millis(400)));
    (answer, String::from_utf8(out).unwrap())
}

fn run(machine: &Machine, input: &str, installer: bool) -> (i32, String) {
    part(machine, input, false, |flow| flow.run(installer))
}

#[test]
fn a_machine_that_cannot_ask_says_why_and_the_installer_passes_it_by() {
    let cases: [(&str, fn(&mut Machine)); 3] = [
        ("switched off", |machine| machine.enabled = false),
        ("Open a terminal", |machine| machine.terminal = false),
        ("without a primary", |machine| {
            private_file::write(&primary_pin::path(&machine.home), b"Primary-Node: other\nkey").unwrap();
            private_file::write(&service_key(machine), SERVICE.as_bytes()).unwrap(); // Without one it may ask (#6457).
        }),
    ];
    for (words, change) in cases {
        let mut machine = Machine::new();
        change(&mut machine);
        let (code, said) = run(&machine, "", false);
        assert!(code == 1 && said.contains(words), "{code} {said}");
        assert_eq!(run(&machine, "", true), (0, String::new()), "{words}");
        assert!(machine.steps().is_empty(), "{words}: the network was browsed");
    }
}

#[test]
fn the_installer_asks_first_and_no_is_the_default() {
    for answer in ["\n", "n\n", "no\n", "yess\n"] {
        let machine = Machine::new();
        let (code, said) = run(&machine, answer, true);
        assert_eq!((code, said.as_str()), (0, "Request pairing with an existing primary? [y/N] "), "{answer:?}");
        assert!(machine.steps().is_empty());
    }
    let (code, said) = run(&Machine::new(), "", true);
    assert!(code == 130 && said.ends_with("Pairing cancelled.\n"), "{said}");
}

#[test]
fn a_machine_without_an_ssh_server_sends_nothing() {
    let mut machine = Machine::new();
    machine.ssh = false;
    let home = machine.home.clone();
    assert_eq!(run(&machine, "", false), (1, "Turn on the SSH server.\n".into()));
    assert!(machine.steps().is_empty());
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn the_list_is_numbered_and_may_not_steer_the_terminal() {
    let mut machine = Machine::new();
    let primary = Primary { title: "lab\x1b[2J\u{202e}".into(), address: "192.0.2.7".into(), port: 8080, node: PRIMARY.into() };
    machine.primaries = vec![primary];
    let choose = |input: &str| part(&machine, input, false, |mut flow| flow.choose(&machine.primaries).map_err(|_| ()));
    let (choice, said) = choose("1\n");
    assert_eq!(choice, Ok(("192.0.2.7".into(), vec![443, 8080], Some(PRIMARY.into()))));
    assert!(said.starts_with("  1. lab[2J (192.0.2.7)\n"), "{said:?}");
    let (choice, said) = choose("0\n2\nhttps://x\n[2001:db8::41]\n");
    assert_eq!(choice, Ok(("2001:db8::41".into(), vec![443, 8000], None)));
    assert_eq!(said.matches("Choose a listed number or").count(), 3);
    assert_eq!(choose("primary.example\n").0, Ok(("primary.example".into(), vec![443, 8000], None)));
    assert_eq!(run(&machine, "\n", false).0, 0, "Enter cancels");
}

/// tracker #385: turned off while the list stood there, the primary that was chosen hears nothing.
#[test]
fn a_switch_turned_off_at_the_last_question_sends_nothing() {
    for joining in [false, true] {
        let mut machine = Machine::new();
        machine.turned_off = true;
        machine.primaries = vec![Primary { title: "lab".into(), address: "127.0.0.1".into(), port: 9, node: PRIMARY.into() }];
        let (code, said) = part(&machine, "127.0.0.1:9\n", false, |flow| if joining { flow.joining() } else { flow }.run(false));
        assert!(code == 1 && said.ends_with(&format!("{SWITCHED_OFF}\n")) && !said.contains("verify the primary"), "{code} {said}");
        assert!(machine.saved().is_none());
    }
}

/// FRONTDOOR R2: the installer's "Add to my cluster" takes 0 for a member and 4 for a first machine.
#[test]
fn a_machine_that_joins_can_be_the_first_one_and_never_ends_well_unpaired() {
    let mut machine = Machine::new();
    let join = |machine: &Machine, input: &str| part(machine, input, false, |flow| flow.joining().run(false));
    for (input, code) in [("\n", 4), ("Yes\n", 4), ("n\n\n", 1), ("", 130)] {
        let (answer, said) = join(&machine, input);
        assert!(answer == code && said.starts_with(&format!("{NONE_FOUND}\n{OFFER_FIRST}")), "{input:?}: {answer} {said}");
    }
    machine.primaries = vec![Primary { title: "lab".into(), address: "192.0.2.7".into(), port: 8080, node: PRIMARY.into() }];
    let (code, said) = join(&machine, "\n");
    assert!(code == 1 && said.starts_with(&format!("{FOUND}\n  1. lab (192.0.2.7)\n")), "{code} {said}");
    machine.terminal = false;
    assert_eq!(join(&machine, "").0, 1, "the installer hears that nothing was asked");
}

/// tracker #1455: a Mac installed with --no-advertise has no node id. It looks, and can be the first
/// machine; a request, which names the id, ends with the way to get one.
#[test]
fn a_machine_without_an_id_can_still_be_the_first_one() {
    let mut machine = Machine::new();
    (machine.id, machine.ssh) = (None, false);
    let join = |machine: &Machine, input: &str| part(machine, input, false, |flow| flow.joining().run(false));
    let offer = format!("{NONE_FOUND}\n{OFFER_FIRST}");
    for (input, code, end) in [("\n", 4, ""), ("y\n", 4, ""), ("n\n", 1, NO_NODE_ID), ("", 130, "Pairing cancelled.")] {
        let (answer, said) = join(&machine, input);
        assert!(answer == code && said.starts_with(&offer) && said.trim_end().ends_with(end), "{input:?}: {answer} {said}");
    }
    machine.primaries = vec![Primary { title: "lab".into(), address: "192.0.2.7".into(), port: 8080, node: PRIMARY.into() }];
    assert_eq!(join(&machine, "1\n"), (1, format!("{NO_NODE_ID}\n")), "nothing is asked that cannot be sent");
    assert_eq!(machine.steps(), ["browse"; 5]);
    // Asked for by hand it is no node, and one that follows a primary does not look at all.
    assert_eq!(run(&machine, "", false), (1, format!("{NOT_ALONE}\n")));
    assert_eq!(run(&machine, "", true), (0, String::new()));
    private_file::write(&primary_pin::path(&machine.home), b"Primary-Node: other\nkey").unwrap();
    assert_eq!(join(&machine, ""), (1, format!("{NOT_ALONE}\n")));
    assert_eq!(machine.steps().len(), 5);
}

#[test]
fn an_approved_request_makes_this_node_a_member() {
    let machine = Machine::new();
    let table = Table::new(vec![
        ("/requests", ok(201, pending())),
        ("/status", Err(Fault::Network("reset".into()))),
        ("/status", ok(502, "{}")),
        ("/status", ok(200, pending())),
        ("/status", ok(200, approved())),
        ("/prepare", ok(200, prepared("approved", &primary_key(PRIMARY, NODE)))),
        ("/complete", ok(200, format!(r#"{{"status":"completed","id":"{REQUEST}","warning":"no timer"}}"#))),
    ]);
    let (code, said) = part(&machine, "", false, |mut flow| flow.request(&table, Record { request_id: String::new(), ..machine.record() }));
    assert_eq!(code, 0, "{said}");
    for words in ["Comparison code: ABCD-EFGH-JKMN-PQRS (Ctrl-C to cancel)", "Pairing request approved.", "on the primary: no timer", "now a member"] {
        assert!(said.contains(words), "{words}: {said}");
    }
    assert_eq!(machine.steps(), ["stage", "promote"], "the key counts in full only once the primary confirmed");
    assert_eq!(Pin::read(&primary_pin::path(&machine.home)).unwrap().unwrap().primary, PRIMARY);
    assert_eq!(machine.saved(), None);
    let receipt = "a".repeat(64);
    let sent = table.sent("/complete").remove(0);
    for (name, value) in [("receipt", receipt.as_str()), ("host_key", HOST_KEY), ("ssh_user", "fixture"), ("node_id", NODE), ("primary_id", PRIMARY)] {
        assert_eq!(text(&sent, name), value, "{name}");
    }
    assert_eq!(text(&sent, "proof").len(), 128);
    assert!(text(&sent, "certificate_request").contains("BEGIN CERTIFICATE REQUEST"));
    assert!(sent.get("overlay_name").is_none());
    assert!(table.sent("/status").iter().all(|fields| *fields == object(&[("receipt", &receipt)])));
}

/// The service takes a certificate only with the primary's signature, which this answer has not.
#[cfg(unix)]
#[test]
fn a_node_whose_service_did_not_take_the_certificate_is_no_member_yet() {
    use crate::cluster_certificate::{NODE_FILE, TRUST_FILE, directory};
    use crate::node_account::{NodeKeeper, SOCKET_NAME, ServiceNode, administers};
    let mut machine = Machine::new();
    // Short: a socket's address has room for about 100 characters.
    let state = Path::new("/tmp").join(format!("ragon-declined-{}", std::process::id()));
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("node-id"), NODE).unwrap();
    NodeKeeper::new(&state, &state.join("node-id"), administers).open(&state.join(SOCKET_NAME)).unwrap();
    machine.service = Some(NodeFiles::Service(ServiceNode::new(&state)));
    machine.record().save(&machine.home).unwrap();

    let finish = |answers| part(&machine, "", false, |mut flow| flow.finish(&Table::new(answers), machine.record(), false));
    let prepare = |status| ("/prepare", ok(200, prepared(status, &primary_key(PRIMARY, NODE))));
    let completed = format!(r#"{{"status":"completed","id":"{REQUEST}","certificate":"c","trust":"t"}}"#);
    let over = || part(&machine, "", false, |mut flow| flow.over(&Table::default(), machine.record()));
    let unfinished = |(code, said): (i32, String)| {
        assert!(code == 1 && said.contains("not complete") && said.contains("certificates --renew"), "{code} {said}");
        assert!(!said.contains("now a member"), "{said}");
        assert!(machine.saved().is_some(), "the next run looks again");
    };
    unfinished(finish(vec![prepare("approved"), ("/complete", ok(200, completed))]));
    assert_eq!(Pin::read(&primary_pin::path(&state)).unwrap().unwrap().primary, PRIMARY);
    // Run again: the primary answers that it is done, or has forgotten the request.
    unfinished(finish(vec![prepare("completed")]));
    let (code, said) = over();
    unfinished((code.unwrap(), said));

    // The primary's own run brought it.
    let folder = directory(&state);
    std::fs::write(folder.join(NODE_FILE), "-----BEGIN CERTIFICATE-----\nx\n-----END CERTIFICATE-----\n").unwrap();
    std::fs::write(folder.join(TRUST_FILE), "x").unwrap();
    let (code, said) = finish(vec![prepare("completed")]);
    assert!(code == 0 && said.contains("now a member"), "{said}");
    machine.record().save(&machine.home).unwrap();
    let (code, said) = over();
    assert!(code == Some(0) && said.contains("now a member"), "{said}");
    assert_eq!(machine.saved(), None);
    std::fs::remove_dir_all(state).unwrap();
}

#[test]
fn every_other_end_of_the_wait_is_named_and_leaves_no_record() {
    let missing = r#"{"error":{"code":"request_missing"}}"#;
    let other_code = pending().replace("ABCD", "WXYZ");
    let cases = [
        (ok(404, missing), "Pairing request expired."),
        (ok(404, "{}"), REFUSED),
        (ok(200, pending().replace("cccc", "dddd")), REFUSED),
        (ok(200, other_code), INVALID_STATUS),
    ];
    for (answer, words) in cases {
        let machine = Machine::new();
        let table = Table::new(vec![("/requests", ok(201, pending())), ("/status", answer)]);
        let (code, said) = part(&machine, "", false, |mut flow| flow.request(&table, machine.record()));
        assert!(code == 1 && said.contains(words), "{words}: {said}");
        assert_eq!((machine.saved(), machine.steps()), (None, Vec::<String>::new()), "{words}");
    }
    // Nobody decided in time.
    let machine = Machine::new();
    let silent: Vec<_> = std::iter::once(("/requests", ok(201, pending()))).chain((0..200).map(|_| ("/status", ok(200, pending())))).collect();
    let (code, said) = part(&machine, "", false, |mut flow| flow.request(&Table::new(silent), machine.record()));
    assert!(code == 1 && said.contains("Pairing request expired."), "{said}");
}

#[test]
fn a_request_the_primary_does_not_take_is_not_waited_for() {
    for (answer, words) in [
        (ok(404, "{}"), "The primary refused the pairing request. Request pairing is off on the primary."),
        (ok(409, "{}"), "The primary refused the pairing request. An earlier request is still open for up to ten minutes."),
        (ok(429, "{}"), "The primary refused the pairing request. Five requests already wait on the primary."),
        (ok(200, pending()), REFUSED),
        (ok(201, pending().replace("ABCD", "AB0D")), UNREADABLE),
        (Err(Fault::Invalid("no JSON".into())), UNREADABLE),
    ] {
        let machine = Machine::new();
        let (code, said) = part(&machine, "", false, |mut flow| flow.request(&Table::new(vec![("/requests", answer)]), machine.record()));
        assert_eq!((code, said, machine.saved()), (1, format!("{words}\n"), None));
    }
}

#[test]
fn ctrl_c_withdraws_the_request_by_its_receipt() {
    for (answer, words, kept) in [(ok(200, "{}"), CANCELLED, false), (ok(409, "{}"), NOT_CANCELLED, true), (Err(Fault::Stopped), NOT_CANCELLED, true)] {
        let machine = Machine::new();
        let table = Table::new(vec![("/requests", ok(201, pending())), ("DELETE /ragon/v1/nodes/pairing/requests", answer)]);
        let (code, said) = part(&machine, "", true, |mut flow| flow.request(&table, machine.record()));
        assert!(code == 130 && said.contains(words), "{said}");
        assert_eq!(table.sent("/requests")[1], object(&[("receipt", &"a".repeat(64))]));
        // An approval that came first stands: the next run finishes it.
        assert_eq!(machine.saved().is_some(), kept, "{words}");
    }
}

/// Tracker #5251: the primary looked for this machine on its network and never tried SSH.
#[test]
fn a_machine_the_primary_does_not_find_is_not_told_of_a_failed_login() {
    let machine = Machine::new();
    machine.record().save(&machine.home).unwrap();
    let answers = vec![
        ("/prepare", ok(200, prepared("approved", &primary_key(PRIMARY, NODE)))),
        ("/complete", ok(409, r#"{"reason": "not_advertised"}"#)),
    ];
    let (code, said) = part(&machine, "", false, |mut flow| flow.finish(&Table::new(answers), machine.record(), false));
    assert!(code == 1 && said.contains("does not find this machine on its network"), "{said}");
    assert!(!said.contains("could not log in"), "{said}");
    assert!(machine.saved().is_some(), "the next run finishes it");
}

#[test]
fn an_unfinished_pairing_names_the_cause_and_keeps_what_a_new_run_needs() {
    let good = || ok(200, prepared("approved", &primary_key(PRIMARY, NODE)));
    let cases = [
        (ok(409, "{}"), None, format!("ragon-admin node remove {NODE} --local-only"), true),
        (ok(404, "{}"), None, "no longer accepts this approval".into(), false),
        (good(), Some(ok(409, "{}")), "could not log in to this machine over SSH".into(), true),
        (good(), Some(ok(404, "{}")), "no longer accepts this approval".into(), false),
        (good(), Some(ok(500, "{}")), "status 500".into(), true),
        (good(), Some(Err(Fault::Network("connection lost".into()))), "not finished (connection lost)".into(), true),
        (good(), Some(Err(Fault::Stopped)), "The approval stands".into(), true),
    ];
    for (prepare, complete, words, kept) in cases {
        let machine = Machine::new();
        machine.record().save(&machine.home).unwrap();
        let staged = complete.is_some();
        let answers = std::iter::once(("/prepare", prepare)).chain(complete.map(|answer| ("/complete", answer))).collect();
        let (code, said) = part(&machine, "", false, |mut flow| flow.finish(&Table::new(answers), machine.record(), false));
        assert!(code != 0 && said.contains(&words), "{words}: {said}");
        assert_eq!(machine.saved().is_some(), kept, "{words}");
        assert!(!primary_pin::path(&machine.home).exists(), "{words}: it follows a primary that did not confirm");
        let mut steps: Vec<&str> = if staged { vec!["stage"] } else { vec![] };
        steps.extend((staged && !kept).then_some("unstage probe-0123456789abcdef"));
        assert_eq!(machine.steps(), steps, "{words}");
    }
}

/// Tracker #1559: the primary answers a used request the same every time, so a retry changed nothing.
#[test]
fn a_used_request_whose_key_is_gone_is_closed_and_a_new_one_pairs() {
    let words = "The primary has used this approval, but its SSH key is no longer on this machine. \
                 That request is closed here. To pair again, run `ragon node request --switched-on`.\n";
    let key = primary_key(PRIMARY, NODE);
    let done = || ok(200, format!(r#"{{"status":"completed","id":"{REQUEST}"}}"#));
    for (status, follows) in [("approved", false), ("completed", false), ("completed", true)] {
        let mut machine = Machine::new();
        machine.gone = true;
        let pin = primary_pin::path(&machine.home);
        if follows {
            primary_pin::keep(&pin, &key, Some(NODE), || Ok(())).unwrap();
        }
        machine.record().save(&machine.home).unwrap();
        let mut answers = vec![("/prepare", ok(200, prepared(status, &key)))];
        answers.extend((status == "approved").then(|| ("/complete", done())));
        let (code, said) = part(&machine, "", false, |mut flow| flow.finish(&Table::new(answers), machine.record(), false));
        assert_eq!((code, said.as_str()), (1, words), "{status} {follows}");
        assert_eq!(machine.saved(), None);
        assert!(!pin.exists(), "it follows nobody whom it does not let in");

        // The command it names asks anew, and pairs.
        assert_eq!(part(&machine, "", false, |flow| flow.available(Some(NODE.into()), None)).0, Ok(Some(NODE.into())));
        machine.gone = false;
        let table = Table::new(vec![
            ("/requests", ok(201, pending())),
            ("/status", ok(200, approved())),
            ("/prepare", ok(200, prepared("approved", &key))),
            ("/complete", done()),
        ]);
        let (code, said) = part(&machine, "", false, |mut flow| flow.request(&table, machine.record()));
        assert!(code == 0 && pin.exists(), "{said}");
    }
}

/// Tracker #1559: `ragon node request` alone is no command on a machine whose installer switched it on.
#[test]
fn every_message_names_the_command_that_works() {
    let machine = Machine::new();
    let expired = Some(("complete", 404, false));
    for said in [KEY_GONE.to_string(), RUN_AGAIN.into(), unfinished(expired, &machine.record())] {
        assert!(said.contains(&format!("`{COMMAND}`")), "{said}");
    }
}

/// Tracker #1559: it named the start of another service, without `sudo`, whatever was wrong.
#[cfg(unix)]
#[test]
fn a_request_beside_a_stopped_service_names_its_start() {
    use crate::node_account::ServiceNode;
    let mut machine = Machine::new();
    machine.service = Some(NodeFiles::Service(ServiceNode::new(Path::new("/tmp/no service")).named("my-node")));
    let (code, said) = part(&machine, "", false, |flow| flow.run(false));
    assert!(code == 1 && said.contains("`sudo ragon server start --name my-node --state-dir '/tmp/no service'`"), "{code} {said}");
}

/// Tracker #1559: the key is there but could not be written: that is one for a retry.
#[test]
fn a_used_request_whose_key_cannot_be_written_is_kept() {
    let mut machine = Machine::new();
    machine.full_disk = true;
    machine.record().save(&machine.home).unwrap();
    let table = Table::new(vec![("/prepare", ok(200, prepared("completed", &primary_key(PRIMARY, NODE))))]);
    let (code, said) = part(&machine, "", false, |mut flow| flow.finish(&table, machine.record(), false));
    assert!(code == 1 && said.contains("can be written") && machine.saved().is_some(), "{said}");
}

/// Tracker #1559: a node that let its primary in no more said that it was its member.
#[test]
fn a_forgotten_request_makes_no_member_without_the_primarys_key() {
    for gone in [false, true] {
        let mut machine = Machine::new();
        machine.gone = gone;
        let pin = primary_pin::path(&machine.home);
        primary_pin::keep(&pin, &primary_key(PRIMARY, NODE), Some(NODE), || Ok(())).unwrap();
        let folder = crate::cluster_certificate::directory(&machine.home);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(crate::cluster_certificate::NODE_FILE), "-----BEGIN CERTIFICATE-----\nx\n-----END CERTIFICATE-----\n").unwrap();
        std::fs::write(folder.join(crate::cluster_certificate::TRUST_FILE), "x").unwrap();
        machine.record().save(&machine.home).unwrap();
        let table = Table::new(if gone { vec![("/prepare", ok(404, "{}"))] } else { vec![] });
        let (code, said) = part(&machine, "", false, |mut flow| flow.over(&table, machine.record()));
        assert_eq!(machine.saved(), None);
        assert_eq!(pin.exists(), !gone);
        if gone {
            assert!(code.is_none() && said == "That request expired.\n", "{said}");
            machine.gone = false;
            assert_eq!(part(&machine, "", false, |flow| flow.available(Some(NODE.into()), None)).0, Ok(Some(NODE.into())));
        } else {
            assert!(code == Some(0) && said.contains("now a member"), "{said}");
        }
    }
}

const SERVICE: &str = "sk-ragon-abc_DEF-123";

fn service_key(machine: &Machine) -> PathBuf {
    machine.home.join(".config/dreamference/service-key")
}

/// The machine's record, as its file holds it with these fields more.
fn recorded(machine: &Machine, fields: &str) -> Record {
    machine.record().save(&machine.home).unwrap();
    let path = Record::path(&machine.home);
    let Value::Object(mut whole) = json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap() else { panic!("no object") };
    let Value::Object(more) = json::parse(fields).unwrap() else { panic!("no object") };
    whole.retain(|(name, _)| more.iter().all(|(other, _)| other != name));
    whole.extend(more);
    private_file::write(&path, Value::Object(whole).to_json().as_bytes()).unwrap();
    machine.saved().unwrap()
}

fn kept_key(machine: &Machine) -> bool {
    std::fs::read_to_string(Record::path(&machine.home)).is_ok_and(|text| text.contains(SERVICE))
}

fn with_service_key() -> Answer {
    ok(200, format!(r#"{{"status":"completed","id":"{REQUEST}","service_key":"{SERVICE}"}}"#))
}

fn approval(complete: Answer) -> Vec<(&'static str, Answer)> {
    vec![("/prepare", ok(200, prepared("approved", &primary_key(PRIMARY, NODE)))), ("/complete", complete)]
}

fn finished(machine: &Machine, table: &Table, record: Record) -> (i32, String) {
    part(machine, "", false, |mut flow| flow.finish(table, record, false))
}

/// Tracker #6457.
#[test]
fn the_approval_brings_this_nodes_service_key() {
    for former in [None, Some("sk-ragon-former")] {
        let machine = Machine::new();
        machine.record().save(&machine.home).unwrap();
        if let Some(key) = former {
            private_file::write(&service_key(&machine), key.as_bytes()).unwrap();
        }
        let table = Table::new(approval(with_service_key()));
        let (code, said) = finished(&machine, &table, machine.record());
        assert!(code == 0 && !said.contains("without a service key"), "{said}");
        assert_eq!(text(&table.sent("/complete")[0], "service_key"), "wanted");
        assert!(table.sent("/prepare")[0].get("service_key").is_none());
        assert_eq!(std::fs::read_to_string(service_key(&machine)).unwrap(), format!("{SERVICE}\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(service_key(&machine)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(machine.saved(), None);
    }
    // A primary that gives none, or something else: the pairing stands, and the admin's command is named.
    for given in ["", r#","service_key":"sk-ragon-a\nb""#] {
        let machine = Machine::new();
        let answer = ok(200, format!(r#"{{"status":"completed","id":"{REQUEST}"{given}}}"#));
        let (code, said) = finished(&machine, &Table::new(approval(answer)), machine.record());
        assert!(code == 0 && said.contains("`ragon-admin node user key ragon-node-11111111 --name node`"), "{said}");
        assert!(!service_key(&machine).exists());
    }
}

/// Tracker #6457: the primary gives the key once.
#[test]
fn a_service_key_that_could_not_be_written_is_installed_by_the_next_run() {
    let machine = Machine::new();
    machine.record().save(&machine.home).unwrap();
    std::fs::create_dir_all(service_key(&machine).join("x")).unwrap();
    let (code, said) = finished(&machine, &Table::new(approval(with_service_key())), machine.record());
    assert!(code == 1 && said.contains("service key could not be stored here") && !said.contains("now a member"), "{said}");
    assert!(primary_pin::path(&machine.home).exists() && kept_key(&machine));
    std::fs::remove_dir_all(service_key(&machine)).unwrap();
    let again = Table::new(vec![("/prepare", ok(200, prepared("completed", &primary_key(PRIMARY, NODE))))]);
    finished(&machine, &again, machine.saved().unwrap());
    assert_eq!(std::fs::read_to_string(service_key(&machine)).unwrap(), format!("{SERVICE}\n"));
    assert!(!kept_key(&machine), "it is kept in one place only");
}

/// Tracker #6457: also a pairing that is not confirmed here yet.
#[test]
fn a_service_key_is_used_only_once_this_node_follows_its_primary() {
    let mut machine = Machine::new();
    machine.full_disk = true;
    machine.record().save(&machine.home).unwrap();
    assert_eq!(finished(&machine, &Table::new(approval(with_service_key())), machine.record()).0, 1);
    assert!(!service_key(&machine).exists() && kept_key(&machine));

    // Another primary is chosen as the answer arrives, or before the next run.
    let (pin, other) = (primary_pin::path(&machine.home), primary_key("other-primary", NODE));
    let choose = move || primary_pin::keep(&pin, &other, Some(NODE), || Ok(())).unwrap();
    choose();
    run(&machine, "", false);
    assert!(!service_key(&machine).exists() && !kept_key(&machine));

    let machine = Machine::new();
    machine.record().save(&machine.home).unwrap();
    let (pin, other) = (primary_pin::path(&machine.home), primary_key("other-primary", NODE));
    let choose = move || primary_pin::keep(&pin, &other, Some(NODE), || Ok(())).unwrap();
    let table = Table { at_complete: Some(Box::new(choose)), ..Table::new(approval(with_service_key())) };
    assert_eq!(finished(&machine, &table, machine.record()).0, 1);
    assert!(!service_key(&machine).exists() && !kept_key(&machine));
}

/// Tracker #6457: a node paired before gets its key with a new approval of the same primary.
#[test]
fn a_node_that_follows_a_primary_may_ask_only_that_one_for_its_service_key() {
    let own = authority();
    let (port, asked) = gate(&own, &own.pem, PRIMARY, PRIMARY);
    let may = |machine: &Machine| part(machine, "", false, |flow| flow.available(Some(NODE.into()), None)).0;
    let machine = Machine::new();
    let follow = |primary| primary_pin::keep(&primary_pin::path(&machine.home), &primary_key(primary, NODE), Some(NODE), || Ok(())).unwrap();
    follow("other-primary");
    assert_eq!(may(&machine), Ok(Some(NODE.into())));
    let (code, said) = run(&machine, &format!("127.0.0.1:{port}\n"), false);
    assert!(code == 1 && said.contains("follows another primary (other-primary)"), "{said}");
    assert!(!asked.lock().unwrap().iter().any(|line| line.contains("pairing")), "nothing was asked for");
    // An installer asks for no key, and a node that holds one needs none.
    assert_eq!(run(&machine, "", true), (0, String::new()));
    assert_eq!(part(&machine, "", false, |flow| flow.joining().run(false)).1, format!("{NOT_ALONE}\n"));
    private_file::write(&service_key(&machine), SERVICE.as_bytes()).unwrap();
    assert_eq!(may(&machine), Err(NOT_ALONE.into()));
}

/// Tracker #6457: such a request that expires leaves the node with its primary, and is no success.
#[test]
fn an_expired_request_for_a_service_key_leaves_the_node_with_its_primary() {
    for (gone, held) in [(false, false), (true, false), (false, true)] {
        let mut machine = Machine::new();
        machine.gone = gone;
        let pin = primary_pin::path(&machine.home);
        primary_pin::keep(&pin, &primary_key(PRIMARY, NODE), Some(NODE), || Ok(())).unwrap();
        if held {
            private_file::write(&service_key(&machine), SERVICE.as_bytes()).unwrap();
        }
        let record = recorded(&machine, r#"{"followed_before":true}"#);
        let table = Table::new(vec![("/prepare", ok(404, "{}"))]);
        let (code, said) = part(&machine, "", false, |mut flow| flow.over(&table, record));
        assert!(pin.exists(), "{said}");
        assert_eq!(code.is_none(), !held, "{said}");
        assert_eq!(said.contains("That request expired."), !held, "{said}");
    }
}

#[test]
fn a_key_that_is_not_this_primarys_for_this_node_is_never_staged() {
    let good = primary_key(PRIMARY, NODE);
    let bare = good.rsplit_once(' ').unwrap().0;
    for key in [primary_key("other-primary", NODE), primary_key(PRIMARY, "other-node"), bare.into(), String::new()] {
        for status in ["approved", "completed"] {
            let machine = Machine::new();
            let table = Table::new(vec![("/prepare", ok(200, prepared(status, &key)))]);
            assert_eq!(part(&machine, "", false, |mut flow| flow.finish(&table, machine.record(), false)).0, 1);
            assert!(machine.steps().is_empty() && !primary_pin::path(&machine.home).exists(), "{status} {key}");
        }
    }
}

#[test]
fn a_node_that_got_another_primary_meanwhile_asks_nothing() {
    let machine = Machine::new();
    primary_pin::keep(&primary_pin::path(&machine.home), &primary_key("other-primary", NODE), Some(NODE), || Ok(())).unwrap();
    let (code, said) = part(&machine, "", false, |mut flow| flow.finish(&Table::default(), machine.record(), false));
    assert!(code == 1 && said.contains("already has another one"), "{said}");
}

#[test]
fn a_record_is_private_whole_and_this_nodes() {
    let machine = Machine::new();
    let record = machine.record();
    record.save(&machine.home).unwrap();
    assert_eq!(machine.saved(), Some(record));
    assert_eq!(Record::read(&machine.home, "another-node"), None);
    let path = Record::path(&machine.home);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let whole = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, whole.replace("\"receipt\"", "\"x\"")).unwrap();
    assert_eq!(machine.saved(), None);
}

#[test]
fn the_proof_is_the_one_the_linux_node_makes() {
    let fields: Vec<Option<&str>> = [REQUEST, "aa", PRIMARY, NODE, "ssh-ed25519 AAAA ragon-node", "ssh-ed25519 \"\\", "fixture"].into_iter().map(Some).collect();
    for (overlay, proof) in [None, Some("ragon-node.netbird.selfhosted")].into_iter().zip(PROOFS) {
        let values: Vec<_> = fields.iter().copied().chain([overlay]).collect();
        assert_eq!(wire::proof(&key_file(), &values).as_deref(), Some(proof), "{overlay:?}");
    }
    assert_eq!(wire::proof(&key_file(), &[Some("\u{e9}")]), None);
    assert_eq!(wire::proof(&key_file(), &[Some("a\u{8}")]), None);
    assert_eq!(wire::proof("not a key", &[]), None);
}

// -- the first contact, over TLS ---------------------------------------------------------------

struct Authority {
    pem: String,
    issuer: Issuer<'static, KeyPair>,
}

fn authority() -> Authority {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let pem = params.self_signed(&key).unwrap().pem();
    Authority { pem, issuer: Issuer::new(params, key) }
}

/// A gate whose certificate `signer` made for another name, and which answers as `node`. It shows
/// `shown` as its CA; every request it got is kept.
fn gate(signer: &Authority, shown: &str, node: &str, primary: &str) -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
    certified(signer, &[(None, "some-other-name.local")], shown, node, primary)
}

/// The TLS of a server whose certificate names this organization and this DNS name.
fn tls_of(signer: &Authority, organization: Option<&str>, name: &str) -> Arc<rustls::ServerConfig> {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(vec!["ragon.local".to_string(), name.to_string()]).unwrap();
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, organization.unwrap_or(name));
    if let Some(organization) = organization {
        params.distinguished_name.push(DnType::OrganizationName, organization);
    }
    let certificate = params.signed_by(&key, &signer.issuer).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.der().clone()], PrivatePkcs8KeyDer::from(key.serialize_der()).into())
        .unwrap();
    Arc::new(config)
}

/// Whether a request has come with its whole body.
fn is_whole(request: &[u8]) -> bool {
    let Some(end) = request.windows(4).position(|four| four == b"\r\n\r\n") else { return false };
    let head = String::from_utf8_lossy(&request[..end]);
    let length = head.lines().find_map(|line| line.strip_prefix("Content-Length: ")).map_or(0, |length| length.parse().unwrap());
    request.len() >= end + 4 + length
}

/// [`gate`] with one certificate, of an organization and a DNS name, for each connection; the last
/// one stays.
fn certified(signer: &Authority, holders: &[(Option<&str>, &str)], shown: &str, node: &str, primary: &str) -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
    let configs: Vec<_> = holders.iter().map(|(organization, name)| tls_of(signer, *organization, name)).collect();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (seen, ca) = (asked.clone(), shown.to_string());
    let print = crate::public_cert::fingerprint(shown.as_bytes()).unwrap().to_uppercase();
    let print = print.as_bytes().chunks(2).map(|pair| std::str::from_utf8(pair).unwrap()).collect::<Vec<_>>().join(":");
    let info = format!(r#"{{"node_id":"{node}","primary_id":"{primary}","ca_fingerprint_sha256":"{print}"}}"#);
    std::thread::spawn(move || {
        for (index, socket) in listener.incoming().enumerate() {
            let mut socket = socket.unwrap();
            let mut link = rustls::ServerConnection::new(configs[index.min(configs.len() - 1)].clone()).unwrap();
            let mut stream = rustls::Stream::new(&mut link, &mut socket);
            let mut head = Vec::new();
            let mut part = [0u8; 4096];
            // The whole request: a server that closes with a part of it unread resets the connection, and
            // the client may lose the answer.
            while !is_whole(&head) {
                match io::Read::read(&mut stream, &mut part) {
                    Ok(count) if count > 0 => head.extend_from_slice(&part[..count]),
                    _ => break,
                }
            }
            let line = String::from_utf8_lossy(&head).lines().next().unwrap_or("refused").to_string();
            let body = if line.contains(wire::CA_PATH) { &ca } else { &info };
            // First contact alone may name the server: it reads the CA under whatever is shown.
            let named = stream.conn.server_name().filter(|_| !line.contains(wire::CA_PATH)).map(|name| format!(" as {name}"));
            // Kept before the answer goes out: with that in hand the test looks at once.
            seen.lock().unwrap().push(line + &named.unwrap_or_default());
            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes());
        }
    });
    (port, asked)
}

fn connect(machine: &Machine, port: u16, expected: Option<&str>, ca: Option<&str>) -> Result<PrimaryLink, Fault> {
    PrimaryLink::connect("127.0.0.1", port, expected, ca, &|id| machine.pinned_ca(id), &|id, pem| machine.refresh_ca(id, pem), &Arc::new(AtomicBool::new(false)))
}

#[test]
fn native_pairing_reuses_the_saved_authority() {
    for old_end in [2025, 2040] {
        let machine = Machine::new();
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        params.not_after = rcgen::date_time_ymd(old_end, 1, 1);
        let old = params.self_signed(&key).unwrap().pem();
        params.not_after = rcgen::date_time_ymd(2041, 1, 1);
        let pem = params.self_signed(&key).unwrap().pem();
        let renewed = Authority { pem, issuer: Issuer::new(params, key) };
        let pin = machine.home.join(format!("{PRIMARY}.pem"));
        std::fs::write(&pin, &old).unwrap();
        let holders = [(ROLE, &*name_of(PRIMARY))];
        if old_end == 2025 {
            let (port, _) = certified(&renewed, &holders, &old, PRIMARY, PRIMARY);
            assert!(connect(&machine, port, Some(PRIMARY), None).is_err(), "an ended pin is no longer a TLS anchor");
            assert_eq!(std::fs::read_to_string(&pin).unwrap(), old);
        }
        let (port, _) = certified(&renewed, &holders, &renewed.pem, PRIMARY, PRIMARY);
        let stopped = PrimaryLink::connect(
            "127.0.0.1",
            port,
            Some(PRIMARY),
            None,
            &|node| machine.pinned_ca(node),
            &|_, _| Err("stopped before the replacement".into()),
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(stopped.err().unwrap().to_string(), "stopped before the replacement");
        assert_eq!(std::fs::read_to_string(&pin).unwrap(), old);
        for _ in 0..2 {
            let link = connect(&machine, port, Some(PRIMARY), None).unwrap_or_else(|fault| panic!("{old_end}: {fault}"));
            assert_eq!(link.call("GET", wire::INFO_PATH, &object(&[])).unwrap().0, 200);
            assert_eq!(std::fs::read_to_string(&pin).unwrap(), renewed.pem);
        }

        let other = authority();
        let (port, _) = certified(&other, &[(ROLE, &name_of(PRIMARY))], &other.pem, PRIMARY, PRIMARY);
        let fault = connect(&machine, port, Some(PRIMARY), None).err().unwrap().to_string();
        assert!(fault.contains("delete") && fault.contains("ca.pem"), "{fault}");
        assert_eq!(std::fs::read_to_string(&pin).unwrap(), renewed.pem);
    }
}

#[test]
fn only_a_primary_that_answers_under_its_own_ca_gets_a_request() {
    let (machine, own, other) = (Machine::new(), authority(), authority());
    let (port, asked) = gate(&own, &own.pem, PRIMARY, PRIMARY);
    let link = connect(&machine, port, None, None).expect("a first contact, whatever name the certificate carries");
    assert_eq!(link.node, PRIMARY);
    assert_eq!(*asked.lock().unwrap(), ["GET /ragon/v1/ca.pem HTTP/1.1", "GET /ragon/v1/info HTTP/1.1"]);
    assert!(connect(&machine, port, Some(PRIMARY), Some(&link.ca_fingerprint)).is_ok());

    let refused = |port, expected, ca| connect(&machine, port, expected, ca).err().expect("refused").to_string();
    assert_eq!(refused(port, Some("stale-advert"), None), "gate identity does not match the primary");
    assert_eq!(refused(port, None, Some("AB:CD")), "primary CA changed since the request");
    // A node that follows a primary is none itself.
    assert_eq!(refused(gate(&own, &own.pem, "node-b", PRIMARY).0, None, None), "gate identity does not match the primary");
    // It shows one CA and is certified by another: nothing is asked of it under the shown one.
    let (port, asked) = gate(&other, &own.pem, PRIMARY, PRIMARY);
    assert!(refused(port, None, None).contains("certificate"));
    assert!(!asked.lock().unwrap().iter().any(|line| line.contains("info")));
    // A bundle could verify under a certificate whose fingerprint is not the one shown.
    let (port, _) = gate(&own, &format!("{}{}", other.pem, own.pem), PRIMARY, PRIMARY);
    assert_eq!(refused(port, None, None), "primary CA unavailable");
}

const ROLE: Option<&str> = Some("ragon-primary");
const READS: [&str; 2] = ["GET /ragon/v1/ca.pem HTTP/1.1", "GET /ragon/v1/info HTTP/1.1"];

fn name_of(node: &str) -> String {
    crate::cluster_certificate::node_name(node).unwrap()
}

/// The id of the primary that was chosen, its authority pinned; None at a first contact.
fn expected(machine: &Machine, known: bool, cluster: &Authority) -> Option<&'static str> {
    if known {
        std::fs::write(machine.home.join(format!("{PRIMARY}.pem")), &cluster.pem).unwrap();
    }
    known.then_some(PRIMARY)
}

/// What was asked before the certificate was refused; a broken handshake leaves "refused".
fn heard(asked: &std::sync::Mutex<Vec<String>>) -> Vec<String> {
    asked.lock().unwrap().iter().filter(|line| *line != "refused").cloned().collect()
}

/// #2095: the cluster's authority certifies every member, so its signature alone is no proof.
#[test]
fn another_member_of_the_cluster_is_not_taken_for_its_primary() {
    let (machine, cluster) = (Machine::new(), authority());
    for known in [false, true] {
        let expected = expected(&machine, known, &cluster);
        let (port, asked) = certified(&cluster, &[(Some("ragon-node"), &name_of(NODE))], &cluster.pem, PRIMARY, PRIMARY);
        let refused = connect(&machine, port, expected, None).err().expect("refused").to_string();
        assert!(refused.contains("not a primary's"), "{refused}");
        assert_eq!(heard(&asked), READS[..usize::from(!known)], "nothing is asked of it");
        let (port, _) = certified(&cluster, &[(ROLE, &name_of(PRIMARY))], &cluster.pem, PRIMARY, PRIMARY);
        assert!(connect(&machine, port, expected, None).is_ok(), "the door's own certificate");
    }
}

/// #2095: a former primary keeps a primary's certificate and can say the present one's id.
#[test]
fn a_primary_whose_certificate_is_of_another_id_is_refused() {
    let (machine, cluster) = (Machine::new(), authority());
    for known in [false, true] {
        let expected = expected(&machine, known, &cluster);
        for name in [name_of(NODE), "box.local".into()] {
            let (port, asked) = certified(&cluster, &[(ROLE, &name)], &cluster.pem, PRIMARY, PRIMARY);
            let refused = connect(&machine, port, expected, None).err().expect("refused").to_string();
            assert!(refused.contains(&format!("does not name node {PRIMARY}")), "{refused}");
            assert_eq!(heard(&asked), READS[..if known { 0 } else { 2 }], "nothing but the first reads");
        }
    }
}

#[test]
fn every_request_checks_whose_certificate_its_own_connection_shows() {
    let (machine, cluster) = (Machine::new(), authority());
    for known in [false, true] {
        let expected = expected(&machine, known, &cluster);
        let (own, other) = (name_of(PRIMARY), name_of(NODE));
        let reads = &READS[usize::from(known)..];
        let mut holders = vec![(ROLE, own.as_str()); reads.len()];
        holders.push((ROLE, &other));
        let (port, asked) = certified(&cluster, &holders, &cluster.pem, PRIMARY, PRIMARY);
        let link = connect(&machine, port, expected, None).unwrap_or_else(|fault| panic!("{fault}"));
        let sent = link.call("POST", wire::REQUESTS_PATH, &object(&[("receipt", "aa")]));
        assert!(sent.is_err_and(|fault| fault.to_string().contains("does not name node")));
        assert_eq!(heard(&asked), reads, "the receipt was not sent");
    }
}

/// #2047: the door shows whoever asks for `localhost` the model port's own certificate, which is of
/// another authority, and a relay on this machine is reached by that name.
#[test]
fn a_primary_behind_a_relay_on_this_machine_is_asked_under_no_name() {
    let (machine, cluster) = (Machine::new(), authority());
    let (port, asked) = certified(&cluster, &[(ROLE, &name_of(PRIMARY))], &cluster.pem, PRIMARY, PRIMARY);
    let link = PrimaryLink::connect("localhost", port, None, None, &|id| machine.pinned_ca(id), &|id, pem| machine.refresh_ca(id, pem), &Arc::new(AtomicBool::new(false)));
    assert_eq!(link.unwrap_or_else(|fault| panic!("{fault}")).node, PRIMARY);
    assert_eq!(heard(&asked), READS);
}

#[test]
fn a_ca_kept_from_before_is_the_only_one_that_counts() {
    let (machine, own, other) = (Machine::new(), authority(), authority());
    std::fs::write(machine.home.join(format!("{PRIMARY}.pem")), &own.pem).unwrap();
    let (port, asked) = gate(&own, &own.pem, PRIMARY, PRIMARY);
    assert!(connect(&machine, port, Some(PRIMARY), None).is_ok());
    assert_eq!(*asked.lock().unwrap(), ["GET /ragon/v1/info HTTP/1.1"], "the CA is not fetched again");
    let (port, _) = gate(&other, &other.pem, PRIMARY, PRIMARY);
    assert!(connect(&machine, port, Some(PRIMARY), None).is_err());
    assert!(connect(&machine, port, None, None).err().unwrap().to_string().contains("not from the authority this machine remembers"));
}

#[test]
fn a_silent_primary_can_be_stopped() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let pressed = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        pressed.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let answer = PrimaryLink::connect("127.0.0.1", listener.local_addr().unwrap().port(), None, None, &|_| None, &|_, _| unreachable!(), &stop);
    assert_eq!(answer.err(), Some(Fault::Stopped));
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// Port numbers of a primary's door and of its model port: a closed one refuses the connection.
fn closed() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// The whole command against a primary at these ports; the gates answer a request with no 201.
fn asks(machine: &Machine, input: &str, (door, model): (u16, u16)) -> String {
    part(machine, input, false, |flow| flow.at_ports(door, model).run(false)).1
}

fn requests(asked: &std::sync::Mutex<Vec<String>>) -> usize {
    asked.lock().unwrap().iter().filter(|line| line.contains(wire::REQUESTS_PATH)).count()
}

fn listed(port: u16) -> Vec<Primary> {
    vec![Primary { title: "lab".into(), address: "127.0.0.1".into(), port, node: PRIMARY.into() }]
}

/// #2049: `node door --close-model-port` closes the only port that this command knew.
#[test]
fn a_primary_is_asked_at_its_door_first_and_without_one_at_its_model_port() {
    let (own, cluster) = (authority(), authority());
    for (door_open, model_open) in [(true, false), (true, true), (false, true)] {
        for by_number in [false, true] {
            let mut machine = Machine::new();
            let ((door, at_door), (model, at_model)) = (gate(&cluster, &cluster.pem, PRIMARY, PRIMARY), gate(&own, &own.pem, PRIMARY, PRIMARY));
            let ports = (if door_open { door } else { closed() }, if model_open { model } else { closed() });
            machine.primaries = listed(ports.1);
            let said = asks(&machine, if by_number { "1\n" } else { "127.0.0.1\n" }, ports);
            assert!(said.ends_with(&format!("{REFUSED}\n")), "the request was sent: {said}");
            assert_eq!((requests(&at_door), requests(&at_model)), (usize::from(door_open), usize::from(!door_open)));
        }
    }
}

#[test]
fn an_address_typed_with_a_port_is_asked_there_only() {
    let (machine, own) = (Machine::new(), authority());
    let ((door, at_door), (typed, at_typed)) = (gate(&own, &own.pem, PRIMARY, PRIMARY), gate(&own, &own.pem, PRIMARY, PRIMARY));
    for input in [format!("127.0.0.1:{typed}\n"), format!("[127.0.0.1]:{typed}\n")] {
        asks(&machine, &input, (door, closed()));
    }
    assert_eq!((at_door.lock().unwrap().len(), requests(&at_typed)), (0, 2));
    let said = asks(&machine, &format!("127.0.0.1:{}\n", closed()), (door, typed));
    assert!(said.contains("Could not verify the primary at 127.0.0.1.") && at_door.lock().unwrap().is_empty(), "{said}");
    for bad in ["primary.example:0", "primary.example:65536", "primary.example:", "[2001:db8::41]:x", "a:1:2"] {
        assert!(asks(&machine, &format!("{bad}\n\n"), (door, typed)).contains("Choose a listed number or"), "{bad}");
    }
}

/// The door shows the cluster's authority, the model port the machine's own: one of them is kept.
#[test]
fn a_ca_kept_from_before_counts_at_the_door_too() {
    let (own, cluster) = (authority(), authority());
    let mut machine = Machine::new();
    std::fs::write(machine.home.join(format!("{PRIMARY}.pem")), &own.pem).unwrap();
    let ((door, at_door), (model, at_model)) = (gate(&cluster, &cluster.pem, PRIMARY, PRIMARY), gate(&own, &own.pem, PRIMARY, PRIMARY));
    machine.primaries = listed(model);
    for input in ["127.0.0.1\n", "1\n"] {
        asks(&machine, input, (door, model));
    }
    assert_eq!((requests(&at_door), requests(&at_model)), (0, 2));
    machine.primaries = listed(closed());
    for input in ["127.0.0.1\n", "1\n"] {
        let said = asks(&machine, input, (door, closed()));
        assert!(said.contains(&format!("delete ~/.ragon/nodes/{PRIMARY}/ca.pem")), "{said}");
    }
    assert_eq!(requests(&at_door), 0);
}

#[test]
fn a_primary_that_answers_nowhere_is_named_with_what_to_do() {
    let (machine, door, model) = (Machine::new(), closed(), closed());
    let said = asks(&machine, "127.0.0.1\n", (door, model));
    assert!(said.contains("Could not verify the primary at 127.0.0.1.\n"), "{said}");
    assert!(said.contains(&format!("  port {door} (its door): ")) && said.contains(&format!("  port {model}: ")), "{said}");
    assert!(said.contains("ragon-admin node door") && said.contains(COMMAND), "{said}");
    assert!(machine.saved().is_none());
}
