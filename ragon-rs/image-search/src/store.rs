//! The store: image files on disk and their metadata in SQLite, laid out as the Linux service lays
//! them out (`<data>/images/<id>.jpg`, `<data>/db.sqlite`, table `images`), so `ragon web` and the
//! desktop app serve the same files and a store moves between platforms unchanged. An image's id is
//! the first 16 hex digits of its source URL's SHA-256.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

pub const GC_MAX_AGE_SECONDS: f64 = 7.0 * 24.0 * 3600.0;
pub const GC_MAX_VOLUME_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const JPEG_QUALITY: u8 = 90;
// A different process can be writing to the same cache, outside this Store's mutex.
const TEMP_WRITE_GRACE_SECONDS: f64 = 3600.0;

/// A stored image found by its source URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cached {
    pub file_id: String,
    pub title: String,
}

/// A stored image's metadata, found by its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meta {
    pub source_url: String,
    pub title: String,
}

pub struct Store {
    images_dir: PathBuf,
    db: Mutex<Connection>,
}

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// The id of an image from its source URL.
pub fn file_id(source_url: &str) -> String {
    let digest = Sha256::digest(source_url.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Whether `id` is an image id: 16 lowercase hex digits, nothing else.
pub fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_image_temporary(name: &str) -> bool {
    let Some((id, writer)) = name.split_once(".jpg.") else {
        return false;
    };
    let Some((pid, thread)) = writer.split_once(".ThreadId(") else {
        return false;
    };
    valid_id(id)
        && pid.parse::<u32>().is_ok()
        && thread.strip_suffix(").tmp").is_some_and(|id| id.parse::<u64>().is_ok())
}

/// Re-encodes an image as a JPEG (which also strips anything that is not the picture); the
/// original bytes when it does not decode.
pub fn to_jpeg(payload: &[u8], quality: u8) -> Option<Vec<u8>> {
    let decoded = image::load_from_memory(payload).ok()?.to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(&decoded).ok()?;
    Some(out)
}

impl Store {
    /// Opens the store under `data_dir`, creating it.
    pub fn open(data_dir: &Path) -> std::io::Result<Store> {
        let images_dir = data_dir.join("images");
        std::fs::create_dir_all(&images_dir)?;
        let db = Connection::open(data_dir.join("db.sqlite")).map_err(std::io::Error::other)?;
        db.execute(
            "CREATE TABLE IF NOT EXISTS images (file_id TEXT PRIMARY KEY, source_url TEXT UNIQUE, \
             phash INTEGER, title TEXT, created REAL)",
            [],
        )
        .map_err(std::io::Error::other)?;
        Ok(Store { images_dir, db: Mutex::new(db) })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Where an image's file is.
    pub fn path(&self, file_id: &str) -> PathBuf {
        self.images_dir.join(format!("{file_id}.jpg"))
    }

    /// A stored image by source URL; a row whose file is gone or empty is purged and counts as
    /// absent.
    pub fn lookup_source(&self, source_url: &str) -> Option<Cached> {
        let row: Option<(String, Option<String>)> = self
            .db()
            .query_row("SELECT file_id, title FROM images WHERE source_url=?1", params![source_url], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .ok()
            .flatten();
        let (file_id, title) = row?;
        if !std::fs::metadata(self.path(&file_id)).is_ok_and(|m| m.len() > 0) {
            let _ = self.db().execute("DELETE FROM images WHERE file_id=?1", params![file_id]);
            return None;
        }
        Some(Cached { file_id, title: title.unwrap_or_default() })
    }

    /// A stored image's metadata by id.
    pub fn lookup_id(&self, file_id: &str) -> Option<Meta> {
        self.db()
            .query_row("SELECT source_url, title FROM images WHERE file_id=?1", params![file_id], |r| {
                Ok(Meta { source_url: r.get(0)?, title: r.get::<_, Option<String>>(1)?.unwrap_or_default() })
            })
            .optional()
            .ok()
            .flatten()
    }

    /// Writes an image (re-encoded as a JPEG when it decodes) and records it; returns its id. The
    /// file replaces any old one in one step, so a reader never gets half an image. The hash is
    /// stored as SQLite's signed 64-bit integer (two's complement): the Linux service hands Python's
    /// unsigned value to sqlite3, which refuses any hash with the top bit set.
    pub fn persist(&self, source_url: &str, payload: &[u8], title: &str, phash: Option<u64>) -> std::io::Result<String> {
        let bytes = to_jpeg(payload, JPEG_QUALITY).unwrap_or_else(|| payload.to_vec());
        self.persist_bytes(source_url, &bytes, title, phash)
    }

    /// Stores a new search result only if its full payload decodes.
    pub(crate) fn persist_image(&self, source_url: &str, payload: &[u8], title: &str, phash: Option<u64>) -> std::io::Result<String> {
        let bytes = to_jpeg(payload, JPEG_QUALITY)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "full image cannot be decoded"))?;
        self.persist_bytes(source_url, &bytes, title, phash)
    }

    fn persist_bytes(&self, source_url: &str, bytes: &[u8], title: &str, phash: Option<u64>) -> std::io::Result<String> {
        let id = file_id(source_url);
        let target = self.path(&id);
        let temporary = target.with_file_name(format!("{id}.jpg.{}.{:?}.tmp", std::process::id(), std::thread::current().id()));
        // The collector must not see the renamed file before its row is recorded.
        let db = self.db();
        // Flushed before the row is recorded: a power loss must not leave a row for an empty file.
        let written = std::fs::File::create(&temporary)
            .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
            .and_then(|()| std::fs::rename(&temporary, &target));
        let _ = std::fs::remove_file(&temporary);
        written?;
        // The new name too; Windows cannot open a folder this way, and some filesystems refuse.
        #[cfg(unix)]
        let _ = std::fs::File::open(&self.images_dir).and_then(|folder| folder.sync_all());
        db.execute(
                "INSERT OR REPLACE INTO images (file_id, source_url, phash, title, created) VALUES (?1,?2,?3,?4,?5)",
                params![id, source_url, phash.map(|h| h as i64), title, now()],
            )
            .map_err(std::io::Error::other)?;
        Ok(id)
    }

    /// Deletes images older than `max_age`, then the oldest until the files fit `max_bytes`;
    /// returns how many went.
    pub fn collect_garbage(&self, now: f64, max_age: f64, max_bytes: u64) -> usize {
        let db = self.db();
        let rows = (|| {
            let mut statement = db.prepare("SELECT file_id, created FROM images ORDER BY created ASC")?;
            statement
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<f64>>(1)?.unwrap_or(0.0))))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })();
        let Ok(rows) = rows else { return 0 };
        let known: HashSet<_> = rows.iter().map(|(id, _)| id.as_str()).collect();
        let orphans = std::fs::read_dir(&self.images_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let name = name.to_str()?;
                let id = if let Some(id) = name.strip_suffix(".jpg") {
                    if !valid_id(id) || known.contains(id) {
                        return None;
                    }
                    Some(id.to_owned())
                } else {
                    if !is_image_temporary(name) {
                        return None;
                    }
                    None
                };
                let metadata = entry.metadata().ok()?;
                if !metadata.is_file() {
                    return None;
                }
                let created = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs_f64();
                Some((entry.path(), id, created, metadata.len()))
            })
            .collect::<Vec<_>>();
        let mut files: Vec<_> = rows
            .into_iter()
            .map(|(id, created)| {
                let path = self.path(&id);
                let size = std::fs::symlink_metadata(&path).map_or(0, |m| m.len());
                (path, Some(id), created, size)
            })
            .chain(orphans)
            .collect();
        files.sort_by(|a, b| a.2.total_cmp(&b.2));

        let mut total: u64 = files.iter().map(|(_, _, _, size)| size).sum();
        let mut removed = 0;
        for (path, id, created, size) in files {
            let age = now - created;
            if id.is_none() && age < TEMP_WRITE_GRACE_SECONDS {
                continue;
            }
            if age > max_age || total > max_bytes {
                let deleted = match id {
                    Some(id) => self.delete(&db, &id),
                    None => std::fs::remove_file(path).is_ok(),
                };
                if deleted {
                    total -= size;
                    removed += 1;
                }
            }
        }
        removed
    }

    fn delete(&self, db: &Connection, file_id: &str) -> bool {
        match std::fs::remove_file(self.path(file_id)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
        let _ = db.execute("DELETE FROM images WHERE file_id=?1", params![file_id]);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png() -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4, 4).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_file_without_a_row_is_collected() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let orphan = "https://example.test/orphan.png";
        store.db().execute_batch(
            "CREATE TRIGGER reject_insert BEFORE INSERT ON images BEGIN SELECT RAISE(FAIL, 'fixture'); END;",
        ).unwrap();
        assert!(store.persist(orphan, &png(), "orphan", None).is_err());
        let orphan_path = store.path(&file_id(orphan));
        assert!(store.lookup_source(orphan).is_none());
        assert_eq!(store.collect_garbage(now() + 100.0, 60.0, u64::MAX), 1);
        assert!(!orphan_path.exists());

        store.db().execute_batch("DROP TRIGGER reject_insert").unwrap();
        let id = store.persist("https://example.test/retry.png", &png(), "retry", None).unwrap();
        let path = store.path(&id);
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_eq!(store.collect_garbage(now() + 100.0, 60.0, 0), 0);
        assert!(store.lookup_id(&id).is_some());
        std::fs::remove_dir(&path).unwrap();
        assert_eq!(store.collect_garbage(now() + 100.0, 60.0, 0), 1);
        assert!(store.lookup_id(&id).is_none());
    }

    #[test]
    fn an_old_temporary_file_is_collected() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let id = store.persist("https://example.test/image.png", &png(), "", None).unwrap();
        let stale = store.images_dir.join(format!("{id}.jpg.123.ThreadId(4).tmp"));
        let fresh = store.images_dir.join(format!("{id}.jpg.123.ThreadId(5).tmp"));
        let unrelated = store.images_dir.join(format!("{id}.jpg.notes.tmp"));
        for path in [&stale, &fresh, &unrelated] {
            std::fs::write(path, b"partial image").unwrap();
        }
        let time = SystemTime::now();
        std::fs::File::options().write(true).open(&stale).unwrap()
            .set_modified(time - std::time::Duration::from_secs(86_400)).unwrap();
        let cap = std::fs::metadata(store.path(&id)).unwrap().len() + 13;
        let removed = store.collect_garbage(now(), GC_MAX_AGE_SECONDS, cap);
        assert!(fresh.is_file());
        assert!(unrelated.is_file());
        assert!(store.lookup_id(&id).is_some());
        assert!(!stale.exists(), "stale image temporary file survived the disk cap (bug #7045)");
        assert_eq!(removed, 1);
    }

    #[test]
    fn the_id_is_the_source_urls_sha256_prefix() {
        // Python: hashlib.sha256(b"https://example.test/a.jpg").hexdigest()[:16]
        assert_eq!(file_id("https://example.test/a.jpg"), file_id("https://example.test/a.jpg"));
        assert!(valid_id(&file_id("x")));
        assert_eq!(file_id(""), "e3b0c44298fc1c14");
        assert!(!valid_id("0123456789ABCDEF") && !valid_id("0123") && valid_id("0123456789abcdef"));
    }

    #[test]
    fn a_persisted_image_is_a_jpeg_found_by_source_and_id_even_with_the_top_hash_bit() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let id = store.persist("https://example.test/a.png", &png(), "a title", Some(u64::MAX - 1)).unwrap();
        assert!(std::fs::read(store.path(&id)).unwrap().starts_with(b"\xff\xd8\xff"));
        assert_eq!(store.lookup_source("https://example.test/a.png"), Some(Cached { file_id: id.clone(), title: "a title".into() }));
        assert_eq!(store.lookup_id(&id).unwrap().source_url, "https://example.test/a.png");
        assert_eq!(dir.path().join("images").join(format!("{id}.jpg")), store.path(&id));
    }

    #[test]
    fn a_row_without_its_file_is_purged() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let id = store.persist("https://example.test/b.png", &png(), "", None).unwrap();
        std::fs::remove_file(store.path(&id)).unwrap();
        assert_eq!(store.lookup_source("https://example.test/b.png"), None);
        assert_eq!(store.lookup_id(&id), None);
    }

    #[test]
    fn an_empty_file_counts_as_absent() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let source = "https://example.test/empty.png";
        let id = store.persist(source, &png(), "", None).unwrap();
        std::fs::File::create(store.path(&id)).unwrap();
        assert_eq!(store.lookup_source(source), None);
        assert_eq!(store.lookup_id(&id), None);
    }

    #[test]
    fn garbage_collection_drops_the_old_then_the_oldest_over_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let ids: Vec<String> = (0..3).map(|i| store.persist(&format!("https://e.test/{i}"), &png(), "", None).unwrap()).collect();
        let t = now();
        assert_eq!(store.collect_garbage(t, GC_MAX_AGE_SECONDS, GC_MAX_VOLUME_BYTES), 0);
        let one = std::fs::metadata(store.path(&ids[0])).unwrap().len();
        assert_eq!(store.collect_garbage(t, GC_MAX_AGE_SECONDS, one * 2), 1);
        assert_eq!(store.collect_garbage(t + GC_MAX_AGE_SECONDS + 1.0, GC_MAX_AGE_SECONDS, GC_MAX_VOLUME_BYTES), 2);
    }
}
