//! The store's garbage collector at its edges: a row without a date counts as oldest, a missing
//! file is survived, and a volume cap of zero empties the store.

use ragon_image_search::store::{file_id, now, Store};

fn png(shade: u8) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let picture = image::RgbImage::from_pixel(4, 4, image::Rgb([shade, shade, shade]));
    image::DynamicImage::ImageRgb8(picture).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[test]
fn the_garbage_collector_counts_a_row_without_a_date_as_oldest_and_survives_a_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let dated = store.persist("https://e.test/1", &png(1), "", None).unwrap();
    let undated = store.persist("https://e.test/2", &png(2), "", None).unwrap();
    let db = rusqlite::Connection::open(dir.path().join("db.sqlite")).unwrap();
    db.execute("UPDATE images SET created=NULL WHERE file_id=?1", [&undated]).unwrap();
    drop(db);
    std::fs::remove_file(store.path(&dated)).unwrap();
    // The undated row is far older than any limit; the dated one has no file (size 0) and stays.
    assert_eq!(store.collect_garbage(now(), 3600.0, u64::MAX), 1);
    assert_eq!(store.lookup_id(&undated), None);
    assert!(!store.path(&undated).exists());
    assert!(store.lookup_id(&dated).is_some());
}

#[test]
fn a_volume_cap_of_zero_empties_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    for i in 0..3 {
        store.persist(&format!("https://e.test/{i}"), &png(i), "", None).unwrap();
    }
    assert_eq!(store.collect_garbage(now(), 3600.0, 0), 3);
    assert_eq!(std::fs::read_dir(dir.path().join("images")).unwrap().count(), 0);
}
