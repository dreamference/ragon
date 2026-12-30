#![cfg(unix)]

//! Drive the store through real Unix sockets, its stdin leash, and its on-disk output.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
#[cfg(target_os = "linux")]
use std::os::unix::fs::FileTypeExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ragon_log::telemetry::otlp::{Message, decode_line, encode};
use ragon_log::telemetry::{Operation, Outcome, Record, Severity, TraceContext};
use serde_json::{Value, json};
use tempfile::TempDir;

const VECTORS: &str = include_str!("../../vectors/logging/telemetry-otlp-v1.json");
const WAIT: Duration = Duration::from_secs(8);
const COMPONENTS: [&str; 11] = [
    "app",
    "web",
    "app-server",
    "chat",
    "signal",
    "matrix",
    "launcher",
    "gate",
    "admin",
    "engine",
    "sglang",
];

#[test]
#[ignore = "spawned by the receiver integration tests"]
fn receiver_child() {
    // Supply the process boundary until the owner subcommands are wired. The actual
    // telemetry-store entry point handles arguments, readiness, the leash, and its exit code.
    let dir = std::env::var_os("RAGON_TEST_RECEIVER_DIR").expect("test child directory");
    std::process::exit(ragon_telemetry_store::main(
        [OsString::from("--dir"), dir].into_iter(),
    ));
}

struct Store {
    child: Child,
    output: TempDir,
}

impl Store {
    fn start(dir: &Path) -> Self {
        let output = tempfile::tempdir_in(dir.parent().unwrap()).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "receiver_child", "--nocapture"])
            .env("RAGON_TEST_RECEIVER_DIR", dir)
            .stdin(Stdio::piped())
            .stdout(File::create(output.path().join("stdout")).unwrap())
            .stderr(File::create(output.path().join("stderr")).unwrap())
            .spawn()
            .unwrap();
        Self { child, output }
    }

    fn ready(&mut self) {
        let ready = wait_for(|| {
            if self.announced_ready() {
                return Some(true);
            }
            self.child.try_wait().unwrap().map(|_| false)
        });
        assert_eq!(
            ready,
            Some(true),
            "child never announced ready: {}",
            self.error()
        );
    }

    fn announced_ready(&self) -> bool {
        fs::read_to_string(self.output.path().join("stdout"))
            .unwrap()
            .lines()
            .any(|line| line == "ready")
    }

    fn error(&self) -> String {
        fs::read_to_string(self.output.path().join("stderr")).unwrap()
    }

    fn status(&mut self) -> ExitStatus {
        wait_for(|| self.child.try_wait().unwrap())
            .unwrap_or_else(|| panic!("child did not exit: {}", self.error()))
    }

    fn stop(mut self) {
        drop(self.child.stdin.take());
        assert_eq!(self.status().code(), Some(0), "stdin EOF: {}", self.error());
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = wait_for(|| self.child.try_wait().ok().flatten());
        }
    }
}

fn wait_for<T>(mut condition: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = condition() {
            return Some(value);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn fixture() -> (TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("store");
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    (home, dir)
}

fn socket(dir: &Path, component: &str) -> PathBuf {
    dir.join(format!("{component}.sock"))
}

fn open_stream(dir: &Path, component: &str) -> UnixStream {
    let path = socket(dir, component);
    // Unix connect itself can block if a broken receiver fills its listen backlog.
    let (result, bounded) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let _ = result.send(UnixStream::connect(path));
    });
    bounded
        .recv_timeout(WAIT)
        .expect("connect exceeded deadline")
        .unwrap_or_else(|error| panic!("connect to {component}: {error}"))
}

fn connect(dir: &Path, component: &str) -> UnixStream {
    let stream = open_stream(dir, component);
    stream.set_read_timeout(Some(WAIT)).unwrap();
    stream.set_write_timeout(Some(WAIT)).unwrap();
    stream
}

fn frame(stream: &mut UnixStream, payload: &[u8]) -> io::Result<()> {
    let bytes = u32::try_from(payload.len()).unwrap().to_be_bytes();
    stream.write_all(&bytes)?;
    stream.write_all(payload)
}

fn await_peer_close(mut stream: UnixStream) {
    // EOF/reset synchronizes with the receiver consuming or rejecting this connection.
    // No application response is expected on this one-way wire.
    let _ = stream.shutdown(std::net::Shutdown::Write);
    match stream.read(&mut [0]) {
        Ok(0) => {}
        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
        other => panic!("receiver did not close the finished connection: {other:?}"),
    }
}

fn send(dir: &Path, component: &str, payload: &[u8]) {
    let mut stream = connect(dir, component);
    frame(&mut stream, payload).unwrap();
    await_peer_close(stream);
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos()
        .try_into()
        .unwrap()
}

fn event(component: &str, operation: &str) -> Record {
    Record::event(
        Operation::registered(component, operation).unwrap(),
        Severity::Info,
        now_ns(),
    )
    .count(2)
    .duration_ns(11)
    .exportable(true)
}

fn span() -> Record {
    let context =
        TraceContext::parse("00-1234567890abcdef1234567890abcdef-1234567890abcdef-01").unwrap();
    Record::span(
        Operation::registered("app", "desktop.send").unwrap(),
        &context,
        None,
        now_ns(),
        11,
        Outcome::Ok,
    )
}

fn wire(record: &Record) -> String {
    encode(&Message::Record(record.clone()))
}

fn records(dir: &Path) -> Vec<Record> {
    let Ok(files) = fs::read_dir(dir.join("otlp")) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for entry in files {
        let path = entry.unwrap().path();
        if path
            .extension()
            .is_none_or(|extension| extension != "jsonl")
        {
            continue;
        }
        // While the child is running, only inspect newline-terminated writes.
        let bytes = fs::read(path).unwrap();
        for line in bytes.split_inclusive(|&byte| byte == b'\n') {
            if let Some(line) = line.strip_suffix(b"\n") {
                records.extend(decode_line(line).expect("stored OTLP line must decode"));
            }
        }
    }
    records
}

fn saw_record(dir: &Path, expected: &Record) {
    assert!(
        wait_for(|| records(dir).contains(expected).then_some(())).is_some(),
        "expected the live receiver to store {}",
        expected.to_json()
    );
}

fn counters(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join("counters.json")).unwrap()).unwrap()
}

fn assert_drops(dir: &Path, expected: Value) {
    // Allow an implementation to save zero-valued counters explicitly.
    let saved = counters(dir);
    let drops = saved["dropped"].as_object().unwrap();
    let nonzero: serde_json::Map<String, Value> = drops
        .iter()
        .filter(|(_, count)| count.as_u64().unwrap() != 0)
        .map(|(reason, count)| (reason.clone(), count.clone()))
        .collect();
    assert_eq!(Value::Object(nonzero), expected, "persisted drop counters");
}

#[test]
fn stores_a_record_from_a_sender_that_closed_before_accept() {
    let (_home, dir) = fixture();
    let mut store = Store::start(&dir);
    store.ready();

    // Wait until our child has stopped so accept cannot race the sender's close.
    let pid = store.child.id() as libc::pid_t;
    let mut status = 0;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    assert_eq!(
        unsafe { libc::waitpid(pid, &mut status, libc::WUNTRACED) },
        pid
    );
    assert!(libc::WIFSTOPPED(status));
    let record = event("app", "desktop.send");
    let mut sender = connect(&dir, "app");
    frame(&mut sender, wire(&record).as_bytes()).unwrap();
    drop(sender);
    assert_eq!(unsafe { libc::kill(pid, libc::SIGCONT) }, 0);

    saw_record(&dir, &record);
    store.stop();
    assert_eq!(records(&dir), vec![record]);
}

#[test]
fn good_wire_records_require_their_own_endpoint() {
    let (_home, dir) = fixture();
    let mut child = Store::start(&dir);
    child.ready();
    let vectors: Value = serde_json::from_str(VECTORS).unwrap();
    let mut cases = Vec::new();
    for case in vectors["records"].as_array().unwrap() {
        let v1 = serde_json::to_vec(&case["record"]).unwrap();
        let record = Record::from_json(&v1)
            .unwrap_or_else(|| panic!("invalid v1 reference: {}", case["name"]));
        cases.push((record, case["payload"].to_string()));
    }
    assert!(!cases.is_empty());
    // The shared corpus covers wire shapes. Also send a record through every endpoint.
    for component in COMPONENTS {
        let (_, operation) = ragon_log::telemetry::OPERATIONS
            .iter()
            .find(|(owner, _)| *owner == component)
            .unwrap();
        let record = event(component, operation);
        let payload = wire(&record);
        cases.push((record, payload));
    }
    for (record, payload) in &cases {
        send(&dir, record.component(), payload.as_bytes());
        let index = COMPONENTS
            .iter()
            .position(|&component| component == record.component())
            .unwrap();
        send(
            &dir,
            COMPONENTS[(index + 1) % COMPONENTS.len()],
            payload.as_bytes(),
        );
    }
    child.stop();
    let mut stored: Vec<_> = records(&dir).iter().map(Record::to_json).collect();
    let mut expected_json: Vec<_> = cases.iter().map(|(record, _)| record.to_json()).collect();
    stored.sort_unstable();
    expected_json.sort_unstable();
    assert_eq!(
        stored, expected_json,
        "each valid record is stored exactly once"
    );
    assert_drops(&dir, json!({"not_authorized": cases.len()}));
}

fn refuses_invalid(change: impl FnOnce(&mut Value), reason: &str, payload_size: Option<usize>) {
    let (_home, dir) = fixture();
    let mut child = Store::start(&dir);
    child.ready();
    let control = span();
    let mut invalid = serde_json::from_str(&wire(&control)).unwrap();
    change(&mut invalid);
    let mut payload = serde_json::to_vec(&invalid).unwrap();
    if let Some(size) = payload_size {
        assert!(payload.len() < size);
        payload.resize(size, b' ');
    }
    let mut bad = connect(&dir, "app");
    if let Err(error) = frame(&mut bad, &payload) {
        assert!(
            payload_size.is_some()
                && matches!(
                    error.kind(),
                    io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
                ),
            "{error}"
        );
    }
    await_peer_close(bad);

    let mut good = wire(&control).into_bytes();
    if payload_size.is_some() {
        // The size limit includes the four-byte header. Exactly 4,096 is valid.
        good.resize(4096 - 4, b' ');
    }
    send(&dir, "app", &good);
    saw_record(&dir, &control);
    child.stop();
    assert_eq!(
        records(&dir),
        vec![control],
        "only the recovery record may be stored"
    );
    assert_drops(&dir, json!({ (reason): 1 }));
}

fn spans(payload: &mut Value) -> &mut Vec<Value> {
    payload["resourceSpans"][0]["scopeSpans"][0]["spans"]
        .as_array_mut()
        .unwrap()
}

#[test]
fn refuses_free_text() {
    refuses_invalid(
        |payload| {
            spans(payload)[0]["status"]["message"] = json!("private text");
        },
        "invalid_record",
        None,
    );
}

#[test]
fn refuses_unknown_attribute() {
    refuses_invalid(
        |payload| {
            spans(payload)[0]["attributes"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "key": "ragon.unknown", "value": {"intValue": "1"}
                }));
        },
        "invalid_record",
        None,
    );
}

#[test]
fn refuses_two_records_in_one_payload() {
    refuses_invalid(
        |payload| {
            let entries = spans(payload);
            entries.push(entries[0].clone());
        },
        "invalid_record",
        None,
    );
}

#[test]
fn refuses_wrong_attribute_type() {
    refuses_invalid(
        |payload| {
            let attributes = spans(payload)[0]["attributes"].as_array_mut().unwrap();
            let outcome = attributes
                .iter_mut()
                .find(|attr| attr["key"] == "ragon.outcome")
                .unwrap();
            outcome["value"] = json!({"intValue": "1"});
        },
        "invalid_record",
        None,
    );
}

#[test]
fn refuses_bad_id() {
    refuses_invalid(
        |payload| {
            spans(payload)[0]["traceId"] = json!("00000000000000000000000000000000");
        },
        "invalid_record",
        None,
    );
}

#[test]
fn refuses_wire_frame_over_4096_bytes() {
    refuses_invalid(|_| {}, "record_too_large", Some(4096 - 4 + 1));
}

#[test]
fn v1_and_otlp_store_the_same_record() {
    let (_home, dir) = fixture();
    let mut child = Store::start(&dir);
    child.ready();
    let record = event("app", "desktop.send");
    send(&dir, "app", record.to_json().as_bytes());
    send(&dir, "app", wire(&record).as_bytes());
    child.stop();
    assert_eq!(records(&dir), vec![record.clone(), record]);
    assert_drops(&dir, json!({}));
}

#[test]
fn cumulative_and_delta_reports_have_different_reconnect_semantics() {
    let (_home, dir) = fixture();
    let mut child = Store::start(&dir);
    child.ready();
    let vectors: Value = serde_json::from_str(VECTORS).unwrap();
    for case in vectors["dropped"].as_array().unwrap() {
        let payload = case["payload"].to_string();
        send(&dir, "app", payload.as_bytes());
        send(&dir, "app", payload.as_bytes());
    }
    let increase = Message::Dropped {
        producer: Some("0123456789abcdef".into()),
        totals: [("unavailable", 7)].into(),
        cumulative: true,
    };
    send(&dir, "app", encode(&increase).as_bytes());
    send(&dir, "app", encode(&increase).as_bytes());
    child.stop();
    // Two distinct cumulative producers report 4 and 7 unavailable; two unkeyed deltas add 1 each.
    assert_drops(
        &dir,
        json!({"unavailable": 13, "queue_full": 2, "record_too_large": 3}),
    );
}

#[test]
fn a_connection_flood_cannot_starve_other_components() {
    let (_home, dir) = fixture();
    let mut child = Store::start(&dir);
    child.ready();
    let first = event("app", "desktop.send");
    let mut flood = vec![connect(&dir, "app")];
    frame(&mut flood[0], wire(&first).as_bytes()).unwrap();
    saw_record(&dir, &first); // A real same-UID socket was admitted.
    for _ in 1..128 {
        // These connections are only read in nonblocking mode. macOS can reject
        // timeout options with EINVAL after the receiver closes its end.
        flood.push(open_stream(&dir, "app"));
    }
    // A flooding peer must have been turned away before probing the other endpoints.
    assert!(
        wait_for(|| {
            for stream in &mut flood[1..] {
                stream.set_nonblocking(true).unwrap();
                match stream.read(&mut [0]) {
                    Ok(0) => return Some(()),
                    Err(error) if error.kind() == io::ErrorKind::ConnectionReset => return Some(()),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    other => panic!("unexpected data from flooded endpoint: {other:?}"),
                }
            }
            None
        })
        .is_some(),
        "all 128 places were open to a single component"
    );

    let mut other_peers = Vec::new();
    for component in &COMPONENTS[1..] {
        let (_, operation) = ragon_log::telemetry::OPERATIONS
            .iter()
            .find(|(owner, _)| owner == component)
            .unwrap();
        let control = event(component, operation);
        let mut peer = connect(&dir, component);
        frame(&mut peer, wire(&control).as_bytes()).unwrap();
        saw_record(&dir, &control);
        other_peers.push(peer);
    }
    drop(other_peers);
    drop(flood);
    child.stop();
    assert!(
        counters(&dir)["dropped"]["unavailable"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
}

fn occupied(dir: &Path, endpoint: &Path, reason_words: &[&str]) {
    let mut child = Store::start(dir);
    assert_eq!(
        child.status().code(),
        Some(4),
        "occupied endpoint: {}",
        child.error()
    );
    let stderr = child.error();
    assert!(
        stderr.lines().any(|line| {
            line.contains(endpoint.file_name().unwrap().to_str().unwrap())
                && reason_words
                    .iter()
                    .any(|word| line.to_ascii_lowercase().contains(word))
        }),
        "expected endpoint and reason in one diagnostic, got {stderr:?}"
    );
    assert!(!child.announced_ready());
    for component in COMPONENTS {
        let path = socket(dir, component);
        if path != endpoint {
            assert_eq!(
                fs::symlink_metadata(&path).unwrap_err().kind(),
                io::ErrorKind::NotFound,
                "partial startup left {}",
                path.display()
            );
        }
    }
}

#[test]
fn occupied_file_is_untouched_and_startup_is_all_or_none() {
    let (_home, dir) = fixture();
    let endpoint = socket(&dir, "sglang");
    fs::write(&endpoint, b"preserve me").unwrap();
    let inode = fs::symlink_metadata(&endpoint).unwrap().ino();
    occupied(
        &dir,
        &endpoint,
        &["file", "occupied", "already exists", "in use"],
    );
    assert_eq!(fs::read(&endpoint).unwrap(), b"preserve me");
    assert_eq!(fs::symlink_metadata(endpoint).unwrap().ino(), inode);
}

#[test]
fn occupied_link_is_untouched_and_startup_is_all_or_none() {
    let (home, dir) = fixture();
    let target = home.path().join("target");
    fs::write(&target, b"preserve me").unwrap();
    let endpoint = socket(&dir, "sglang");
    symlink(&target, &endpoint).unwrap();
    let inode = fs::symlink_metadata(&endpoint).unwrap().ino();
    occupied(
        &dir,
        &endpoint,
        &["link", "occupied", "already exists", "in use"],
    );
    assert_eq!(fs::read_link(&endpoint).unwrap(), target);
    assert_eq!(fs::read(target).unwrap(), b"preserve me");
    assert_eq!(fs::symlink_metadata(endpoint).unwrap().ino(), inode);
}

#[test]
fn occupied_live_listener_survives_all_or_none_startup() {
    for component in ragon_log::telemetry::components() {
        let (_home, dir) = fixture();
        let endpoint = socket(&dir, component);
        let listener = UnixListener::bind(&endpoint).unwrap();
        listener.set_nonblocking(true).unwrap();
        let inode = fs::symlink_metadata(&endpoint).unwrap().ino();
        occupied(
            &dir,
            &endpoint,
            &["listener", "occupied", "in use", "live", "already bound"],
        );
        assert_eq!(fs::symlink_metadata(&endpoint).unwrap().ino(), inode);
        let _probe = connect(&dir, component);
        assert!(
            wait_for(|| match listener.accept() {
                Ok(peer) => Some(peer),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => None,
                Err(error) => panic!("original listener: {error}"),
            })
            .is_some()
        );
    }
}

#[test]
fn a_second_child_cannot_displace_the_first() {
    let (_home, dir) = fixture();
    let mut first = Store::start(&dir);
    first.ready();
    let before = span();
    send(&dir, "app", wire(&before).as_bytes());
    saw_record(&dir, &before);

    let mut second = Store::start(&dir);
    assert_eq!(
        second.status().code(),
        Some(3),
        "second child: {}",
        second.error()
    );
    assert!(!second.announced_ready());

    let after = event("app", "desktop.send");
    send(&dir, "app", wire(&after).as_bytes());
    saw_record(&dir, &after);
    first.stop();
    assert!(records(&dir).contains(&before));
    assert!(records(&dir).contains(&after));
}

#[cfg(target_os = "linux")]
fn assert_only_unix_sockets(pid: u32) {
    use std::collections::BTreeSet;

    let proc = PathBuf::from(format!("/proc/{pid}"));
    let sockets: BTreeSet<_> = fs::read_dir(proc.join("fd"))
        .unwrap()
        .filter_map(|entry| {
            let target = fs::read_link(entry.unwrap().path()).ok()?;
            Some(
                target
                    .to_str()?
                    .strip_prefix("socket:[")?
                    .strip_suffix(']')?
                    .to_owned(),
            )
        })
        .collect();
    assert!(
        sockets.len() >= COMPONENTS.len(),
        "child must hold the listening sockets"
    );
    for table in ["tcp", "tcp6", "udp", "udp6", "raw", "raw6"] {
        let content = match fs::read_to_string(proc.join("net").join(table)) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => panic!("read /proc net {table}: {error}"),
        };
        for inode in content
            .lines()
            .skip(1)
            .filter_map(|line| line.split_whitespace().nth(9))
        {
            assert!(
                !sockets.contains(inode),
                "child owns an Internet socket in {table} (inode {inode})"
            );
        }
    }
    // An unbound socket may be absent from the TCP/UDP tables. Require every open socket
    // to be positively identified in the Unix table as well.
    let unix = fs::read_to_string(proc.join("net/unix")).unwrap();
    let unix_inodes = unix
        .lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().nth(6).map(str::to_owned))
        .collect();
    assert!(
        sockets.is_subset(&unix_inodes),
        "socket inodes outside AF_UNIX: {:?}",
        sockets.difference(&unix_inodes).collect::<Vec<_>>()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn child_holds_only_unix_sockets_while_listening_and_receiving() {
    let (_home, dir) = fixture();
    let mut child = Store::start(&dir);
    child.ready();
    for component in COMPONENTS {
        assert!(
            fs::symlink_metadata(socket(&dir, component))
                .unwrap()
                .file_type()
                .is_socket()
        );
    }
    assert_only_unix_sockets(child.child.id());
    let control = span();
    let mut stream = connect(&dir, "app");
    frame(&mut stream, wire(&control).as_bytes()).unwrap();
    saw_record(&dir, &control);
    assert_only_unix_sockets(child.child.id());
    await_peer_close(stream);
    child.stop();
}

#[test]
fn kernel_uid_policy_on_all_eleven_endpoints() {
    use ragon_telemetry_store::peer_allowed;

    for component in COMPONENTS {
        assert!(
            peer_allowed(1000, Some(1000), component, true),
            "{component}: own uid"
        );
        assert_eq!(
            peer_allowed(1000, Some(0), component, true),
            component == "engine" && cfg!(target_os = "linux"),
            "{component}: root exception, on Linux only"
        );
        assert!(
            !peer_allowed(1000, Some(0), component, false),
            "{component}: exception off"
        );
        assert!(
            !peer_allowed(1000, Some(1001), component, true),
            "{component}: other uid"
        );
        assert!(
            !peer_allowed(1000, None, component, true),
            "{component}: unknown uid"
        );
        assert!(
            peer_allowed(0, Some(0), component, true),
            "{component}: root store's own uid"
        );
    }
}
