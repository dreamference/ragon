//! Store persistence across a restart, re-persisting, raw payloads and the garbage-collection
//! corners, plus the HTTP head reader's lenient and truncated inputs, which the unit tests in
//! `store.rs` and `http.rs` leave out.

use std::io::{BufReader, Cursor};

use ragon_image_search::http::{read_head, write_response};
use ragon_image_search::service::Response;
use ragon_image_search::store::{Cached, Store, file_id, now};

fn png() -> Vec<u8> {
    png_of(4)
}

fn png_of(side: u32) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(side, side).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[test]
fn a_reopened_store_still_finds_its_images() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let store = Store::open(dir.path()).unwrap();
        store.persist("https://e.test/a.png", &png(), "kept", Some(1)).unwrap()
    };
    let again = Store::open(dir.path()).unwrap();
    assert_eq!(again.lookup_source("https://e.test/a.png"), Some(Cached { file_id: id.clone(), title: "kept".into() }));
    assert_eq!(again.lookup_id(&id).unwrap().title, "kept");
    assert_eq!(id, file_id("https://e.test/a.png"));
}

#[test]
fn persisting_a_source_again_replaces_it_and_leaves_no_temporary_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let first = store.persist("https://e.test/a.png", &png_of(4), "old", None).unwrap();
    let second = store.persist("https://e.test/a.png", &png_of(8), "new", Some(u64::MAX)).unwrap();
    assert_eq!(first, second);
    // The stored file is the second payload, not the stale first one.
    let stored = image::load_from_memory(&std::fs::read(store.path(&first)).unwrap()).unwrap();
    assert_eq!((stored.width(), stored.height()), (8, 8));
    assert_eq!(store.lookup_id(&first).unwrap().title, "new");
    let files: Vec<_> = std::fs::read_dir(dir.path().join("images")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(files, vec![std::ffi::OsString::from(format!("{first}.jpg"))]);
}

#[test]
fn a_payload_that_does_not_decode_is_stored_as_it_came() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let id = store.persist("https://e.test/raw", b"not a picture", "", None).unwrap();
    assert_eq!(std::fs::read(store.path(&id)).unwrap(), b"not a picture");
    // An empty title is a title, not an absent one.
    assert_eq!(store.lookup_source("https://e.test/raw").unwrap().title, "");
}

#[test]
fn an_unknown_id_or_source_is_absent() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.lookup_source("https://e.test/none"), None);
    assert_eq!(store.lookup_id("0123456789abcdef"), None);
}

#[test]
fn the_size_cap_removes_the_oldest_first_and_a_row_without_a_date_counts_as_ancient() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let ids: Vec<String> = (0..3).map(|i| store.persist(&format!("https://e.test/{i}"), &png(), "", None).unwrap()).collect();
    let db = rusqlite::Connection::open(dir.path().join("db.sqlite")).unwrap();
    let t = now();
    // The first inserted row is the newest, so an insertion-order scan would drop the wrong one.
    for (id, age) in ids.iter().zip([0.0, 30.0, 20.0]) {
        db.execute("UPDATE images SET created=?1 WHERE file_id=?2", rusqlite::params![t - age, id]).unwrap();
    }
    let one = std::fs::metadata(store.path(&ids[0])).unwrap().len();
    // Room for exactly one file: the two oldest go, the newest (ids[0]) stays.
    assert_eq!(store.collect_garbage(t, 1e9, one), 2);
    assert!(store.path(&ids[0]).exists() && !store.path(&ids[1]).exists() && !store.path(&ids[2]).exists());
    assert!(store.lookup_id(&ids[0]).is_some() && store.lookup_id(&ids[1]).is_none() && store.lookup_id(&ids[2]).is_none());
    // A row with no creation date is older than any limit.
    db.execute("UPDATE images SET created=NULL WHERE file_id=?1", [&ids[0]]).unwrap();
    assert_eq!(store.collect_garbage(t, 3600.0, u64::MAX), 1);
    assert!(store.lookup_id(&ids[0]).is_none());
    assert_eq!(store.collect_garbage(t, 3600.0, u64::MAX), 0);
}

#[test]
fn a_head_ending_in_a_bare_line_feed_parses_and_header_names_ignore_case() {
    let mut input = BufReader::new(&b"GET /health HTTP/1.1\nX-Token: abc\n\n"[..]);
    let head = read_head(&mut input).unwrap();
    assert_eq!((head.method.as_str(), head.path()), ("GET", "/health"));
    assert_eq!(head.header("x-token"), Some("abc"));
    assert_eq!(head.header("X-TOKEN"), Some("abc"));
    assert_eq!(head.header("absent"), None);
}

#[test]
fn a_head_cut_off_before_its_blank_line_or_empty_is_a_bad_request() {
    for raw in [&b"GET /health HTTP/1.1\r\nHost: x\r\n"[..], &b"GET /he"[..], &b""[..]] {
        assert_eq!(read_head(&mut BufReader::new(raw)).unwrap_err().status, 400, "{raw:?}");
    }
}

#[test]
fn every_status_has_its_reason_and_a_cache_header_is_written_when_set() {
    for (status, reason) in [(400, "Bad Request"), (403, "Forbidden"), (431, "Request Header Fields Too Large"), (500, "Internal Server Error"), (501, "Not Implemented"), (503, "Service Unavailable"), (418, "Unknown")] {
        let mut out = Vec::new();
        write_response(&mut out, &Response::json(status, &serde_json::json!({}))).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with(&format!("HTTP/1.1 {status} {reason}\r\n")), "{text}");
        assert!(!text.contains("Cache-Control"));
    }
    let mut cached = Response::json(200, &serde_json::json!({}));
    cached.cache_control = Some("max-age=60");
    let mut out = Vec::new();
    write_response(&mut out, &cached).unwrap();
    let text = String::from_utf8(out).unwrap();
    let (head, _body) = text.split_once("\r\n\r\n").expect("head ends with a blank line");
    assert!(head.split("\r\n").any(|line| line == "Cache-Control: max-age=60"), "{head}");
}
