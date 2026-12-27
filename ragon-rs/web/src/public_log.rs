//! Access events for the public TLS listener. Only route classes and fixed reasons are logged.
//! Request bodies, query strings, cookies, and authorization headers never enter the writer.

use axum::{
    Router,
    extract::{Request, State},
    middleware::{self, Next},
    response::Response,
};
use serde::Serialize;
use std::{
    fs,
    io::{self, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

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

// The socket dispatch result is the relay's admission decision, before an upstream RPC reply.
// Only fixed names enter the log. Never serialize the frame, parameters or error message.
pub(crate) async fn relay_result(message: &serde_json::Value, admitted: bool) {
    let Ok(audit) = SOCKET.try_with(Clone::clone) else {
        return;
    };
    let rpc = &message["message"];
    let choice = if message["type"] == "work/send" && rpc["method"] == "config/value/write" {
        match (
            rpc["params"]["keyPath"].as_str(),
            rpc["params"]["value"].as_str(),
        ) {
            (Some("sandbox_mode"), Some("danger-full-access")) => Some("full-access"),
            (Some("approval_policy"), Some("never")) => Some("never-ask"),
            _ => None,
        }
    } else {
        None
    };
    if admitted && choice.is_none() {
        return;
    }
    let event = Event {
        time: now(),
        address: audit.address,
        account: audit.account,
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
        action: choice.map(str::to_owned),
        burst: false,
        lockout: false,
        count: 1,
    };
    persist(audit.writer, event).await;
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
            let file = match dir.regular(&format!("access-{n}.jsonl"), true) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                other => other?,
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if file.metadata()?.nlink() != 1 {
                    return Err(io::Error::other("access log has additional links"));
                }
            }
            file.lock_shared()?;
            for line in io::BufReader::new(file).lines() {
                let row: Event = serde_json::from_str(&line?)?;
                if row.time >= now.saturating_sub(86400) {
                    snapshot.add(row.time, row.failures(), row.lockout);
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
    #[serde(default = "one", skip_serializing_if = "single")]
    count: u64,
}
fn one() -> u64 {
    1
}
fn single(count: &u64) -> bool {
    *count == 1
}
impl Event {
    fn failures(&self) -> u64 {
        if self.route == "/auth/login" && self.status >= 400 {
            self.count
        } else {
            0
        }
    }
}

struct AccessFile {
    day: u64,
    file: fs::File,
    second: u64,
    // Offsets belong to this open file. Session and limiter transitions always get a separate row.
    repeated: std::collections::HashMap<Vec<u8>, (u64, u64)>,
}

struct Writer {
    folder: PathBuf,
    current: Option<AccessFile>,
    warned: bool,
    monitor: Option<PathBuf>,
    last_notice: Option<u64>,
    counts: Arc<Counts>,
}

fn expired(name: &str, today: u64) -> bool {
    let Some(day) = name
        .strip_prefix("access-")
        .and_then(|n| n.strip_suffix(".jsonl"))
        .and_then(|n| n.parse::<u64>().ok())
    else {
        return false;
    };
    name == format!("access-{day}.jsonl") && day < today.saturating_sub(29)
}

impl AccessFile {
    fn open(folder: &std::path::Path, day: u64) -> io::Result<Self> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(folder)?;
        let name = format!("access-{day}.jsonl");
        #[cfg(unix)]
        let file: fs::File = {
            use rustix::fs::{AtFlags, Dir, Mode, OFlags, open, openat, unlinkat};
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
                    // Relative unlink never follows a link and cannot remove a directory.
                    if let Err(e) = unlinkat(&dir, entry.file_name(), AtFlags::empty()) {
                        if e != rustix::io::Errno::NOENT {
                            return Err(e.into());
                        }
                    }
                }
            }
            let file: fs::File = openat(
                &dir,
                name.as_str(),
                OFlags::WRONLY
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
            file
        };
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            let _directory = crate::public_cert::InputDirectory::open(folder)?;
            for entry in folder.read_dir()? {
                let entry = entry?;
                if entry.file_name().to_str().is_some_and(|n| expired(n, day))
                    && entry.file_type()?.is_file()
                {
                    fs::remove_file(entry.path())?;
                }
            }
            let file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .custom_flags(0x0020_0000)
                .open(folder.join(name))?;
            let metadata = file.metadata()?;
            if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("access log is not a plain file"));
            }
            crate::windows_access::check(&file, crate::windows_access::Readers::OwnAndMachine)?;
            file
        };
        Ok(Self {
            day,
            file,
            second: 0,
            repeated: Default::default(),
        })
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
            self.repeated.clear();
        }
        let mut row = serde_json::to_vec(event)?;
        if event.status >= 400 && !event.lockout && !event.burst && event.action.is_none() {
            if let Some((offset, count)) = self.repeated.get_mut(&row) {
                self.file.seek(SeekFrom::Start(*offset))?;
                let next = *count + 1;
                self.file.write_all(format!("{next:20}").as_bytes())?;
                *count = next;
                return Ok(());
            }
            if self.repeated.len() < 2048 {
                // Fixed-width JSON number: identical refusals from one address in a second
                // occupy one line, including their count, even if the listener restarts.
                let key = row.clone();
                row.pop();
                row.extend_from_slice(b",\"count\":");
                let offset = self.file.seek(SeekFrom::End(0))? + row.len() as u64;
                row.extend_from_slice(b"                   1}\n");
                self.file.write_all(&row)?;
                self.repeated.insert(key, (offset, 1));
                return Ok(());
            }
        }
        self.file.seek(SeekFrom::End(0))?;
        row.push(b'\n');
        self.file.write_all(&row)
    }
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
            let mut command = tokio::process::Command::new(monitor);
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
        let text = fs::read_to_string(folder.join(format!("access-{day}.jsonl"))).unwrap();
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
        let rows: Vec<Event> = fs::read_to_string(&path).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(rows.iter().map(|row| row.count).collect::<Vec<_>>(), [3, 3, 3]);

        // A pre-existing day's file at the routine budget. JSON accepts leading whitespace.
        let budget = 4 * 1024 * 1024;
        let old_len = log.file.metadata().unwrap().len();
        log.file.seek(SeekFrom::End(0)).unwrap();
        log.file.write_all(&vec![b' '; (budget - old_len) as usize]).unwrap();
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
        let rows: Vec<Event> = std::str::from_utf8(&bytes[budget as usize..]).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap()).collect();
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
        AccessFile::open(&folder, day + 30).unwrap();
        assert!(!base.exists() && !previous.exists() && !current.exists());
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
