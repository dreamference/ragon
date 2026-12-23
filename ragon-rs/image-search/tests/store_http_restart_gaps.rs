//! Gaps the unit tests leave: the store across a restart, id validation, a payload that is not an
//! image, the response framing for every status, and the air-gap level parser.

use ragon_image_search::http::write_response;
use ragon_image_search::mcp::parse_level;
use ragon_image_search::service::Response;
use ragon_image_search::store::{Store, file_id, to_jpeg, valid_id};

fn png() -> Vec<u8> {
    let image = image::RgbImage::from_pixel(8, 8, image::Rgb([200, 30, 30]));
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

#[test]
fn a_store_reopened_after_a_restart_still_finds_its_images() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let store = Store::open(dir.path()).unwrap();
        store.persist("https://example.org/a.png", &png(), "red", Some(u64::MAX)).unwrap()
    };
    let store = Store::open(dir.path()).unwrap();
    let cached = store.lookup_source("https://example.org/a.png").expect("kept across the restart");
    assert_eq!(cached.file_id, id);
    assert_eq!(cached.title, "red");
    assert_eq!(store.lookup_id(&id).unwrap().source_url, "https://example.org/a.png");
    assert!(store.path(&id).exists());
}

#[test]
fn persisting_the_same_source_again_replaces_the_row_and_the_title() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let first = store.persist("https://example.org/x.png", &png(), "old", None).unwrap();
    let second = store.persist("https://example.org/x.png", &png(), "new", Some(1)).unwrap();
    assert_eq!(first, second);
    assert_eq!(store.lookup_source("https://example.org/x.png").unwrap().title, "new");
    let files = std::fs::read_dir(dir.path().join("images")).unwrap().count();
    assert_eq!(files, 1, "no temporary file is left behind");
}

#[test]
fn bytes_that_do_not_decode_are_stored_as_they_came() {
    assert!(to_jpeg(b"not an image", 90).is_none());
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let id = store.persist("https://example.org/odd", b"not an image", "", None).unwrap();
    assert_eq!(std::fs::read(store.path(&id)).unwrap(), b"not an image");
    assert_eq!(store.lookup_source("https://example.org/odd").unwrap().title, "");
}

#[test]
fn only_sixteen_lowercase_hex_digits_are_an_id() {
    assert!(valid_id(&file_id("https://example.org/a.png")));
    assert!(valid_id("0123456789abcdef"));
    for bad in ["", "0123456789abcde", "0123456789abcdef0", "0123456789ABCDEF", "0123456789abcdeg", "../../etc/passwd", "0123456789abcde\n"] {
        assert!(!valid_id(bad), "{bad:?}");
    }
}

#[test]
fn a_response_is_framed_with_its_reason_length_and_optional_cache_header() {
    let render = |status, cache| {
        let mut out = Vec::new();
        let r = Response { status, content_type: "image/jpeg", body: vec![1, 2, 3], cache_control: cache };
        write_response(&mut out, &r).unwrap();
        out
    };
    for (status, reason) in [(200, "OK"), (403, "Forbidden"), (431, "Request Header Fields Too Large"), (503, "Service Unavailable"), (418, "Unknown")] {
        let text = String::from_utf8_lossy(&render(status, None)).into_owned();
        assert!(text.starts_with(&format!("HTTP/1.1 {status} {reason}\r\n")), "{text}");
        assert!(text.contains("Content-Length: 3\r\n") && !text.contains("Cache-Control"));
    }
    let with = render(200, Some("max-age=60"));
    assert!(String::from_utf8_lossy(&with).contains("Cache-Control: max-age=60\r\n\r\n"));
    assert!(with.ends_with(&[1, 2, 3]));
}

#[test]
fn the_air_gap_is_off_only_for_a_successful_well_formed_off() {
    assert_eq!(parse_level(Some(r#"{"level":"off"}"#), true), "off");
    assert_eq!(parse_level(Some(r#"{"level":"off"}"#), false), "on");
    assert_eq!(parse_level(None, true), "on");
    for bad in ["", "off", "{}", r#"{"level":"OFF"}"#, r#"{"level":0}"#, r#"{"level":"on"}"#] {
        assert_eq!(parse_level(Some(bad), true), "on", "{bad:?}");
    }
}
