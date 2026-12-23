//! The store and the hash helpers where the unit tests stop: ids, a store reopened after a restart,
//! replacing an image, a hash with the top bit set as the signed integer the Linux database holds,
//! a payload that is not a picture, and the Hamming distance.

use std::io::Cursor;

use ragon_image_search::phash::{hamming, phash_bytes};
use ragon_image_search::store::{file_id, to_jpeg, valid_id, Store};

fn png(shade: u8) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(8, 8, image::Rgb([shade, 10, 200]));
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[test]
fn an_id_is_sixteen_lowercase_hex_digits_and_nothing_else() {
    assert!(valid_id(&file_id("https://example.org/a.png")));
    assert!(valid_id("0123456789abcdef"));
    for bad in ["", "0123456789abcde", "0123456789abcdef0", "0123456789ABCDEF", "0123456789abcdeg", "../../etc/passw", "0123456789abcde\n"] {
        assert!(!valid_id(bad), "{bad:?} must not be an id");
    }
}

#[test]
fn a_store_reopened_after_a_restart_keeps_its_images() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let store = Store::open(dir.path()).unwrap();
        store.persist("https://example.org/a.png", &png(30), "A title", None).unwrap()
    };
    let store = Store::open(dir.path()).unwrap();
    let cached = store.lookup_source("https://example.org/a.png").expect("kept across the restart");
    assert_eq!(cached.file_id, id);
    assert_eq!(cached.title, "A title");
    let meta = store.lookup_id(&id).unwrap();
    assert_eq!((meta.source_url.as_str(), meta.title.as_str()), ("https://example.org/a.png", "A title"));
    assert!(store.path(&id).exists());
    assert!(store.lookup_id("ffffffffffffffff").is_none());
    assert!(store.lookup_source("https://example.org/other.png").is_none());
}

#[test]
fn persisting_the_same_source_again_replaces_the_file_and_the_title_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let first = store.persist("https://example.org/a.png", &png(30), "old", None).unwrap();
    let before = std::fs::read(store.path(&first)).unwrap();
    let second = store.persist("https://example.org/a.png", &png(220), "new", None).unwrap();
    assert_eq!(first, second);
    assert_ne!(before, std::fs::read(store.path(&second)).unwrap());
    assert_eq!(store.lookup_source("https://example.org/a.png").unwrap().title, "new");
    let leftovers: Vec<_> = std::fs::read_dir(dir.path().join("images"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(leftovers, vec![format!("{first}.jpg")], "no temporary file is left behind");
}

#[test]
fn a_hash_with_the_top_bit_is_stored_as_the_signed_integer() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let hash = 0xF000_0000_0000_0001u64;
    let id = store.persist("https://example.org/h.png", &png(90), "", Some(hash)).unwrap();
    let none = store.persist("https://example.org/n.png", &png(91), "", None).unwrap();
    let db = rusqlite::Connection::open(dir.path().join("db.sqlite")).unwrap();
    let stored: i64 = db.query_row("SELECT phash FROM images WHERE file_id=?1", [&id], |r| r.get(0)).unwrap();
    assert_eq!(stored as u64, hash);
    assert!(stored < 0);
    let missing: Option<i64> = db.query_row("SELECT phash FROM images WHERE file_id=?1", [&none], |r| r.get(0)).unwrap();
    assert_eq!(missing, None);
}

#[test]
fn bytes_that_are_not_a_picture_are_kept_as_they_are() {
    assert!(to_jpeg(b"not an image", 90).is_none());
    assert!(phash_bytes(b"not an image").is_none());
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let id = store.persist("https://example.org/x", b"not an image", "t", None).unwrap();
    assert_eq!(std::fs::read(store.path(&id)).unwrap(), b"not an image");
    let jpeg = to_jpeg(&png(5), 90).unwrap();
    assert_eq!(&jpeg[..2], &[0xFF, 0xD8], "a picture is re-encoded as a JPEG");
}

#[test]
fn the_hamming_distance_counts_differing_bits() {
    assert_eq!(hamming(0, 0), 0);
    assert_eq!(hamming(u64::MAX, 0), 64);
    assert_eq!(hamming(0b1010, 0b0110), 2);
    assert_eq!(hamming(1 << 63, 1), 2);
    assert_eq!(hamming(0xDEAD_BEEF, 0xDEAD_BEEF), 0);
}
