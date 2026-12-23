//! AX1 follow-up: the scheduler's Machine::place asks the primary through its node's gate.
//! A stand-in gate scripts the answers; the receiving node is the real `Api` placed route.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use ragon_automations::{
    AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, AutomationStore, Placement, Sidecar,
};
use ragon_automations_sched::api::Api;
use ragon_automations_sched::engine::{Control, Machine, PlaceOutcome};
use ragon_automations_sched::host::HostMachine;
use ragon_automations_sched::placing::{ASK_ROUTE, GateClient, INVENTORY_ROUTE, PrimaryLink};
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: i64 = 1_796_083_200_000;

/// The node's gate as a stand-in: records every post and answers from a script.
struct Gate {
    answer: Mutex<Option<Value>>,
    seen: Mutex<Vec<(String, Value)>>,
}

impl Gate {
    fn saying(answer: Option<Value>) -> Arc<Self> {
        Arc::new(Self { answer: Mutex::new(answer), seen: Mutex::new(Vec::new()) })
    }
}

impl GateClient for Gate {
    fn post(&self, route: &str, body: &Value) -> Option<Value> {
        self.seen.lock().unwrap().push((route.to_string(), body.clone()));
        self.answer.lock().unwrap().clone()
    }
}

fn file(cwds: Vec<String>) -> AutomationFile {
    AutomationFile::new(
        AutomationCreate {
            id: Some("watch".into()),
            kind: AutomationKind::Cron,
            name: "watch".into(),
            prompt: "Check the build.".into(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=HOURLY;INTERVAL=1".into(),
            cwds,
            model: Some("m".into()),
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: BTreeMap::new(),
        },
        T0,
    )
    .unwrap()
}

fn sidecar() -> Sidecar {
    Sidecar { placement: Some(Placement::Node), node: Some("box-a".into()), ..Sidecar::default() }
}

fn link(gate: &Arc<Gate>) -> PrimaryLink {
    PrimaryLink::new(gate.clone(), "alice", "box-a")
}

fn place(answer: Option<Value>) -> PlaceOutcome {
    let gate = Gate::saying(answer);
    link(&gate).place(&file(vec!["repo-1".into()]), &sidecar(), "run-1")
}

#[test]
fn the_primarys_clear_words_are_the_only_ways_to_run_or_skip() {
    assert_eq!(place(Some(json!({ "outcome": "local" }))), PlaceOutcome::Local);
    assert_eq!(place(Some(json!({ "outcome": "placed", "node": "box-b" }))), PlaceOutcome::Placed("box-b".into()));
    assert_eq!(
        place(Some(json!({ "outcome": "refused", "reason": "no node holds the repository" }))),
        PlaceOutcome::Refused("no node holds the repository".into())
    );
}

#[test]
fn every_doubt_is_unreachable_and_never_local() {
    for answer in [
        None,
        Some(json!({})),
        Some(json!({ "outcome": "unreachable" })),
        Some(json!({ "outcome": "LOCAL" })),
        Some(json!({ "outcome": "placed" })),
        Some(json!({ "outcome": "placed", "node": "" })),
        Some(json!({ "outcome": "refused" })),
        Some(json!({ "outcome": "refused", "reason": "" })),
        Some(json!({ "outcome": 3 })),
        Some(json!("local")),
        Some(json!({ "local": true, "node": "box-a" })),
    ] {
        assert_eq!(place(answer.clone()), PlaceOutcome::Unreachable, "{answer:?}");
    }
}

#[test]
fn a_refusal_reason_is_cut_to_a_sane_length() {
    let long = "x".repeat(5000);
    let PlaceOutcome::Refused(reason) = place(Some(json!({ "outcome": "refused", "reason": long }))) else { panic!() };
    assert_eq!(reason.len(), 200);
}

#[test]
fn the_request_names_the_account_the_run_and_the_folders_it_needs() {
    let gate = Gate::saying(Some(json!({ "outcome": "local" })));
    link(&gate).place(&file(vec!["repo-1".into(), "repo-2".into()]), &sidecar(), "run-9");
    let seen = gate.seen.lock().unwrap();
    let (route, request) = &seen[0];
    assert_eq!(route, ASK_ROUTE);
    assert_eq!(request["account"], "alice");
    assert_eq!(request["automation"], "watch");
    assert_eq!(request["run"], "run-9");
    assert_eq!(request["repos"], json!(["repo-1", "repo-2"]));
    assert_eq!(request["model"], "m");
    assert_eq!(request["payload"]["from"], "box-a");
    assert_eq!(request["payload"]["run_id"], "run-9");
}

#[test]
fn the_payload_is_what_the_receiving_nodes_placed_route_accepts() {
    let gate = Gate::saying(Some(json!({ "outcome": "local" })));
    link(&gate).place(&file(vec![]), &sidecar(), "run-9");
    let payload = gate.seen.lock().unwrap()[0].1["payload"].clone();
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("config.toml"), "[features]\nautomations_wave2 = true\n").unwrap();
    let store = AutomationStore::new(dir.path());
    let api = Api::new(store, "box-b", Arc::new(Control::default()), Arc::new(|| {}), Arc::new(|| false));
    api.allow_placed_runs(true);
    let response = api.handle("POST", "/api/automations/placed", &HashMap::new(), &serde_json::to_vec(&payload).unwrap(), T0).unwrap();
    assert_eq!(response.status, 202, "{}", response.body);
}

#[test]
fn a_node_without_a_primary_never_runs_unchecked() {
    let dir = TempDir::new().unwrap();
    let plain = HostMachine::new(dir.path(), dir.path());
    assert_eq!(plain.place(&file(vec![]), &sidecar(), "run-1"), PlaceOutcome::Unreachable);
}

#[test]
fn the_inventory_goes_to_the_gate_and_only_an_ok_counts() {
    let gate = Gate::saying(Some(json!({ "ok": true })));
    assert!(link(&gate).report_inventory(&["repo-1".to_string()]));
    assert_eq!(gate.seen.lock().unwrap()[0], (INVENTORY_ROUTE.to_string(), json!({ "repos": ["repo-1"] })));
    for answer in [None, Some(json!({ "ok": false })), Some(json!({}))] {
        assert!(!link(&Gate::saying(answer)).report_inventory(&[]));
    }
}

/// Exercise the service's real pinned TLS client against a disposable loopback gate.
#[test]
fn service_asks_the_pinned_gate_and_rejects_an_oversized_chunked_answer() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::time::Duration;
    let dir = TempDir::new().unwrap();
    let tls = dir.path().join(".local/share/dreamference/tls");
    std::fs::create_dir_all(&tls).unwrap();
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    std::fs::write(tls.join("ca.pem"), cert.cert.pem()).unwrap();
    std::fs::create_dir(dir.path().join("web")).unwrap();
    std::fs::write(dir.path().join("web/served-account.json"), br#"{"user_id":"account-1"}"#).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions().unwrap().with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into()).unwrap();
    let config = Arc::new(config);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let machine = HostMachine::for_service(dir.path(), dir.path(), Some(format!("https://localhost:{}", addr.port())));
    for oversized in [false, true] {
        let config = config.clone();
        let server = listener.try_clone().unwrap();
        let request = std::thread::spawn(move || {
            let (socket, _) = server.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let conn = rustls::ServerConnection::new(config).unwrap();
            let mut socket = BufReader::new(rustls::StreamOwned::new(conn, socket));
            let mut line = String::new();
            if socket.read_line(&mut line).unwrap_or_default() == 0 { return None }
            assert!(line.starts_with(&format!("POST {ASK_ROUTE} ")));
            let mut size = 0;
            loop {
                line.clear();
                assert!(socket.read_line(&mut line).unwrap() > 0);
                if line.trim().is_empty() { break }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    size = n.trim().parse::<usize>().unwrap();
                }
            }
            assert!(size <= 36 * 1024);
            let mut body = vec![0; size];
            socket.read_exact(&mut body).unwrap();
            let mut answer = r#"{"outcome":"placed","node":"target"}"#.to_owned();
            if oversized { answer.push_str(&" ".repeat(4096)); }
            let stream = socket.get_mut();
            write!(stream, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{answer}\r\n0\r\n\r\n", answer.len()).unwrap();
            stream.flush().unwrap();
            Some(serde_json::from_slice::<Value>(&body).unwrap())
        });
        let result = machine.place(&file(vec![]), &sidecar(), "run-1");
        // Wake accept even if the client refused before connecting.
        drop(TcpStream::connect(addr));
        let body = request.join().unwrap().expect("the service contacted its gate");
        assert_eq!(body["account"], "account-1");
        assert_eq!(result, if oversized { PlaceOutcome::Unreachable } else { PlaceOutcome::Placed("target".into()) });
        // Consume the wake connection after a successful exchange.
        listener.accept().unwrap();
    }
}

/// What a stand-in gate saw: `true` when a request line arrived through a completed handshake.
fn serve_once(cert: &rcgen::CertifiedKey<rcgen::KeyPair>, listener: std::net::TcpListener) -> std::thread::JoinHandle<bool> {
    use std::io::{BufRead, BufReader};
    use std::time::Duration;
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions().unwrap().with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into()).unwrap();
    let config = Arc::new(config);
    std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let conn = rustls::ServerConnection::new(config).unwrap();
        let mut socket = BufReader::new(rustls::StreamOwned::new(conn, socket));
        let mut line = String::new();
        socket.read_line(&mut line).unwrap_or_default() > 0
    })
}

/// The node CA is the only trust root: a listener whose certificate it did not issue, and a
/// missing or symlinked `ca.pem`, are all unreachable and no request line reaches the listener.
#[test]
fn service_refuses_a_foreign_certificate_and_an_unsafe_ca_file() {
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    let serving = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let node_ca = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    #[derive(Clone, Copy, Debug)]
    enum Ca { Foreign, Missing, Symlink }
    for case in [Ca::Foreign, Ca::Missing, Ca::Symlink] {
        let dir = TempDir::new().unwrap();
        let tls = dir.path().join(".local/share/dreamference/tls");
        std::fs::create_dir_all(&tls).unwrap();
        match case {
            // pinned to a CA that did not issue the listener's certificate
            Ca::Foreign => std::fs::write(tls.join("ca.pem"), node_ca.cert.pem()).unwrap(),
            Ca::Missing => {}
            // would be trusted if followed: the listener's own certificate
            Ca::Symlink => {
                std::fs::write(dir.path().join("real-ca.pem"), serving.cert.pem()).unwrap();
                #[cfg(unix)]
                std::os::unix::fs::symlink(dir.path().join("real-ca.pem"), tls.join("ca.pem")).unwrap();
                #[cfg(not(unix))]
                continue;
            }
        }
        std::fs::create_dir(dir.path().join("web")).unwrap();
        std::fs::write(dir.path().join("web/served-account.json"), br#"{"user_id":"account-1"}"#).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let machine = HostMachine::for_service(dir.path(), dir.path(), Some(format!("https://localhost:{}", addr.port())));
        let saw_request = serve_once(&serving, listener);
        let result = machine.place(&file(vec![]), &sidecar(), "run-1");
        // Wake accept when the client refused before connecting.
        drop(TcpStream::connect(addr));
        assert!(!saw_request.join().unwrap(), "{case:?}: a request line reached the listener");
        assert_eq!(result, PlaceOutcome::Unreachable, "{case:?}");
    }
}
