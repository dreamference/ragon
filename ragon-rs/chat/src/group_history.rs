//! Durable GR-1 notice claims. A unique key arbitrates concurrent bridges and makes lookups
//! independent of the number of earlier notices. Commit the claim before returning it to the hub.
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use serde::de::{DeserializeSeed, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};

const INSERT: &str = "INSERT INTO told(chat) VALUES (?) ON CONFLICT(chat) DO NOTHING";
pub(super) const MAX_CHAT_BYTES: usize = 512;

fn existing_file(path: &Path) -> io::Result<Option<File>> {
    let entry = match std::fs::symlink_metadata(path) {
        Ok(entry) => entry,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let metadata = if entry.is_symlink() { std::fs::metadata(path)? } else { entry };
    if !metadata.is_file() {
        return Err(io::Error::other("expected regular group state file"));
    }
    File::open(path).map(Some)
}

/// With no chat, finish migrating before an admin save replaces the old groups.json.
pub(super) fn record(dir: &Path, chat: Option<&str>) -> io::Result<bool> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("groups-told.sqlite");
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(&path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let mut db = Connection::open_with_flags(path, flags).map_err(io::Error::other)?;
    let mut tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(io::Error::other)?;
    let version = |tx: &rusqlite::Transaction<'_>| {
        tx.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).map_err(io::Error::other)
    };
    if version(&tx)? == 0 {
        tx.execute_batch("CREATE TABLE told(chat TEXT PRIMARY KEY NOT NULL) WITHOUT ROWID").map_err(io::Error::other)?;
        let inline_history = import(dir, &tx)?;
        if inline_history {
            // Commit the IDs before removing their legacy copy. Another opener or a restart can
            // finish compaction; the write lock serializes it before any upgraded admin save.
            tx.execute_batch("PRAGMA user_version = 1").map_err(io::Error::other)?;
            tx.commit().map_err(io::Error::other)?;
            tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(io::Error::other)?;
        } else {
            tx.execute_batch("PRAGMA user_version = 2").map_err(io::Error::other)?;
        }
    }
    match version(&tx)? {
        1 => {
            compact_config(dir)?;
            tx.execute_batch("PRAGMA user_version = 2").map_err(io::Error::other)?;
        }
        2 => {}
        _ => return Err(io::Error::other("unsupported group history version")),
    }
    let mut inserted = false;
    if let Some(chat) = chat {
        inserted = tx.execute(INSERT, [chat]).map_err(io::Error::other)? == 1;
    }
    tx.commit().map_err(io::Error::other)?;
    Ok(inserted)
}

fn import(dir: &Path, db: &Connection) -> io::Result<bool> {
    let mut insert = db.prepare(INSERT).map_err(io::Error::other)?;
    let mut inline_history = false;
    if let Some(config) = existing_policy(dir)? {
        let mut json = serde_json::Deserializer::from_reader(BufReader::new(config));
        json.deserialize_map(&mut Legacy { insert: &mut insert, inline_history: &mut inline_history })?;
        json.end()?;
    }
    if let Some(log) = existing_file(&dir.join("groups-told.log"))? {
        let mut reader = BufReader::new(log);
        // The old writer encoded at most 512 UTF-8 bytes as a JSON string and added a newline.
        let max_record = 6 * MAX_CHAT_BYTES + 3;
        let mut line = Vec::new();
        loop {
            line.clear();
            if reader.by_ref().take(max_record as u64 + 1).read_until(b'\n', &mut line)? == 0 {
                break;
            }
            if line.len() > max_record || !line.ends_with(b"\n") {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid group history record"));
            }
            let chat: String = serde_json::from_slice(&line)?;
            insert.execute([chat]).map_err(io::Error::other)?;
        }
    }
    Ok(inline_history)
}

// Preserve other config fields. Streaming past the told array avoids retaining it during the
// rewrite. An interrupted replacement leaves a complete config available for the retry.
fn compact_config(dir: &Path) -> io::Result<()> {
    #[derive(serde::Deserialize)]
    struct Config {
        #[serde(default, rename = "told")]
        _told: IgnoredAny,
        #[serde(flatten)]
        fields: serde_json::Map<String, serde_json::Value>,
    }
    let _lock = policy_lock(dir)?;
    let config: Config = serde_json::from_reader(BufReader::new(open_policy(dir)?))?;
    replace_config(dir, |out| Ok(serde_json::to_writer_pretty(out, &config.fields)?))
}

fn open_regular(dir: &Path, name: &str, lock: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(lock).create(lock);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(dir.join(name))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected regular group state file"));
    }
    Ok(file)
}

fn open_policy(dir: &Path) -> io::Result<File> {
    open_regular(dir, "groups.json", false)
}

pub(super) fn existing_policy(dir: &Path) -> io::Result<Option<File>> {
    match open_policy(dir) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn policy_lock(dir: &Path) -> io::Result<File> {
    std::fs::create_dir_all(dir)?;
    let lock = open_regular(dir, "groups-policy.lock", true)?;
    lock.lock()?;
    Ok(lock)
}

pub(super) fn replace_config(dir: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let mut replacement = tempfile::NamedTempFile::new_in(dir)?;
    write(replacement.as_file_mut())?;
    replacement.as_file().sync_all()?;
    replacement.persist(dir.join("groups.json"))?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

// The caller holds the policy lock and has validated the document. On a failed migration, splice
// only the allowed value. Even malformed or very large history stays verbatim for recovery.
pub(super) fn replace_legacy_allowed(
    dir: &Path, out: &mut File, allowed: &serde_json::Map<String, serde_json::Value>,
) -> io::Result<()> {
    let mut input = BufReader::new(open_policy(dir)?);
    let next_delimiter = |input: &mut BufReader<File>| -> io::Result<u8> {
        loop {
            let mut byte = [0];
            input.read_exact(&mut byte)?;
            if !byte[0].is_ascii_whitespace() {
                return Ok(byte[0]);
            }
        }
    };
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "expected allowed group policy");
    // StreamDeserializer counts the value itself, excluding any lookahead on the next token.
    let skip_value = |input: &mut BufReader<File>| -> io::Result<std::ops::Range<u64>> {
        let start = input.stream_position()?;
        let mut values = serde_json::Deserializer::from_reader(&mut *input).into_iter::<IgnoredAny>();
        values.next().ok_or_else(invalid)??;
        let end = start + values.byte_offset() as u64;
        input.seek(SeekFrom::Start(end))?;
        Ok(start..end)
    };
    let mut delimiter = next_delimiter(&mut input)?;
    while matches!(delimiter, b'{' | b',') {
        if next_delimiter(&mut input)? != b'"' {
            return Err(invalid());
        }
        input.seek_relative(-1)?;
        let key = skip_value(&mut input)?;
        // Seven ASCII characters, even as JSON Unicode escapes, occupy at most 44 bytes.
        let key_len = key.end - key.start;
        let is_allowed = if key_len <= 44 {
            input.seek(SeekFrom::Start(key.start))?;
            serde_json::from_reader::<_, String>((&mut input).take(key_len))? == "allowed"
        } else {
            false
        };
        if next_delimiter(&mut input)? != b':' {
            return Err(invalid());
        }
        let value = skip_value(&mut input)?;
        if is_allowed {
            input.rewind()?;
            io::copy(&mut (&mut input).take(value.start), out)?;
            serde_json::to_writer(&mut *out, allowed)?;
            input.seek(SeekFrom::Start(value.end))?;
            io::copy(&mut input, out)?;
            return Ok(());
        }
        delimiter = next_delimiter(&mut input)?;
    }
    Err(invalid())
}

// The pre-cache groups.json can contain more than 256 told IDs. Read each ID directly into the
// transaction. IgnoredAny also skips the rest of the configuration without building a JSON tree.
struct Legacy<'a, 'db> {
    insert: &'a mut rusqlite::Statement<'db>,
    inline_history: &'a mut bool,
}

impl<'de> Visitor<'de> for &mut Legacy<'_, '_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("group configuration with a told list")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        while let Some(key) = map.next_key::<String>()? {
            if key == "told" {
                *self.inline_history = true;
                map.next_value_seed(&mut *self)?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<(), S::Error> {
        while let Some(chat) = seq.next_element::<String>()? {
            self.insert.execute([chat]).map_err(S::Error::custom)?;
        }
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for &mut Legacy<'_, '_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_seq(self)
    }
}
