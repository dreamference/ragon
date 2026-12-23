//! A request whose handler panics must give its connection slot back: the listener allows 64 at
//! once, and a slot that is never returned leaves the sidecar answering 503 until it restarts.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

use ragon_image_search::fetch::Fetcher;
use ragon_image_search::funnel::ImageSearch;
use ragon_image_search::http;
use ragon_image_search::service::Service;
use ragon_image_search::store::Store;
use ragon_image_search::upstream::{Embedder, Searxng};

struct Panics;

impl Embedder for Panics {
    fn score(&self, _: &str, _: &[Vec<u8>]) -> Result<Vec<f32>, String> {
        panic!("the embedder fell over");
    }
}

/// SearXNG's answer (nine results) for `/search`, a PNG for everything else.
fn upstream() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap_or(0);
                let mut head = String::new();
                while reader.read_line(&mut head).unwrap_or(0) > 2 && !head.ends_with("\r\n\r\n") {}
                let (kind, body) = if line.starts_with("GET /search") {
                    let results: Vec<_> = (0..9)
                        .map(|i| {
                            let url = format!("http://127.0.0.1:{port}/{i}.png");
                            serde_json::json!({"img_src": url, "thumbnail_src": url, "title": format!("t{i}")})
                        })
                        .collect();
                    ("application/json", serde_json::json!({"results": results}).to_string().into_bytes())
                } else {
                    ("image/png", b"\x89PNG\r\n\x1a\nnot really a picture".to_vec())
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let stream = reader.get_mut();
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            });
        }
    });
    port
}

fn ask(port: u16, request: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer
}

#[test]
fn a_panicking_request_gives_its_connection_slot_back() {
    let data = tempfile::tempdir().unwrap();
    let search = ImageSearch {
        store: Arc::new(Store::open(data.path()).unwrap()),
        searxng: Searxng::new(&format!("http://127.0.0.1:{}", upstream())),
        embedder: Some(Box::new(Panics)),
        ranker: None,
        fetcher: Fetcher::default(),
    };
    let service = Arc::new(Service { search, secret: "s".into(), detail: String::new() });
    let listener = http::bind(0).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || http::serve(listener, service));

    let body = r#"{"queries": ["cats"]}"#;
    let search = format!("POST /search HTTP/1.1\r\nX-Ragon-Image-Token: s\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    for _ in 0..70 {
        // The handler panics; the client sees the connection close with no answer.
        assert_eq!(ask(port, &search), "");
    }
    let health = ask(port, "GET /health HTTP/1.1\r\n\r\n");
    assert!(health.starts_with("HTTP/1.1 200"), "the sidecar still refuses connections: {health:?}");
}
