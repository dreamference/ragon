//! The sender against a recording homeserver on loopback, with no other service present.

use crate::alert::*;
use crate::tests::enabled;
use crate::{Role, Settings};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::rc::Rc;
use std::thread;

pub(crate) const NOW: u64 = 1_800_000_000;

pub(crate) fn private(path: &Path, value: &Value) {
    std::fs::write(path, value.to_string()).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

fn key(id: &str, homeserver: &str, expires_at: u64) -> Value {
    json!({ "id": id, "homeserver": homeserver, "access_token": "alert-token", "expires_at": expires_at })
}

fn recipients(names: &[&str]) -> Value {
    let list: Vec<_> = names
        .iter()
        .map(|name| json!({ "account": name, "room": format!("!{name}:node") }))
        .collect();
    json!({ "issued_at": NOW - 60, "expires_at": NOW + 7200, "recipients": list })
}

pub(crate) fn airgap(paths: &Paths, level: &str) {
    let text = format!("ragon_airgapped = \"{level}\"\n[features]\nprimary_watchdog = true\n");
    std::fs::write(&paths.configs[0], text).unwrap();
}

/// A watchdog folder with one authorized administrator, `ada`.
pub(crate) fn folder(dir: &Path, homeserver: &str) -> Paths {
    let paths = Paths {
        configs: vec![dir.join("config.toml"), dir.join("absent.toml")],
        key: dir.join("sender.json"),
        recipients: dir.join("recipients.json"),
        journal: dir.join("alerts.json"),
    };
    airgap(&paths, "off");
    private(&paths.key, &key("one", homeserver, NOW + 7200));
    private(&paths.recipients, &recipients(&["ada"]));
    paths
}

/// Answers each attempt from a list, then 503, and keeps what was asked.
#[derive(Clone, Default)]
pub(crate) struct Recorded {
    pub(crate) asked: Rc<RefCell<Vec<(String, String)>>>,
    answers: Rc<RefCell<Vec<Reply>>>,
}

impl Transport for Recorded {
    fn put(&mut self, request: &Request) -> io::Result<Reply> {
        let asked = (request.path.clone(), request.body.clone());
        self.asked.borrow_mut().push(asked);
        let mut answers = self.answers.borrow_mut();
        if answers.is_empty() {
            return Ok(reply(503));
        }
        Ok(answers.remove(0))
    }
}

fn reply(status: u16) -> Reply {
    Reply {
        status,
        event_id: (status == 200).then(|| "$event".to_owned()),
        retry_after_s: 0,
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    paths: Paths,
    recorded: Recorded,
    sender: Sender<Recorded>,
}

impl Fixture {
    fn new(answers: &[u16]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let address = format!("http://{}:6167", std::net::Ipv4Addr::LOCALHOST);
        let paths = folder(dir.path(), &address);
        let recorded = Recorded::default();
        *recorded.answers.borrow_mut() = answers.iter().map(|status| reply(*status)).collect();
        let sender = Sender::new(paths.clone(), recorded.clone());
        Self {
            _dir: dir,
            paths,
            recorded,
            sender,
        }
    }

    fn pump(&mut self, now: u64) -> Pumped {
        self.sender.pump(enabled(), Role::Primary, now)
    }

    fn asked(&self) -> usize {
        self.recorded.asked.borrow().len()
    }

    /// A first attempt that failed, so that the next is a retry.
    fn failed_once() -> Self {
        let mut fixture = Self::new(&[503, 200]);
        fixture.sender.queue(Kind::Attention, Some(1), NOW).unwrap();
        assert_eq!(fixture.pump(NOW), Pumped::Failed);
        assert_eq!(fixture.asked(), 1);
        fixture
    }

    /// The retry is due, is not made, and is made once the cause is gone.
    fn stopped(mut self, held: Held, restore: impl FnOnce(&Paths)) {
        let due = NOW + RETRY_WAITS_S[0];
        assert_eq!(self.pump(due), Pumped::Held(held));
        assert_eq!(self.asked(), 1, "{held:?}");
        assert!(!self.sender.lines()[0].finished, "the alert is kept");
        restore(&self.paths);
        assert_eq!(self.pump(due), Pumped::Delivered, "{held:?}");
        assert_eq!(self.asked(), 2);
    }
}

#[test]
fn a_revoked_recipient_stops_the_retry() {
    let fixture = Fixture::failed_once();
    private(&fixture.paths.recipients, &recipients(&[]));
    fixture.stopped(Held::NoRecipient, |paths| {
        private(&paths.recipients, &recipients(&["ada"]));
    });
}

#[test]
fn a_revoked_recipient_does_not_stop_the_others() {
    let mut fixture = Fixture::new(&[503, 200]);
    private(&fixture.paths.recipients, &recipients(&["ada", "bo"]));
    fixture.sender.queue(Kind::Attention, Some(1), NOW).unwrap();
    assert_eq!(fixture.pump(NOW), Pumped::Failed);
    private(&fixture.paths.recipients, &recipients(&["bo"]));
    assert_eq!(fixture.pump(NOW + RETRY_WAITS_S[0]), Pumped::Delivered);
    assert_eq!(fixture.pump(NOW + 7000), Pumped::Quiet);
    let asked = fixture.recorded.asked.borrow();
    assert_eq!(asked.len(), 2);
    assert!(asked[0].0.contains("/rooms/%21ada%3Anode/"));
    assert!(asked[1].0.contains("/rooms/%21bo%3Anode/"));
    assert!(fixture.sender.lines()[0].finished);
}

#[test]
fn expired_credentials_stop_the_retry() {
    let fixture = Fixture::failed_once();
    let due = NOW + RETRY_WAITS_S[0];
    let home = "http://127.0.0.1:6167";
    private(&fixture.paths.key, &key("one", home, due));
    fixture.stopped(Held::KeyExpired, |paths| {
        private(&paths.key, &key("one", home, due + 1));
    });
}

#[test]
fn airgap_turned_on_during_a_retry_stops_it() {
    let fixture = Fixture::failed_once();
    airgap(&fixture.paths, "on");
    fixture.stopped(Held::Airgapped, |paths| airgap(paths, "off"));
}

#[test]
fn an_unreadable_airgap_policy_stops_the_retry() {
    for broken in ["ragon_airgapped = \"maybe\"\n", "ragon_airgapped = \"\n"] {
        let fixture = Fixture::failed_once();
        std::fs::write(&fixture.paths.configs[0], broken).unwrap();
        fixture.stopped(Held::PolicyUnreadable, |paths| airgap(paths, "off"));
    }
    let fixture = Fixture::failed_once();
    std::fs::remove_file(&fixture.paths.configs[0]).unwrap();
    fixture.stopped(Held::PolicyUnreadable, |paths| airgap(paths, "off"));
}

#[test]
fn the_strictest_configuration_file_wins() {
    let fixture = Fixture::failed_once();
    std::fs::write(&fixture.paths.configs[1], "ragon_airgapped = \"on\"\n").unwrap();
    fixture.stopped(Held::Airgapped, |paths| {
        std::fs::remove_file(&paths.configs[1]).unwrap();
    });
}

#[test]
fn a_stale_recipient_list_authorizes_nobody() {
    let due = NOW + RETRY_WAITS_S[0];
    for (issued_at, expires_at) in [
        (due - SNAPSHOT_AGE_S, due + 7200),
        (due - 60, due),
        (due + 1, due + 7200),
    ] {
        let fixture = Fixture::failed_once();
        let mut list = recipients(&["ada"]);
        list["issued_at"] = issued_at.into();
        list["expires_at"] = expires_at.into();
        private(&fixture.paths.recipients, &list);
        fixture.stopped(Held::RecipientsStale, |paths| {
            private(&paths.recipients, &recipients(&["ada"]));
        });
    }
}

#[test]
fn a_key_the_homeserver_refuses_is_not_used_again() {
    let mut fixture = Fixture::new(&[401, 200]);
    fixture.sender.queue(Kind::Attention, Some(1), NOW).unwrap();
    assert_eq!(fixture.pump(NOW), Pumped::Held(Held::KeyRefused));
    // A restart remembers it.
    fixture.sender = Sender::new(fixture.paths.clone(), fixture.recorded.clone());
    assert_eq!(fixture.pump(NOW + 7000), Pumped::Held(Held::KeyRefused));
    assert_eq!(fixture.asked(), 1);
    let new = key("two", "http://127.0.0.1:6167", NOW + 9000);
    private(&fixture.paths.key, &new);
    private(&fixture.paths.recipients, &recipients(&["ada"]));
    assert_eq!(fixture.pump(NOW + 7001), Pumped::Delivered);
}

#[test]
fn keys_stay_on_this_machine_and_in_private_files() {
    for address in [
        "https://127.0.0.1:6167",
        "http://localhost:6167",
        "http://192.0.2.1:6167",
        "http://127.0.0.1",
        "http://user@127.0.0.1:6167",
    ] {
        let mut fixture = Fixture::new(&[200]);
        fixture.sender.queue(Kind::Test, None, NOW).unwrap();
        private(&fixture.paths.key, &key("one", address, NOW + 7200));
        let result = fixture.pump(NOW);
        assert_eq!(result, Pumped::Held(Held::KeyUnavailable), "{address}");
        assert_eq!(fixture.asked(), 0);
    }
    #[cfg(unix)]
    for (index, held) in [Held::KeyUnavailable, Held::RecipientsUnavailable]
        .into_iter()
        .enumerate()
    {
        let mut fixture = Fixture::new(&[200]);
        fixture.sender.queue(Kind::Test, None, NOW).unwrap();
        let path = [&fixture.paths.key, &fixture.paths.recipients][index];
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o640);
        std::fs::set_permissions(path, mode).unwrap();
        assert_eq!(fixture.pump(NOW), Pumped::Held(held));
        assert_eq!(fixture.asked(), 0);
    }
}

/// The checks read the record itself, and a link's target can be open to others (tracker #2069).
#[cfg(unix)]
#[test]
fn a_private_record_that_is_a_link_is_refused() {
    let paths = |fixture: &Fixture| {
        let Paths {
            key,
            recipients,
            journal,
            ..
        } = fixture.paths.clone();
        [key, recipients, journal]
    };
    for (index, held) in [
        Held::KeyUnavailable,
        Held::RecipientsUnavailable,
        Held::JournalUnavailable,
    ]
    .into_iter()
    .enumerate()
    {
        let mut fixture = Fixture::new(&[200]);
        fixture.sender.queue(Kind::Test, None, NOW).unwrap();
        // A new process, which reads all three.
        fixture.sender = Sender::new(fixture.paths.clone(), fixture.recorded.clone());
        let record = &paths(&fixture)[index];
        let target = record.with_extension("other");
        std::fs::rename(record, &target).unwrap();
        std::os::unix::fs::symlink(&target, record).unwrap();
        assert_eq!(fixture.pump(NOW), Pumped::Held(held));
        assert_eq!(fixture.asked(), 0);
    }
}

#[test]
fn retries_are_bounded_across_restarts_and_repeat_the_transaction() {
    let mut fixture = Fixture::new(&[]);
    fixture.sender.queue(Kind::Attention, Some(3), NOW).unwrap();
    private(&fixture.paths.recipients, &recipients(&["ada"]));
    let mut now = NOW;
    for wait in RETRY_WAITS_S {
        assert_eq!(fixture.pump(now), Pumped::Failed);
        // A new process has the same allowance left, and the same wait.
        fixture.sender = Sender::new(fixture.paths.clone(), fixture.recorded.clone());
        assert_eq!(fixture.pump(now + wait - 1), Pumped::Quiet);
        now += wait;
    }
    assert_eq!(fixture.pump(now), Pumped::Failed);
    assert_eq!(fixture.pump(now + 3600), Pumped::Quiet);
    let asked = fixture.recorded.asked.borrow();
    assert_eq!(asked.len(), usize::from(ATTEMPT_LIMIT));
    assert!(asked.iter().all(|one| *one == asked[0]));
    let line = fixture.sender.lines()[0];
    assert!(line.finished && line.delivered == 0 && line.attempts == ATTEMPT_LIMIT);
}

#[test]
fn the_homeserver_can_ask_for_a_longer_wait_only_up_to_the_limit() {
    let mut fixture = Fixture::new(&[]);
    fixture.recorded.answers.borrow_mut().push(Reply {
        status: 429,
        event_id: None,
        retry_after_s: u64::MAX,
    });
    fixture.sender.queue(Kind::Attention, Some(1), NOW).unwrap();
    assert_eq!(fixture.pump(NOW), Pumped::Failed);
    assert_eq!(fixture.pump(NOW + RETRY_AFTER_LIMIT_S - 1), Pumped::Quiet);
    assert_eq!(fixture.pump(NOW + RETRY_AFTER_LIMIT_S), Pumped::Failed);
}

#[test]
fn duplicates_are_one_alert_until_the_incident_is_over() {
    let mut fixture = Fixture::new(&[200, 200, 200]);
    for now in NOW..NOW + 5 {
        fixture.sender.queue(Kind::Attention, None, now).unwrap();
        fixture.pump(now);
    }
    assert_eq!(fixture.asked(), 1);
    fixture.sender.settle().unwrap();
    let again = NOW + 60;
    fixture.sender.queue(Kind::Attention, None, again).unwrap();
    assert_eq!(fixture.pump(again), Pumped::Delivered);
    let asked = fixture.recorded.asked.borrow();
    assert_ne!(asked[0].0, asked[1].0, "a new alert is a new transaction");
}

#[test]
fn a_damaged_record_of_attempts_stops_sending() {
    let mut fixture = Fixture::failed_once();
    std::fs::write(&fixture.paths.journal, "{").unwrap();
    fixture.sender = Sender::new(fixture.paths.clone(), fixture.recorded.clone());
    assert_eq!(
        fixture.pump(NOW + 7000),
        Pumped::Held(Held::JournalUnavailable)
    );
    assert_eq!(fixture.asked(), 1);
    assert_eq!(std::fs::read(&fixture.paths.journal).unwrap(), b"{");
}

#[test]
fn switch_off_or_another_node_sends_nothing() {
    let mut fixture = Fixture::new(&[200]);
    fixture.sender.queue(Kind::Test, None, NOW).unwrap();
    for (settings, role) in [
        (Settings::default(), Role::Primary),
        (enabled(), Role::NonPrimary),
        (enabled(), Role::Unknown),
    ] {
        assert_eq!(fixture.sender.pump(settings, role, NOW), Pumped::Off);
    }
    assert_eq!(fixture.asked(), 0);
    assert_eq!(fixture.pump(NOW), Pumped::Delivered);
}

#[test]
fn alerts_carry_no_content() {
    let mut fixture = Fixture::new(&[200, 200]);
    fixture.sender.queue(Kind::Attention, Some(7), NOW).unwrap();
    fixture.sender.queue(Kind::Test, None, NOW).unwrap();
    fixture.pump(NOW);
    fixture.pump(NOW);
    let bodies: Vec<Value> = fixture
        .recorded
        .asked
        .borrow()
        .iter()
        .map(|(_, body)| serde_json::from_str(body).unwrap())
        .collect();
    let attention = "Ragon watchdog: the primary needs attention. \
                     Open http://127.0.0.1:3197/ on the primary to see its state.";
    let test = "Ragon watchdog: this is a test alert.";
    assert_eq!(
        bodies,
        [attention, test].map(|text| json!({ "msgtype": "m.text", "body": text }))
    );
}

/// One HTTP exchange; returns the request.
pub(crate) fn homeserver(answer: &'static str) -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut part = [0; 1024];
        while !request.ends_with(b"}") {
            let count = stream.read(&mut part).unwrap();
            assert_ne!(count, 0, "the request ended early");
            request.extend_from_slice(&part[..count]);
        }
        stream.write_all(answer.as_bytes()).unwrap();
        String::from_utf8(request).unwrap()
    });
    (address, server)
}

#[test]
fn a_real_exchange_needs_an_acknowledgement() {
    let cases = [
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 17\r\n\r\n{\"event_id\":\"$a\"}",
            Pumped::Delivered,
        ),
        (
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n11\r\n{\"event_id\":\"$a\"}\r\n0\r\n\r\n",
            Pumped::Delivered,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
            Pumped::Failed,
        ),
        (
            "HTTP/1.1 302 Found\r\nLocation: http://192.0.2.1/\r\nContent-Length: 0\r\n\r\n",
            Pumped::Failed,
        ),
        ("not http\r\n\r\n", Pumped::Failed),
        (
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\n\r\n{}",
            Pumped::Held(Held::KeyRefused),
        ),
    ];
    for (answer, expected) in cases {
        let (address, server) = homeserver(answer);
        let dir = tempfile::tempdir().unwrap();
        let mut sender = Sender::new(folder(dir.path(), &address), Loopback);
        sender.queue(Kind::Test, None, NOW).unwrap();
        assert_eq!(
            sender.pump(enabled(), Role::Primary, NOW),
            expected,
            "{answer}"
        );
        let request = server.join().unwrap();
        assert!(request.contains("\r\nAuthorization: Bearer alert-token\r\n"));
        let saved = std::fs::read_to_string(dir.path().join("alerts.json")).unwrap();
        assert!(!saved.contains("alert-token"));
    }
    // Nothing listens on port 1, and no test beside this one can be given it: a failed attempt, not an error.
    let dir = tempfile::tempdir().unwrap();
    let mut sender = Sender::new(folder(dir.path(), "http://127.0.0.1:1"), Loopback);
    sender.queue(Kind::Test, None, NOW).unwrap();
    assert_eq!(sender.pump(enabled(), Role::Primary, NOW), Pumped::Failed);
}

/// Independent of web, accounts and the bridges: none of their crates can be called.
#[test]
fn the_program_links_no_other_service() {
    let manifest: toml::Table = toml::from_str(include_str!("../Cargo.toml")).unwrap();
    let mut names: Vec<_> = manifest["dependencies"]
        .as_table()
        .unwrap()
        .keys()
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "crc32fast",
            "ragon-airgapped",
            // The lookup of the installed node services, which calls none of them (tracker #6040).
            "ragon-supervisor",
            "serde",
            "serde_json",
            "toml"
        ]
    );
}

#[test]
fn a_setup_may_come_from_windows_powershell() {
    let sender = r#""sender":{"id":"one","homeserver":"http://127.0.0.1:9","access_token":"t","expires_at":200}"#;
    let people = r#""recipients":{"issued_at":100,"expires_at":200,"recipients":[]}"#;
    let given = format!("\u{feff}{{{sender},{people}}}\r\n");
    let given = Provision::read(given.as_bytes(), 100).unwrap();
    assert!(given.is_whole());
}

#[test]
fn attempts_that_could_not_be_recorded_are_not_spent() {
    let mut fixture = Fixture::new(&[200]);
    fixture.sender.queue(Kind::Attention, Some(1), NOW).unwrap();
    // A directory where the new record is written: nothing can be saved.
    let blocked = fixture.paths.journal.with_extension("next");
    std::fs::create_dir(&blocked).unwrap();
    let mut now = NOW;
    for wait in RETRY_WAITS_S.into_iter().chain([RETRY_WAITS_S[0]]) {
        assert_eq!(fixture.pump(now), Pumped::Held(Held::JournalUnavailable));
        now += wait;
    }
    assert_eq!(fixture.asked(), 0);
    std::fs::remove_dir(&blocked).unwrap();
    assert_eq!(fixture.pump(now), Pumped::Delivered);
    assert_eq!(fixture.asked(), 1);
}

/// Answers once, after it made the record of alerts unwritable.
struct Blocks {
    journal: std::path::PathBuf,
    answer: Reply,
    asked: Rc<RefCell<usize>>,
}

impl Transport for Blocks {
    fn put(&mut self, _request: &Request) -> io::Result<Reply> {
        *self.asked.borrow_mut() += 1;
        if *self.asked.borrow() == 1 {
            std::fs::create_dir(self.journal.with_extension("next"))?;
        }
        Ok(self.answer.clone())
    }
}

/// One attempt whose answer cannot be written, a pump while nothing can, then a writable folder.
fn answered_but_not_recorded(
    answer: Reply,
) -> (tempfile::TempDir, Paths, Rc<RefCell<usize>>, Sender<Blocks>) {
    let dir = tempfile::tempdir().unwrap();
    let paths = folder(dir.path(), "http://127.0.0.1:6167");
    let asked = Rc::new(RefCell::new(0));
    let transport = Blocks {
        journal: paths.journal.clone(),
        answer,
        asked: asked.clone(),
    };
    let mut sender = Sender::new(paths.clone(), transport);
    sender.queue(Kind::Attention, Some(1), NOW).unwrap();
    let held = Pumped::Held(Held::JournalUnavailable);
    assert_eq!(sender.pump(enabled(), Role::Primary, NOW), held);
    sender.pump(enabled(), Role::Primary, NOW);
    std::fs::remove_dir(paths.journal.with_extension("next")).unwrap();
    (dir, paths, asked, sender)
}

#[test]
fn a_refused_key_stays_refused_when_the_answer_cannot_be_written() {
    let (_dir, paths, asked, mut sender) = answered_but_not_recorded(reply(401));
    let refused = Pumped::Held(Held::KeyRefused);
    assert_eq!(sender.pump(enabled(), Role::Primary, NOW), refused);
    assert_eq!(*asked.borrow(), 1);
    // It is on disk by now: a new process knows it too.
    drop(sender);
    let mut again = Sender::new(paths, Recorded::default());
    assert_eq!(again.pump(enabled(), Role::Primary, NOW), refused);
}

#[test]
fn a_wait_the_server_asked_for_stays_when_the_answer_cannot_be_written() {
    let mut answer = reply(429);
    answer.retry_after_s = RETRY_WAITS_S[0] + 3000;
    let (_dir, paths, asked, mut sender) = answered_but_not_recorded(answer);
    let later = NOW + RETRY_WAITS_S[0];
    assert_eq!(sender.pump(enabled(), Role::Primary, later), Pumped::Quiet);
    assert_eq!(*asked.borrow(), 1);
    drop(sender);
    let mut again = Sender::new(paths, Recorded::default());
    assert_eq!(again.pump(enabled(), Role::Primary, later), Pumped::Quiet);
}

/// Bug #6042: two watchdogs that both came up without the status port share one record.
#[test]
fn a_second_sender_neither_sends_nor_overwrites_the_record() {
    let mut fixture = Fixture::new(&[401]);
    let other = Recorded::default();
    let asked = other.asked.clone();
    let mut second = Sender::new(fixture.paths.clone(), other);
    fixture.sender.queue(Kind::Attention, Some(1), NOW).unwrap();
    assert!(second.queue(Kind::Attention, Some(1), NOW).is_err());
    assert_eq!(fixture.pump(NOW), Pumped::Held(Held::KeyRefused));
    let settings = Settings {
        primary_watchdog: true,
        ..Settings::default()
    };
    assert_eq!(
        second.pump(settings, Role::Primary, NOW),
        Pumped::Held(Held::OtherSender)
    );
    assert_eq!(asked.borrow().len(), 0);
}

#[test]
fn a_sender_that_ends_frees_the_record_while_a_child_still_has_its_lock_open() {
    let mut fixture = Fixture::failed_once();
    let inherited = fixture.sender.lock_copy();
    assert!(inherited.is_some());
    fixture.sender = Sender::new(fixture.paths.clone(), fixture.recorded.clone());
    assert_eq!(fixture.pump(NOW + 1), Pumped::Quiet);
}
