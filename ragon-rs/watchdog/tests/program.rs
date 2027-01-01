//! The built program on a node with no other Ragon service: setup, alerts, status page.
#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TOKEN: &str = "alert-token-of-the-test";
const ACCOUNT: &str = "administrator-ada";
/// More than two steps of the loop, on a busy machine.
const DEADLINE: Duration = Duration::from_secs(40);

struct Node {
    dir: tempfile::TempDir,
    sent: Arc<Mutex<Vec<String>>>,
    homeserver: String,
}

/// Stops the program also when an assertion fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Node {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("home/.config/dreamference")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let homeserver = format!("http://{}", listener.local_addr().unwrap());
        let sent = Arc::<Mutex<Vec<String>>>::default();
        let record = Arc::clone(&sent);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut part = [0; 4096];
                // The body is the one object of the request.
                while !request.ends_with(b"}") {
                    let count = stream.read(&mut part).unwrap();
                    assert_ne!(count, 0);
                    request.extend_from_slice(&part[..count]);
                }
                record
                    .lock()
                    .unwrap()
                    .push(String::from_utf8(request).unwrap());
                let body = r#"{"event_id":"$event"}"#;
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                stream.write_all((head + body).as_bytes()).unwrap();
            }
        });
        Self {
            dir,
            sent,
            homeserver,
        }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn state(&self, name: &str) -> PathBuf {
        self.dir.path().join("state").join(name)
    }

    fn configure(&self, name: &str, text: &str) {
        // Whole or not at all, as the node writes them.
        let path = self.home().join(".config/dreamference").join(name);
        fs::write(path.with_extension("new"), text).unwrap();
        fs::rename(path.with_extension("new"), path).unwrap();
    }

    fn switch(&self, on: bool, airgapped: &str) {
        self.configure(
            "config.toml",
            &format!("ragon_airgapped = \"{airgapped}\"\n[features]\nprimary_watchdog = {on}\n"),
        );
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ragon-primary-watchdog"));
        command
            .args(arguments)
            .env_clear()
            .env("STATE_DIRECTORY", self.dir.path().join("state"));
        command
    }

    fn call(&self, arguments: &[&str], input: &str) -> Output {
        let mut child = self
            .command(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A program that refuses its arguments reads nothing.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        child.wait_with_output().unwrap()
    }

    fn setup(&self, input: &Value) -> Output {
        let home = self.home();
        self.call(
            &["setup", "--home", home.to_str().unwrap()],
            &input.to_string(),
        )
    }

    fn sender(&self, id: &str) -> Value {
        json!({ "id": id, "homeserver": self.homeserver, "access_token": TOKEN,
            "expires_at": now() + 7200 })
    }

    fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }

    fn ask_for_a_test(&self) {
        assert!(self.call(&["test-alert"], "").status.success());
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn recipients(rooms: &[&str]) -> Value {
    let list: Vec<_> = rooms
        .iter()
        .map(|room| json!({ "account": ACCOUNT, "room": room }))
        .collect();
    json!({ "issued_at": now(), "expires_at": now() + 7200, "recipients": list })
}

fn page() -> Option<String> {
    let mut stream = TcpStream::connect("127.0.0.1:3197").ok()?;
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1:3197\r\n\r\n")
        .ok()?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).ok()?;
    Some(answer)
}

fn wait_for(what: &str, mut seen: impl FnMut() -> bool) {
    let end = Instant::now() + DEADLINE;
    while !seen() {
        assert!(Instant::now() < end, "{what}; page: {:?}", page());
        thread::sleep(Duration::from_millis(100));
    }
}

fn page_says(words: &str) {
    wait_for(words, || page().is_some_and(|page| page.contains(words)));
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn the_setup_writes_what_the_sender_accepts_and_nothing_else() {
    let node = Node::new();
    let whole = |sender: Value, list: Value| json!({ "sender": sender, "recipients": list });
    let changed = |field: &str, value: Value| {
        let mut sender = node.sender("one");
        sender[field] = value;
        whole(sender, recipients(&["!ada:node"]))
    };
    for input in [
        changed("access_token", json!(format!("{TOKEN} two words"))),
        changed("homeserver", json!("http://192.0.2.1:6167")),
        changed("expires_at", json!(now() - 1)),
        changed("unknown", json!(TOKEN)),
        whole(node.sender("one"), recipients(&["#alias:node"])),
        json!({ "sender": node.sender("one") }),
        json!({ "recipients": recipients(&["!ada:node"]) }),
        json!({}),
    ] {
        let refused = node.setup(&input);
        assert!(!refused.status.success(), "{input}");
        assert!(!refused.stderr.is_empty());
        let said = [refused.stdout, refused.stderr].concat();
        assert!(!String::from_utf8(said).unwrap().contains(TOKEN), "{input}");
        assert!(!node.state("").exists(), "{input}");
    }
    for command in ["run", "test-alert"] {
        let refused = node.call(&[command], "");
        assert!(
            String::from_utf8(refused.stderr)
                .unwrap()
                .contains("not set up")
        );
    }

    let good = whole(node.sender("one"), recipients(&["!ada:node"]));
    // Without a home folder there is no switch to read.
    assert!(!node.call(&["setup"], &good.to_string()).status.success());
    // A folder that others can open takes no key.
    fs::create_dir(node.state("")).unwrap();
    fs::set_permissions(node.state(""), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!node.setup(&good).status.success());
    assert_eq!(fs::read_dir(node.state("")).unwrap().count(), 0);
    fs::remove_dir(node.state("")).unwrap();

    assert!(node.setup(&good).status.success());
    assert_eq!(mode(&node.state("")), 0o700);
    for file in ["sender.json", "recipients.json", "ledger", "install.json"] {
        assert_eq!(mode(&node.state(file)), 0o600, "{file}");
    }

    // A later setup changes what it is given. A new token under the old id would stay refused.
    let read = |file: &str| fs::read(node.state(file)).unwrap();
    let (key, list, ledger) = (read("sender.json"), read("recipients.json"), read("ledger"));
    let revoke = json!({ "recipients": recipients(&[]) }).to_string();
    assert!(node.call(&["setup"], &revoke).status.success());
    assert_eq!((read("sender.json"), read("ledger")), (key.clone(), ledger));
    assert_ne!(read("recipients.json"), list);
    let mut same_id = node.sender("one");
    same_id["access_token"] = json!("another-token");
    assert!(!node.setup(&json!({ "sender": same_id })).status.success());
    assert_eq!(read("sender.json"), key);
    assert!(
        node.setup(&json!({ "sender": node.sender("two") }))
            .status
            .success()
    );
    assert_ne!(read("sender.json"), key);
    let elsewhere = ["setup", "--home", "/"];
    assert!(!node.call(&elsewhere, &revoke).status.success());

    // A lost ledger is never made again: the repairs already spent are unknown.
    fs::remove_file(node.state("ledger")).unwrap();
    assert!(node.call(&["setup"], &revoke).status.success());
    assert!(!node.state("ledger").exists());
}

/// Keep independent runs under this account from using the same fixed status port.
fn lock_status_port() -> rustix::fd::OwnedFd {
    use rustix::fs::{FlockOperation, Mode, OFlags, flock, open};

    let uid = rustix::process::geteuid().as_raw();
    let path = format!("/tmp/ragon-watchdog-program-3197-{uid}.lock");
    let lock = open(
        path.as_str(),
        OFlags::CREATE | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::RUSR | Mode::WUSR,
    )
    .unwrap();
    flock(&lock, FlockOperation::LockExclusive).unwrap();
    lock
}

/// One test for every start of the program: they share the page's port.
#[test]
fn the_program_alerts_and_serves_its_page_with_no_other_service() {
    let _port_lock = lock_status_port();
    let node = Node::new();
    node.switch(false, "off");
    let whole = json!({ "sender": node.sender("one"), "recipients": recipients(&["!ada:node"]) });
    assert!(node.setup(&whole).status.success());
    node.ask_for_a_test();
    // The loop itself tells systemd that it runs, at every step.
    #[cfg(target_os = "linux")]
    let heard = {
        let path = node.dir.path().join("notify");
        let heard = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
        heard.set_read_timeout(Some(DEADLINE)).unwrap();
        (heard, path)
    };
    let mut command = node.command(&["run"]);
    #[cfg(target_os = "linux")]
    command.env("NOTIFY_SOCKET", &heard.1);
    let program = Running(command.stdout(Stdio::null()).spawn().unwrap());
    #[cfg(target_os = "linux")]
    for step in ["first", "second"] {
        let mut word = [0; 32];
        let length = heard.0.recv(&mut word).expect(step);
        assert_eq!(&word[..length], b"WATCHDOG=1");
    }

    // Switch off: nothing is served, sent or written. The first step comes at once.
    thread::sleep(Duration::from_secs(2));
    assert_eq!(page(), None);
    assert!(node.sent().is_empty());
    assert!(!node.state("alerts.json").exists());

    // On: the same process sends the alert that was asked for and serves the page.
    node.switch(true, "off");
    wait_for("the test alert", || !node.sent().is_empty());
    page_says("administrators reached: 1");
    println!("watchdog test page is ready");
    let sent = node.sent();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].starts_with("PUT /_matrix/client/v3/rooms/%21ada%3Anode/send/m.room.message/"));
    assert!(sent[0].contains(&format!("Authorization: Bearer {TOKEN}\r\n")));
    assert!(sent[0].contains("Ragon watchdog: this is a test alert."));
    assert!(!node.state("test-alert").exists());
    let shown = page().unwrap();
    assert!(shown.starts_with("HTTP/1.1 200 OK\r\n"));
    for private in [TOKEN, ACCOUNT, "!ada:node"] {
        assert!(!shown.contains(private));
    }
    // It took no reading, so it may not say that anything is well.
    assert!(shown.contains("waiting"));
    assert!(!shown.contains("healthy") && !shown.contains("passing"));
    // It has repairs for this system, and says which part of them an ordinary account cannot have.
    assert!(!shown.contains("Ragon cannot repair services on this system yet"));
    assert!(shown.contains("service manager"));

    // Air-gap on, then no recipient left: the next alert waits, and the page says why.
    node.switch(true, "on");
    node.ask_for_a_test();
    page_says("Not sending: air-gap is on.");
    let revoke = json!({ "recipients": recipients(&[]) }).to_string();
    assert!(node.call(&["setup"], &revoke).status.success());
    node.switch(true, "off");
    page_says("Not sending: no administrator is authorized to receive alerts.");
    assert_eq!(node.sent().len(), 1);

    // Another primary, or a role that cannot be read: the page goes. Alone again: it is back.
    for role in [r#"{"primary": "another-node"}"#, "{", r#"{"primary": 5}"#] {
        node.configure("node-advertise.json", role);
        wait_for(role, || page().is_none());
        node.configure("node-advertise.json", r#"{"auth": "primary"}"#);
        page_says("Alerts");
    }

    // The alert that waited survives a restart and is sent once somebody may receive it.
    drop(program);
    let list = json!({ "recipients": recipients(&["!bea:node"]) }).to_string();
    assert!(node.call(&["setup"], &list).status.success());
    let _program = Running(
        node.command(&["run"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_for("the waiting alert", || node.sent().len() == 2);
    assert!(node.sent()[1].contains("/rooms/%21bea%3Anode/"));
}

/// Reproduce two independent program test runs on the same host.
#[test]
fn two_program_test_runs_can_share_a_host() {
    fn program_test() -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "--exact",
            "the_program_alerts_and_serves_its_page_with_no_other_service",
            "--nocapture",
        ]);
        command
    }

    let mut first = Running(program_test().stdout(Stdio::piped()).spawn().unwrap());
    let mut stdout = BufReader::new(first.0.stdout.take().unwrap());
    assert!(
        (&mut stdout)
            .lines()
            .any(|line| line.unwrap().contains("watchdog test page is ready")),
        "the first watchdog never served its page"
    );
    let second = program_test().output().unwrap();
    let mut remaining = String::new();
    stdout.read_to_string(&mut remaining).unwrap();
    assert!(first.0.wait().unwrap().success(), "{remaining}");
    assert!(
        second.status.success(),
        "second program test:\n{}\n{}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
}

/// What is checked is the record itself, and another file could be put behind a link.
#[cfg(unix)]
#[test]
fn an_install_record_that_is_a_link_is_refused() {
    let node = Node::new();
    node.switch(false, "");
    let given = json!({ "sender": node.sender("one"), "recipients": recipients(&["!ada:node"]) });
    assert!(node.setup(&given).status.success());
    node.ask_for_a_test();
    let (record, target) = (node.state("install.json"), node.dir.path().join("other"));
    fs::rename(&record, &target).unwrap();
    std::os::unix::fs::symlink(&target, &record).unwrap();
    // The link has no access list of its own, and the mode of its target is still 0600.
    #[cfg(target_os = "macos")]
    assert!(
        Command::new("/bin/chmod")
            .args(["+a", "everyone allow write"])
            .arg(&target)
            .status()
            .unwrap()
            .success()
    );
    assert!(!node.call(&["test-alert"], "").status.success());
}

/// macOS keeps an access list beside the mode, and `ls -l` shows the same mode with one.
#[cfg(target_os = "macos")]
#[test]
fn a_folder_or_file_that_an_access_list_opens_is_refused() {
    let node = Node::new();
    node.switch(false, "");
    let given = json!({ "sender": node.sender("one"), "recipients": recipients(&["!ada:node"]) });
    assert!(node.setup(&given).status.success());
    let chmod = |arguments: &[&str], path: &Path| {
        let done = Command::new("/bin/chmod")
            .args(arguments)
            .arg(path)
            .status();
        assert!(done.unwrap().success());
    };
    for (path, right) in [
        (node.dir.path().join("state"), "add_file"),
        (node.dir.path().join("state"), "list"),
        (node.state("install.json"), "write"),
        (node.state("install.json"), "read"),
    ] {
        node.ask_for_a_test();
        chmod(&["+a", &format!("everyone allow {right}")], &path);
        let done = node.call(&["test-alert"], "");
        assert!(!done.status.success(), "{} {right}", path.display());
        chmod(&["-N"], &path);
        // As every home folder on a Mac has it: this takes rights away.
        chmod(&["+a", "everyone deny delete"], &path);
        node.ask_for_a_test();
        chmod(&["-N"], &path);
    }
}
