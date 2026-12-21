//! Store behaviour the unit tests leave out: state across a restart, re-persisting a source,
//! bytes that do not decode, and the edges of garbage collection.

use ragon_image_search::store::{file_id, now, to_jpeg, Store, GC_MAX_AGE_SECONDS, GC_MAX_VOLUME_BYTES};

fn png(shade: u8) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let mut picture = image::RgbImage::new(8, 8);
    for pixel in picture.pixels_mut() {
        *pixel = image::Rgb([shade, shade, shade]);
    }
    image::DynamicImage::ImageRgb8(picture).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[test]
fn a_reopened_store_still_finds_what_an_earlier_run_persisted() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let store = Store::open(dir.path()).unwrap();
        store.persist("https://example.test/r.png", &png(10), "kept", Some(u64::MAX)).unwrap()
    };
    let again = Store::open(dir.path()).unwrap();
    let cached = again.lookup_source("https://example.test/r.png").expect("row survives the restart");
    assert_eq!((cached.file_id.as_str(), cached.title.as_str()), (id.as_str(), "kept"));
    assert_eq!(again.lookup_id(&id).unwrap().source_url, "https://example.test/r.png");
    // Opening an existing store keeps its table (CREATE IF NOT EXISTS) and takes new rows.
    assert!(again.persist("https://example.test/s.png", &png(20), "", None).is_ok());
}

#[test]
fn persisting_a_source_again_replaces_its_file_and_title_under_the_same_id() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let url = "https://example.test/same.png";
    let first = store.persist(url, &png(0), "old", None).unwrap();
    let before = std::fs::read(store.path(&first)).unwrap();
    let second = store.persist(url, &png(255), "new", None).unwrap();
    assert_eq!(first, second);
    assert_eq!(second, file_id(url));
    assert_ne!(before, std::fs::read(store.path(&second)).unwrap());
    assert_eq!(store.lookup_source(url).unwrap().title, "new");
    // No temporary file is left beside the image.
    let leftovers: Vec<_> = std::fs::read_dir(dir.path().join("images"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn bytes_that_do_not_decode_are_stored_as_they_came() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert!(to_jpeg(b"not an image", 80).is_none());
    assert!(to_jpeg(b"", 80).is_none());
    let id = store.persist("https://example.test/raw", b"not an image", "raw", None).unwrap();
    assert_eq!(std::fs::read(store.path(&id)).unwrap(), b"not an image");
    assert!(store.lookup_source("https://example.test/raw").is_some());
}

#[test]
fn a_lookup_of_an_unknown_source_or_id_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert!(store.lookup_source("https://example.test/none").is_none());
    assert!(store.lookup_id("0123456789abcdef").is_none());
}

#[test]
fn garbage_collection_keeps_an_image_exactly_as_old_as_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let id = store.persist("https://example.test/edge", &png(5), "", None).unwrap();
    let t = now();
    // The comparison is strictly "older than": one second inside the limit stays.
    assert_eq!(store.collect_garbage(t + GC_MAX_AGE_SECONDS - 1.0, GC_MAX_AGE_SECONDS, GC_MAX_VOLUME_BYTES), 0);
    assert!(store.path(&id).exists());
    assert_eq!(store.collect_garbage(t + GC_MAX_AGE_SECONDS + 5.0, GC_MAX_AGE_SECONDS, GC_MAX_VOLUME_BYTES), 1);
    assert!(!store.path(&id).exists());
    assert!(store.lookup_id(&id).is_none());
}

#[test]
fn a_zero_byte_cap_removes_everything_and_an_empty_store_removes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.collect_garbage(now(), GC_MAX_AGE_SECONDS, 0), 0);
    let ids: Vec<String> = (0..3).map(|i| store.persist(&format!("https://e.test/z{i}"), &png(i as u8 * 40), "", None).unwrap()).collect();
    assert_eq!(store.collect_garbage(now(), GC_MAX_AGE_SECONDS, 0), 3);
    assert!(ids.iter().all(|id| !store.path(id).exists() && store.lookup_id(id).is_none()));
}

#[test]
fn garbage_collection_keeps_an_image_at_exactly_the_age_limit_and_removes_it_just_past() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let id = store.persist("https://example.test/exact", &png(7), "", None).unwrap();
    // Seed an exact creation time so the comparison has no clock or rounding noise.
    let created = 1_000_000.0_f64;
    rusqlite::Connection::open(dir.path().join("db.sqlite"))
        .unwrap()
        .execute("UPDATE images SET created = ?1 WHERE file_id = ?2", rusqlite::params![created, id])
        .unwrap();
    // Age equal to the limit: "older than" is strict, so the image stays.
    assert_eq!(store.collect_garbage(created + GC_MAX_AGE_SECONDS, GC_MAX_AGE_SECONDS, GC_MAX_VOLUME_BYTES), 0);
    assert!(store.path(&id).exists());
    assert!(store.lookup_id(&id).is_some());
    // A hair past the limit it goes.
    assert_eq!(store.collect_garbage(created + GC_MAX_AGE_SECONDS + 0.5, GC_MAX_AGE_SECONDS, GC_MAX_VOLUME_BYTES), 1);
    assert!(!store.path(&id).exists());
    assert!(store.lookup_id(&id).is_none());
}
