//! Gaps left by the inline tests: the store across a restart and its edge cases, the HTTP answer
//! and head edge cases, and the SearXNG error paths.

use std::io::{Cursor, Read, Write};
use std::net::{Ipv4Addr, TcpListener};

use ragon_image_search::http::{read_head, write_response};
use ragon_image_search::service::Response;
use ragon_image_search::store::{file_id, valid_id, Store};
use ragon_image_search::upstream::Searxng;

fn png() -> Vec<u8> {
    png_of(0)
}

fn png_of(shade: u8) -> Vec<u8> {
    let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(8, 8, image::Rgb([shade, shade, shade])));
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[test]
fn only_sixteen_lowercase_hex_digits_are_an_image_id() {
    assert!(valid_id("0123456789abcdef"));
    assert!(valid_id(&file_id("https://example.com/a.png")));
    for bad in ["", "0123456789abcde", "0123456789abcdef0", "0123456789ABCDEF", "0123456789abcdeg", "../../etc/passwd0", "0123456789abcde\n"] {
        assert!(!valid_id(bad), "{bad:?}");
    }
}

#[test]
fn a_stored_image_survives_reopening_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let store = Store::open(dir.path()).unwrap();
        store.persist("https://example.com/a.png", &png(), "a title", Some(u64::MAX)).unwrap()
    };
    let store = Store::open(dir.path()).unwrap();
    let cached = store.lookup_source("https://example.com/a.png").expect("kept across a restart");
    assert_eq!(cached.file_id, id);
    assert_eq!(cached.title, "a title");
    assert_eq!(store.lookup_id(&id).unwrap().source_url, "https://example.com/a.png");
    assert!(store.path(&id).exists());
}

#[test]
fn bytes_that_do_not_decode_are_stored_as_they_came() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let id = store.persist("https://example.com/x", b"not an image", "", None).unwrap();
    assert_eq!(std::fs::read(store.path(&id)).unwrap(), b"not an image");
    assert_eq!(store.lookup_id(&id).unwrap().title, "");
}

#[test]
fn storing_the_same_source_again_replaces_it_and_leaves_one_row() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let first = store.persist("https://example.com/a.png", &png_of(0), "old", None).unwrap();
    let before = std::fs::read(store.path(&first)).unwrap();
    let second = store.persist("https://example.com/a.png", &png_of(255), "new", Some(7)).unwrap();
    assert_eq!(first, second);
    let after = std::fs::read(store.path(&second)).unwrap();
    assert_ne!(before, after, "the file holds the new picture");
    let decoded = image::load_from_memory(&after).unwrap().to_rgb8();
    assert!(decoded.get_pixel(0, 0).0.iter().all(|&c| c > 200), "bright, not the old dark picture");
    assert_eq!(store.lookup_source("https://example.com/a.png").unwrap().title, "new");
    // One row only: a zero-byte cap removes exactly one image.
    assert_eq!(store.collect_garbage(ragon_image_search::store::now(), 1e9, 0), 1);
    assert!(store.lookup_source("https://example.com/a.png").is_none());
}

#[test]
fn garbage_collection_of_an_empty_or_fitting_store_removes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.collect_garbage(ragon_image_search::store::now(), 60.0, 0), 0);
    store.persist("https://example.com/a.png", &png(), "", None).unwrap();
    assert_eq!(store.collect_garbage(ragon_image_search::store::now(), 1e9, u64::MAX), 0);
    assert!(store.lookup_source("https://example.com/a.png").is_some());
}

fn written(r: &Response) -> String {
    let mut out = Vec::new();
    write_response(&mut out, r).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn an_image_answer_carries_its_cache_header_and_each_status_its_reason() {
    let image = Response { status: 200, content_type: "image/jpeg", body: vec![1, 2, 3], cache_control: Some("max-age=60") };
    let text = written(&image);
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(text.contains("Cache-Control: max-age=60\r\n"));
    assert!(text.contains("Content-Length: 3\r\n"));
    assert!(!written(&Response::json(200, &serde_json::json!({}))).contains("Cache-Control"));
    for (status, reason) in [(400, "Bad Request"), (403, "Forbidden"), (404, "Not Found"), (431, "Request Header Fields Too Large"), (503, "Service Unavailable"), (418, "Unknown")] {
        assert!(written(&Response::json(status, &serde_json::json!({}))).starts_with(&format!("HTTP/1.1 {status} {reason}\r\n")), "{status}");
    }
}

#[test]
fn a_head_ended_by_a_bare_newline_or_cut_short_is_still_judged() {
    let ok = read_head(&mut Cursor::new(b"GET /health HTTP/1.1\nHost: x\n\n".to_vec())).unwrap();
    assert_eq!((ok.method.as_str(), ok.target.as_str()), ("GET", "/health"));
    // A connection that closes mid-head gives a partial request: refused, not parsed.
    let cut = read_head(&mut Cursor::new(b"GET /health HTTP/1.1\r\nHost: x\r\n".to_vec())).unwrap_err();
    assert_eq!(cut.status, 400);
    assert_eq!(read_head(&mut Cursor::new(Vec::new())).unwrap_err().status, 400);
    // Too many headers for the parser is a bad request, not a panic.
    let mut many = b"GET / HTTP/1.1\r\n".to_vec();
    for i in 0..100 {
        many.extend_from_slice(format!("X-{i}: v\r\n").as_bytes());
    }
    many.extend_from_slice(b"\r\n");
    assert_eq!(read_head(&mut Cursor::new(many)).unwrap_err().status, 400);
}

fn one_shot(body: &'static str) -> String {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer);
            let _ = write!(stream, "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        }
    });
    url
}

#[test]
fn a_search_that_cannot_reach_or_read_searxng_is_an_error_not_an_empty_list() {
    // The listener stays bound; each connection is accepted and closed without an answer.
    let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let dead = format!("http://{}", closed.local_addr().unwrap());
    std::thread::spawn(move || {
        while let Ok((stream, _)) = closed.accept() {
            drop(stream);
        }
    });
    assert!(Searxng::new(&dead).search_images("cat").is_err());
    assert!(Searxng::new(&one_shot("<html>not json</html>")).search_images("cat").is_err());
    let good = one_shot(r#"{"results":[{"img_src":"https://example.com/a.png","title":"t"},{"img_src":"ftp://x/y.png"}]}"#);
    let found = Searxng::new(&good).search_images("cat").unwrap();
    assert_eq!(found.len(), 1);
}
