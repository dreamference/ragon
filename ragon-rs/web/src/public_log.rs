//! Access events for the public TLS listener. Only route classes and fixed reasons are logged.
//! Request bodies, query strings, cookies, and authorization headers never enter the writer.
//! Old days go on a timer ([`keep_expiring`]), with or without traffic, when a day's file is opened,
//! and whenever `ragon-admin web public log` runs (`remote_public_web_admin.py`, the same names and days).
//! On Windows they stay: there a file can be removed only by its path, not in the folder that was checked.

use axum::{
    Router,
    extract::{Request, State},
    middleware::{self, Next},
    response::Response,
};
use serde::Serialize;
use std::{
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

/// Under the home folder.
pub const FOLDER: &str = ".local/state/dreamference/web-public";
pub const KEPT_DAYS: u64 = 30;

#[derive(Clone, Default)]
pub(crate) struct Details {
    pub account: String,
    pub why: Option<String>,
}

#[derive(Default)]
struct Activity {
    socket: Option<SocketAudit>,
    lockout: bool,
    burst: bool,
    action: Option<String>,
    account: Option<String>,
}

tokio::task_local! { static ACTIVITY: std::cell::RefCell<Activity>; }

pub(crate) fn failure(outcome: crate::public_limits::FailureOutcome) {
    let _ = ACTIVITY.try_with(|cell| {
        let mut activity = cell.borrow_mut();
        activity.lockout |= outcome.account_locked_secs.is_some();
        activity.burst |= outcome.address_refused;
    });
}

pub(crate) fn account(name: &str) {
    let _ = ACTIVITY.try_with(|cell| cell.borrow_mut().account = Some(name.to_owned()));
}

pub(crate) fn admin_action(catalogue_name: &str) {
    let _ = ACTIVITY.try_with(|cell| cell.borrow_mut().action = Some(catalogue_name.to_owned()));
}

#[derive(Clone)]
pub(crate) struct SocketAudit {
    writer: Arc<Mutex<Writer>>,
    address: Option<std::net::IpAddr>,
    account: String,
}

tokio::task_local! { static SOCKET: SocketAudit; }

pub(crate) fn socket_audit() -> Option<SocketAudit> {
    ACTIVITY
        .try_with(|cell| {
            let activity = cell.borrow();
            let mut audit = activity.socket.clone()?;
            audit.account = activity.account.clone()?;
            Some(audit)
        })
        .ok()
        .flatten()
}

pub(crate) async fn serve_socket(audit: Option<SocketAudit>, serve: impl Future<Output = ()>) {
    if let Some(audit) = audit {
        SOCKET.scope(audit, serve).await
    } else {
        serve.await
    }
}

// These are the wire fields for the composer, thread/turn RPCs and settings editor.
fn permission_choices(policy: &crate::policy::Policy, message: &serde_json::Value) -> (bool, bool) {
    if message["type"] != "work/send" {
        return (false, false);
    }
    let rpc = &message["message"];
    let params = &rpc["params"];
    let edit = |e: &serde_json::Value| {
        (
            e["keyPath"] == "sandbox_mode" && e["value"] == "danger-full-access",
            e["keyPath"] == "approval_policy" && e["value"] == "never",
        )
    };
    match rpc["method"].as_str() {
        Some(method) if method == "turn/start" || policy.thread_openers.contains(method) => (
            params["permissions"] == ":danger-full-access"
                || params["permissionProfile"] == ":danger-full-access"
                || params["sandbox"] == "danger-full-access"
                || params["sandboxPolicy"]["type"] == "dangerFullAccess",
            // A read-only request that never asks is the page's own side chat, not a person's choice.
            params["approvalPolicy"] == "never"
                && params["sandbox"] != "read-only"
                && params["sandboxPolicy"]["type"] != "readOnly",
        ),
        Some("config/value/write") => edit(params),
        Some("config/batchWrite") => params["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .map(edit)
            .fold((false, false), |(full, never), (f, n)| {
                (full || f, never || n)
            }),
        _ => (false, false),
    }
}

// The socket dispatch result is the relay's admission decision, before an upstream RPC reply.
// Only fixed names enter the log. Never serialize the frame, parameters or error message.
pub(crate) async fn relay_result(
    policy: &crate::policy::Policy,
    message: &serde_json::Value,
    admitted: bool,
) {
    let Ok(audit) = SOCKET.try_with(Clone::clone) else {
        return;
    };
    let actions: &[Option<&str>] = match permission_choices(policy, message) {
        (true, true) => &[Some("full-access"), Some("never-ask")],
        (true, false) => &[Some("full-access")],
        (false, true) => &[Some("never-ask")],
        (false, false) if !admitted => &[None],
        _ => return,
    };
    let time = now();
    for &action in actions {
        let event = Event {
            time,
            address: audit.address,
            account: audit.account.clone(),
            route: "/ws".into(),
            status: if admitted { 200 } else { 403 },
            reason: Some(
                if admitted {
                    "RelayAdmitted"
                } else {
                    "RelayRefused"
                }
                .into(),
            ),
            action: action.map(str::to_owned),
            burst: false,
            lockout: false,
            count: 1,
        };
        persist(audit.writer.clone(), event).await;
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// A rolling day of sign-in failures and lockouts, grouped by second.
#[derive(Debug, Default)]
pub struct Counts(Mutex<std::collections::BTreeMap<u64, [u64; 2]>>);

impl Counts {
    fn add(&self, time: u64, failed: u64, locked: bool) {
        if failed == 0 && !locked {
            return;
        }
        let mut buckets = self.0.lock().unwrap_or_else(|e| e.into_inner());
        while buckets
            .first_key_value()
            .is_some_and(|(&old, _)| old < time.saturating_sub(86400))
        {
            buckets.pop_first();
        }
        let row = buckets.entry(time).or_default();
        row[0] += failed;
        row[1] += u64::from(locked);
    }

    pub(crate) fn recent(&self, now: u64) -> [u64; 2] {
        let start = now.saturating_sub(86400);
        let buckets = self.0.lock().unwrap_or_else(|e| e.into_inner());
        buckets
            .range(start..=now)
            .fold([0, 0], |[f, l], (_, row)| [f + row[0], l + row[1]])
    }

    fn restore(&self, folder: &std::path::Path, now: u64) -> io::Result<()> {
        use std::io::BufRead;
        let dir = match crate::public_cert::InputDirectory::open(folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        let snapshot = Self::default();
        let day = now / 86400;
        for n in day.saturating_sub(1)..=day {
            let base = match dir.regular(&format!("access-{n}.jsonl"), true) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                other => other?,
            };
            // Every segment writer holds this same day's lock until its append completes.
            base.lock_shared()?;
            for suffix in segment_suffixes() {
                let file = if suffix.is_empty() {
                    base.try_clone()?
                } else {
                    match dir.regular(&format!("access-{n}{suffix}.jsonl"), true) {
                        Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                        other => other?,
                    }
                };
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if file.metadata()?.nlink() != 1 {
                        return Err(io::Error::other("access log has additional links"));
                    }
                }
                let mut rows = io::BufReader::new(file);
                let mut line = Vec::new();
                while rows.read_until(b'\n', &mut line)? > 0 && line.ends_with(b"\n") {
                    let row: Event = serde_json::from_slice(&line)?;
                    line.clear();
                    if row.time >= now.saturating_sub(86400) {
                        snapshot.add(row.time, row.failures(), row.lockout);
                    }
                }
                // A row without its end was cut by a crash: it never was a whole record.
                if line.len() as u64 >= MAX_ROW_BYTES {
                    return Err(damaged_tail());
                }
            }
        }
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) =
            snapshot.0.into_inner().unwrap_or_else(|e| e.into_inner());
        Ok(())
    }
}

#[derive(Serialize, serde::Deserialize)]
struct Event {
    time: u64,
    address: Option<std::net::IpAddr>,
    route: String,
    status: u16,
    account: String,
    reason: Option<String>,
    lockout: bool,
    burst: bool,
    action: Option<String>,
    #[serde(default = "one", skip_serializing_if = "single", deserialize_with = "count_in_force")]
    count: u64,
}
fn one() -> u64 {
    1
}
fn single(count: &u64) -> bool {
    *count == 1
}
/// A plain number, or the two places and the choice that [`raise_count`] keeps.
fn count_in_force<'de, D: serde::Deserializer<'de>>(from: D) -> Result<u64, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Count {
        Plain(u64),
        Places(u64, u64, u8),
    }
    match serde::Deserialize::deserialize(from)? {
        Count::Plain(count) | Count::Places(count, _, 0) | Count::Places(_, count, 1) => Ok(count),
        Count::Places(..) => Err(serde::de::Error::custom("no such place of a count")),
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Retention {
    Routine,
    FailedSignin,
    Protected,
}

impl Event {
    fn retention(&self) -> Retention {
        // `burst` is set once, by the failure that reaches the address limit, not by each later refusal.
        if self.lockout || self.burst || self.action.is_some() {
            return Retention::Protected;
        }
        if self.route == "/auth/login" {
            if self.status == 200 && self.reason.as_deref() == Some("Signed") {
                return Retention::Protected;
            }
            if self.status >= 400 {
                return Retention::FailedSignin;
            }
        }
        if !self.account.is_empty()
            && (matches!(
                self.route.as_str(),
                "/auth/logout"
                    | "/auth/password"
                    | "/auth/sessions/{handle}"
                    | "/api/admin/*"
                    | "/api/admin/run"
            ) || self.reason.as_deref() == Some("RelayRefused"))
        {
            return Retention::Protected;
        }
        Retention::Routine
    }

    fn failures(&self) -> u64 {
        if self.route == "/auth/login"
            && (self.status >= 400 || self.reason.as_deref() == Some("RefusedSummary"))
        {
            self.count
        } else {
            0
        }
    }
}

// Keep space for sign-ins, limiter transitions, relay decisions and admin actions after
// routine traffic has used its daily allowance. Check the actual length under the file lock
// so concurrent listeners and restarts share the same allowance.
const ROUTINE_DAY_BYTES: u64 = 4 * 1024 * 1024;
const SEGMENT_BYTES: u64 = 8 * 1024 * 1024;
// Only fixed fields and bounded account names enter a row. Leave one row of headroom
// so the primary file seals monotonically, even with multiple writers.
const MAX_ROW_BYTES: u64 = 8192;
// What the count of a merged row adds to it, at most.
const COUNT_ROOM: u64 = 64;
// Two bounded summary segments per hour. A reader can enumerate every possible name.
const COUNT_SEGMENT_BYTES: u64 = 64 * 1024;
fn segment_suffixes() -> impl Iterator<Item = String> {
    ["", ".older", ".recent", ".failed", ".refused.older", ".refused.recent"]
        .into_iter()
        .map(str::to_owned)
        .chain(
            (0..24).flat_map(|hour| {
                ["older", "recent"].map(|part| format!(".counts-{hour:02}.{part}"))
            }),
        )
}

/// Where the next row of `file` (locked by the caller) starts, which is where the file stands then.
/// What a crash left of a row behind the last whole one is removed, so that the next row does not
/// continue it. A tail longer than any row is no cut row: it stays, and nothing is written behind it.
fn end_of_rows(mut file: &fs::File) -> io::Result<u64> {
    let end = file.seek(SeekFrom::End(0))?;
    let mut last = [0];
    if end == 0 {
        return Ok(end);
    }
    file.seek(SeekFrom::Start(end - 1))?;
    file.read_exact(&mut last)?;
    if last == *b"\n" {
        return Ok(end);
    }
    let from = end.saturating_sub(MAX_ROW_BYTES);
    let mut tail = Vec::new();
    file.seek(SeekFrom::Start(from))?;
    file.take(MAX_ROW_BYTES).read_to_end(&mut tail)?;
    let start = match tail.iter().rposition(|&byte| byte == b'\n') {
        Some(newline) => from + newline as u64 + 1,
        None if end < MAX_ROW_BYTES => 0,
        None => return Err(damaged_tail()),
    };
    file.set_len(start)?;
    file.seek(SeekFrom::Start(start))
}

fn damaged_tail() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "the access log is damaged: its end is longer than any of its rows",
    )
}

/// The row of `event` up to its count, the last field.
fn up_to_count(event: &Event) -> io::Result<Vec<u8>> {
    let mut row = serde_json::to_vec(event)?;
    row.pop();
    row.extend_from_slice(b",\"count\":");
    Ok(row)
}

const PLACE: usize = 20;
/// The rest of a merged row, counted once: two places for the number and which one is in force.
fn first_count() -> String {
    format!("[{:PLACE$},{:PLACE$},0]}}\n", 1, 0)
}

/// Counts once more in the row at `at` of `file`, if that row still begins with `row`. The new number
/// goes to the place that is not in force; the one byte that puts it in force is written last. So an
/// interruption leaves the old number or the new one.
fn raise_count(mut file: &fs::File, at: u64, row: &[u8]) -> io::Result<bool> {
    let mut found = Vec::new();
    let whole = row.len() + first_count().len();
    file.seek(SeekFrom::Start(at))?;
    file.take(whole as u64).read_to_end(&mut found)?;
    let Some(count) = found.strip_prefix(row).and_then(|rest| rest.strip_suffix(b"}\n")) else {
        return Ok(false);
    };
    // A count of another version of this program is a plain number.
    let Ok(places @ [_, _, now @ (0 | 1)]) = serde_json::from_slice::<[u64; 3]>(count) else {
        return Ok(false);
    };
    let next = 1 - now as usize;
    let number = format!("{:PLACE$}", places[now as usize].saturating_add(1));
    let count_at = at + row.len() as u64;
    file.seek(SeekFrom::Start(count_at + 1 + (next * (PLACE + 1)) as u64))?;
    file.write_all(number.as_bytes())?;
    file.seek(SeekFrom::Start(count_at + 1 + 2 * (PLACE as u64 + 1)))?;
    file.write_all(if next == 0 { b"0" } else { b"1" })?;
    Ok(true)
}

/// Where the merged rows of the current second start, by [`up_to_count`]. That names the file too; a
/// file that took its place since does not have the row there.
#[derive(Default)]
struct Merged(std::collections::HashMap<Vec<u8>, u64>);

impl Merged {
    /// Counts `row` in `file`, which stands at its end: in the row it has there, or in a new one.
    fn count(&mut self, mut file: &fs::File, row: Vec<u8>) -> io::Result<()> {
        let end = file.stream_position()?;
        if let Some(&at) = self.0.get(&row)
            && raise_count(file, at, &row)?
        {
            return Ok(());
        }
        file.seek(SeekFrom::Start(end))?;
        file.write_all(&[&row, first_count().as_bytes()].concat())?;
        if self.0.len() < 2048 {
            self.0.insert(row, end);
        }
        Ok(())
    }
}

struct AccessFile {
    day: u64,
    directory: LogDirectory,
    file: fs::File,
    second: u64,
    repeated: Merged,
}

struct Writer {
    folder: PathBuf,
    current: Option<AccessFile>,
    warned: bool,
    monitor: Option<PathBuf>,
    last_notice: Option<u64>,
    counts: Arc<Counts>,
}

#[cfg(unix)]
fn expired(name: &str, today: u64) -> bool {
    let Some(stem) = name
        .strip_prefix("access-")
        .and_then(|n| n.strip_suffix(".jsonl"))
    else {
        return false;
    };
    let number = stem.split('.').next().unwrap_or_default();
    let Ok(day) = number.parse::<u64>() else {
        return false;
    };
    day < today.saturating_sub(KEPT_DAYS - 1)
        && segment_suffixes().any(|suffix| stem == format!("{day}{suffix}"))
}

// Pin the verified directory while opening and rotating its children.
struct LogDirectory {
    #[cfg(unix)]
    dir: fs::File,
    #[cfg(windows)]
    _dir: crate::public_cert::InputDirectory,
    #[cfg(windows)]
    path: PathBuf,
}

impl LogDirectory {
    fn open(folder: &std::path::Path, day: u64) -> io::Result<Self> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(folder)?;
        Self::existing(folder, day)
    }

    /// The folder as it is, once every expired file is gone; Err is the last that could not be removed.
    /// Nothing is removed on Windows.
    fn existing(folder: &std::path::Path, day: u64) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let mut result = Ok(());
            use rustix::fs::{AtFlags, Dir, Mode, OFlags, open, unlinkat};
            use std::os::unix::fs::MetadataExt;
            let dir: fs::File = open(
                folder,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?
            .into();
            let metadata = dir.metadata()?;
            if metadata.mode() & 0o077 != 0 || metadata.uid() != unsafe { libc::geteuid() } {
                return Err(io::Error::other("access log directory is not private"));
            }
            for entry in Dir::read_from(&dir)? {
                let entry = entry?;
                if entry.file_name().to_str().is_ok_and(|n| expired(n, day)) {
                    if let Err(e) = unlinkat(&dir, entry.file_name(), AtFlags::empty()) {
                        if e != rustix::io::Errno::NOENT {
                            result = Err(io::Error::from(e));
                        }
                    }
                }
            }
            result.map(|()| Self { dir })
        }
        #[cfg(windows)]
        {
            let _ = day;
            Ok(Self {
                _dir: crate::public_cert::InputDirectory::open(folder)?,
                path: folder.to_owned(),
            })
        }
    }

    fn file(&self, name: &str) -> io::Result<fs::File> {
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, openat};
            use std::os::unix::fs::MetadataExt;
            let file: fs::File = openat(
                &self.dir,
                name,
                OFlags::RDWR
                    | OFlags::CREATE
                    | OFlags::CLOEXEC
                    | OFlags::NONBLOCK
                    | OFlags::NOFOLLOW,
                Mode::RUSR | Mode::WUSR,
            )?
            .into();
            let meta = file.metadata()?;
            if !meta.is_file()
                || meta.mode() & 0o777 != 0o600
                || meta.nlink() != 1
                || meta.uid() != unsafe { libc::geteuid() }
            {
                return Err(io::Error::other("access log is not a private regular file"));
            }
            Ok(file)
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .custom_flags(0x0020_0000)
                .open(self.path.join(name))?;
            let metadata = file.metadata()?;
            if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("access log is not a plain file"));
            }
            crate::windows_access::check(&file, crate::windows_access::Readers::OwnAndMachine)?;
            Ok(file)
        }
    }

    fn rotate(&self, current: &str, older: &str) -> io::Result<()> {
        #[cfg(unix)]
        {
            Ok(rustix::fs::renameat(&self.dir, current, &self.dir, older)?)
        }
        #[cfg(windows)]
        {
            fs::rename(self.path.join(current), self.path.join(older))
        }
    }
}

/// Removes the days past [`KEPT_DAYS`] at once and again every `every`, for as long as the process runs:
/// nobody has to visit the page, and it may be off. A node without the folder gets none. On Windows
/// nothing is removed.
pub async fn keep_expiring(folder: PathBuf, every: std::time::Duration) {
    let mut said = None;
    loop {
        let failed = match LogDirectory::existing(&folder, now() / 86400) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Some(error.to_string()),
            _ => None,
        };
        if failed != said {
            if let Some(error) = &failed {
                eprintln!("public access log: an expired file stays: {error}");
            }
            said = failed;
        }
        tokio::time::sleep(every).await;
    }
}

impl AccessFile {
    fn open(folder: &std::path::Path, day: u64) -> io::Result<Self> {
        let directory = LogDirectory::open(folder, day)?;
        let file = directory.file(&format!("access-{day}.jsonl"))?;
        Ok(Self {
            day,
            directory,
            file,
            second: 0,
            repeated: Default::default(),
        })
    }

    /// A segment for what comes after the primary file is full, locked, with room for a row of `bytes`,
    /// and standing at its end. The primary file's lock serializes segment selection across every
    /// listener. The primary inode never moves while in use.
    fn segment(&self, name: &str, bytes: usize, limit: u64) -> io::Result<fs::File> {
        let current = format!("access-{}{name}.recent.jsonl", self.day);
        let mut file = self.directory.file(&current)?;
        file.lock()?;
        if end_of_rows(&file)?.saturating_add(bytes as u64) > limit {
            drop(file);
            self.directory
                .rotate(&current, &format!("access-{}{name}.older.jsonl", self.day))?;
            file = self.directory.file(&current)?;
            file.lock()?;
        }
        Ok(file)
    }

    fn append(&mut self, event: &Event) -> io::Result<()> {
        self.file.lock()?;
        let result = self.write_locked(event);
        let unlocked = self.file.unlock();
        result.and(unlocked)
    }

    fn write_locked(&mut self, event: &Event) -> io::Result<()> {
        if self.second != event.time {
            self.second = event.time;
            self.repeated.0.clear();
        }
        let class = event.retention();
        let detailed_failures;
        let (mut file, limit) = match class {
            Retention::FailedSignin => {
                detailed_failures = self
                    .directory
                    .file(&format!("access-{}.failed.jsonl", self.day))?;
                detailed_failures.lock()?;
                (&detailed_failures, ROUTINE_DAY_BYTES)
            }
            Retention::Routine => (&self.file, ROUTINE_DAY_BYTES),
            Retention::Protected => (&self.file, SEGMENT_BYTES),
        };
        let mut row = serde_json::to_vec(event)?;
        if row.len() as u64 + COUNT_ROOM > MAX_ROW_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "access event exceeds its field limits",
            ));
        }
        row.push(b'\n');
        // Each thing that was done keeps its own row; only refusals repeat without end.
        let merges = (class != Retention::Protected || (event.status >= 400 && !event.lockout))
            && !event.burst;
        // Once the detail allowance seals, every further failed sign-in is anonymous.
        if file.metadata()?.len() >= limit - MAX_ROW_BYTES {
            return match class {
                // Refusals have segments of their own: no flood of them displaces the other records.
                Retention::Protected if merges => {
                    let row = up_to_count(event)?;
                    let bytes = row.len() + first_count().len();
                    let file = self.segment(".refused", bytes, ROUTINE_DAY_BYTES)?;
                    self.repeated.count(&file, row)
                }
                Retention::Protected => self.segment("", row.len(), SEGMENT_BYTES)?.write_all(&row),
                Retention::FailedSignin => self.count_refusal(event),
                Retention::Routine => Ok(()),
            };
        }
        end_of_rows(file)?;
        if merges {
            self.repeated.count(file, up_to_count(event)?)
        } else {
            file.write_all(&row)
        }
    }

    fn count_refusal(&self, event: &Event) -> io::Result<()> {
        let minute = event.time / 60 * 60;
        let summary = Event {
            time: minute,
            address: event.address,
            route: "/auth/login".into(),
            // A bucket can contain several HTTP outcomes. Zero denotes an aggregate.
            status: 0,
            account: String::new(),
            reason: Some("RefusedSummary".into()),
            lockout: false,
            burst: false,
            action: None,
            count: 1,
        };
        let mut row = up_to_count(&summary)?;
        let stem = format!("access-{}.counts-{:02}", self.day, minute / 3600 % 24);
        let recent = format!("{stem}.recent.jsonl");
        let older = format!("{stem}.older.jsonl");
        // The base lock covers both segments, including reopen and rotation. Read counts
        // from the file so concurrent listeners and restarts update the same bucket.
        let mut current = self.directory.file(&recent)?;
        current.lock()?;
        end_of_rows(&current)?;
        if increment_summary(&mut current, &row)? {
            return Ok(());
        }
        let mut previous = self.directory.file(&older)?;
        previous.lock()?;
        end_of_rows(&previous)?;
        if increment_summary(&mut previous, &row)? {
            return Ok(());
        }
        drop(previous);
        row.extend_from_slice(first_count().as_bytes());
        if current.metadata()?.len() + row.len() as u64 > COUNT_SEGMENT_BYTES {
            drop(current);
            self.directory.rotate(&recent, &older)?;
            current = self.directory.file(&recent)?;
            current.lock()?;
        }
        current.seek(SeekFrom::End(0))?;
        current.write_all(&row)
    }
}

// Rows have a fixed-width count. Updating it preserves all other offsets and never grows the file.
fn increment_summary(file: &mut fs::File, row: &[u8]) -> io::Result<bool> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    file.take(COUNT_SEGMENT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > COUNT_SEGMENT_BYTES {
        return Err(io::Error::other("oversized access count segment"));
    }
    let mut at = 0;
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        if line.starts_with(row) && raise_count(file, at, row)? {
            return Ok(true);
        }
        at += line.len() as u64;
    }
    Ok(false)
}

impl Writer {
    fn append(&mut self, event: &Event) -> io::Result<()> {
        let day = event.time / 86400;
        if self
            .current
            .as_ref()
            .is_none_or(|current| current.day != day)
        {
            self.current = Some(AccessFile::open(&self.folder, day)?);
        }
        self.current.as_mut().expect("day opened").append(event)
    }
}

pub fn logged(
    router: Router,
    folder: PathBuf,
    monitor: Option<PathBuf>,
    counts: Arc<Counts>,
) -> Router {
    if let Err(error) = counts.restore(&folder, now()) {
        eprintln!("public sign-in history could not be read: {error}");
    }
    let writer = Arc::new(Mutex::new(Writer {
        folder,
        current: None,
        warned: false,
        monitor,
        last_notice: None,
        counts,
    }));
    router.layer(middleware::from_fn_with_state(writer, record))
}

async fn record(
    State(writer): State<Arc<Mutex<Writer>>>,
    request: Request,
    next: Next,
) -> Response {
    use crate::public::ClientAddr;
    let address = request
        .extensions()
        .get::<axum::extract::ConnectInfo<ClientAddr>>()
        .map(|a| a.0.0.ip())
        .or_else(|| request.extensions().get::<ClientAddr>().map(|a| a.0.ip()));
    // Dynamic path segments can contain user text or credentials. Store only fixed route names.
    let route = match request.uri().path() {
        path @ ("/auth/login" | "/auth/signin" | "/auth/logout" | "/auth/signout"
        | "/auth/password" | "/auth/sessions" | "/auth/csrf" | "/ws" | "/api/upload"
        | "/api/transcribe" | "/api/admin/run" | "/api/repos/access") => path,
        path if path.starts_with("/auth/sessions/") => "/auth/sessions/{handle}",
        path if path.starts_with("/api/admin/") => "/api/admin/*",
        _ => "other",
    }
    .to_owned();
    let socket = SocketAudit {
        writer: writer.clone(),
        address,
        account: String::new(),
    };
    let (mut response, activity) = ACTIVITY
        .scope(
            std::cell::RefCell::new(Activity {
                socket: Some(socket),
                ..Default::default()
            }),
            async {
                let response = next.run(request).await;
                (response, ACTIVITY.with(|cell| cell.take()))
            },
        )
        .await;
    let details = response
        .extensions_mut()
        .remove::<Details>()
        .unwrap_or_default();
    let event = Event {
        time: now(),
        address,
        route,
        status: response.status().as_u16(),
        account: activity.account.unwrap_or(details.account),
        reason: details.why.or_else(|| {
            response
                .status()
                .is_client_error()
                .then(|| "RequestRefused".into())
        }),
        count: 1,
        action: activity.action,
        lockout: activity.lockout,
        burst: activity.burst,
    };
    persist(writer, event).await;
    response
}

async fn persist(writer: Arc<Mutex<Writer>>, event: Event) {
    let notice = tokio::task::spawn_blocking(move || {
        let mut writer = writer.lock().unwrap_or_else(|e| e.into_inner());
        writer
            .counts
            .add(event.time, event.failures(), event.lockout);
        if let Err(error) = writer.append(&event) {
            if !writer.warned {
                eprintln!("public access log: {error}");
            }
            writer.warned = true;
        } else {
            writer.warned = false;
        }
        if (event.lockout || event.burst)
            && writer
                .last_notice
                .is_none_or(|last| event.time.saturating_sub(last) >= 60)
        {
            writer.last_notice = Some(event.time);
            return writer.monitor.clone();
        }
        None
    })
    .await
    .ok()
    .flatten();
    if let Some(monitor) = notice {
        tokio::spawn(async move {
            let start = ragon_safegit::programs::given(&monitor).and_then(|start| start.into_program());
            let Ok(start) = start else {
                eprintln!("public sign-in notice could not be delivered");
                return;
            };
            let mut command = tokio::process::Command::from(start);
            command.args(["notice-add", "--text", "Public sign-in failures triggered a lockout or address limit. See ragon-admin web public log --failures."])
                .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).kill_on_drop(true);
            if !matches!(tokio::time::timeout(std::time::Duration::from_secs(10), command.status()).await, Ok(Ok(status)) if status.success())
            {
                eprintln!("public sign-in notice could not be delivered");
            }
        });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn event(time: u64) -> Event {
        Event {
            time,
            address: Some(std::net::Ipv4Addr::LOCALHOST.into()),
            route: "/auth/login".into(),
            status: 429,
            account: String::new(),
            reason: Some("Refused(AddressRefused)".into()),
            lockout: false,
            burst: false,
            action: None,
            count: 1,
        }
    }

    #[test]
    fn restoring_counts_keeps_complete_rows_before_a_cut_last_line() {
        use std::io::Write as _;

        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("log");
        let day = 42;
        let now = day * 86400 + 10;
        let mut writer = Writer {
            folder: folder.clone(),
            current: None,
            warned: false,
            monitor: None,
            last_notice: None,
            counts: Default::default(),
        };
        let mut lockout = event(now);
        lockout.lockout = true;
        writer.append(&lockout).unwrap();
        drop(writer);
        fs::OpenOptions::new()
            .append(true)
            .open(folder.join(format!("access-{day}.jsonl")))
            .unwrap()
            .write_all(b"{\"time\":")
            .unwrap();

        let counts = Counts::default();
        counts.restore(&folder, now).expect("a cut final row must not prevent restoring counts");
        assert_eq!(counts.recent(now), [1, 1]);
    }

    /// The rows of one file of the log's folder.
    fn rows_of(folder: &std::path::Path, name: &str) -> Vec<Event> {
        fs::read_to_string(folder.join(name))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect(line))
            .collect()
    }

    fn private_home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700)).unwrap();
        home
    }

    #[test]
    fn a_row_after_a_cut_one_starts_on_its_own_line() {
        let home = private_home();
        let time = 42 * 86400;
        let cut = |name: &str| {
            let mut file = fs::OpenOptions::new().append(true).open(home.path().join(name)).unwrap();
            file.write_all(b"{\"time\":36288").unwrap();
        };
        let append = |event: &Event| AccessFile::open(home.path(), 42).unwrap().append(event).unwrap();
        let mut lockout = event(time);
        lockout.lockout = true;

        append(&lockout);
        cut("access-42.jsonl");
        append(&lockout);
        assert_eq!(rows_of(home.path(), "access-42.jsonl").len(), 2);

        // The day's own file is full: the segment of the security events takes over.
        let log = AccessFile::open(home.path(), 42).unwrap();
        log.file.set_len(SEGMENT_BYTES).unwrap();
        append(&lockout);
        cut("access-42.recent.jsonl");
        append(&lockout);
        assert_eq!(rows_of(home.path(), "access-42.recent.jsonl").len(), 2);

        // So is the one of the refused sign-ins: they are only counted.
        log.directory.file("access-42.failed.jsonl").unwrap().set_len(ROUTINE_DAY_BYTES).unwrap();
        append(&event(time));
        cut("access-42.counts-00.recent.jsonl");
        append(&event(time));
        append(&event(time + 60));
        let counted = rows_of(home.path(), "access-42.counts-00.recent.jsonl");
        assert_eq!(counted.iter().map(|row| row.count).collect::<Vec<_>>(), [2, 1]);
    }

    #[test]
    fn repeated_refusals_of_a_session_share_one_row() {
        let home = private_home();
        let mut log = AccessFile::open(home.path(), 42).unwrap();
        let mut row = event(42 * 86400);
        row.account = "member".into();
        let routes = [
            ("/api/admin/*", "RequestRefused"),
            ("/api/admin/run", "RequestRefused"),
            ("/auth/logout", "RequestRefused"),
            ("/auth/password", "WrongPassword"),
            ("/auth/sessions/{handle}", "RequestRefused"),
            ("/ws", "RelayRefused"),
        ];
        for (route, reason) in routes {
            (row.route, row.reason, row.status) = (route.into(), Some(reason.into()), 403);
            (0..3).for_each(|_| log.append(&row).unwrap());
        }
        // Another person's refusal, a lockout and what was done keep a row each.
        row.account = "other".into();
        log.append(&row).unwrap();
        row.lockout = true;
        (0..2).for_each(|_| log.append(&row).unwrap());
        (row.lockout, row.status) = (false, 200);
        row.route = "/auth/logout".into();
        (0..2).for_each(|_| log.append(&row).unwrap());
        let counts: Vec<u64> = rows_of(home.path(), "access-42.jsonl").iter().map(|row| row.count).collect();
        assert_eq!(counts, [3, 3, 3, 3, 3, 3, 1, 1, 1, 1, 1]);
    }

    #[test]
    fn the_address_limit_keeps_its_row_after_the_failed_details_are_full() {
        let home = private_home();
        let mut log = AccessFile::open(home.path(), 42).unwrap();
        log.directory.file("access-42.failed.jsonl").unwrap().set_len(ROUTINE_DAY_BYTES).unwrap();
        let mut limit = event(42 * 86400);
        limit.burst = true;
        limit.account = "member".into();
        log.append(&limit).unwrap();
        log.append(&event(42 * 86400)).unwrap();
        let rows = rows_of(home.path(), "access-42.jsonl");
        assert_eq!(rows.len(), 1, "only the mark has a row of its own");
        assert!(rows[0].burst && rows[0].account == "member");
        assert_eq!(rows_of(home.path(), "access-42.counts-00.recent.jsonl").len(), 1);
    }

    #[test]
    fn a_tail_longer_than_any_row_is_reported_and_nothing_is_appended() {
        let home = private_home();
        let day = home.path().join("access-42.jsonl");
        let mut lockout = event(42 * 86400);
        lockout.lockout = true;
        AccessFile::open(home.path(), 42).unwrap().append(&lockout).unwrap();
        let whole = fs::read(&day).unwrap();
        let with_tail = |bytes: u64| {
            let mut damaged = whole.clone();
            damaged.resize(whole.len() + bytes as usize, b'x');
            fs::write(&day, &damaged).unwrap();
            damaged
        };

        let damaged = with_tail(MAX_ROW_BYTES);
        let append = || AccessFile::open(home.path(), 42).unwrap().append(&lockout);
        assert!(append().is_err(), "the writer continued a file it did not write");
        assert!(fs::read(&day).unwrap() == damaged, "the damaged file was changed");
        assert!(Counts::default().restore(home.path(), lockout.time).is_err());

        // One byte less can be a cut row.
        with_tail(MAX_ROW_BYTES - 1);
        Counts::default().restore(home.path(), lockout.time).unwrap();
        append().unwrap();
        assert_eq!(rows_of(home.path(), "access-42.jsonl").len(), 2);
    }

    #[test]
    fn refusals_after_the_first_file_is_full_share_a_row_and_leave_the_marks() {
        let home = private_home();
        let mut log = AccessFile::open(home.path(), 42).unwrap();
        log.file.set_len(SEGMENT_BYTES).unwrap();
        let mut mark = event(42 * 86400);
        mark.burst = true;
        let mut lockout = event(42 * 86400);
        lockout.lockout = true;
        let mut done = event(42 * 86400);
        (done.route, done.status, done.account) = ("/auth/logout".into(), 200, "member".into());
        for single in [&mark, &lockout, &done] {
            (0..2).for_each(|_| log.append(single).unwrap());
        }
        let marks = || fs::read(home.path().join("access-42.recent.jsonl")).unwrap();
        let before = marks();
        assert_eq!(rows_of(home.path(), "access-42.recent.jsonl").len(), 6);

        let mut refused = event(42 * 86400);
        (refused.route, refused.status, refused.account) =
            ("/api/admin/run".into(), 403, "member".into());
        (0..3).for_each(|_| log.append(&refused).unwrap());
        refused.account = "other".into();
        log.append(&refused).unwrap();
        assert!(marks() == before, "refusals took the room of the marks");
        let counts = |name: &str| -> Vec<u64> {
            rows_of(home.path(), name).iter().map(|row| row.count).collect()
        };
        assert_eq!(counts("access-42.refused.recent.jsonl"), [3, 1]);

        // A full file of refusals makes room among the refusals, and counting starts again in it.
        let recent = home.path().join("access-42.refused.recent.jsonl");
        let mut row = serde_json::to_vec(&refused).unwrap();
        row.resize(ROUTINE_DAY_BYTES as usize - 1, b' ');
        row.push(b'\n');
        fs::write(&recent, &row).unwrap();
        (0..2).for_each(|_| log.append(&refused).unwrap());
        assert_eq!(counts("access-42.refused.recent.jsonl"), [2]);
        assert!(fs::read(home.path().join("access-42.refused.older.jsonl")).unwrap() == row);
        assert!(marks() == before, "refusals took the room of the marks");
        assert!(!home.path().join("access-42.older.jsonl").exists());

        AccessFile::open(home.path(), 72).unwrap();
        assert!(!recent.exists(), "an expired file of refusals stays");
    }

    /// Runs the test `name` of this module in a process of its own.
    fn alone(name: &str, variables: &[(&str, &std::ffi::OsStr)]) -> std::process::Output {
        let name = format!("public_log::tests::{name}");
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--include-ignored", "--nocapture"])
            .envs(variables.iter().copied())
            .output()
            .unwrap()
    }

    fn passed(child: &std::process::Output) -> bool {
        child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed")
    }

    /// Cuts the tenth count of a row at every byte of it, as a crash can, and reads the file again.
    /// The limit holds for a whole process, so this runs in one of its own.
    #[test]
    fn an_interrupted_count_leaves_the_old_or_the_new_number() {
        const ALONE: &str = "RAGON_TEST_INTERRUPTED_COUNT";
        if std::env::var_os(ALONE).is_none() {
            let name = "an_interrupted_count_leaves_the_old_or_the_new_number";
            let child = alone(name, &[(ALONE, "1".as_ref())]);
            assert!(passed(&child), "{child:?}");
            return;
        }
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: plain calls on a local structure; this process runs only this test.
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit), 0);
        }
        let largest = |bytes: libc::rlim_t| {
            let limit = libc::rlimit { rlim_cur: bytes, rlim_max: limit.rlim_max };
            // SAFETY: as above.
            assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &limit) }, 0);
        };
        for (name, details_full) in
            [("access-42.failed.jsonl", false), ("access-42.counts-00.recent.jsonl", true)]
        {
            let (mut cut, mut row_bytes) = (0, 1);
            while cut <= row_bytes {
                let home = private_home();
                let mut log = AccessFile::open(home.path(), 42).unwrap();
                if details_full {
                    let details = log.directory.file("access-42.failed.jsonl").unwrap();
                    details.set_len(ROUTINE_DAY_BYTES).unwrap();
                }
                let refused = event(42 * 86400);
                (0..9).for_each(|_| log.append(&refused).unwrap());
                row_bytes = fs::metadata(home.path().join(name)).unwrap().len();
                largest(cut as libc::rlim_t);
                let counted = log.append(&refused).is_ok();
                largest(limit.rlim_cur);
                drop(log);
                let sum = || rows_of(home.path(), name).iter().map(|row| row.count).sum::<u64>();
                let expected = if counted { 10 } else { 9 };
                assert_eq!(sum(), expected, "{name} cut at byte {cut}");
                AccessFile::open(home.path(), 42).unwrap().append(&refused).unwrap();
                assert_eq!(sum(), expected + 1, "{name} cut at byte {cut}, after a restart");
                cut += 1;
            }
        }
    }

    /// One process ends in its tenth count, just before the byte that puts ten in force. Another one
    /// then reads nine and counts to ten.
    #[test]
    fn another_process_goes_on_from_the_count_before_an_interrupted_one() {
        use std::os::unix::process::ExitStatusExt as _;
        const FOLDER: &str = "RAGON_TEST_COUNT_FOLDER";
        const INTERRUPTED: &str = "RAGON_TEST_COUNT_INTERRUPTED";
        let refused = event(42 * 86400);
        let row = |folder: &std::path::Path| {
            fs::read_to_string(folder.join("access-42.failed.jsonl")).unwrap()
        };
        let places =
            |one: u64, two: u64, now: u8| format!("\"count\":[{one:PLACE$},{two:PLACE$},{now}]}}\n");
        let counts = |folder: &std::path::Path| -> Vec<u64> {
            rows_of(folder, "access-42.failed.jsonl").iter().map(|row| row.count).collect()
        };
        let Some(folder) = std::env::var_os(FOLDER).map(PathBuf::from) else {
            let home = private_home();
            let name = "another_process_goes_on_from_the_count_before_an_interrupted_one";
            let folder = (FOLDER, home.path().as_os_str());
            let first = alone(name, &[folder, (INTERRUPTED, "1".as_ref())]);
            assert_eq!(first.status.signal(), Some(libc::SIGXFSZ), "{first:?}");
            let left = row(home.path());
            assert!(left.ends_with(&places(9, 10, 0)), "{left}");
            let second = alone(name, &[folder]);
            assert!(passed(&second), "{second:?}");
            assert_eq!(counts(home.path()).iter().sum::<u64>(), 10);
            return;
        };
        if std::env::var_os(INTERRUPTED).is_none() {
            assert_eq!(counts(&folder), [9]);
            AccessFile::open(&folder, 42).unwrap().append(&refused).unwrap();
            assert_eq!(counts(&folder).iter().sum::<u64>(), 10);
            return;
        }
        let mut log = AccessFile::open(&folder, 42).unwrap();
        (0..9).for_each(|_| log.append(&refused).unwrap());
        let before_selector = (row(&folder).len() - "0]}\n".len()) as libc::rlim_t;
        // Growing past the limit ends this process, without a memory image.
        // SAFETY: a plain call; the signal may be ignored in whatever started the tests.
        unsafe { libc::signal(libc::SIGXFSZ, libc::SIG_DFL) };
        for (what, bytes) in [(libc::RLIMIT_CORE, 0), (libc::RLIMIT_FSIZE, before_selector)] {
            let limit = libc::rlimit { rlim_cur: bytes, rlim_max: bytes };
            // SAFETY: a plain call on a local structure; this process runs only this test.
            assert_eq!(unsafe { libc::setrlimit(what, &limit) }, 0);
        }
        let _ = log.append(&refused);
        panic!("the tenth count was not interrupted");
    }

    #[test]
    fn rotated_history_preserves_counts_and_distinct_actions() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("log");
        let day = 42;
        let time = day * 86400;
        let mut writer = Writer {
            folder: folder.clone(),
            current: None,
            warned: false,
            monitor: None,
            last_notice: None,
            counts: Default::default(),
        };
        writer.append(&event(time - 30 * 86400)).unwrap();
        fs::write(folder.join("keep"), b"fixture").unwrap();
        writer.append(&event(time - 86401)).unwrap();
        writer.append(&event(time - 86400)).unwrap();
        for _ in 0..120 {
            writer.append(&event(time)).unwrap();
        }
        let mut lockout = event(time);
        lockout.lockout = true;
        writer.append(&lockout).unwrap();
        let mut action = event(time);
        action.route = "/api/admin/run".into();
        action.status = 200;
        action.action = Some("backup.status".into());
        writer.append(&action).unwrap();
        assert!(!folder.join(format!("access-{}.jsonl", day - 30)).exists());
        assert_eq!(fs::read(folder.join("keep")).unwrap(), b"fixture");
        let text = fs::read_to_string(folder.join(format!("access-{day}.failed.jsonl"))).unwrap()
            + &fs::read_to_string(folder.join(format!("access-{day}.jsonl"))).unwrap();
        let rows: Vec<Event> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].count, 120);
        assert!(rows[1].lockout);
        assert_eq!(rows[2].action.as_deref(), Some("backup.status"));
        let counts = Counts::default();
        for _ in 0..2 {
            counts.restore(&folder, time).unwrap();
            assert_eq!(counts.recent(time), [122, 1]);
            assert_eq!(counts.recent(time + 1), [121, 1]);
        }
    }

    #[test]
    fn routine_rows_share_a_budget_and_leave_room_for_security_events() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("log");
        let mut log = AccessFile::open(&folder, 42).unwrap();
        let mut routine = event(42 * 86400);
        routine.route = "other".into();
        routine.reason = None;
        for status in [200, 303, 403] {
            routine.status = status;
            for _ in 0..3 {
                log.append(&routine).unwrap();
            }
        }
        let path = folder.join("access-42.jsonl");
        let rows: Vec<Event> = fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            rows.iter().map(|row| row.count).collect::<Vec<_>>(),
            [3, 3, 3]
        );

        // A pre-existing day's file at the routine budget. JSON accepts leading whitespace.
        let budget = 4 * 1024 * 1024;
        let old_len = log.file.metadata().unwrap().len();
        log.file.seek(SeekFrom::End(0)).unwrap();
        log.file
            .write_all(&vec![b' '; (budget - old_len - 1) as usize])
            .unwrap();
        log.file.write_all(b"\n").unwrap();
        drop(log);
        let mut log = AccessFile::open(&folder, 42).unwrap();
        for status in [200, 303, 401, 403] {
            routine.status = status;
            log.append(&routine).unwrap();
        }
        assert_eq!(log.file.metadata().unwrap().len(), budget);
        let mut critical = event(routine.time + 1);
        critical.status = 200;
        critical.reason = Some("Signed".into());
        log.append(&critical).unwrap();
        critical.status = 403;
        critical.lockout = true;
        critical.reason = Some("WrongPassword".into());
        log.append(&critical).unwrap();
        critical.lockout = false;
        critical.status = 200;
        critical.route = "/api/admin/run".into();
        critical.action = Some("dashboard.summary".into());
        log.append(&critical).unwrap();
        let bytes = fs::read(path).unwrap();
        let rows: Vec<Event> = std::str::from_utf8(&bytes[budget as usize..])
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].reason.as_deref(), Some("Signed"));
        assert!(rows[1].lockout);
        assert_eq!(rows[2].action.as_deref(), Some("dashboard.summary"));
    }

    #[test]
    fn critical_records_rotate_and_restore_after_the_day_file_fills() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("log");
        let day = 42;
        let time = day * 86400;
        let mut log = AccessFile::open(&folder, day).unwrap();
        let base = folder.join("access-42.jsonl");
        let previous = folder.join("access-42.older.jsonl");
        let current = folder.join("access-42.recent.jsonl");

        // Seed a valid, almost-full day and critical segment without sending traffic.
        let seed = |path: &std::path::Path, size: usize, event: &Event| {
            let mut row = serde_json::to_vec(event).unwrap();
            row.resize(size - 1, b' ');
            row.push(b'\n');
            fs::write(path, row).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        };
        let limit = 8 * 1024 * 1024;
        seed(&base, limit, &event(time));
        let mut signed = event(time + 1);
        signed.status = 200;
        signed.reason = Some("Signed".into());
        log.append(&signed).unwrap();
        assert_eq!(fs::metadata(&base).unwrap().len(), limit as u64);
        assert!(current.is_file());
        seed(&current, limit, &signed);
        let mut lockout = event(time + 2);
        lockout.lockout = true;
        log.append(&lockout).unwrap();
        let row: Event = serde_json::from_slice(&fs::read(&previous).unwrap()).unwrap();
        assert_eq!(row.reason.as_deref(), Some("Signed"));
        let row: Event = serde_json::from_slice(&fs::read(&current).unwrap()).unwrap();
        assert!(row.lockout);
        let counts = Counts::default();
        counts.restore(&folder, time + 2).unwrap();
        assert_eq!(counts.recent(time + 2), [2, 1]);
        let mut action = event(time + 3);
        action.route = "/api/admin/run".into();
        action.status = 200;
        action.action = Some("dashboard.summary".into());
        seed(&current, limit, &lockout);
        log.append(&action).unwrap();
        let older: Event = serde_json::from_slice(&fs::read(&previous).unwrap()).unwrap();
        let newest: Event = serde_json::from_slice(&fs::read(&current).unwrap()).unwrap();
        assert!(older.lockout);
        assert_eq!(newest.action.as_deref(), Some("dashboard.summary"));
        assert_eq!(folder.read_dir().unwrap().count(), 3);
        assert!(
            [&base, &previous, &current]
                .iter()
                .all(|path| fs::metadata(path).unwrap().len() <= limit as u64)
        );
        AccessFile::open(&folder, day + 30).unwrap();
        assert!(!base.exists() && !previous.exists() && !current.exists());
    }

    #[test]
    fn protected_transitions_use_the_reserved_segments() {
        let home = tempfile::tempdir().unwrap();
        fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let mut log = AccessFile::open(home.path(), 42).unwrap();
        log.file.set_len(SEGMENT_BYTES).unwrap();
        let time = 42 * 86400;
        for route in ["/auth/logout", "/auth/password", "/auth/sessions/{handle}"] {
            let mut row = event(time);
            row.route = route.into();
            row.reason = None;
            row.status = 200;
            log.append(&row).unwrap();
            row.account = "member".into();
            log.append(&row).unwrap();
        }
        let text = fs::read_to_string(home.path().join("access-42.recent.jsonl")).unwrap();
        let rows: Vec<Event> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            rows.iter().map(|r| r.route.as_str()).collect::<Vec<_>>(),
            ["/auth/logout", "/auth/password", "/auth/sessions/{handle}"]
        );
        assert!(rows.iter().all(|r| r.account == "member"));
    }

    #[test]
    fn refusal_overflow_counts_per_address_and_minute_in_its_own_allowance() {
        let home = tempfile::tempdir().unwrap();
        fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let time = 42 * 86400;
        let mut log = AccessFile::open(home.path(), 42).unwrap();
        // Pre-fill only fixture files, without generating traffic.
        let fill = |mut file: &fs::File, bytes: u64| {
            let mut row = serde_json::to_vec(&event(time)).unwrap();
            row.resize(bytes as usize - 1, b' ');
            row.push(b'\n');
            file.write_all(&row).unwrap();
        };
        fill(&log.file, SEGMENT_BYTES);
        let refused = log.directory.file("access-42.failed.jsonl").unwrap();
        fill(&refused, ROUTINE_DAY_BYTES);
        let mut lockout = event(time);
        lockout.lockout = true;
        log.append(&lockout).unwrap();
        let protected = home.path().join("access-42.recent.jsonl");
        let before = fs::read(&protected).unwrap();
        for (dt, name, addr) in [
            (0, "first", 1),
            (12, "second", 1),
            (13, "third", 2),
            (60, "fourth", 1),
        ] {
            let mut row = event(time + dt);
            row.account = name.into();
            row.address = Some(std::net::Ipv4Addr::from(addr as u32).into());
            AccessFile::open(home.path(), 42)
                .unwrap()
                .append(&row)
                .unwrap();
        }
        assert!(
            fs::read(protected).unwrap() == before,
            "refusal changed the protected segment"
        );
        assert_eq!(refused.metadata().unwrap().len(), ROUTINE_DAY_BYTES);
        let mut counters = Vec::new();
        for f in home.path().read_dir().unwrap().flatten() {
            if f.file_name().to_string_lossy().contains(".counts") {
                for line in fs::read_to_string(f.path()).unwrap().lines() {
                    let row: Event = serde_json::from_str(line).unwrap();
                    assert!(row.account.is_empty());
                    assert!(row.failures() > 0);
                    counters.push((row.time, row.address.unwrap(), row.count));
                }
            }
        }
        counters.sort();
        let a = |id| std::net::IpAddr::from(std::net::Ipv4Addr::from(id));
        assert_eq!(
            counters,
            [(time, a(1u32), 2), (time, a(2), 1), (time + 60, a(1), 1)]
        );
        let counts = Counts::default();
        counts.restore(home.path(), time + 60).unwrap();
        assert_eq!(counts.recent(time + 60), [7, 1]);
        drop(refused);
        drop(log);
        AccessFile::open(home.path(), 72).unwrap();
        assert!(home.path().read_dir().unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("access-42.")
        }));
    }

    #[test]
    fn only_a_private_regular_log_accepts_records() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("log");
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        let target = home.path().join("existing");
        fs::write(&target, b"preserve").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let path = folder.join("access-42.jsonl");
        symlink(&target, &path).unwrap();
        assert!(AccessFile::open(&folder, 42).is_err());
        fs::remove_file(&path).unwrap();
        fs::hard_link(&target, &path).unwrap();
        assert!(AccessFile::open(&folder, 42).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"preserve");
        fs::remove_file(&path).unwrap();
        let alias = home.path().join("alias");
        symlink(&folder, &alias).unwrap();
        assert!(AccessFile::open(&alias, 42).is_err());
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(AccessFile::open(&folder, 42).is_err());
        assert!(!path.exists());
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn nothing_is_removed_on_windows() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("log");
        fs::create_dir(&folder).unwrap();
        let old = folder.join("access-42.jsonl");
        fs::write(&old, b"old").unwrap();
        // The timer and the opening of a day's file both take the folder this way.
        LogDirectory::existing(&folder, 72).unwrap();
        LogDirectory::open(&folder, 72).unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"old");
    }
}
