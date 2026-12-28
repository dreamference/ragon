//! The page, and one watchdog step with every other service off.

use crate::alert::{Held, Loopback};
use crate::alert_tests::{NOW, Recorded, airgap, folder, homeserver};
use crate::console::Console;
use crate::status::*;
use crate::tests::{enabled, healthy};
use crate::*;
use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};

fn bound() -> SocketAddr {
    "127.0.0.1:3197".parse().unwrap()
}

fn ask(bound: SocketAddr, request: &str) -> (String, String, String) {
    let answer = String::from_utf8(respond(bound, request.as_bytes(), &Status::default())).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    let (line, headers) = head.split_once("\r\n").unwrap();
    (line.to_owned(), headers.to_owned(), body.to_owned())
}

#[test]
fn only_a_plain_local_read_is_answered() {
    let host = "Host: 127.0.0.1:3197\r\n";
    let good = [
        format!("GET / HTTP/1.1\r\n{host}\r\n"),
        format!("HEAD / HTTP/1.1\r\n{host}\r\n"),
        format!("GET / HTTP/1.1\r\n{host}Sec-Fetch-Site: none\r\n\r\n"),
        format!("GET / HTTP/1.1\r\n{host}Sec-Fetch-Site: same-origin\r\n\r\n"),
    ];
    for request in &good {
        let (line, headers, body) = ask(bound(), request);
        assert_eq!(line, "HTTP/1.1 200 OK", "{request}");
        assert!(headers.contains("Cache-Control: no-store"));
        assert_eq!(body.is_empty(), request.starts_with("HEAD"));
        for active in ["<form", "<script", "<a ", "<button", "http-equiv"] {
            assert!(!body.contains(active));
        }
    }
    let refused = [
        ("GET / HTTP/1.1\r\n\r\n".to_owned(), 400),
        (format!("GET / HTTP/1.1\r\n{host}{host}\r\n"), 400),
        (format!("GET / HTTP/1.0\r\n{host}\r\n"), 400),
        (format!("GET / HTTP/1.1\r\n{host} folded: x\r\n\r\n"), 400),
        (
            format!("GET / HTTP/1.1\r\n{host}Host : localhost\r\n\r\n"),
            400,
        ),
        (
            format!("GET / HTTP/1.1\r\n{host}X: a\nHost: b\r\n\r\n"),
            400,
        ),
        (
            format!("GET / HTTP/1.1\r\n{host}Content-Length: 1\r\n\r\nx"),
            400,
        ),
        (
            format!("GET / HTTP/1.1\r\n{host}Transfer-Encoding: chunked\r\n\r\n"),
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: localhost:3197\r\n\r\n".to_owned(),
            421,
        ),
        ("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n".to_owned(), 421),
        ("GET / HTTP/1.1\r\nHost: [::1]:3197\r\n\r\n".to_owned(), 421),
        (
            "GET / HTTP/1.1\r\nHost: rebound.example:3197\r\n\r\n".to_owned(),
            421,
        ),
        (
            format!("GET / HTTP/1.1\r\n{host}Forwarded: for=192.0.2.1\r\n\r\n"),
            403,
        ),
        (
            format!("GET / HTTP/1.1\r\n{host}X-Forwarded-Host: a\r\n\r\n"),
            403,
        ),
        (
            format!("GET / HTTP/1.1\r\n{host}Origin: https://a.example\r\n\r\n"),
            403,
        ),
        (
            format!("GET / HTTP/1.1\r\n{host}Sec-Fetch-Site: cross-site\r\n\r\n"),
            403,
        ),
        (
            format!("GET / HTTP/1.1\r\n{host}Sec-Fetch-Site: same-site\r\n\r\n"),
            403,
        ),
        (format!("POST / HTTP/1.1\r\n{host}\r\n"), 405),
        (format!("DELETE / HTTP/1.1\r\n{host}\r\n"), 405),
        (format!("OPTIONS / HTTP/1.1\r\n{host}\r\n"), 405),
        (format!("GET /restart HTTP/1.1\r\n{host}\r\n"), 404),
        (format!("GET /?repair=1 HTTP/1.1\r\n{host}\r\n"), 404),
        (
            format!("GET http://127.0.0.1:3197/ HTTP/1.1\r\n{host}\r\n"),
            404,
        ),
        (
            format!("GET / HTTP/1.1\r\n{host}X: {}\r\n\r\n", "a".repeat(9000)),
            431,
        ),
    ];
    for (request, code) in refused {
        let (line, headers, body) = ask(bound(), &request);
        assert!(
            line.starts_with(&format!("HTTP/1.1 {code} ")),
            "{request}: {line}"
        );
        assert!(headers.contains("Cache-Control: no-store"));
        assert!(!headers.to_ascii_lowercase().contains("access-control-"));
        assert!(!body.contains("State:"));
    }
    let six: SocketAddr = "[::1]:3197".parse().unwrap();
    assert_eq!(
        ask(six, "GET / HTTP/1.1\r\nHost: [::1]:3197\r\n\r\n").0,
        "HTTP/1.1 200 OK"
    );
    assert!(ask(six, &good[0]).0.contains(" 421 "));
}

struct Manager<'a>(&'a RefCell<Vec<Action>>);

impl ServiceManager for Manager<'_> {
    fn request(&mut self, action: Action) -> RequestResult {
        self.0.borrow_mut().push(action);
        RequestResult::Submitted
    }
}

fn load(address: SocketAddr) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    write!(stream, "GET / HTTP/1.1\r\nHost: {address}\r\n\r\n").unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

/// The issue's first case: web, accounts and every bridge are off, and the alert and page work.
#[test]
fn a_test_alert_and_the_page_need_no_other_service() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("ledger");
    FileLedger::initialize_verified_install(&ledger).unwrap();
    let (address, server) =
        homeserver("HTTP/1.1 200 OK\r\nContent-Length: 17\r\n\r\n{\"event_id\":\"$a\"}");
    let mut console = Console::new(ledger, folder(dir.path(), &address), Loopback).on_port(0);
    let mut probes = healthy(NOW);
    probes.sample.services = [Readiness::Disabled; 5];
    let calls = RefCell::default();
    console.queue_test(NOW).unwrap();
    let outcome = console.step(enabled(), &mut probes, &mut Manager(&calls), NOW);
    assert_eq!(outcome, Outcome::Healthy);
    let request = server.join().unwrap();
    assert!(request.starts_with("PUT /_matrix/client/v3/rooms/%21ada%3Anode/send/m.room.message/"));
    assert!(request.contains("this is a test alert."));

    let addresses = console.addresses();
    assert!(!addresses.is_empty());
    for address in addresses {
        assert!(address.ip().is_loopback());
        let page = load(address);
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
        for text in [
            "State: healthy",
            "Last check: 2027-01-15 08:00:00 UTC",
            "<li>web: off</li>",
            "test, delivered, attempts: 1, administrators reached: 1",
        ] {
            assert!(page.contains(text), "{text}: {page}");
        }
        assert!(!page.contains("ada") && !page.contains("alert-token"));
    }
    assert!(calls.borrow().is_empty());
}

#[test]
fn a_failed_ladder_alerts_once_and_the_page_keeps_its_actions() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("ledger");
    FileLedger::initialize_verified_install(&ledger).unwrap();
    let paths = folder(dir.path(), "http://127.0.0.1:6167");
    airgap(&paths, "on");
    let recorded = Recorded::default();
    let calls = RefCell::default();
    let mut probes = healthy(NOW);
    probes.sample.services[0] = Readiness::Failed;
    let mut now = NOW;
    let mut outcomes = Vec::new();
    for _ in 0..4 {
        // Each step is a new process: the action and the alert come from the disk.
        let mut console = Console::new(ledger.clone(), paths.clone(), recorded.clone()).on_port(0);
        probes.sample.now = now;
        outcomes.push(console.step(enabled(), &mut probes, &mut Manager(&calls), now));
        let page = load(console.addresses()[0]);
        assert!(
            page.contains("2027-01-15 08:00:00 UTC: restart of one service"),
            "{page}"
        );
        if outcomes.len() > 1 {
            assert!(page.contains("needs attention: automatic repairs have stopped"));
            assert!(page.contains(Held::Airgapped.reason()));
            assert_eq!(page.matches("attention, waiting, attempts: 0").count(), 1);
        }
        now += AFTER_SERVICE_S;
    }
    assert_eq!(outcomes[1..], [Outcome::AlertOnly; 3]);
    assert_eq!(calls.borrow().len(), 1, "alerts never repair");
    assert!(recorded.asked.borrow().is_empty(), "air-gapped");
    airgap(&paths, "off");
    let mut console = Console::new(ledger, paths, recorded.clone()).on_port(0);
    probes.sample.now = now;
    console.step(enabled(), &mut probes, &mut Manager(&calls), now);
    assert_eq!(recorded.asked.borrow().len(), 1);
    assert_eq!(calls.borrow().len(), 1);
}

#[test]
fn an_unreadable_ledger_alerts_and_shows_it() {
    let dir = tempfile::tempdir().unwrap();
    let recorded = Recorded::default();
    let paths = folder(dir.path(), "http://127.0.0.1:6167");
    let missing = dir.path().join("ledger");
    let mut console = Console::new(missing, paths, recorded.clone()).on_port(0);
    let calls = RefCell::default();
    for now in [NOW, NOW + 1] {
        let outcome = console.step(enabled(), &mut healthy(now), &mut Manager(&calls), now);
        assert_eq!(outcome, Outcome::AlertOnly);
    }
    assert_eq!(recorded.asked.borrow().len(), 1);
    assert!(load(console.addresses()[0]).contains("The repair ledger cannot be read."));
}

#[test]
fn switch_off_or_another_node_has_no_page_and_no_sender() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("ledger");
    FileLedger::initialize_verified_install(&ledger).unwrap();
    let recorded = Recorded::default();
    let paths = folder(dir.path(), "http://127.0.0.1:6167");
    let mut console = Console::new(ledger, paths.clone(), recorded.clone()).on_port(0);
    let calls = RefCell::default();
    let mut other = healthy(NOW);
    other.role = Role::NonPrimary;
    for (settings, probes) in [
        (Settings::default(), &mut healthy(NOW)),
        (enabled(), &mut other),
    ] {
        assert_eq!(
            console.step(settings, probes, &mut Manager(&calls), NOW),
            Outcome::Idle
        );
        assert!(console.addresses().is_empty());
    }
    assert!(!paths.journal.exists());

    // Turned on, then off again: the port is free and the pending alert is not sent.
    console.step(enabled(), &mut healthy(NOW), &mut Manager(&calls), NOW);
    let address = console.addresses()[0];
    console.queue_test(NOW).unwrap();
    console.step(
        Settings::default(),
        &mut healthy(NOW),
        &mut Manager(&calls),
        NOW,
    );
    assert!(console.addresses().is_empty());
    assert!(TcpStream::connect(address).is_err());
    assert!(recorded.asked.borrow().is_empty());
}

/// Tracker #4866. The test runs itself again to read what the watchdog writes to stderr.
#[test]
fn a_page_port_lost_before_this_machine_became_primary_is_said_once() {
    const AGAIN: &str = "RAGON_TEST_LATE_PAGE_PORT";
    if std::env::var_os(AGAIN).is_none() {
        let name = "status_tests::a_page_port_lost_before_this_machine_became_primary_is_said_once";
        let ran = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(AGAIN, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stderr);
        assert!(ran.status.success(), "{said}");
        let advice = "is already in use. Stop the program that holds it";
        assert_eq!(said.matches(advice).count(), 1, "{said}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("ledger");
    FileLedger::initialize_verified_install(&ledger).unwrap();
    let paths = folder(dir.path(), "http://127.0.0.1:6167");
    airgap(&paths, "on");
    let stranger = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = stranger.local_addr().unwrap().port();
    let mut console = Console::new(ledger, paths, Recorded::default()).on_port(port);
    let calls = RefCell::default();
    let mut step = |console: &mut Console<Recorded>, role: Role| {
        let mut probes = healthy(NOW);
        probes.role = role;
        console.step(enabled(), &mut probes, &mut Manager(&calls), NOW)
    };
    step(&mut console, Role::NonPrimary);
    for _ in 0..3 {
        assert_eq!(step(&mut console, Role::Primary), Outcome::Healthy);
        assert!(console.addresses().is_empty());
    }
    drop(stranger);
    step(&mut console, Role::Primary);
    assert_eq!(console.addresses()[0].port(), port);
}

#[test]
fn the_page_owns_port_3197_on_loopback_only() {
    let board = Board::default();
    let page = StatusPage::start(enabled(), Role::Primary, &board)
        .unwrap()
        .unwrap();
    let addresses = page.addresses();
    assert_eq!(addresses[0], bound());
    assert!(
        addresses
            .iter()
            .all(|address| address.port() == PORT && address.ip().is_loopback())
    );
    assert!(load(bound()).starts_with("HTTP/1.1 200 OK\r\n"));
    // A second watchdog cannot take the port, and the page is not on other addresses.
    assert!(StatusPage::start(enabled(), Role::Primary, &board).is_err());
    #[cfg(target_os = "linux")]
    assert!(TcpStream::connect("127.0.0.2:3197").is_err());
    drop(page);
    drop(TcpListener::bind(bound()).unwrap());
}
