//! `GET /api/admin/v1/nodes/{nodeId}/message-log`: the 30-day message log of the messenger bridges (KAKAO_WECHAT KW-6)
//! for the primary's admins, behind `[features] message_log` (off by default).
//!
//! The log is `chat/message-log.jsonl` (the bridge process appends one JSON line per record). A page
//! is read by byte offset: `after` is where to start (the `next` of the page before; 0 for the first),
//! `limit` the maximum records (`1..=MAX_PAGE`, default `DEFAULT_PAGE`). The file is streamed line by
//! line through [`read_bounded_line`], never loaded whole: lines over [`MAX_LINE_BYTES`] are consumed
//! and dropped without holding memory, and records older than 30 days are never returned, whether or
//! not the daily purge ran. Only `ErrorKind::NotFound` means the log has not been created yet
//! (`enabled: false`); any other read, permission, link or directory error fails closed.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

pub const NAME: &str = "message-log.jsonl";
const STAGE: &str = "message-log.jsonl.purge";

/// How long a record is kept (KW-6); the same number as the writer's `msglog::KEEP_SECS`.
pub const KEEP_SECS: u64 = 30 * 24 * 3600;
pub const DEFAULT_PAGE: usize = 100;
pub const MAX_PAGE: usize = 200;
/// The most bytes one encoded record may take; a longer line is discarded as it is read, never held.
pub const MAX_LINE_BYTES: usize = 64 * 1024;
/// Maximum file bytes scanned for one page, including expired and malformed lines.
const SCAN_BYTES: u64 = 2 * 1024 * 1024;

pub const ID_BYTES: usize = 1024;
pub const TEXT_CHARS: usize = 8_000;

/// Whether `[features] message_log = true` is set in `config` (off by default).
pub fn switch_on(config: &Path) -> bool {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let Ok(file) = options.open(config) else { return false };
    let Ok(meta) = file.metadata() else { return false };
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return false;
    }
    let mut bytes = Vec::new();
    if file.take(1024 * 1024 + 1).read_to_end(&mut bytes).is_err() || bytes.len() > 1024 * 1024 {
        return false;
    }
    String::from_utf8(bytes)
        .ok()
        .and_then(|text| text.trim_start_matches('\u{feff}').parse::<toml::Table>().ok())
        .and_then(|table| table.get("features")?.get("message_log")?.as_bool())
        .unwrap_or(false)
}

/// Whether `[features] message_log` is enabled for `server` (read live per request).
pub fn enabled_for(server: &crate::server::Server) -> bool {
    let path = server
        .config
        .user_config
        .clone()
        .unwrap_or_else(|| server.config.codex_home.join("config.toml"));
    switch_on(&path)
}

/// The bridge writes short field names on disk; the page uses the public field names.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct Record {
    #[serde(rename(deserialize = "t"))]
    pub time: u64,
    #[serde(rename(deserialize = "dir"))]
    pub direction: String,
    pub chat: String,
    pub sender: String,
    pub text: String,
}

impl Record {
    pub fn retained(line: &[u8], now: u64) -> Option<Self> {
        let row: Self = serde_json::from_slice(line).ok()?;
        (now.saturating_sub(row.time) <= KEEP_SECS
            && row.time <= 8_640_000_000_000
            && matches!(row.direction.as_str(), "in" | "out")
            && row.chat.len() <= ID_BYTES
            && row.sender.len() <= ID_BYTES
            && row.text.chars().count() <= TEXT_CHARS)
            .then_some(row)
    }
}

/// The folder the bridge of this node logs to: the supervised node's (`<node dir>/bridge-telegram`)
/// once a log is there, as `telegram_app::bot_in` finds its settings; else `<codex home>/chat`.
pub fn chat_dir(codex_home: &Path, node_dir: Option<&Path>) -> PathBuf {
    node_dir
        .map(|dir| dir.join("bridge-telegram"))
        .filter(|dir| path(dir).symlink_metadata().is_ok())
        .unwrap_or_else(|| codex_home.join("chat"))
}

/// The log file of a chat directory.
pub fn path(chat_dir: &Path) -> PathBuf {
    chat_dir.join(NAME)
}

/// Reads one line into `buf` (without the newline), holding at most [`MAX_LINE_BYTES`]: past that the
/// rest of the line is consumed and dropped. Returns `None` at the end of the file, `Some(false)` for
/// an oversized line (skip it), `Some(true)` for a line in `buf`.
pub fn read_bounded_line<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>) -> io::Result<Option<bool>> {
    Ok(read_bounded_line_counted(reader, buf)?.map(|(_, _, fits)| fits))
}

/// [`read_bounded_line`] for a purge: `(ended_with_newline, fits)`, `None` at the end of the file.
pub fn next_line<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>) -> io::Result<Option<(bool, bool)>> {
    Ok(read_bounded_line_counted(reader, buf)?.map(|(_, whole, fits)| (whole, fits)))
}

/// Like [`read_bounded_line`], also returning `(bytes_consumed, ended_with_newline, fits)`.
fn read_bounded_line_counted<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> io::Result<Option<(u64, bool, bool)>> {
    buf.clear();
    let mut consumed: u64 = 0;
    let mut oversized = false;
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(if consumed > 0 {
                Some((consumed, false, !oversized))
            } else {
                None
            });
        }
        let (take, done) = match chunk.iter().position(|&b| b == b'\n') {
            Some(i) => (i, true),
            None => (chunk.len(), false),
        };
        if !oversized {
            if buf.len() + take > MAX_LINE_BYTES {
                oversized = true;
                buf.clear();
            } else {
                buf.extend_from_slice(&chunk[..take]);
            }
        }
        let step = take + usize::from(done);
        reader.consume(step);
        consumed += step as u64;
        if done {
            return Ok(Some((consumed, true, !oversized)));
        }
    }
}

/// One page: `{ "enabled": <bool>, "records": [...], "next": <offset or null>, "keepDays": 30 }`.
pub fn page(chat_dir: &Path, now: u64, after: u64, limit: usize) -> io::Result<Value> {
    let (enabled, records, next) = records_state(chat_dir, now, after, limit)?;
    Ok(json!({ "enabled": enabled, "records": records, "next": next, "keepDays": 30 }))
}

pub fn records(chat_dir: &Path, now: u64, after: u64, limit: usize) -> io::Result<(Vec<Record>, Option<u64>)> {
    let (_, records, next) = records_state(chat_dir, now, after, limit)?;
    Ok((records, next))
}

fn records_state(
    chat_dir: &Path,
    now: u64,
    after: u64,
    limit: usize,
) -> io::Result<(bool, Vec<Record>, Option<u64>)> {
    let limit = limit.clamp(1, MAX_PAGE);
    let mut file = match LogDir::open(chat_dir).and_then(|dir| dir.read()) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok((false, Vec::new(), None)),
        Err(err) => return Err(err),
    };
    let length = file.metadata()?.len();
    let mut offset = after.min(length);
    if offset > 0 {
        file.seek(SeekFrom::Start(offset - 1))?;
        let mut previous = [0u8; 1];
        file.read_exact(&mut previous)?;
        let mut reader = BufReader::new(file.take(length - offset));
        if previous[0] != b'\n' {
            match read_bounded_line_counted(&mut reader, &mut Vec::new())? {
                Some((consumed, true, _)) => offset += consumed,
                _ => return Ok((true, Vec::new(), None)),
            }
        }
        return scan_from(reader, offset, length, limit, now);
    }
    file.seek(SeekFrom::Start(0))?;
    let reader = BufReader::new(file.take(length));
    scan_from(reader, 0, length, limit, now)
}

fn scan_from<R: BufRead>(
    mut reader: R,
    mut offset: u64,
    length: u64,
    limit: usize,
    now: u64,
) -> io::Result<(bool, Vec<Record>, Option<u64>)> {
    let start = offset;
    let mut records = Vec::new();
    let mut line = Vec::new();
    let mut next = None;
    while offset < length {
        if records.len() == limit || offset - start >= SCAN_BYTES - MAX_LINE_BYTES as u64 {
            next = Some(offset);
            break;
        }
        let Some((consumed, ended_with_newline, fits)) = read_bounded_line_counted(&mut reader, &mut line)? else {
            break;
        };
        if !ended_with_newline {
            // A write in flight (or an unfinished oversized tail at EOF): leave it out without failing.
            break;
        }
        offset += consumed;
        if fits && let Some(record) = Record::retained(&line, now) {
            records.push(record);
        }
    }
    Ok((true, records, next))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    ReadRole,
    Append,
    Create,
}

#[cfg(unix)]
fn current_euid() -> u32 {
    // SAFETY: `geteuid` takes no arguments and is always safe to call.
    unsafe { libc::geteuid() }
}

#[cfg(windows)]
fn windows_file_info(
    file: &File,
) -> io::Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let handle = file.as_raw_handle() as HANDLE;
    // SAFETY: POD struct for which all-zero is valid; handle is live for the call.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

/// Open the chat directory once. Rotation, cleanup and opens are relative to that directory.
pub struct LogDir {
    #[cfg(unix)]
    directory: File,
    #[cfg(windows)]
    _pinned_directory: File,
    #[cfg(windows)]
    path: PathBuf,
}

impl LogDir {
    pub fn open(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, open};
            use std::os::unix::fs::MetadataExt;
            let directory: File = open(
                path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )?
            .into();
            let meta = directory.metadata()?;
            if meta.uid() != current_euid() || meta.mode() & 0o022 != 0 {
                return Err(io::Error::other("untrusted chat directory"));
            }
            Ok(Self { directory })
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            let directory = File::options()
                .read(true)
                .share_mode(3)
                .custom_flags(0x02000000 | 0x00200000)
                .open(path)?;
            let meta = directory.metadata()?;
            if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("invalid chat directory"));
            }
            Ok(Self {
                _pinned_directory: directory,
                path: path.into(),
            })
        }
    }

    fn file(&self, name: &str, access: Access) -> io::Result<File> {
        #[cfg(unix)]
        let file: File = {
            use rustix::fs::{Mode, OFlags, openat};
            let flags = if access == Access::Create {
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY
            } else if access == Access::Append {
                OFlags::APPEND | OFlags::CREATE | OFlags::RDWR
            } else {
                OFlags::RDONLY
            };
            openat(
                &self.directory,
                name,
                flags | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::from_bits_truncate(0o600),
            )?
            .into()
        };
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            let exclusive = access == Access::Create;
            let append = access == Access::Append;
            File::options()
                .read(!exclusive)
                .append(append)
                .create(append)
                .write(exclusive)
                .create_new(exclusive)
                .custom_flags(0x00200000)
                .open(self.path.join(name))?
        };
        let meta = file.metadata()?;
        #[cfg(unix)]
        let safe = {
            use std::os::unix::fs::MetadataExt;
            meta.nlink() == 1
                && meta.uid() == current_euid()
                && meta.mode()
                    & (if access == Access::ReadRole {
                        0o022
                    } else {
                        0o077
                    })
                    == 0
        };
        #[cfg(windows)]
        let safe = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 == 0
            && windows_file_info(&file)?.nNumberOfLinks == 1;
        if !meta.is_file() || !safe {
            return Err(io::Error::other("invalid message log file"));
        }
        Ok(file)
    }

    /// Compare the opened object with its directory entry before rotating or cleaning it up.
    fn matches(&self, name: &str, file: &File) -> io::Result<bool> {
        #[cfg(unix)]
        {
            use rustix::fs::{AtFlags, statat};
            use std::os::unix::fs::MetadataExt;
            let current = statat(&self.directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
            let expected = file.metadata()?;
            Ok(current.st_dev as u64 == expected.dev() && current.st_ino as u64 == expected.ino())
        }
        #[cfg(windows)]
        {
            let current_file = self.file(name, Access::Read)?;
            let current = windows_file_info(&current_file)?;
            let expected = windows_file_info(file)?;
            Ok(current.dwVolumeSerialNumber == expected.dwVolumeSerialNumber
                && current.nFileIndexHigh == expected.nFileIndexHigh
                && current.nFileIndexLow == expected.nFileIndexLow)
        }
    }

    /// Role advertisements can be publicly readable. Only their owner can modify them.
    pub fn role_advertisement(config: &Path) -> io::Result<Vec<u8>> {
        const MAX: u64 = 64 * 1024;
        let file = Self::open(config)?.file("node-advertise.json", Access::ReadRole)?;
        let mut bytes = Vec::new();
        file.take(MAX + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX {
            return Err(io::Error::other("oversized role advertisement"));
        }
        Ok(bytes)
    }

    pub fn read(&self) -> io::Result<File> {
        self.file(NAME, Access::Read)
    }

    pub fn append(&self) -> io::Result<File> {
        self.file(NAME, Access::Append)
    }

    /// The lock names stay in place across log rotations. Dropping the handle releases its lock.
    pub fn writer(&self) -> io::Result<File> {
        let lock = self.file("message-log.writer.lock", Access::Append)?;
        lock.lock()?;
        Ok(lock)
    }

    pub fn purge_lock(&self) -> io::Result<PurgeGuard<'_>> {
        let lock = self.file("message-log.purge.lock", Access::Append)?;
        lock.try_lock().map_err(io::Error::from)?;
        Ok(PurgeGuard {
            dir: self,
            _lock: lock,
        })
    }

    fn remove_stage(&self, file: &File) -> io::Result<()> {
        if !self.matches(STAGE, file)? {
            return Err(io::Error::other("message log stage replaced"));
        }
        #[cfg(unix)]
        rustix::fs::unlinkat(&self.directory, STAGE, rustix::fs::AtFlags::empty())?;
        #[cfg(windows)]
        std::fs::remove_file(self.path.join(STAGE))?;
        Ok(())
    }
}

pub struct PurgeGuard<'a> {
    dir: &'a LogDir,
    _lock: File,
}

impl PurgeGuard<'_> {
    /// Recover a private staging file left by process death. The stable purge lock
    /// rules out another active maintenance worker. Links and non-files fail closed.
    pub fn stage(&self) -> io::Result<StagedLog<'_>> {
        match self.dir.file(STAGE, Access::Read) {
            Ok(stale) => self.dir.remove_stage(&stale)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let file = self.dir.file(STAGE, Access::Create)?;
        Ok(StagedLog {
            file,
            dir: self.dir,
            published: false,
        })
    }
}

/// A private, exclusively created sibling. Only its creator owns cleanup.
pub struct StagedLog<'a> {
    pub file: File,
    dir: &'a LogDir,
    published: bool,
}

impl StagedLog<'_> {
    pub fn publish(&mut self, source: &File) -> io::Result<()> {
        if !self.dir.matches(NAME, source)? || !self.dir.matches(STAGE, &self.file)? {
            return Err(io::Error::other("message log replaced during purge"));
        }
        #[cfg(unix)]
        rustix::fs::renameat(&self.dir.directory, STAGE, &self.dir.directory, NAME)?;
        #[cfg(windows)]
        std::fs::rename(self.dir.path.join(STAGE), self.dir.path.join(NAME))?;
        self.published = true;
        Ok(())
    }
}

impl Drop for StagedLog<'_> {
    fn drop(&mut self) {
        if !self.published {
            let _ = self.dir.remove_stage(&self.file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> (tempfile::TempDir, PathBuf) {
        let held = tempfile::tempdir().unwrap();
        let chat = held.path().join("chat");
        crate::auth::private_dir(&chat).unwrap();
        (held, chat)
    }

    fn write_log(dir: &Path, bytes: impl AsRef<[u8]>) {
        use std::io::Write;
        // A new file, not an emptied one: Windows cuts no file that is open for appending only.
        let _ = std::fs::remove_file(dir.join(NAME));
        let mut file = LogDir::open(dir).unwrap().append().unwrap();
        file.write_all(bytes.as_ref()).unwrap();
    }

    fn line(time: u64, text: &str) -> String {
        format!(
            "{}\n",
            json!({ "t": time, "dir": "in", "chat": "wechat:u", "sender": "u", "text": text })
        )
    }

    #[test]
    fn switch_defaults_to_off_and_requires_a_boolean_true() {
        let held = tempfile::tempdir().unwrap();
        let cfg = held.path().join("config.toml");
        assert!(!switch_on(&cfg));
        for body in ["", "[features]\n", "[features]\nmessage_log = false\n", "[features]\nmessage_log = \"true\"\n", "not = [toml"] {
            std::fs::write(&cfg, body).unwrap();
            assert!(!switch_on(&cfg), "{body}");
        }
        std::fs::write(&cfg, "[features]\nmessage_log = true\n").unwrap();
        assert!(switch_on(&cfg));
    }

    #[test]
    fn a_supervised_nodes_log_is_read_where_its_bridge_writes_it() {
        let held = tempfile::tempdir().unwrap();
        let (home, node) = (held.path().join("home"), held.path().join("node"));
        assert_eq!(chat_dir(&home, None), home.join("chat"));
        assert_eq!(chat_dir(&home, Some(&node)), home.join("chat"));
        let bridge = node.join("bridge-telegram");
        crate::auth::private_dir(&bridge).unwrap();
        write_log(&bridge, line(1, "x"));
        assert_eq!(chat_dir(&home, Some(&node)), bridge);
    }

    #[test]
    fn pages_follow_the_cursor_and_hide_what_is_past_30_days() {
        let (_held, d) = scratch();
        let now = 100 * 24 * 3600;
        let mut body = line(1, "expired");
        for n in 0..5 {
            body.push_str(&line(now - 100 + n, &format!("m{n}")));
        }
        body.push_str("not json\n");
        write_log(&d, body);
        let first = page(&d, now, 0, 2).unwrap();
        assert_eq!(first["enabled"], true);
        let texts = |p: &Value| {
            p["records"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["text"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(texts(&first), ["m0", "m1"]);
        let second = page(&d, now, first["next"].as_u64().unwrap(), 2).unwrap();
        assert_eq!(texts(&second), ["m2", "m3"]);
        let third = page(&d, now, second["next"].as_u64().unwrap(), 2).unwrap();
        assert_eq!(texts(&third), ["m4"]);
        assert!(third["next"].is_null());
    }

    #[test]
    fn a_write_in_flight_and_a_cursor_inside_a_line_return_no_half_record() {
        let (_held, d) = scratch();
        let now = 1_000_000;
        let mut body = line(now, "whole");
        body.push_str("{\"t\":1000000,\"dir\":\"in\",\"chat\":\"wechat:u\",\"se");
        write_log(&d, &body);
        let got = page(&d, now, 0, 10).unwrap();
        assert_eq!(got["records"].as_array().unwrap().len(), 1);
        let got = page(&d, now, 5, 10).unwrap();
        assert!(got["records"].as_array().unwrap().is_empty());
        let empty_root = tempfile::tempdir().unwrap();
        let missing = page(&empty_root.path().join("absent"), now, 0, 10).unwrap();
        assert_eq!(missing["enabled"], false);
        assert!(missing["records"].as_array().unwrap().is_empty());
    }

    #[test]
    fn a_read_error_other_than_a_missing_file_is_an_error_not_a_disabled_log() {
        let (_held, d) = scratch();
        std::fs::create_dir_all(path(&d)).unwrap();
        assert!(page(&d, 10, 0, 10).is_err());
    }

    #[test]
    fn expired_records_cannot_force_an_unbounded_scan() {
        let (_held, d) = scratch();
        let old = line(1, &"x".repeat(4096));
        let body = old.repeat(SCAN_BYTES as usize / old.len() + 1) + &line(KEEP_SECS + 2, "fresh");
        write_log(&d, body);
        let first = page(&d, KEEP_SECS + 2, 0, 10).unwrap();
        assert_eq!(first["records"], json!([]));
        let next = first["next"].as_u64().unwrap();
        assert!(next <= SCAN_BYTES);
        assert_eq!(page(&d, KEEP_SECS + 2, next, 10).unwrap()["records"][0]["text"], "fresh");
    }

    #[test]
    fn an_oversized_line_is_dropped_without_being_held_and_the_next_line_survives() {
        let (_held, d) = scratch();
        let mut body = vec![b'x'; MAX_LINE_BYTES * 4];
        body.push(b'\n');
        body.extend_from_slice(
            json!({ "t": 1500, "dir": "in", "chat": "kakao:a", "sender": "a", "text": "after" })
                .to_string()
                .as_bytes(),
        );
        body.push(b'\n');
        body.extend(std::iter::repeat_n(b'y', MAX_LINE_BYTES * 2));
        write_log(&d, body);
        let answer = page(&d, 2000, 0, 10).unwrap();
        let texts: Vec<&str> = answer["records"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["text"].as_str())
            .collect();
        assert_eq!(texts, ["after"]);
        // A stale cursor inside the oversized prefix skips cleanly to the valid line after it.
        let from_mid = page(&d, 2000, 10, 10).unwrap();
        assert_eq!(from_mid["records"][0]["text"], "after");

        let mut buf = Vec::new();
        let mut reader = BufReader::with_capacity(16, &b"zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"[..]);
        assert_eq!(read_bounded_line(&mut reader, &mut buf).unwrap(), Some(true));
        assert_eq!(read_bounded_line(&mut reader, &mut buf).unwrap(), None);
    }

    #[test]
    fn a_valid_oversized_message_is_dropped_bounded_and_the_next_valid_one_is_listed() {
        let (_held, d) = scratch();
        let big = json!({
            "t": 1400,
            "dir": "in",
            "chat": "kakao:a",
            "sender": "a",
            "text": "b".repeat(MAX_LINE_BYTES * 3),
        })
        .to_string();
        assert!(big.len() > MAX_LINE_BYTES && serde_json::from_str::<Value>(&big).is_ok());
        let short = json!({
            "t": 1500,
            "dir": "in",
            "chat": "kakao:a",
            "sender": "a",
            "text": "after",
        })
        .to_string();
        let body = format!("{big}\n{short}\n");
        write_log(&d, body.as_bytes());
        let answer = page(&d, 2000, 0, 10).unwrap();
        let texts: Vec<&str> = answer["records"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["text"].as_str())
            .collect();
        assert_eq!(texts, ["after"]);

        let mut buf = Vec::new();
        let mut reader = BufReader::with_capacity(4096, body.as_bytes());
        assert_eq!(read_bounded_line(&mut reader, &mut buf).unwrap(), Some(false));
        assert!(buf.is_empty());
        assert!(
            buf.capacity() <= 2 * MAX_LINE_BYTES,
            "retained buffer {} is not bounded",
            buf.capacity()
        );
        assert_eq!(read_bounded_line(&mut reader, &mut buf).unwrap(), Some(true));
        assert_eq!(buf, short.as_bytes());
    }
}
