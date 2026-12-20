//! Store behaviour across a restart and over state left by the Linux service, the garbage
//! collector's order, and request-head edge cases that the unit tests leave out.

use std::io::BufReader;

use ragon_image_search::http::read_head;
use ragon_image_search::store::{file_id, to_jpeg, Cached, Store};
use rusqlite::{params, Connection};

fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(4, 4).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn set_created(dir: &std::path::Path, url: &str, created: f64) {
    let db = Connection::open(dir.join("db.sqlite")).unwrap();
    db.execute("UPDATE images SET created=?1 WHERE source_url=?2", params![created, url]).unwrap();
}

#[test]
fn a_stored_image_survives_closing_and_reopening_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let store = Store::open(dir.path()).unwrap();
        store.persist("https://e.test/keep.png", &png(), "kept", Some(7)).unwrap()
    };
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.lookup_source("https://e.test/keep.png"), Some(Cached { file_id: id.clone(), title: "kept".into() }));
    assert!(store.path(&id).exists());
}

#[test]
fn rows_the_linux_service_left_without_title_or_time_still_read_and_age_out() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("images")).unwrap();
    let url = "https://e.test/legacy.jpg";
    let id = file_id(url);
    std::fs::write(dir.path().join("images").join(format!("{id}.jpg")), b"jpegbytes").unwrap();
    {
        let db = Connection::open(dir.path().join("db.sqlite")).unwrap();
        db.execute(
            "CREATE TABLE images (file_id TEXT PRIMARY KEY, source_url TEXT UNIQUE, phash INTEGER, title TEXT, created REAL)",
            [],
        )
        .unwrap();
        db.execute("INSERT INTO images VALUES (?1, ?2, NULL, NULL, NULL)", params![id, url]).unwrap();
    }
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.lookup_source(url), Some(Cached { file_id: id.clone(), title: String::new() }));
    assert_eq!(store.lookup_id(&id).unwrap().title, "");
    // No timestamp counts as the epoch: older than any age limit.
    assert_eq!(store.collect_garbage(1000.0, 10.0, u64::MAX), 1);
    assert_eq!(store.lookup_id(&id), None);
    assert!(!store.path(&id).exists());
}

#[test]
fn bytes_that_do_not_decode_are_stored_as_they_came() {
    assert_eq!(to_jpeg(b"not an image", 90), None);
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let id = store.persist("https://e.test/raw", b"plain bytes", "raw", None).unwrap();
    assert_eq!(std::fs::read(store.path(&id)).unwrap(), b"plain bytes");
}

#[test]
fn persisting_a_source_again_replaces_its_row_and_file_and_leaves_no_temporary() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let url = "https://e.test/same";
    let first = store.persist(url, b"one", "first", None).unwrap();
    let second = store.persist(url, b"two", "second", None).unwrap();
    assert_eq!(first, second);
    assert_eq!(std::fs::read(store.path(&second)).unwrap(), b"two");
    assert_eq!(store.lookup_source(url).unwrap().title, "second");
    let names: Vec<String> =
        std::fs::read_dir(dir.path().join("images")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, vec![format!("{second}.jpg")]);
    let db = Connection::open(dir.path().join("db.sqlite")).unwrap();
    let rows: i64 = db.query_row("SELECT COUNT(*) FROM images", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1);
}

#[test]
fn the_hash_is_stored_as_the_signed_two_complement() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let id = store.persist("https://e.test/h", &png(), "", Some(u64::MAX)).unwrap();
    let db = Connection::open(dir.path().join("db.sqlite")).unwrap();
    let hash: i64 = db.query_row("SELECT phash FROM images WHERE file_id=?1", params![id], |r| r.get(0)).unwrap();
    assert_eq!(hash, -1);
}

#[test]
fn over_the_size_cap_the_oldest_images_go_first_and_the_newest_stay() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let urls = ["https://e.test/0", "https://e.test/1", "https://e.test/2"];
    let ids: Vec<String> = urls.iter().map(|u| store.persist(u, &png(), "", None).unwrap()).collect();
    // Row order is the reverse of the insertion order: url 2 is the oldest.
    for (i, u) in urls.iter().enumerate() {
        set_created(dir.path(), u, 1000.0 - i as f64 * 10.0);
    }
    let one = std::fs::metadata(store.path(&ids[0])).unwrap().len();
    assert_eq!(store.collect_garbage(1000.0, 1e9, one), 2);
    assert!(store.path(&ids[0]).exists());
    assert!(!store.path(&ids[1]).exists() && !store.path(&ids[2]).exists());
    assert!(store.lookup_id(&ids[0]).is_some() && store.lookup_id(&ids[2]).is_none());
}

#[test]
fn a_head_ended_by_a_bare_line_feed_or_by_the_end_of_input_is_parsed() {
    let head = read_head(&mut BufReader::new(&b"GET /a HTTP/1.1\nHost: x\n\nbody"[..])).unwrap();
    assert_eq!((head.method.as_str(), head.path(), head.header("host")), ("GET", "/a", Some("x")));
    // A peer that closes before the blank line gets the partial head parsed as it stands.
    let early = read_head(&mut BufReader::new(&b"GET /b HTTP/1.1\r\nHost: y\r\n\r\n"[..])).unwrap();
    assert_eq!(early.path(), "/b");
}

#[test]
fn more_headers_than_the_parser_allows_are_a_bad_request() {
    let mut text = String::from("GET / HTTP/1.1\r\n");
    for i in 0..100 {
        text.push_str(&format!("X-{i}: v\r\n"));
    }
    text.push_str("\r\n");
    assert_eq!(read_head(&mut BufReader::new(text.as_bytes())).unwrap_err().status, 400);
}
