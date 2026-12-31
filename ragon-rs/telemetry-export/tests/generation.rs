//! One generation against collectors on this machine. The resolver is the test's: a real one would
//! have to name an address of this machine, and those are refused.

#[path = "../../telemetry-store/tests/support/writer.rs"]
mod telemetry_store;

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ragon_log::content_debug::Store;
use ragon_log::telemetry::otlp::{decode_line, encode_batch};
use ragon_log::telemetry::{Operation, Outcome, Producer, Record, Severity, TraceContext};
use ragon_telemetry_export::export::{Counts, Generation, next_line, now_ns};
use ragon_telemetry_export::net::Net;
use ragon_telemetry_export::policy::{Closed, Files, Policy, Stamp};
use ragon_telemetry_export::settings::{NOT_CONFIRMED_FILE, Settings, UNANSWERED_FILE};
use serde_json::{Value, json};

const NAME: &str = "collector.test";
const TOKEN: &str = "0123456789abcdef-token";
const GATHER: Duration = Duration::from_millis(50);
const SOON: Duration = Duration::from_secs(10);

/// A certificate authority and a certificate of it for `name`.
fn certificate(name: &str) -> (String, Arc<rustls::ServerConfig>) {
    let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let ca = params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::from_params(&params, &ca_key);
    let key = rcgen::KeyPair::generate().unwrap();
    let leaf = rcgen::CertificateParams::new(vec![name.to_string()])
        .unwrap()
        .signed_by(&key, &issuer)
        .unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
    (ca.pem(), Arc::new(config))
}

/// What a collector saw of one connection: the request, or that there was none, and later its end.
#[derive(Debug)]
enum Seen {
    Request(String, Vec<u8>),
    NoTls,
    Ended,
}

/// A TLS collector that answers every request with `answer`; with none it holds the connection.
fn collector(
    tls: Arc<rustls::ServerConfig>,
    answer: Option<String>,
) -> (SocketAddr, Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    let (seen, sees) = channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            serve(stream.unwrap(), tls.clone(), answer.as_deref(), &seen);
        }
    });
    (at, sees)
}

fn serve(
    stream: TcpStream,
    tls: Arc<rustls::ServerConfig>,
    answer: Option<&str>,
    seen: &Sender<Seen>,
) {
    let session = rustls::ServerConnection::new(tls).unwrap();
    let mut stream = rustls::StreamOwned::new(session, stream);
    let mut got = Vec::new();
    let mut byte = [0];
    while !got.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => got.push(byte[0]),
            _ => return drop(seen.send(Seen::NoTls)),
        }
    }
    let head = String::from_utf8(got).unwrap();
    let length = head
        .lines()
        .find_map(|l| l.strip_prefix("Content-Length: "))
        .unwrap();
    let mut body = vec![0; length.parse().unwrap()];
    stream.read_exact(&mut body).unwrap();
    let _ = seen.send(Seen::Request(head, body));
    if let Some(answer) = answer {
        let _ = stream.write_all(answer.as_bytes());
        stream.conn.send_close_notify();
        let _ = stream.flush();
    } else {
        // Ends with an error or with nothing, but only when the exporter lets go.
        let _ = stream.read(&mut byte);
        let _ = seen.send(Seen::Ended);
    }
}

fn ok() -> Option<String> {
    Some("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}".into())
}

/// Answers for one name, and what was asked of it.
struct TestNet {
    answers: Mutex<Vec<IpAddr>>,
    listener: SocketAddr,
    /// Addresses at which nothing listens.
    closed: Vec<IpAddr>,
    lookups: Mutex<Vec<String>>,
    connections: Mutex<Vec<SocketAddr>>,
    /// How long a lookup takes.
    slow: Duration,
}

impl TestNet {
    fn to(listener: SocketAddr) -> TestNet {
        TestNet::answering(&["203.0.113.7"], listener)
    }

    fn answering(answers: &[&str], listener: SocketAddr) -> TestNet {
        TestNet {
            answers: Mutex::new(answers.iter().map(|ip| ip.parse().unwrap()).collect()),
            listener,
            closed: Vec::new(),
            lookups: Mutex::default(),
            connections: Mutex::default(),
            slow: Duration::ZERO,
        }
    }
}

impl Net for TestNet {
    fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<IpAddr>> {
        self.lookups.lock().unwrap().push(format!("{host}:{port}"));
        thread::sleep(self.slow);
        Ok(self.answers.lock().unwrap().clone())
    }

    fn connect(&self, to: SocketAddr, timeout: Duration) -> std::io::Result<TcpStream> {
        self.connections.lock().unwrap().push(to);
        if self.closed.contains(&to.ip()) {
            return Err(std::io::ErrorKind::ConnectionRefused.into());
        }
        TcpStream::connect_timeout(&self.listener, timeout)
    }
}

type Permission = Result<(Settings, Stamp), Closed>;

struct TestPolicy(Mutex<Permission>);

impl TestPolicy {
    fn set(&self, to: Permission) {
        *self.0.lock().unwrap() = to;
    }
}

impl Policy for TestPolicy {
    fn read(&self) -> Permission {
        self.0.lock().unwrap().clone()
    }
}

fn held() -> Permission {
    Err(Closed::Held("the machine is air-gapped".into()))
}

/// A generation that runs, with everything a test asks it about.
struct Bench {
    generation: Arc<Generation>,
    net: Arc<TestNet>,
    policy: Arc<TestPolicy>,
    said: Receiver<String>,
}

fn settings(ca: &str) -> Settings {
    let text = serde_json::json!({
        "collector": format!("https://{NAME}:4318"),
        "token": TOKEN,
        "ca_pem": ca,
        "owner_confirmed": true,
    });
    let mut settings = Settings::from_json(&text.to_string()).unwrap();
    settings.approved = vec!["203.0.113.7".parse().unwrap()];
    settings
}

fn start(ca: &str, net: TestNet) -> Bench {
    start_approved(settings(ca), net)
}

fn start_approved(settings: Settings, net: TestNet) -> Bench {
    let policy = Arc::new(TestPolicy(Mutex::new(Ok((settings.clone(), Vec::new())))));
    let generation = Generation::begin(settings, Vec::new());
    let net = Arc::new(net);
    let (say, said) = channel();
    {
        let (generation, net, policy) = (generation.clone(), net.clone(), policy.clone());
        thread::spawn(move || {
            generation.send(&*net, &*policy, GATHER, &|text| {
                let _ = say.send(text.to_string());
            });
        });
    }
    {
        let (generation, policy) = (generation.clone(), policy.clone());
        thread::spawn(move || generation.watch(&*policy));
    }
    Bench {
        generation,
        net,
        policy,
        said,
    }
}

/// A line of the store with these records, which are of one kind.
fn line(records: &[Record]) -> String {
    let (spans, events) = encode_batch(records);
    spans.or(events).unwrap()
}

fn turn(at: u64) -> String {
    let operation = Operation::registered("web", "web.turn").unwrap();
    let record = Record::event(operation, Severity::Info, at);
    line(&[record.exportable(true)])
}

/// One record for each signal.
fn give_all(generation: &Generation) {
    let operation = Operation::registered("gate", "gate.route").unwrap();
    let span = TraceContext::root().unwrap();
    let span = Record::span(operation, &span, None, now_ns(), 5, Outcome::Ok);
    let span = span.exportable(true);
    generation.take(line(&[span]).as_bytes());
    generation.take(turn(now_ns()).as_bytes());
}

fn until(what: impl Fn() -> bool) {
    let end = Instant::now() + SOON;
    while !what() {
        assert!(Instant::now() < end, "it did not happen in time");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_three_signals_go_to_their_paths_at_the_one_collector() {
    let (ca, tls) = certificate(NAME);
    let (at, sees) = collector(tls, ok());
    let b = start(&ca, TestNet::to(at));
    give_all(&b.generation);
    let mut paths = Vec::new();
    for _ in 0..3 {
        let Seen::Request(head, body) = sees.recv_timeout(SOON).unwrap() else {
            panic!("no request");
        };
        paths.push(head.lines().next().unwrap().to_string());
        assert!(
            head.contains(&format!("\r\nHost: {NAME}:4318\r\n")),
            "{head}"
        );
        assert!(head.contains(&format!("\r\nAuthorization: Bearer {TOKEN}\r\n")));
        assert!(serde_json::from_slice::<serde_json::Value>(&body).is_ok());
    }
    assert_eq!(
        paths,
        ["traces", "metrics", "logs"].map(|s| format!("POST /v1/{s} HTTP/1.1"))
    );
    assert_eq!(b.said.recv_timeout(SOON).unwrap(), "sending");
    assert_eq!(
        b.generation.counts(),
        Counts {
            sent: 2,
            ..Counts::default()
        }
    );
    // Nothing but the one name was looked up, and nothing but its address was connected to.
    assert_eq!(
        *b.net.lookups.lock().unwrap(),
        vec![format!("{NAME}:4318"); 3]
    );
    let pinned: SocketAddr = "203.0.113.7:4318".parse().unwrap();
    assert_eq!(*b.net.connections.lock().unwrap(), [pinned; 3]);
}

#[test]
fn recovered_collector_receives_pending_cumulative_snapshot() {
    let (ca, tls) = certificate(NAME);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    let (seen, requests) = channel();
    let collector = thread::spawn(move || {
        let answers = [
            ok(),
            Some("HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".into()),
            ok(),
            ok(),
            ok(),
        ];
        for (answer, stream) in answers.into_iter().zip(listener.incoming()) {
            serve(stream.unwrap(), tls.clone(), answer.as_deref(), &seen);
        }
    });
    let b = start(&ca, TestNet::to(at));
    let take_request = || {
        let Seen::Request(head, body) = requests.recv_timeout(SOON).unwrap() else {
            panic!("collector did not receive an OTLP request");
        };
        (head.lines().next().unwrap().to_string(), body)
    };

    let operation = Operation::registered("gate", "gate.route").unwrap();
    let span = TraceContext::root().unwrap();
    let record = Record::span(operation, &span, None, now_ns(), 5, Outcome::Ok).exportable(true);
    b.generation.take(line(&[record]).as_bytes());
    assert_eq!(take_request().0, "POST /v1/traces HTTP/1.1");
    let (path, refused) = take_request();
    assert_eq!(path, "POST /v1/metrics HTTP/1.1");
    until(|| b.generation.counts().dropped == 1);

    b.generation.take(turn(now_ns()).as_bytes());
    let (path, recovered) = take_request();
    assert_eq!(path, "POST /v1/metrics HTTP/1.1");
    let point = |bytes: &[u8]| {
        let body: Value = serde_json::from_slice(bytes).unwrap();
        body["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0]["histogram"]["dataPoints"][0]
            ["count"].clone()
    };
    assert_eq!(point(&refused), "1");
    assert_eq!(point(&recovered), "1");
    assert_eq!(take_request().0, "POST /v1/logs HTTP/1.1");
    until(|| b.generation.counts().sent == 1);

    b.generation.take(turn(now_ns()).as_bytes());
    assert_eq!(take_request().0, "POST /v1/logs HTTP/1.1");
    until(|| b.generation.counts().sent == 2);
    b.generation.cut("test done");
    collector.join().unwrap();
}

#[test]
fn without_a_record_there_is_no_lookup_and_no_connection() {
    let (ca, tls) = certificate(NAME);
    let (at, _sees) = collector(tls, ok());
    let b = start(&ca, TestNet::to(at));
    thread::sleep(GATHER * 6);
    assert!(b.net.lookups.lock().unwrap().is_empty());
    assert!(b.net.connections.lock().unwrap().is_empty());
}

#[test]
fn air_gap_on_cuts_the_send_that_runs_and_drops_what_waits() {
    let (ca, tls) = certificate(NAME);
    let (at, sees) = collector(tls, None);
    let b = start(&ca, TestNet::to(at));
    give_all(&b.generation);
    assert!(matches!(sees.recv_timeout(SOON), Ok(Seen::Request(..))));
    for _ in 0..10 {
        b.generation.take(turn(now_ns()).as_bytes());
    }
    assert_eq!(b.generation.queued(), 10);

    let from = Instant::now();
    b.policy.set(held());
    assert!(matches!(sees.recv_timeout(SOON), Ok(Seen::Ended)));
    let took = from.elapsed();
    assert!(took < Duration::from_secs(2), "{took:?}");
    until(|| b.generation.counts().dropped == 12);
    assert_eq!(b.generation.queued(), 0);
    assert_eq!(b.generation.counts().sent, 0);
    assert_eq!(b.generation.ended().unwrap(), "the machine is air-gapped");

    // Allowed again: the ended generation stays ended, and takes nothing.
    b.policy.set(Ok((settings(&ca), Vec::new())));
    b.generation.take(turn(now_ns()).as_bytes());
    thread::sleep(GATHER * 4);
    assert_eq!(b.generation.queued(), 0);
    assert_eq!(b.net.connections.lock().unwrap().len(), 1);
}

#[test]
fn a_record_made_while_air_gapped_is_not_taken_by_the_next_generation() {
    let (ca, tls) = certificate(NAME);
    let (at, sees) = collector(tls, ok());
    let while_held = turn(now_ns());
    thread::sleep(Duration::from_millis(5));
    let b = start(&ca, TestNet::to(at));
    b.generation.take(while_held.as_bytes());
    // A time that has not come yet is one from a clock that was set back since.
    b.generation
        .take(turn(now_ns() + 60_000_000_000).as_bytes());
    b.generation.take(b"{\"message\":\"not a record\"}");
    assert_eq!(b.generation.counts().not_admitted, 3);
    let new = now_ns();
    b.generation.take(turn(new).as_bytes());
    let Ok(Seen::Request(_, body)) = sees.recv_timeout(SOON) else {
        panic!("no request");
    };
    let body = String::from_utf8(body).unwrap();
    assert!(body.contains(&new.to_string()));
    assert_eq!(body.matches("timeUnixNano").count(), 1, "{body}");
}

#[test]
fn a_toggle_too_fast_to_be_seen_still_ends_the_generation() {
    let (ca, tls) = certificate(NAME);
    let (at, _sees) = collector(tls, ok());
    let b = start(&ca, TestNet::to(at));
    let touched = vec![Some((std::time::SystemTime::now(), 1, 1))];
    b.policy.set(Ok((settings(&ca), touched)));
    until(|| b.generation.ended().is_some());
    assert_eq!(b.generation.ended().unwrap(), "the configuration changed");
}

/// The store hands over whole batches, which are longer than a record may be.
#[test]
fn every_record_of_a_batch_is_taken_and_one_that_must_stay_keeps_no_other_back() {
    let (ca, tls) = certificate(NAME);
    let (at, _sees) = collector(tls, ok());
    let b = start(&ca, TestNet::to(at));
    let operation = Operation::registered("web", "web.turn").unwrap();
    let event = |n| Record::event(operation, Severity::Info, now_ns()).exportable(n != 7);
    let batch = line(&(0..40).map(event).collect::<Vec<_>>());
    assert!(batch.len() > ragon_log::telemetry::RECORD_MAX_BYTES);
    let text = format!("{batch}\n{}\n", turn(now_ns()));
    let mut from = text.as_bytes();
    while let Some(line) = next_line(&mut from) {
        b.generation.take(&line);
    }
    until(|| b.generation.counts().sent == 40);
    assert_eq!(b.generation.counts().not_admitted, 1);
}

/// Ruling 1 of #185: whoever made the record has to say that its turn may leave the machine.
#[test]
fn a_record_that_does_not_say_its_turn_may_leave_stays_here() {
    let (ca, tls) = certificate(NAME);
    let (at, _sees) = collector(tls, ok());
    let b = start(&ca, TestNet::to(at));
    let operation = Operation::registered("web", "web.turn").unwrap();
    let unknown = line(&[Record::event(operation, Severity::Info, now_ns())]);
    b.generation.take(unknown.as_bytes());
    assert_eq!(b.generation.counts().not_admitted, 1);
    thread::sleep(GATHER * 4);
    assert!(b.net.connections.lock().unwrap().is_empty());
}

/// O7: another answer than the approved one is not connected to, also when it is an address that
/// could be a collector's.
#[test]
fn a_name_that_moves_to_another_address_is_not_connected_to_there() {
    let (ca, tls) = certificate(NAME);
    let (at, _sees) = collector(tls, ok());
    let b = start(&ca, TestNet::to(at));
    b.generation.take(turn(now_ns()).as_bytes());
    until(|| b.generation.counts().sent == 1);
    let before = b.net.connections.lock().unwrap().len();
    *b.net.answers.lock().unwrap() = vec!["198.51.100.9".parse().unwrap()];
    b.generation.take(turn(now_ns()).as_bytes());
    until(|| b.generation.counts().dropped + b.generation.counts().sent == 2);
    let connections = b.net.connections.lock().unwrap().clone();
    assert_eq!(connections.len(), before, "{connections:?}");
}

/// Runs one batch into a refusal and returns what was said. It is tried once and then dropped.
fn refused(ca: &str, net: TestNet) -> (String, Bench) {
    let b = start(ca, net);
    b.generation.take(turn(now_ns()).as_bytes());
    let said = b.said.recv_timeout(SOON).unwrap();
    assert_eq!(b.generation.counts().dropped, 1);
    assert_eq!(b.generation.counts().sent, 0);
    thread::sleep(GATHER * 4);
    assert!(b.net.lookups.lock().unwrap().len() == 1, "tried again");
    (said, b)
}

#[test]
fn a_name_that_leads_to_this_machine_or_its_network_is_not_connected_to() {
    let (ca, tls) = certificate(NAME);
    let (at, _sees) = collector(tls, ok());
    for (answers, why) in [
        (&["127.0.0.1"][..], "loopback"),
        (&["203.0.113.7", "::1"], "loopback"),
        (&["169.254.169.254"], "metadata"),
        (&["100.101.102.103"], "VPN overlay"),
    ] {
        let (said, b) = refused(&ca, TestNet::answering(answers, at));
        assert!(said.contains(why), "{said}");
        assert!(b.net.connections.lock().unwrap().is_empty());
    }
    let (said, _) = refused(&ca, TestNet::answering(&[], at));
    assert_eq!(said, "refused: the collector's name has no address");
}

#[test]
fn a_redirect_is_not_followed() {
    let (ca, tls) = certificate(NAME);
    let (other, other_sees) = collector(tls.clone(), ok());
    let answer = format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: https://{other}/v1/logs\r\nContent-Length: 0\r\n\r\n"
    );
    let (at, _sees) = collector(tls, Some(answer));
    let (said, b) = refused(&ca, TestNet::to(at));
    assert_eq!(
        said,
        "refused: the collector redirects (HTTP 307); not followed"
    );
    assert_eq!(b.net.connections.lock().unwrap().len(), 1);
    assert!(other_sees.try_recv().is_err());
}

#[test]
fn a_stale_credential_a_failure_and_a_partial_success_are_refusals() {
    let (ca, tls) = certificate(NAME);
    for (answer, why) in [
        (
            "HTTP/1.1 401 Unauthorized\r\n\r\n",
            "refuses the token (HTTP 401)",
        ),
        (
            "HTTP/1.1 503 Service Unavailable\r\n\r\n",
            "answers HTTP 503",
        ),
        (
            "HTTP/1.1 200 OK\r\n\r\n{\"partialSuccess\":{\"rejectedLogRecords\":\"1\"}}",
            "refused some records",
        ),
        ("SSH-2.0-x\r\n\r\n", "no valid answer"),
    ] {
        let (at, _sees) = collector(tls.clone(), Some(answer.into()));
        let (said, _) = refused(&ca, TestNet::to(at));
        assert!(said.contains(why), "{said}");
    }
}

#[test]
fn another_certificate_gets_neither_the_token_nor_a_record() {
    let (ca, _) = certificate(NAME);
    let (_, of_another_authority) = certificate(NAME);
    let (ca_of_another_name, for_another_name) = certificate("other.test");
    for (ca, tls) in [
        (&ca, of_another_authority),
        (&ca_of_another_name, for_another_name),
    ] {
        let (at, sees) = collector(tls, ok());
        let (said, _) = refused(ca, TestNet::to(at));
        assert_eq!(said, "refused: the collector's certificate is not accepted");
        assert!(matches!(sees.recv_timeout(SOON), Ok(Seen::NoTls)));
    }
}

#[test]
fn a_collector_without_tls_or_without_a_listener_is_a_refusal() {
    let (ca, _) = certificate(NAME);
    let plain = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = plain.local_addr().unwrap();
    let (got, gets) = channel();
    thread::spawn(move || {
        let (mut stream, _) = plain.accept().unwrap();
        let mut first = [0; 1024];
        let n = stream.read(&mut first).unwrap();
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        let _ = got.send(first[..n].to_vec());
    });
    let (said, _) = refused(&ca, TestNet::to(at));
    assert!(
        said.contains("certificate") || said.contains("no valid answer"),
        "{said}"
    );
    let first = gets.recv_timeout(SOON).unwrap();
    assert_eq!(first[0], 0x16, "a TLS handshake and not a request");
    assert!(!first.windows(TOKEN.len()).any(|w| w == TOKEN.as_bytes()));

    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let (said, _) = refused(&ca, TestNet::to(closed));
    assert_eq!(said, "refused: the collector cannot be reached");
}

/// #1899: setting a collector asks the resolver nothing until the air gap was read and is off: what is saved,
/// what an export left about it, and what the environment says. What cannot be read counts as on.
#[test]
fn setting_a_collector_asks_the_resolver_nothing_unless_the_air_gap_is_off() {
    let home = tempfile::tempdir().unwrap();
    let policy = home.path().join("policy.toml");
    let files = Files {
        config: home.path().join("config.toml"),
        dir: home.path().join("export"),
    };
    std::fs::create_dir_all(&files.dir).unwrap();
    let put = |name: &str, text: &str| std::fs::write(files.dir.join(name), text).unwrap();
    let admins = policy.to_str().unwrap();
    put("admin-policy", admins);
    let collector = settings(&certificate(NAME).0).collector;
    let asked = |environment: Option<&str>| {
        let net = TestNet::to("127.0.0.1:9".parse().unwrap());
        let found = files.look_up(&net, &collector, environment.map(str::to_string));
        assert!(net.connections.lock().unwrap().is_empty());
        let lookups = net.lookups.lock().unwrap().clone();
        assert_eq!(found.is_ok(), !lookups.is_empty(), "{found:?}");
        lookups
    };
    let mut wrong = Vec::new();
    let mut nothing = |what: &str, environment: Option<&str>| {
        let lookups = asked(environment);
        if !lookups.is_empty() {
            wrong.push(format!("{what}, environment {environment:?}: {lookups:?}"));
        }
    };
    for environment in [None, Some("off")] {
        for (what, text) in [
            ("on", "ragon_airgapped = \"on\"\n"),
            ("no TOML", "ragon_airgapped = \n"),
            ("no level", "ragon_airgapped = \"of\"\n"),
        ] {
            std::fs::write(&policy, text).unwrap();
            nothing(what, environment);
        }
        std::fs::remove_file(&policy).unwrap();
        nothing("a file that is gone", environment);
        std::fs::write(&policy, "ragon_airgapped = \"off\"\n").unwrap();
        put("admin-policy", "");
        nothing("an empty name", environment);
        put("admin-policy", admins);
        for name in [NOT_CONFIRMED_FILE, UNANSWERED_FILE] {
            put(name, admins);
            nothing(name, environment);
            std::fs::remove_file(files.dir.join(name)).unwrap();
        }
    }
    nothing("off", Some("on"));
    assert!(wrong.is_empty(), "{wrong:#?}");
    // And one question when it is off, unless the machine that runs the test is air-gapped itself.
    let open = usize::from(files.files_allow_network());
    assert_eq!(asked(Some("off")), vec![format!("{NAME}:4318"); open]);
}

/// The same for an export, however it was started: nothing is asked for a record under the air gap.
#[test]
fn an_export_under_the_air_gap_asks_the_resolver_nothing() {
    let (ca, tls) = certificate(NAME);
    let (at, _sees) = collector(tls, ok());
    let net = TestNet::to(at);
    let generation = Generation::begin(settings(&ca), Vec::new());
    generation.take(turn(now_ns()).as_bytes());
    generation.send(&net, &TestPolicy(Mutex::new(held())), GATHER, &|_| {});
    assert_eq!(generation.counts().dropped, 1);
    assert!(net.lookups.lock().unwrap().is_empty());
    assert!(net.connections.lock().unwrap().is_empty());
}

/// #1899: the air gap comes on while the resolver still thinks.
#[test]
fn an_air_gap_set_on_during_the_lookup_leaves_no_connection() {
    let (ca, tls) = certificate(NAME);
    let (at, _sees) = collector(tls, ok());
    let mut net = TestNet::to(at);
    net.slow = Duration::from_millis(800);
    let b = start(&ca, net);
    b.generation.take(turn(now_ns()).as_bytes());
    until(|| b.net.lookups.lock().unwrap().len() == 1);
    b.policy.set(held());
    until(|| b.generation.counts().dropped == 1);
    assert!(b.net.connections.lock().unwrap().is_empty());
}

/// What was said of one batch that `answer` came to, and the counts after it.
fn answered(ca: &str, tls: &Arc<rustls::ServerConfig>, answer: String) -> (String, Counts) {
    let (at, _sees) = collector(tls.clone(), Some(answer));
    let b = start(ca, TestNet::to(at));
    b.generation.take(turn(now_ns()).as_bytes());
    let said = b.said.recv_timeout(SOON).unwrap();
    (said, b.generation.counts())
}

fn chunked(chunks: &[&str]) -> String {
    let mut answer = "HTTP/1.1 200 OK\r\ntransfer-encoding: Chunked\r\n\r\n".to_string();
    for chunk in chunks {
        answer += &format!("{:x}\r\n{chunk}\r\n", chunk.len());
    }
    answer + "0\r\n\r\n"
}

/// #1406: wherever the collector cuts its answer, the refused record counts as dropped.
#[test]
fn a_partial_success_is_a_refusal_wherever_its_chunks_are_cut() {
    let (ca, tls) = certificate(NAME);
    let json = r#"{"partialSuccess":{"rejectedLogRecords":"1"}}"#;
    let refusal = Counts {
        dropped: 1,
        ..Counts::default()
    };
    let mut answers: Vec<String> = (1..json.len())
        .map(|at| chunked(&[&json[..at], &json[at..]]))
        .collect();
    answers.push(chunked(
        &json.split("").filter(|c| !c.is_empty()).collect::<Vec<_>>(),
    ));
    let mut wrong = Vec::new();
    for answer in answers {
        let (said, counts) = answered(&ca, &tls, answer.clone());
        if said != "refused: the collector refused some records" || counts != refusal {
            wrong.push(format!("{said}, {counts:?}: {answer:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong, first {}",
        wrong.len(),
        wrong[0]
    );
    let (said, counts) = answered(&ca, &tls, chunked(&["{\"partial", "Success\":{}}"]));
    assert_eq!((said.as_str(), counts.sent), ("sending", 1));
}

/// #1406: an answer that did not come whole may have refused records in the part that is missing.
#[test]
fn an_answer_that_is_not_whole_does_not_count_as_sent() {
    let (ca, tls) = certificate(NAME);
    let ok = "HTTP/1.1 200 OK\r\n";
    let mut wrong = Vec::new();
    for (what, answer) in [
        (
            "no last chunk",
            format!("{ok}Transfer-Encoding: chunked\r\n\r\n2\r\n{{}}\r\n"),
        ),
        (
            "half a chunk",
            format!("{ok}Transfer-Encoding: chunked\r\n\r\n9\r\n{{}}"),
        ),
        (
            "shorter than its length",
            format!("{ok}Content-Length: 60\r\n\r\n{{}}"),
        ),
        ("half the JSON", format!("{ok}\r\n{{\"partialSuccess\":{{")),
        (
            "another coding",
            format!("{ok}Transfer-Encoding: gzip, chunked\r\n\r\n0\r\n\r\n"),
        ),
        ("too long", format!("{ok}\r\n{}{{}}", " ".repeat(64 * 1024))),
    ] {
        let (said, counts) = answered(&ca, &tls, answer);
        if said != "refused: the collector gives no valid answer" || counts.sent != 0 {
            wrong.push(format!("{what}: {said}, {counts:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Each sentinel's own word: the prompt, the code and the file of the shared vectors.
const WORDS: [&str; 3] = ["marigold", "maple", "sequoia"];

fn sentinels() -> Vec<String> {
    let vectors = include_str!("../../vectors/logging/telemetry-v1.json");
    let vectors: Value = serde_json::from_str(vectors).unwrap();
    let texts = vectors["content"].as_array().unwrap().iter();
    texts
        .map(|text| text["input"].as_str().unwrap().to_string())
        .collect()
}

/// A text as it is, as JSON in a string, in escapes, in hex, in percent escapes and in capitals.
fn forms(text: &str) -> [String; 6] {
    [
        text.to_string(),
        json!({ "text": text }).to_string(),
        text.chars()
            .map(|c| format!("\\u{:04x}", c as u32))
            .collect(),
        text.bytes().map(|b| format!("{b:02x}")).collect(),
        text.bytes().map(|b| format!("%{b:02x}")).collect(),
        text.to_uppercase(),
    ]
}

/// Every key and every text or number of a decoded body, with the key it stands under.
fn values(of: &Value, under: &str, out: &mut Vec<(String, String)>) {
    match of {
        Value::Object(fields) => {
            for (key, value) in fields {
                out.push(("a key".into(), key.clone()));
                values(value, key, out);
            }
        }
        Value::Array(all) => all.iter().for_each(|value| values(value, under, out)),
        Value::String(text) => out.push((under.into(), text.clone())),
        other => out.push((under.into(), other.to_string())),
    }
}

/// The words of the sentinels that a decoded body holds in any of the [`forms`].
fn leaks(body: &[u8]) -> Vec<&'static str> {
    let mut all = Vec::new();
    values(&serde_json::from_slice(body).unwrap(), "", &mut all);
    let texts: Vec<String> = all.iter().map(|(_, text)| text.to_lowercase()).collect();
    let held = |word: &str| {
        let forms = forms(word).map(|form| form.to_lowercase());
        texts
            .iter()
            .any(|text| forms.iter().any(|form| text.contains(form)))
    };
    WORDS.into_iter().filter(|word| held(word)).collect()
}

/// Lines with a sentinel, in every form, in the place of each value and in one more member of each object.
fn leaky_lines() -> Vec<String> {
    let operation = Operation::registered("web", "web.submit").unwrap();
    let span = TraceContext::root().unwrap();
    let event = Record::event(operation, Severity::Error, now_ns()).in_span(&span);
    let span = Record::span(operation, &span, None, now_ns(), 5, Outcome::Error);
    // Marked, so that only the text in them keeps them back.
    let wholes = [event, span].map(|record| {
        let line = line(&[record.exportable(true)]);
        serde_json::from_str::<Value>(&line).unwrap()
    });
    let mut lines = Vec::new();
    for text in sentinels().iter().flat_map(|text| forms(text)) {
        for whole in &wholes {
            lines.extend(leaky(whole, &text).iter().map(Value::to_string));
        }
        lines.push(text.replace('\n', " "));
    }
    lines
}

/// Every copy of `value` with `text` in one place more.
fn leaky(value: &Value, text: &str) -> Vec<Value> {
    let mut copies = Vec::new();
    match value {
        Value::Array(items) => {
            for (at, item) in items.iter().enumerate() {
                for one in leaky(item, text) {
                    copies.push(value.clone());
                    copies.last_mut().unwrap()[at] = one;
                }
            }
        }
        Value::Object(fields) => {
            for (key, field) in fields {
                for one in leaky(field, text) {
                    copies.push(value.clone());
                    copies.last_mut().unwrap()[key] = one;
                }
            }
            copies.push(value.clone());
            copies.last_mut().unwrap()["message"] = text.into();
        }
        _ => copies.push(text.into()),
    }
    copies
}

/// Tracker #181 and #182: a turn while the content-debug store keeps its texts, by the way of the
/// product: producer, store, what the store tells its owner, the generation, TLS. The collector decodes
/// sizes, and no word of the prompt, the code or the file.
#[test]
fn a_decoded_export_holds_no_content_while_the_debug_store_does() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    store.switch(true).unwrap();
    let debug = store.begin(now_ns() / 1_000_000).unwrap();
    let place = home.path().join("t");
    let telemetry = telemetry_store::Store::start(&place);
    let producer = Producer::start(true, "web", &place).unwrap();

    let (ca, tls) = certificate(NAME);
    let (at, sees) = collector(tls, ok());
    let b = start(&ca, TestNet::to(at));
    let leaky = leaky_lines();
    for line in &leaky {
        b.generation.take(line.as_bytes());
    }
    assert_eq!(b.generation.counts().not_admitted, leaky.len() as u64);

    let submit = Operation::registered("web", "web.submit").unwrap();
    for text in sentinels() {
        assert!(debug.add(1, "input", &json!([{ "text": text }])));
        let span = TraceContext::root().unwrap();
        let size = text.len() as u64;
        let first = Record::event(submit, Severity::Info, now_ns()).in_span(&span);
        let first = first.duration_ns(1_000_000).bytes(size);
        assert!(producer.emit(&first.exportable(true)));
        let turn = Record::span(submit, &span, None, now_ns(), 5, Outcome::Error);
        assert!(producer.emit(&turn.bytes(size).exportable(true)));
    }
    let mut told = 0;
    while told < 2 * WORDS.len() {
        let line = telemetry.lines.recv_timeout(SOON).unwrap();
        told += decode_line(line.as_bytes()).unwrap().len();
        b.generation.take(line.as_bytes());
    }
    until(|| b.generation.counts().sent == 6);

    let kept = std::fs::read_to_string(debug.path()).unwrap();
    assert!(WORDS.iter().all(|word| kept.contains(word)), "{kept}");
    let (mut signals, mut sizes) = (Vec::new(), Vec::new());
    for seen in sees.try_iter() {
        let Seen::Request(head, body) = seen else {
            panic!("no request");
        };
        signals.push(head.split_whitespace().nth(1).unwrap().to_string());
        let shown = String::from_utf8_lossy(&body);
        assert!(leaks(&body).is_empty(), "{:?} in {shown}", leaks(&body));
        assert!(
            leaks(&serde_json::to_vec(&head).unwrap()).is_empty(),
            "{head}"
        );
        let mut all = Vec::new();
        values(&serde_json::from_slice(&body).unwrap(), "", &mut all);
        // Text, integers and booleans (`ragon.exportable`, which can carry no text), but no
        // `bytesValue`: that would be base64, which the scan does not read.
        let kinds = all
            .iter()
            .filter(|(at, key)| at == "a key" && key.ends_with("Value"));
        for (_, kind) in kinds {
            assert!(
                ["stringValue", "intValue", "boolValue"].contains(&kind.as_str()),
                "{kind}"
            );
        }
        sizes.extend(
            all.into_iter()
                .filter(|(at, _)| at == "intValue")
                .map(|(_, n)| n),
        );
    }
    signals.sort();
    signals.dedup();
    assert_eq!(signals, ["/v1/logs", "/v1/metrics", "/v1/traces"]);
    for text in sentinels() {
        let size = text.len().to_string();
        assert_eq!(sizes.iter().filter(|n| **n == size).count(), 2, "{sizes:?}");
    }
}

/// A deliberately leaky exporter: the scan of the test above finds every sentinel in every form, as
/// a value and as a key.
#[test]
fn the_scan_finds_a_leak_in_a_decoded_export() {
    for (text, word) in sentinels().iter().zip(WORDS) {
        for form in forms(text) {
            let named = json!({ "resourceLogs": [{ "scopeLogs": [{ (form.as_str()): 1 }] }] });
            let logged = json!({ "resourceLogs": [{ "scopeLogs": [{ "logRecords": [
                { "body": { "stringValue": form } }
            ] }] }] });
            for body in [named, logged] {
                assert_eq!(leaks(&serde_json::to_vec(&body).unwrap()), [word], "{body}");
            }
        }
    }
}

#[test]
fn an_unreachable_first_address_does_not_stop_a_reachable_one() {
    let (ca, tls) = certificate(NAME);
    let (at, _sees) = collector(tls, ok());
    let mut net = TestNet::answering(&["203.0.113.8", "203.0.113.7"], at);
    net.closed = vec!["203.0.113.8".parse().unwrap()];
    let mut settings = settings(&ca);
    settings.approved.push("203.0.113.8".parse().unwrap());
    let b = start_approved(settings, net);
    b.generation.take(turn(now_ns()).as_bytes());
    until(|| b.generation.counts().dropped + b.generation.counts().sent == 1);
    assert_eq!(b.generation.counts().sent, 1);
    let tried: [SocketAddr; 2] =
        ["203.0.113.8:4318", "203.0.113.7:4318"].map(|a| a.parse().unwrap());
    assert_eq!(*b.net.connections.lock().unwrap(), tried);
}
