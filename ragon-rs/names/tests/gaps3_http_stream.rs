//! The HTTP layer over a stand-in stream: what is written back, what is dropped, and the loopback-only listener.

use ragon_names::dns::MemoryZone;
use ragon_names::http::{handle_stream, is_loopback_listener, serve};
use ragon_names::service::{Config, Service};
use ragon_names::store::Store;
use std::io::{Cursor, Read, Write};
use std::net::{IpAddr, TcpListener};
use std::sync::{Arc, Mutex};

struct Duplex {
    input: Cursor<Vec<u8>>,
    output: Vec<u8>,
}
impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.input.read(buf)
    }
}
impl Write for Duplex {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.output.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn svc() -> Arc<Mutex<Service<MemoryZone>>> {
    Arc::new(Mutex::new(Service::new(Config::new("names.test"), Store::in_memory(), MemoryZone::new())))
}

fn exchange(request: &[u8]) -> String {
    let peer: IpAddr = "203.0.113.9".parse().unwrap();
    let out = handle_stream(Duplex { input: Cursor::new(request.to_vec()), output: Vec::new() }, peer, &svc());
    String::from_utf8(out.output).unwrap()
}

#[test]
fn an_answer_carries_its_status_reason_length_and_closes_the_connection() {
    let text = exchange(b"GET /v1/health HTTP/1.1\r\n\r\n");
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.contains("Content-Type: application/json"));
    assert!(head.contains("Connection: close"));
    assert!(head.contains(&format!("Content-Length: {}", body.len())), "{head} / {body}");
    assert!(!body.is_empty());

    let text = exchange(b"POST /v1/nothing HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}");
    assert!(text.starts_with("HTTP/1.1 404 Not Found\r\n"), "{text}");
    let text = exchange(b"GET /v1/claim HTTP/1.1\r\n\r\n");
    assert!(text.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"), "{text}");
    let text = exchange(b"POST /v1/claim HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}");
    assert!(text.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{text}");
}

#[test]
fn a_request_that_is_not_well_formed_gets_no_answer_at_all() {
    let long_path = format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(3000));
    let many_headers = format!("GET /v1/health HTTP/1.1\r\n{}\r\n", "X-A: b\r\n".repeat(70));
    let cases: Vec<Vec<u8>> = vec![
        b"GET /v1/health HTTP/1.0\r\n\r\n".to_vec(),
        b"GET /v1/health\r\n\r\n".to_vec(),
        b"GET /v1/health HTTP/1.1 extra\r\n\r\n".to_vec(),
        b"GET /v1/health HTTP/1.1\n\n".to_vec(),
        b"POST /v1/claim HTTP/1.1\r\nContent-Length: 4\r\n\r\n\xff\xfe\xfd\xfc".to_vec(),
        b"POST /v1/claim HTTP/1.1\r\nContent-Length: 10\r\n\r\nshort".to_vec(),
        b"GET /v1/health HTTP/1.1\r\n Padded: yes\r\n\r\n".to_vec(),
        long_path.into_bytes(),
        many_headers.into_bytes(),
        Vec::new(),
    ];
    for request in cases {
        assert_eq!(exchange(&request), "", "{:?}", String::from_utf8_lossy(&request[..request.len().min(60)]));
    }
}

#[test]
fn a_listener_that_is_not_on_loopback_is_refused_and_serve_returns_at_once() {
    let any = match TcpListener::bind("0.0.0.0:0") {
        Ok(l) => l,
        Err(_) => return,
    };
    assert!(!is_loopback_listener(&any));
    let lo = TcpListener::bind("127.0.0.1:0").unwrap();
    assert!(is_loopback_listener(&lo));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        serve(any, svc());
        let _ = tx.send(());
    });
    rx.recv_timeout(std::time::Duration::from_secs(5)).expect("serve on a wildcard listener must return, not accept");
}
