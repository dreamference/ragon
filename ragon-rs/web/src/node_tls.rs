//! The node's own CA and server certificate, written in Rust by `ragon web`.
//!
//! The gate's `ModelGateTls` (`dreamference/vllm_server/model_gate_tls.py`) writes the same folder,
//! and the disk protocol stands in that module's opening text. This writer follows it step by step:
//! the same lock, generations, flush order, switch of `current`, records and compatibility links, so
//! either writer continues what the other left, and two that start together issue one certificate.
//! On a Linux node both run; a Windows or macOS node has this one alone.
//!
//! The CA is named `Ragon node CA <host>` and lasts 30 years; the same key, subject and constraints
//! are issued again when at most 855 days are left. The server certificate covers the node's names
//! plus `127.0.0.1` and `::1`, lasts 825 days and never longer than the CA, and is issued again when
//! its names changed or 30 days are left ([`needs_server_certificate`]).

use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use rcgen::BasicConstraints;
use rcgen::CertificateParams;
use rcgen::CustomExtension;
use rcgen::DistinguishedName;
use rcgen::DnType;
use rcgen::DnValue;
use rcgen::ExtendedKeyUsagePurpose;
use rcgen::IsCa;
use rcgen::Issuer;
use rcgen::KeyIdMethod;
use rcgen::KeyPair;
use rcgen::KeyUsagePurpose;
use rcgen::PublicKeyData;
use rcgen::SanType;
use rcgen::SerialNumber;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use time::OffsetDateTime;
use x509_parser::prelude::FromDer;
use x509_parser::prelude::X509Certificate;

use crate::auth;

pub const CA_CERT: &str = "ca.pem";
pub const CA_KEY: &str = "ca.key";
pub const SERVER_CERT: &str = "server.pem";
pub const SERVER_KEY: &str = "server.key";
pub const CA_YEARS: i32 = 30;
pub const SERVER_DAYS: i64 = 825;
/// A server certificate this close to its end is issued again.
pub const RENEW_DAYS: i64 = 30;
pub const CA_NAME: &str = "Ragon node CA";
pub const LOOPBACK_NAME: &str = "localhost";
const LOOPBACK_ADDRESSES: [std::net::IpAddr; 2] =
    [std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)];

/// How long a running server waits between two looks at its certificate.
const LOOK_EVERY: Duration = Duration::from_secs(12 * 60 * 60);

const HOST_FILES: [&str; 4] = [CA_KEY, SERVER_KEY, CA_CERT, SERVER_CERT];
const GENERATIONS: &str = "generations";
const CURRENT: &str = "current";
const ROLLBACK: &str = ".current.rollback";
const PREVIOUS: &str = "previous";
const VALIDITY: &str = "validity";
const LAST_LOOK: &str = "last-look";
const AUTHORITY_COMMIT: &str = "authority-commit";
/// 2027-01-01T00:00:00Z: a clock before this date is wrong (the gate's `BUILD_NOT_BEFORE`).
const BUILD_NOT_BEFORE: i64 = 1_798_761_600;
const BEFORE_THE_BUILD: &str = "the certificate was not renewed: the clock is before the build date";
const BEFORE_THE_LAST_LOOK: &str = "the certificate was not renewed: the clock is earlier than the last look";

/// The time the certificate work goes by, and how often a waiting look asks for it. The program
/// always uses [`Clock::machine`]; only tests build another one, and nothing outside the process
/// can set it.
#[derive(Clone)]
pub struct Clock {
    now: Arc<dyn Fn() -> OffsetDateTime + Send + Sync>,
    wake: Duration,
}

impl Clock {
    pub fn machine() -> Self {
        Self { now: Arc::new(OffsetDateTime::now_utc), wake: Duration::from_secs(60) }
    }

    pub(crate) fn now(&self) -> OffsetDateTime {
        (self.now)()
    }
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Clock").field("wake", &self.wake).finish_non_exhaustive()
    }
}

/// What gives the names the certificate is to cover, asked again at each look.
pub(crate) type Names = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// What one look at the folder did.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Looked {
    /// Whether another generation is current now.
    pub changed: bool,
    /// Why nothing was renewed although the look was made: the clock.
    pub warning: Option<&'static str>,
}

/// The names the server certificate covers, as the gate's `ModelGateTls.names`: `<short>.local`,
/// the computer's name as it is, `localhost`, then the overlay name when the node is a
/// remote-access peer. `host` may carry a domain; the short name is its first label.
pub fn names(host: &str, overlay: Option<&str>) -> Vec<String> {
    let mut wanted = Vec::new();
    let short = host.split('.').next().unwrap_or_default();
    if !short.is_empty() {
        wanted.push(format!("{short}.local"));
        wanted.push(host.to_string());
    }
    wanted.push(LOOPBACK_NAME.to_string());
    if let Some(overlay) = overlay.filter(|name| !name.is_empty()) {
        wanted.push(overlay.to_string());
    }
    let mut seen = std::collections::HashSet::new();
    wanted.retain(|name| seen.insert(name.clone()));
    wanted
}

/// Makes the CA once and a server certificate for `names` when there is none that fits.
/// Returns whether another generation is current now.
pub fn ensure(dir: &Path, host_label: &str, names: &[String]) -> Result<bool, String> {
    let looked = ensure_at(dir, host_label, &|| names.to_vec(), &Clock::machine())?;
    if let Some(warning) = looked.warning {
        eprintln!("ragon web: {warning}");
    }
    Ok(looked.changed)
}

/// One look under the generation lock. The names and the time are read after the lock is held:
/// a writer that waited for another one decides on what is true then, and finds nothing to do.
pub(crate) fn ensure_at(
    dir: &Path,
    host_label: &str,
    names: &dyn Fn() -> Vec<String>,
    clock: &Clock,
) -> Result<Looked, String> {
    let _generation = lock_generation(dir)?;
    ensure_locked(dir, host_label, &names(), clock.now())
}

/// Looks at the folder again every [`LOOK_EVERY`] for as long as `serving` is in use, so a server
/// that runs for years renews its certificate by itself. The wait is for the clock on the wall: a
/// computer that slept looks soon after it wakes. Each look has a thread of its own, for it may
/// wait for another writer's lock, and no handshake or stop of the server waits for it.
pub(crate) fn keep_renewed(
    serving: Weak<dyn rustls::server::ResolvesServerCert>,
    dir: PathBuf,
    host_label: String,
    names: Names,
    clock: Clock,
) {
    let mut looked = (clock.now(), Instant::now());
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(clock.wake).await;
            if serving.strong_count() == 0 {
                return;
            }
            let now = clock.now();
            if (now - looked.0).unsigned_abs() < LOOK_EVERY && looked.1.elapsed() < LOOK_EVERY {
                continue;
            }
            looked = (now, Instant::now());
            let (done, result) = tokio::sync::oneshot::channel();
            let (dir, host_label, names, clock) = (dir.clone(), host_label.clone(), names.clone(), clock.clone());
            std::thread::spawn(move || {
                let _ = done.send(ensure_at(&dir, &host_label, &*names, &clock));
            });
            match result.await {
                Ok(Ok(Looked { warning: Some(warning), .. })) => eprintln!("ragon web: {warning}"),
                Ok(Err(err)) => eprintln!("The node's certificate could not be renewed ({err}); the one in use stays."),
                _ => {}
            }
        }
    });
}

/// Serializes the web server's certificate writers and readers across processes.
pub(crate) fn lock_generation(dir: &Path) -> Result<std::fs::File, String> {
    if !dir.is_dir() {
        auth::private_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    }
    let path = dir.join("generation.lock");
    let mut options = std::fs::OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(&path).map_err(|err| format!("{}: {err}", path.display()))?;
    lock.lock().map_err(|err| format!("{}: {err}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let open = std::fs::metadata(dir).is_ok_and(|meta| meta.permissions().mode() & 0o077 != 0);
        if open {
            auth::private_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
        }
    }
    Ok(lock)
}

/// The look itself, under the generation lock that the caller keeps.
pub(crate) fn ensure_locked(
    dir: &Path,
    host_label: &str,
    wanted: &[String],
    now: OffsetDateTime,
) -> Result<Looked, String> {
    let before = current_snapshot(dir);
    let warning = look(dir, host_label, wanted, now)?;
    Ok(Looked { changed: current_snapshot(dir) != before, warning })
}

fn look(dir: &Path, host_label: &str, wanted: &[String], now: OffsetDateTime) -> Result<Option<&'static str>, String> {
    let stable = snapshots(dir).into_iter().find(|path| usable_pair(dir, path));
    let source = match &stable {
        Some(source) => source.clone(),
        None => authority_source(dir, now)?,
    };
    let epoch = now.unix_timestamp();
    // A machine that never had an authority gets its first one whatever the clock says.
    if (source.join(CA_KEY).is_file() || epoch >= BUILD_NOT_BEFORE)
        && let Some(warning) = clock_holds(dir, epoch)?
    {
        return Ok(Some(warning));
    }
    let renew_ca = authority_due(&source, now)?;
    let mut source = source;
    if stable.is_some() {
        if source.parent() == Some(&dir.join(GENERATIONS)) {
            restore_pointer(dir, &source)?;
        } else {
            source = adopt(dir, &source)?;
        }
    }
    if !renew_ca && !needs_server_certificate(&source, wanted, now) {
        return Ok(None);
    }
    let snapshot = new_generation(dir)?;
    if renew_ca {
        create_ca(&snapshot, host_label, &source, now)?;
    } else {
        copy_files(&source, &snapshot, &[CA_CERT, CA_KEY])?;
    }
    create_server_certificate(&snapshot, wanted, now)?;
    publish(dir, &snapshot, stable.is_some().then_some(source.as_path()))?;
    Ok(None)
}

// ---- the folder -----------------------------------------------------------------------------

/// Whether folders have the Windows form: a regular `current` file and copies for links.
pub(crate) fn windows_form() -> bool {
    #[cfg(test)]
    if tests::WINDOWS_FORM.get() {
        return true;
    }
    cfg!(windows)
}

/// Every write, flush and rename below passes here first, so a test can end the process's work at
/// each of them.
fn step() -> io::Result<()> {
    #[cfg(test)]
    tests::cut()?;
    Ok(())
}

fn at(path: &Path) -> impl Fn(io::Error) -> String {
    let path = path.display().to_string();
    move |err| format!("{path}: {err}")
}

fn generation_name(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// A folder itself, not a link or a junction to one.
fn real_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !reparse_point(&meta))
}

#[cfg(windows)]
fn reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn reparse_point(_meta: &std::fs::Metadata) -> bool {
    false
}

fn is_link(path: &Path) -> bool {
    path.is_symlink()
}

/// Whether `path` is the link that the protocol puts beside `current` for the file of that name.
pub(crate) fn is_alias(path: &Path) -> bool {
    let Some(name) = path.file_name() else { return false };
    std::fs::read_link(path).is_ok_and(|target| target == Path::new(CURRENT).join(name))
}

/// The generation ID in a record file.
fn recorded_name(path: &Path) -> Option<String> {
    use std::io::Read as _;

    let mut text = String::new();
    std::fs::File::open(path).ok()?.take(34).read_to_string(&mut text).ok()?;
    Some(text.strip_suffix('\n').unwrap_or(&text).to_string())
}

fn generation_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let parent = dir.join(GENERATIONS);
    let path = parent.join(name);
    (generation_name(name) && real_directory(&parent) && real_directory(&path)).then_some(path)
}

/// The generation `current` names; a `current` that a backup brought back as a folder is one itself.
pub(crate) fn current_snapshot(dir: &Path) -> Option<PathBuf> {
    let current = dir.join(CURRENT);
    if real_directory(&current) {
        return Some(current);
    }
    let meta = std::fs::symlink_metadata(&current).ok()?;
    let name = if meta.is_symlink() {
        let target = std::fs::read_link(&current).ok()?;
        if target.parent() != Some(Path::new(GENERATIONS)) {
            return None;
        }
        target.file_name()?.to_str()?.to_string()
    } else if meta.is_file() {
        recorded_name(&current)?
    } else {
        return None;
    };
    generation_path(dir, &name)
}

fn previous_name(snapshot: &Path) -> String {
    let record = snapshot.join(PREVIOUS);
    if is_link(&record) { String::new() } else { recorded_name(&record).unwrap_or_default() }
}

/// `snapshot` and the generations before it, until one is missing or comes again.
fn history(dir: &Path, snapshot: Option<PathBuf>) -> Vec<PathBuf> {
    let mut chain = Vec::new();
    let mut next = snapshot;
    while let Some(snapshot) = next.filter(|snapshot| !chain.contains(snapshot)) {
        next = generation_path(dir, &previous_name(&snapshot));
        chain.push(snapshot);
    }
    chain
}

fn generation_dirs(dir: &Path) -> Vec<PathBuf> {
    let parent = dir.join(GENERATIONS);
    if !real_directory(&parent) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&parent) else { return Vec::new() };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(generation_name))
        .map(|entry| entry.path())
        .filter(|path| real_directory(path))
        .collect()
}

fn recovery_candidates(dir: &Path) -> Vec<PathBuf> {
    let candidates = generation_dirs(dir);
    let parents: std::collections::HashSet<String> = candidates.iter().map(|path| previous_name(path)).collect();
    let name = |path: &Path| path.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_string();
    let mut ordered: Vec<_> = candidates
        .into_iter()
        .map(|path| {
            let (validity, name) = (validity(&path), name(&path));
            ((validity.is_some(), !parents.contains(&name), validity.unwrap_or((0, 0)), name), path)
        })
        .collect();
    ordered.sort();
    ordered.into_iter().rev().map(|(_, path)| path).collect()
}

/// Whether a certificate file stands beside `current` itself, not as the link to it.
fn has_flat_files(dir: &Path) -> bool {
    HOST_FILES.iter().any(|name| {
        let path = dir.join(name);
        path.is_file() && !is_link(&path)
    })
}

/// The places a pair can be in, best first: flat files (a 0.9.12 writer's), then the current
/// generation and the ones before it, or every generation when `current` is lost.
pub(crate) fn snapshots(dir: &Path) -> Vec<PathBuf> {
    let current = current_snapshot(dir);
    let mut places = Vec::new();
    // The Windows copies beside `current` are refreshed after the switch, so they come after it.
    if (!windows_form() || current.is_none()) && has_flat_files(dir) {
        places.push(dir.to_path_buf());
    }
    places.extend(if current.is_none() { recovery_candidates(dir) } else { history(dir, current) });
    places
}

/// Whether `dir` holds a node authority or a trace of one, so that its certificate is ours to renew.
pub(crate) fn known(dir: &Path) -> bool {
    [CA_CERT, CA_KEY, CURRENT, ROLLBACK, AUTHORITY_COMMIT]
        .iter()
        .any(|name| dir.join(name).symlink_metadata().is_ok())
        || !generation_dirs(dir).is_empty()
}

fn flush_directory(path: &Path) -> Result<(), String> {
    step().map_err(at(path))?;
    #[cfg(unix)]
    std::fs::File::open(path).and_then(|folder| folder.sync_all()).map_err(at(path))?;
    Ok(())
}

fn temporary(path: &Path) -> PathBuf {
    path.with_file_name(format!(".{}.new", path.file_name().unwrap_or_default().to_string_lossy()))
}

fn remove_if_there(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

fn rename(from: &Path, to: &Path) -> Result<(), String> {
    step().map_err(at(to))?;
    // A reader that opened the old file without sharing its removal blocks the replacement on
    // Windows for as long as it reads.
    #[cfg(windows)]
    for _ in 0..50 {
        match std::fs::rename(from, to) {
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(32) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            result => return result.map_err(at(to)),
        }
    }
    std::fs::rename(from, to).map_err(at(to))
}

/// A whole file, flushed, under its name or not at all.
fn write_durable(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write as _;

    let staging = temporary(path);
    let write = || -> io::Result<()> {
        step()?;
        remove_if_there(&staging)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&staging)?;
        step()?;
        file.write_all(data)?;
        step()?;
        file.sync_all()
    };
    write().map_err(at(path))?;
    rename(&staging, path)
}

fn make_directory(path: &Path) -> io::Result<()> {
    step()?;
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// 32 lowercase hex digits of a random UUID, as the gate writes them.
fn new_name() -> String {
    let mut bytes: [u8; 16] = rand::random();
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn new_generation(dir: &Path) -> Result<PathBuf, String> {
    let generations = dir.join(GENERATIONS);
    if !generations.is_dir() {
        make_directory(&generations).map_err(at(&generations))?;
    }
    let snapshot = generations.join(new_name());
    make_directory(&snapshot).map_err(at(&snapshot))?;
    Ok(snapshot)
}

fn copy_files(source: &Path, target: &Path, files: &[&str]) -> Result<(), String> {
    for name in files {
        let data = std::fs::read(source.join(name)).map_err(at(&source.join(name)))?;
        write_durable(&target.join(name), &data)?;
    }
    Ok(())
}

#[cfg(unix)]
fn link(path: &Path, target: &Path) -> Result<(), String> {
    if std::fs::read_link(path).is_ok_and(|old| old == target) {
        return Ok(());
    }
    let staging = temporary(path);
    step()
        .and_then(|()| remove_if_there(&staging))
        .and_then(|()| std::os::unix::fs::symlink(target, &staging))
        .map_err(at(path))?;
    rename(&staging, path)
}

/// Only the Windows form exists on Windows.
#[cfg(not(unix))]
fn link(path: &Path, _target: &Path) -> Result<(), String> {
    Err(format!("{}: links are not used here", path.display()))
}

/// The files under the names 0.9.12 and other readers know, once their generation is current.
fn aliases(dir: &Path, snapshot: &Path) -> Result<(), String> {
    for name in HOST_FILES {
        let alias = dir.join(name);
        if windows_form() {
            let data = std::fs::read(snapshot.join(name)).map_err(at(&snapshot.join(name)))?;
            if is_link(&alias) || !alias.is_file() || std::fs::read(&alias).map_err(at(&alias))? != data {
                write_durable(&alias, &data)?;
            }
        } else {
            link(&alias, &Path::new(CURRENT).join(name))?;
        }
    }
    Ok(())
}

/// Moves a pointer that a backup brought back as a folder among the generations.
fn save_materialized(dir: &Path, pointer: &Path) -> Result<Option<PathBuf>, String> {
    if !real_directory(pointer) {
        return Ok(None);
    }
    let restored = dir.join(GENERATIONS).join(new_name());
    rename(pointer, &restored)?;
    Ok(Some(restored))
}

fn point_to(dir: &Path, pointer: &str, snapshot: &Path) -> Result<(), String> {
    let pointer = dir.join(pointer);
    save_materialized(dir, &temporary(&pointer))?;
    let name = snapshot.file_name().unwrap_or_default();
    if windows_form() {
        write_durable(&pointer, format!("{}\n", name.to_string_lossy()).as_bytes())
    } else {
        link(&pointer, &Path::new(GENERATIONS).join(name))
    }
}

/// Makes `snapshot` the current generation. Readers see the old one or the new one, whole.
fn switch(dir: &Path, snapshot: &Path, previous: Option<&Path>) -> Result<(), String> {
    let (current, rollback, marker) = (dir.join(CURRENT), dir.join(ROLLBACK), dir.join(AUTHORITY_COMMIT));
    if marker.symlink_metadata().is_err() {
        // From here on a folder without a usable authority is a fault, not a first start.
        flush_directory(snapshot)?;
        flush_directory(&dir.join(GENERATIONS))?;
        write_durable(&marker, b"1\n")?;
        flush_directory(dir)?;
    }
    let restored = save_materialized(dir, &current)?;
    let previous = previous.map(Path::to_path_buf).or(restored);
    if let Some(previous) = &previous {
        save_materialized(dir, &rollback)?;
        point_to(dir, ROLLBACK, previous)?;
    }
    point_to(dir, CURRENT, snapshot)?;
    flush_directory(dir).inspect_err(|_| {
        // The switch may not last: go back to what does, as far as the disk still lets us.
        let _ = match previous {
            Some(_) => rename(&rollback, &current),
            None => step().and_then(|()| std::fs::remove_file(&current)).map_err(at(&current)),
        };
    })
}

fn publish(dir: &Path, snapshot: &Path, previous: Option<&Path>) -> Result<(), String> {
    let pair = checked_pair(snapshot)?;
    let (start, end) = (pair.ca.0.max(pair.leaf.0), pair.ca.1.min(pair.leaf.1));
    let record = format!("{} {}\n", start.unix_timestamp(), end.unix_timestamp());
    write_durable(&snapshot.join(VALIDITY), record.as_bytes())?;
    if let Some(name) = previous.and_then(Path::file_name) {
        write_durable(&snapshot.join(PREVIOUS), format!("{}\n", name.to_string_lossy()).as_bytes())?;
    }
    flush_directory(snapshot)?;
    flush_directory(&dir.join(GENERATIONS))?;
    switch(dir, snapshot, previous)?;
    aliases(dir, snapshot)
}

/// Brings a checked pair from outside the generations among them, before its files are replaced.
fn adopt(dir: &Path, source: &Path) -> Result<PathBuf, String> {
    let previous = history(dir, current_snapshot(dir))
        .into_iter()
        .find(|path| path.parent() == Some(&dir.join(GENERATIONS)) && usable_pair(dir, path));
    if let Some(previous) = &previous {
        let same = |name: &&str| {
            let read = |place: &Path| std::fs::read(place.join(name)).ok();
            read(source).is_some_and(|data| read(previous) == Some(data))
        };
        if HOST_FILES.iter().all(same) {
            restore_pointer(dir, previous)?;
            return Ok(previous.clone());
        }
    }
    let snapshot = new_generation(dir)?;
    copy_files(source, &snapshot, &HOST_FILES)?;
    publish(dir, &snapshot, previous.as_deref())?;
    Ok(snapshot)
}

fn restore_pointer(dir: &Path, source: &Path) -> Result<(), String> {
    if current_snapshot(dir).as_deref() != Some(source) {
        switch(dir, source, Some(source))?;
    }
    aliases(dir, source)
}

// ---- the clock ------------------------------------------------------------------------------

/// Two decimal numbers of a record file.
fn two_numbers(path: &Path) -> io::Result<Option<(i64, i64)>> {
    let bytes = std::fs::read(path)?;
    let Ok(text) = std::str::from_utf8(&bytes) else { return Ok(None) };
    let mut fields = text.split_ascii_whitespace().map(|field| field.parse().ok());
    Ok(match (fields.next(), fields.next(), fields.next()) {
        (Some(Some(first)), Some(Some(second)), None) => Some((first, second)),
        _ => None,
    })
}

/// The dates in which both certificates of a generation hold, in UTC seconds.
fn validity(snapshot: &Path) -> Option<(i64, i64)> {
    two_numbers(&snapshot.join(VALIDITY)).ok().flatten().filter(|(start, end)| start <= end)
}

/// Why the clock cannot be trusted for a renewal. One backward look is held and noted; the next
/// look takes the new time.
fn clock_holds(dir: &Path, epoch: i64) -> Result<Option<&'static str>, String> {
    if epoch < BUILD_NOT_BEFORE {
        return Ok(Some(BEFORE_THE_BUILD));
    }
    let path = dir.join(LAST_LOOK);
    let record = match two_numbers(&path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(at(&path)(err)),
        record => record.ok().flatten().filter(|(last, held)| *last >= 0 && matches!(held, 0 | 1)),
    };
    let note = |text: String| write_durable(&path, text.as_bytes()).and_then(|()| flush_directory(dir));
    if let Some((last, 0)) = record
        && epoch < last
    {
        note(format!("{last} 1\n"))?;
        return Ok(Some(BEFORE_THE_LAST_LOOK));
    }
    if record != Some((epoch, 0)) {
        note(format!("{epoch} 0\n"))?;
    }
    Ok(None)
}

// ---- the certificates -----------------------------------------------------------------------

type Dates = (OffsetDateTime, OffsetDateTime);

/// A pair whose certificates and keys were checked against each other.
struct Pair {
    ca: Dates,
    leaf: Dates,
    names: Option<Vec<String>>,
}

fn days(n: i64) -> time::Duration {
    time::Duration::days(n)
}

fn dates(certificate: &X509Certificate) -> Dates {
    (certificate.validity().not_before.to_datetime(), certificate.validity().not_after.to_datetime())
}

fn read_certificate(path: &Path) -> Result<CertificateDer<'static>, String> {
    let data = std::fs::read(path).map_err(at(path))?;
    CertificateDer::from_pem_slice(&data).map_err(|err| format!("{}: {err}", path.display()))
}

fn parse<'a>(path: &Path, der: &'a CertificateDer) -> Result<X509Certificate<'a>, String> {
    X509Certificate::from_der(der).map(|(_, certificate)| certificate).map_err(|err| format!("{}: {err}", path.display()))
}

/// The key in `path`, which must be the one `certificate` was made for.
fn matching_key(path: &Path, certificate: &X509Certificate) -> Result<KeyPair, String> {
    let text = std::fs::read_to_string(path).map_err(at(path))?;
    let key = KeyPair::from_pem(&text).map_err(|err| format!("{}: {err}", path.display()))?;
    if key.der_bytes() != certificate.public_key().subject_public_key.data.as_ref() {
        return Err(format!("{}: does not match its certificate", path.display()));
    }
    Ok(key)
}

fn check_authority(path: &Path, ca: &X509Certificate) -> Result<(), String> {
    let signed = ca.issuer().as_raw() == ca.subject().as_raw() && ca.verify_signature(None).is_ok();
    if signed && ca.is_ca() { Ok(()) } else { Err(format!("{}: is not a node authority", path.display())) }
}

/// Whether the authority `ca` signed `leaf`.
fn chains_to(leaf: &X509Certificate, ca: &X509Certificate) -> bool {
    leaf.issuer().as_raw() == ca.subject().as_raw() && leaf.verify_signature(Some(ca.public_key())).is_ok()
}

/// The first certificate in `path`, which the server reads while it runs: a plain file of limited size.
fn bounded_certificate(path: &Path) -> Result<CertificateDer<'static>, String> {
    let (data, _) = crate::public_cert::read_input(path, false, crate::public_cert::MAX_PEM).map_err(at(path))?;
    CertificateDer::from_pem_slice(&data).map_err(|err| format!("{}: {err}", path.display()))
}

/// Whether the authority beside the certificate file `path` signed its `leaf`, for a file of a
/// generation in `dir`; any other file is somebody's own and passes. Err when that authority cannot
/// be read.
pub(crate) fn signed_in_its_generation(dir: &Path, path: &Path, leaf: &CertificateDer) -> Result<bool, String> {
    let Some(place) = path.parent().filter(|place| {
        place.starts_with(dir.join(GENERATIONS)) || *place == dir.join(CURRENT)
    }) else {
        return Ok(true);
    };
    let ca_path = place.join(CA_CERT);
    let ca_der = bounded_certificate(&ca_path)?;
    Ok(chains_to(&parse(path, leaf)?, &parse(&ca_path, &ca_der)?))
}

/// The public key of the authority that signed `leaf` of the certificate file `path`: the authority
/// of its generation, or the one in `dir` for any other file. None for somebody's own certificate.
/// Err when that authority cannot be read.
pub(crate) fn authority_key(dir: &Path, path: &Path, leaf: &CertificateDer) -> Result<Option<Vec<u8>>, String> {
    let generation = path.parent().filter(|place| {
        place.starts_with(dir.join(GENERATIONS)) || *place == dir.join(CURRENT)
    });
    let mut ca_path = generation.unwrap_or(dir).join(CA_CERT);
    if generation.is_none() {
        if !ca_path.exists() {
            return Ok(None);
        }
        ca_path = ca_path.canonicalize().map_err(at(&ca_path))?;
    }
    let ca_der = bounded_certificate(&ca_path)?;
    let (leaf, ca) = (parse(path, leaf)?, parse(&ca_path, &ca_der)?);
    Ok(chains_to(&leaf, &ca).then(|| ca.public_key().raw.to_vec()))
}

/// Whether the authority with the public key `key` signed `leaf`.
pub(crate) fn issued_under(leaf: &CertificateDer, key: &[u8]) -> bool {
    use x509_parser::prelude::FromDer;

    let Ok((_, key)) = x509_parser::x509::SubjectPublicKeyInfo::from_der(key) else { return false };
    X509Certificate::from_der(leaf).is_ok_and(|(_, leaf)| leaf.verify_signature(Some(&key)).is_ok())
}

/// Whether the first pair in `dir` that is whole and within its dates at `now` covers `wanted`, so
/// that it can be served although this look could not finish.
pub(crate) fn serves(dir: &Path, wanted: &[String], now: OffsetDateTime) -> bool {
    let holds = |(start, end): Dates| start <= now && now <= end;
    snapshots(dir)
        .iter()
        .filter(|source| usable_pair(dir, source))
        .filter_map(|source| checked_pair(source).ok())
        .find(|pair| holds(pair.ca) && holds(pair.leaf))
        .and_then(|pair| pair.names)
        .is_some_and(|covered| wanted.iter().all(|name| covered.contains(name)))
}

fn checked_pair(dir: &Path) -> Result<Pair, String> {
    let (ca_path, leaf_path) = (dir.join(CA_CERT), dir.join(SERVER_CERT));
    let (ca_der, leaf_der) = (read_certificate(&ca_path)?, read_certificate(&leaf_path)?);
    let (ca, leaf) = (parse(&ca_path, &ca_der)?, parse(&leaf_path, &leaf_der)?);
    check_authority(&ca_path, &ca)?;
    if !chains_to(&leaf, &ca) {
        return Err(format!("{}: was not issued by the node authority", leaf_path.display()));
    }
    matching_key(&dir.join(SERVER_KEY), &leaf)?;
    if dir.join(CA_KEY).exists() {
        matching_key(&dir.join(CA_KEY), &ca)?;
    }
    Ok(Pair { ca: dates(&ca), leaf: dates(&leaf), names: dns_names(&leaf) })
}

/// Whether `files` of `source` are regular files, or the links the protocol makes to such files.
fn identity_files(dir: &Path, source: &Path, files: &[&str]) -> bool {
    files.iter().all(|name| {
        let mut path = source.join(name);
        if is_link(&path) {
            let expected = source == dir && is_alias(&path);
            let Some(current) = current_snapshot(dir).filter(|_| expected) else { return false };
            path = current.join(name);
            if is_link(&path) {
                return false;
            }
        }
        path.is_file()
    })
}

fn usable_pair(dir: &Path, source: &Path) -> bool {
    identity_files(dir, source, &HOST_FILES) && checked_pair(source).is_ok()
}

/// Where the authority is when no whole pair is left; `dir` itself on a first start. An authority
/// that was published and cannot be read is an error: a new one would lock every client out.
fn authority_source(dir: &Path, now: OffsetDateTime) -> Result<PathBuf, String> {
    let chain = history(dir, current_snapshot(dir));
    let found = std::iter::once(dir.to_path_buf())
        .chain(chain)
        .find(|source| identity_files(dir, source, &[CA_CERT, CA_KEY]) && authority_due(source, now).is_ok());
    if let Some(source) = found {
        return Ok(source);
    }
    let there = |path: PathBuf| path.symlink_metadata().is_ok();
    let published = [AUTHORITY_COMMIT, CURRENT, ROLLBACK, CA_CERT, CA_KEY].iter().any(|name| there(dir.join(name)))
        || generation_dirs(dir).iter().any(|snapshot| there(snapshot.join(VALIDITY)) || there(snapshot.join(PREVIOUS)));
    if published {
        return Err(format!("{}: no usable node TLS authority key and certificate", dir.display()));
    }
    Ok(dir.to_path_buf())
}

/// Whether the authority in `source` is to be issued (again) at `now`.
fn authority_due(source: &Path, now: OffsetDateTime) -> Result<bool, String> {
    let path = source.join(CA_CERT);
    if !path.exists() {
        return Ok(true);
    }
    let der = read_certificate(&path)?;
    let ca = parse(&path, &der)?;
    matching_key(&source.join(CA_KEY), &ca)?;
    check_authority(&path, &ca)?;
    let (start, end) = dates(&ca);
    Ok(start > now || end - now <= days(SERVER_DAYS + RENEW_DAYS))
}

/// A random serial number: an authority that signs again with the same key never repeats one.
fn serial_number() -> SerialNumber {
    let mut bytes: [u8; 20] = rand::random();
    bytes[0] = bytes[0] & 0x7f | 0x40;
    SerialNumber::from_slice(&bytes)
}

fn write_pair(dir: &Path, key: (&str, &str), certificate: (&str, String)) -> Result<(), String> {
    write_durable(&dir.join(key.0), key.1.as_bytes())?;
    write_durable(&dir.join(certificate.0), certificate.1.as_bytes())
}

/// Issues the authority into `dir`: the one in `previous` again, with its key, subject and
/// constraints, or a first one named for `host_label`.
fn create_ca(dir: &Path, host_label: &str, previous: &Path, now: OffsetDateTime) -> Result<(), String> {
    let (old_cert, old_key) = (previous.join(CA_CERT), previous.join(CA_KEY));
    let mut params = CertificateParams::default();
    let prior = if old_cert.exists() { Some(read_certificate(&old_cert)?) } else { None };
    let prior = prior.as_ref().map(|der| parse(&old_cert, der)).transpose()?;
    let (key, key_text) = match &prior {
        Some(prior) => {
            let key = matching_key(&old_key, prior)?;
            (key, std::fs::read_to_string(&old_key).map_err(at(&old_key))?)
        }
        None if old_key.exists() => {
            let text = std::fs::read_to_string(&old_key).map_err(at(&old_key))?;
            (KeyPair::from_pem(&text).map_err(|err| format!("{}: {err}", old_key.display()))?, text)
        }
        None => {
            let key = KeyPair::generate().map_err(|err| err.to_string())?;
            let text = key.serialize_pem();
            (key, text)
        }
    };
    match &prior {
        Some(prior) => {
            params.distinguished_name = same_subject(prior)?;
            params.is_ca = IsCa::NoCa; // The extensions are the prior certificate's own bytes.
            params.custom_extensions = prior.extensions().iter().map(same_extension).collect::<Result<_, _>>()?;
        }
        None => {
            let host = host_label.split('.').next().unwrap_or_default();
            let common: String = format!("{CA_NAME} {host}").chars().take(64).collect();
            params.distinguished_name.push(DnType::CommonName, common);
            params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
            params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
            // The identifier the gate derives for the same key: its leaves name the authority by it.
            let id = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA1_FOR_LEGACY_USE_ONLY, key.der_bytes());
            params.key_identifier_method = KeyIdMethod::PreSpecified(id.as_ref().to_vec());
        }
    }
    params.serial_number = Some(serial_number());
    params.not_before = now - days(1);
    let year = now.year() + CA_YEARS;
    params.not_after = now
        .replace_year(year)
        .or_else(|_| now.replace_day(28).and_then(|now| now.replace_year(year)))
        .map_err(|err| err.to_string())?;
    let certificate = params.self_signed(&key).map_err(|err| err.to_string())?;
    if let Some(prior) = &prior {
        let issued = parse(&dir.join(CA_CERT), certificate.der())?;
        let parts = |ca: &X509Certificate| {
            ca.extensions().iter().map(|one| (one.oid.to_id_string(), one.critical, one.value.to_vec())).collect::<Vec<_>>()
        };
        if issued.subject().as_raw() != prior.subject().as_raw() || parts(&issued) != parts(prior) {
            return Err(format!("{}: the authority could not be issued again unchanged", old_cert.display()));
        }
    }
    write_pair(dir, (CA_KEY, &key_text), (CA_CERT, certificate.pem()))
}

fn oid(parts: &x509_parser::der_parser::oid::Oid) -> Result<Vec<u64>, String> {
    parts.iter().map(Iterator::collect).ok_or_else(|| format!("{parts}: an unreadable object identifier"))
}

fn same_subject(prior: &X509Certificate) -> Result<DistinguishedName, String> {
    use x509_parser::der_parser::asn1_rs::Tag;

    let mut subject = DistinguishedName::new();
    for attribute in prior.subject().iter_attributes() {
        let text = attribute.as_str().map_err(|err| err.to_string())?;
        let value = match attribute.attr_value().header.tag() {
            Tag::PrintableString => DnValue::PrintableString(text.try_into().map_err(|err: rcgen::Error| err.to_string())?),
            Tag::Ia5String => DnValue::Ia5String(text.try_into().map_err(|err: rcgen::Error| err.to_string())?),
            _ => DnValue::Utf8String(text.to_string()),
        };
        subject.push(DnType::from_oid(&oid(attribute.attr_type())?), value);
    }
    Ok(subject)
}

fn same_extension(prior: &x509_parser::extensions::X509Extension) -> Result<CustomExtension, String> {
    let mut extension = CustomExtension::from_oid_content(&oid(&prior.oid)?, prior.value.to_vec());
    extension.set_criticality(prior.critical);
    Ok(extension)
}

/// Whether to issue the server certificate again (the gate's rule): missing, not issued by this
/// CA, covering other DNS names, outliving the CA, or outside its dates but for [`RENEW_DAYS`].
pub fn needs_server_certificate(dir: &Path, names: &[String], now: OffsetDateTime) -> bool {
    let Ok(Pair { ca, leaf, names: Some(covered) }) = checked_pair(dir) else { return true };
    let covered: std::collections::BTreeSet<String> = covered.into_iter().collect();
    let wanted: std::collections::BTreeSet<String> = names.iter().cloned().collect();
    covered != wanted || leaf.1 > ca.1 || leaf.0 > now || leaf.1 - now <= days(RENEW_DAYS)
}

fn dns_names(certificate: &X509Certificate) -> Option<Vec<String>> {
    let names = certificate.subject_alternative_name().ok()??.value.general_names.iter();
    Some(
        names
            .filter_map(|name| match name {
                x509_parser::extensions::GeneralName::DNSName(dns) => Some(dns.to_string()),
                _ => None,
            })
            .collect(),
    )
}

/// The names the server certificate in `dir` covers; none when it cannot be read.
pub fn certified_names(dir: &Path) -> Vec<String> {
    let read = |place: PathBuf| {
        let path = place.join(SERVER_CERT);
        dns_names(&parse(&path, &read_certificate(&path).ok()?).ok()?)
    };
    places(dir).find_map(read).unwrap_or_default()
}

/// Where a reader looks for a file of the folder: the pairs, then the names beside them.
fn places(dir: &Path) -> impl Iterator<Item = PathBuf> {
    snapshots(dir).into_iter().chain(std::iter::once(dir.to_path_buf()))
}

/// The server certificate for `names` (and loopback by address), signed by the CA in `dir`.
fn create_server_certificate(dir: &Path, names: &[String], now: OffsetDateTime) -> Result<(), String> {
    let (ca_path, key_path) = (dir.join(CA_CERT), dir.join(CA_KEY));
    let ca_der = read_certificate(&ca_path)?;
    let ca = parse(&ca_path, &ca_der)?;
    let ca_key = matching_key(&key_path, &ca)?;
    let issuer = Issuer::from_ca_cert_der(&ca_der, ca_key).map_err(|err| format!("{}: {err}", ca_path.display()))?;
    let key = KeyPair::generate().map_err(|err| err.to_string())?;
    let mut params = CertificateParams::default();
    let mut subject = DistinguishedName::new();
    let first = names.first().map(String::as_str).unwrap_or(LOOPBACK_NAME);
    subject.push(DnType::CommonName, first.chars().take(64).collect::<String>());
    params.distinguished_name = subject;
    params.is_ca = IsCa::ExplicitNoCa;
    params.use_authority_key_identifier_extension = true;
    let mut alternatives = Vec::new();
    for name in names {
        alternatives.push(SanType::DnsName(name.clone().try_into().map_err(|err| format!("{name}: {err}"))?));
    }
    alternatives.extend(LOOPBACK_ADDRESSES.iter().map(|address| SanType::IpAddress(*address)));
    params.subject_alt_names = alternatives;
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.serial_number = Some(serial_number());
    params.not_before = now - days(1);
    params.not_after = (now + days(SERVER_DAYS)).min(dates(&ca).1);
    let certificate = params.signed_by(&key, &issuer).map_err(|err| err.to_string())?;
    write_pair(dir, (SERVER_KEY, &key.serialize_pem()), (SERVER_CERT, certificate.pem()))
}

/// The CA certificate clients pin (`/ragon/v1/ca.pem`), when the node has one.
pub fn ca_pem(dir: &Path) -> Option<String> {
    places(dir).find_map(|place| {
        std::fs::read_to_string(place.join(CA_CERT)).ok().filter(|text| text.contains("BEGIN CERTIFICATE"))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use rustls::pki_types::{CertificateDer, UnixTime};
    use time::OffsetDateTime;
    use tokio::net::TcpStream;
    use tokio_rustls::client::TlsStream;
    use x509_parser::prelude::X509Certificate;

    use super::*;

    const HOST: &str = "office-pc.example";
    const FILES: [&str; 4] = [CA_KEY, SERVER_KEY, CA_CERT, SERVER_CERT];

    thread_local! {
        /// How many steps this thread's writer may still take; None for all it wants.
        static STEPS: Cell<Option<usize>> = const { Cell::new(None) };
        /// Whether the writer meets one failed step and goes on, instead of ending there.
        static FAILS_ONCE: Cell<bool> = const { Cell::new(false) };
        /// Whether this thread writes and reads the form of the folder that Windows has.
        pub(crate) static WINDOWS_FORM: Cell<bool> = const { Cell::new(false) };
    }

    /// Fails at the step where the test ends the writer, and at every later one: it is gone.
    pub(super) fn cut() -> std::io::Result<()> {
        match STEPS.get() {
            None => Ok(()),
            Some(0) => {
                if FAILS_ONCE.get() {
                    STEPS.set(None);
                }
                Err(std::io::Error::other("the writer ended here"))
            }
            Some(left) => {
                STEPS.set(Some(left - 1));
                Ok(())
            }
        }
    }

    /// The time all parts of a test go by; only the test moves it.
    #[derive(Clone, Debug)]
    pub(crate) struct SharedTime(Arc<Mutex<OffsetDateTime>>);

    impl SharedTime {
        pub(crate) fn new() -> Self {
            Self(Arc::new(Mutex::new(at(2030, 1, 1))))
        }

        pub(crate) fn now(&self) -> OffsetDateTime {
            *self.0.lock().unwrap()
        }

        pub(crate) fn set(&self, now: OffsetDateTime) {
            *self.0.lock().unwrap() = now;
        }

        pub(crate) fn advance(&self, by: time::Duration) {
            *self.0.lock().unwrap() += by;
        }

        /// The clock a server is started with; its waiting looks ask for the time often.
        pub(crate) fn clock(&self) -> Clock {
            let time = self.clone();
            Clock { now: Arc::new(move || time.now()), wake: Duration::from_millis(20) }
        }
    }

    impl rustls::time_provider::TimeProvider for SharedTime {
        fn current_time(&self) -> Option<UnixTime> {
            Some(unix(self.now()))
        }
    }

    /// Midnight of a day, UTC.
    pub(crate) fn at(year: i32, month: u8, day: u8) -> OffsetDateTime {
        time::Date::from_calendar_date(year, month.try_into().unwrap(), day).unwrap().midnight().assume_utc()
    }

    fn unix(time: OffsetDateTime) -> UnixTime {
        UnixTime::since_unix_epoch(Duration::from_secs(time.unix_timestamp() as u64))
    }

    fn provider() -> Arc<rustls::crypto::CryptoProvider> {
        Arc::new(rustls::crypto::aws_lc_rs::default_provider())
    }

    fn roots(ca: &CertificateDer<'static>) -> Arc<rustls::RootCertStore> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(ca.clone()).unwrap();
        Arc::new(roots)
    }

    /// A client that trusts `ca` and lives at the test's time.
    fn client(ca: &CertificateDer<'static>, time: &SharedTime) -> Arc<rustls::ClientConfig> {
        let mut client = rustls::ClientConfig::builder_with_details(provider(), Arc::new(time.clone()))
            .with_safe_default_protocol_versions().unwrap()
            .with_root_certificates(roots(ca))
            .with_no_client_auth();
        client.resumption = rustls::client::Resumption::disabled();
        Arc::new(client)
    }

    /// Whether a client that trusts `ca` takes `leaf` at `time`, as a handshake decides it.
    fn accepted(ca: &CertificateDer<'static>, leaf: &CertificateDer, time: OffsetDateTime) -> bool {
        use rustls::client::danger::ServerCertVerifier as _;

        let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(roots(ca), provider()).build().unwrap();
        verifier.verify_server_cert(leaf, &[], &"localhost".try_into().unwrap(), &[], unix(time)).is_ok()
    }

    pub(crate) fn der(path: &Path) -> CertificateDer<'static> {
        CertificateDer::from_pem_file(path).unwrap()
    }

    fn parsed<'a>(der: &'a CertificateDer) -> X509Certificate<'a> {
        X509Certificate::from_der(der).unwrap().1
    }

    fn starts(der: &CertificateDer) -> OffsetDateTime {
        parsed(der).validity().not_before.to_datetime()
    }

    pub(crate) fn ends(der: &CertificateDer) -> OffsetDateTime {
        parsed(der).validity().not_after.to_datetime()
    }

    pub(crate) fn serial(der: &CertificateDer) -> String {
        parsed(der).raw_serial_as_string()
    }

    /// The web server's listener, started as `ragon web` starts it on a node that serves its LAN,
    /// answering each connection with what it was sent.
    pub(crate) struct Served {
        address: std::net::SocketAddr,
        pub(crate) time: SharedTime,
        pub(crate) folder: tempfile::TempDir,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Served {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl Served {
        pub(crate) async fn start() -> Self {
            use axum::serve::Listener as _;

            let (folder, time) = (tempfile::tempdir().unwrap(), SharedTime::new());
            let names = names(HOST, None);
            let mut opened =
                crate::cli::open_listeners(0, true, true, folder.path(), HOST, move || names.clone(), &time.clock()).await.unwrap();
            let port = opened.listeners[0].local_addr().unwrap().port();
            let mut listener =
                crate::tls::SniffingListener::with_lan_policy(opened.listeners.remove(0), opened.tls.unwrap(), true).unwrap();
            let task = tokio::spawn(async move {
                loop {
                    let (stream, _) = listener.accept().await;
                    tokio::spawn(async move {
                        let (mut from, mut to) = tokio::io::split(stream);
                        let _ = tokio::io::copy(&mut from, &mut to).await;
                    });
                }
            });
            Self { address: (std::net::Ipv4Addr::LOCALHOST, port).into(), time, folder, task }
        }

        pub(crate) fn ca(&self) -> CertificateDer<'static> {
            der(&self.folder.path().join(CA_CERT))
        }

        /// A new connection of a client that trusts the node's authority and lives at the same time.
        pub(crate) async fn connect(&self) -> std::io::Result<TlsStream<TcpStream>> {
            self.connect_trusting(&self.ca()).await
        }

        /// [`Self::connect`] of a client that was given `ca` before the folder changed.
        pub(crate) async fn connect_trusting(&self, ca: &CertificateDer<'static>) -> std::io::Result<TlsStream<TcpStream>> {
            let stream = TcpStream::connect(self.address).await?;
            tokio_rustls::TlsConnector::from(client(ca, &self.time)).connect("localhost".try_into().unwrap(), stream).await
        }

        /// The certificate new connections get once it is not `old` any more; nothing is started here.
        pub(crate) async fn renewed(&self, old: &CertificateDer<'static>) -> CertificateDer<'static> {
            let wait = async {
                loop {
                    if let Ok(leaf) = self.connect().await.map(|stream| leaf_of(&stream))
                        && leaf != *old
                    {
                        return leaf;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(20), wait).await.expect("the running server never showed a new certificate")
        }
    }

    pub(crate) fn leaf_of(stream: &TlsStream<TcpStream>) -> CertificateDer<'static> {
        stream.get_ref().1.peer_certificates().unwrap()[0].clone().into_owned()
    }

    fn names_of(label: &str) -> Vec<String> {
        names(label, None)
    }

    /// A fresh folder of this test's own, removed first if a run before left it.
    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-node-tls-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Leaves the four files alone in the folder, as the 0.9.12 writers had it.
    pub(crate) fn flatten(dir: &Path) {
        let files = FILES.map(|name| (name, std::fs::read(dir.join(name)).unwrap()));
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                std::fs::remove_dir_all(entry.path()).unwrap();
            } else {
                std::fs::remove_file(entry.path()).unwrap();
            }
        }
        for (name, data) in files {
            std::fs::write(dir.join(name), data).unwrap();
        }
    }

    /// The folder with its links as they are.
    pub(crate) fn copy_folder(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().flatten() {
            let target = to.join(entry.file_name());
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                copy_folder(&entry.path(), &target);
            } else if kind.is_symlink() {
                #[cfg(unix)]
                std::os::unix::fs::symlink(std::fs::read_link(entry.path()).unwrap(), target).unwrap();
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// One look of the writer at the test's time.
    fn look_at(dir: &Path, time: &SharedTime, names: &[String]) -> Result<Looked, String> {
        ensure_at(dir, HOST, &|| names.to_vec(), &time.clock())
    }

    fn renewed(warning: Option<&'static str>, changed: bool) -> Result<Looked, String> {
        Ok(Looked { changed, warning })
    }

    fn text(path: std::path::PathBuf) -> String {
        std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
    }

    #[test]
    fn the_names_are_the_gates() {
        assert_eq!(names("office-pc", None), ["office-pc.local", "office-pc", "localhost"]);
        assert_eq!(names("office-pc.example", None), ["office-pc.local", "office-pc.example", "localhost"]);
        assert_eq!(names("", None), ["localhost"]);
        assert_eq!(names("box", Some("ragon-ab12.example")), ["box.local", "box", "localhost", "ragon-ab12.example"]);
        assert_eq!(names("localhost", None), ["localhost.local", "localhost"]);
    }

    /// CT-3: the clock moves, nothing is started by hand, and new connections get a certificate that
    /// holds at the later time, when the one before is refused.
    #[tokio::test]
    async fn the_certificate_past_its_end_is_renewed_while_serving() {
        let served = Served::start().await;
        let authority = served.ca();
        let authority_key = text(served.folder.path().join(CA_KEY));
        let first = leaf_of(&served.connect().await.unwrap());

        // In its last month it is renewed before its end.
        served.time.advance(days(800));
        assert!(accepted(&authority, &first, served.time.now()));
        let second = served.renewed(&first).await;
        assert_ne!(serial(&second), serial(&first));
        assert!(accepted(&authority, &second, served.time.now()));

        // A computer that was off past the end of the certificate.
        served.time.advance(days(826));
        assert!(!accepted(&authority, &second, served.time.now()));
        let third = served.renewed(&second).await;
        assert_ne!(serial(&third), serial(&second));
        assert!(accepted(&served.ca(), &third, served.time.now()));
        assert_eq!(served.ca(), authority, "the authority holds for longer");

        // Past the end of the authority: it is issued again with its key.
        served.time.set(at(2060, 2, 1));
        assert!(ends(&authority) < served.time.now());
        assert!(!accepted(&authority, &third, served.time.now()));
        let fourth = served.renewed(&third).await;
        let reissued = served.ca();
        assert_ne!(serial(&reissued), serial(&authority));
        assert!(starts(&reissued) < served.time.now() && served.time.now() < ends(&reissued));
        assert!(accepted(&reissued, &fourth, served.time.now()));
        assert!(accepted(&authority, &fourth, served.time.now()), "a client that kept the first authority goes on");
        assert_eq!(text(served.folder.path().join(CA_KEY)), authority_key);
    }

    #[tokio::test]
    async fn a_running_server_looks_every_twelve_hours() {
        let served = Served::start().await;
        let record = || text(served.folder.path().join("last-look"));
        let first = record();
        served.time.advance(time::Duration::minutes(12 * 60 - 1));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(record(), first, "a look came too early");
        served.time.advance(time::Duration::minutes(1));
        let due = format!("{} 0\n", served.time.now().unix_timestamp());
        for _ in 0..200 {
            if record() == due {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no look after twelve hours: {}", record());
    }

    #[test]
    fn a_fresh_folder_gets_a_ca_and_a_server_certificate_that_the_server_loads() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let tls = scratch("fresh").join("tls");
        assert!(ensure(&tls, "office-pc", &names_of("office-pc")).unwrap());
        for file in [CA_CERT, CA_KEY, SERVER_CERT, SERVER_KEY] {
            assert!(tls.join(file).exists(), "{file}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(tls.join(CA_KEY)).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(tls.join(SERVER_KEY)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(crate::tls::load(&tls).unwrap().is_some(), "the server's own loader takes the files");
        assert!(!needs_server_certificate(&tls, &names_of("office-pc"), time::OffsetDateTime::now_utc()));
        // A second start changes nothing.
        let before = std::fs::read(tls.join(SERVER_CERT)).unwrap();
        assert!(!ensure(&tls, "office-pc", &names_of("office-pc")).unwrap());
        assert_eq!(std::fs::read(tls.join(SERVER_CERT)).unwrap(), before);
        assert!(ca_pem(&tls).unwrap().contains("BEGIN CERTIFICATE"));
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_has_the_generations_records_and_links_of_the_protocol() {
        let (dir, time) = (scratch("layout"), SharedTime::new());
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, true));
        let target = |name: &str| std::fs::read_link(dir.join(name)).unwrap();
        let first = target("current");
        let id = first.strip_prefix("generations").unwrap().to_str().unwrap().to_string();
        assert!(id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()), "{id}");
        for name in [CA_CERT, CA_KEY, SERVER_CERT, SERVER_KEY] {
            assert_eq!(target(name), Path::new("current").join(name));
        }
        let now = time.now().unix_timestamp();
        let end = (time.now() + days(825)).unix_timestamp();
        assert_eq!(text(dir.join("current/validity")), format!("{} {end}\n", now - 86_400));
        assert!(!dir.join("current/previous").exists());
        assert_eq!(text(dir.join("authority-commit")), "1\n");
        assert_eq!(text(dir.join("last-look")), format!("{now} 0\n"));
        let old = der(&dir.join(SERVER_CERT));

        // Exactly 30 days are left: another generation that names the one before it.
        time.advance(days(794));
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, false));
        time.advance(days(1));
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, true));
        assert_ne!(target("current"), first);
        assert_eq!(text(dir.join("current/previous")), format!("{id}\n"));
        assert_eq!(der(&dir.join(&first).join(SERVER_CERT)), old, "the generation before stays");
        assert_ne!(der(&dir.join(SERVER_CERT)), old);
    }

    #[test]
    fn the_ca_is_a_ca_for_thirty_years_and_the_server_certificate_its_child() {
        let (dir, time) = (scratch("shape"), SharedTime::new());
        look_at(&dir, &time, &names_of("office-pc")).unwrap();
        let (ca_der, server_der) = (der(&dir.join(CA_CERT)), der(&dir.join(SERVER_CERT)));
        let (ca, server) = (parsed(&ca_der), parsed(&server_der));
        assert!(ca.is_ca());
        assert_eq!(ca.subject().to_string(), "CN=Ragon node CA office-pc");
        assert_eq!((starts(&ca_der), ends(&ca_der)), (at(2029, 12, 31), at(2060, 1, 1)));
        assert!(!server.is_ca());
        assert_eq!(server.issuer(), ca.subject());
        assert_eq!((starts(&server_der), ends(&server_der)), (time.now() - days(1), time.now() + days(825)));
        let san = server.subject_alternative_name().unwrap().unwrap();
        use x509_parser::extensions::GeneralName;
        let dns: Vec<String> = san.value.general_names.iter().filter_map(|name| match name {
            GeneralName::DNSName(dns) => Some(dns.to_string()),
            _ => None,
        }).collect();
        assert_eq!(dns, ["office-pc.local", "office-pc", "localhost"]);
        let ips: Vec<Vec<u8>> = san.value.general_names.iter().filter_map(|name| match name {
            GeneralName::IPAddress(bytes) => Some(bytes.to_vec()),
            _ => None,
        }).collect();
        let mut v6 = vec![0u8; 16];
        v6[15] = 1;
        assert_eq!(ips, [vec![127, 0, 0, 1], v6]);
        assert!(server.verify_signature(Some(ca.public_key())).is_ok());
    }

    #[test]
    fn the_authority_is_issued_again_with_its_key_at_855_days() {
        let (dir, time) = (scratch("authority"), SharedTime::new());
        let names = names_of(HOST);
        look_at(&dir, &time, &names).unwrap();
        let (old, key) = (der(&dir.join(CA_CERT)), text(dir.join(CA_KEY)));
        time.set(ends(&old) - days(856));
        look_at(&dir, &time, &names).unwrap();
        assert_eq!(der(&dir.join(CA_CERT)), old, "856 days are left");
        time.advance(days(1));
        // The computer has another name by now; the authority keeps its own.
        ensure_at(&dir, "renamed-pc", &|| names.clone(), &time.clock()).unwrap();
        let new = der(&dir.join(CA_CERT));
        assert_ne!(serial(&new), serial(&old));
        assert_eq!(text(dir.join(CA_KEY)), key);
        assert_eq!(parsed(&new).subject().as_raw(), parsed(&old).subject().as_raw());
        assert_eq!(parsed(&new).public_key().raw, parsed(&old).public_key().raw);
        let extensions = |der: &CertificateDer| -> Vec<_> {
            parsed(der).extensions().iter().map(|one| (one.oid.to_id_string(), one.critical, one.value.to_vec())).collect()
        };
        assert_eq!(extensions(&new), extensions(&old));
        assert_eq!((starts(&new), ends(&new)), (time.now() - days(1), at(2087, 8, 29)));
        // Clients that hold either certificate of the authority take the server's.
        let leaf = der(&dir.join(SERVER_CERT));
        assert!(accepted(&old, &leaf, time.now()) && accepted(&new, &leaf, time.now()));
    }

    #[test]
    fn in_seventy_years_no_certificate_ends_unnoticed_or_outlives_its_authority() {
        let (dir, time) = (scratch("years"), SharedTime::new());
        let names = names_of(HOST);
        let mut keys = std::collections::HashSet::new();
        let mut authorities = std::collections::HashSet::new();
        while time.now().year() < 2100 {
            look_at(&dir, &time, &names).unwrap();
            let (ca, leaf) = (der(&dir.join(CA_CERT)), der(&dir.join(SERVER_CERT)));
            assert!(accepted(&ca, &leaf, time.now()), "{}", time.now());
            assert!(ends(&leaf) <= ends(&ca) && ends(&leaf) - time.now() > days(30), "{}", time.now());
            assert!(ends(&ca) - time.now() > days(855), "{}", time.now());
            keys.insert(text(dir.join(CA_KEY)));
            authorities.insert(serial(&ca));
            time.advance(days(199));
        }
        assert_eq!((keys.len(), authorities.len()), (1, 3));
    }

    #[test]
    fn other_names_or_the_last_month_issue_it_again_and_lost_files_come_back() {
        let dir = scratch("renew");
        let tls = dir.as_path();
        ensure(tls, "office-pc", &names_of("office-pc")).unwrap();
        let now = time::OffsetDateTime::now_utc();
        assert!(needs_server_certificate(tls, &names_of("renamed-pc"), now), "another name");
        assert!(needs_server_certificate(tls, &names_of("office-pc"), now + days(SERVER_DAYS - RENEW_DAYS + 1)), "the last month");
        assert!(!needs_server_certificate(tls, &names_of("office-pc"), now + days(SERVER_DAYS - RENEW_DAYS - 2)));
        // The renamed machine gets a certificate for its new names from the same CA.
        let ca_before = std::fs::read(tls.join(CA_CERT)).unwrap();
        assert!(ensure(tls, "office-pc", &names_of("renamed-pc")).unwrap());
        assert_eq!(std::fs::read(tls.join(CA_CERT)).unwrap(), ca_before);
        assert!(!needs_server_certificate(tls, &names_of("renamed-pc"), now));
        // A file lost beside the generations comes back from them; no certificate is made for it.
        let leaf = std::fs::read(tls.join(SERVER_CERT)).unwrap();
        for lost in [SERVER_KEY, CA_KEY, CA_CERT] {
            std::fs::remove_file(tls.join(lost)).unwrap();
            assert!(needs_server_certificate(tls, &names_of("renamed-pc"), now) || lost == CA_KEY);
            ensure(tls, "office-pc", &names_of("renamed-pc")).unwrap();
            assert_eq!(std::fs::read(tls.join(SERVER_CERT)).unwrap(), leaf, "{lost}");
            assert_eq!(std::fs::read(tls.join(CA_CERT)).unwrap(), ca_before, "{lost}");
            assert!(tls.join(lost).is_file(), "{lost}");
        }
    }

    #[test]
    fn garbage_in_place_of_an_authority_is_said_and_neither_served_nor_replaced() {
        let dir = scratch("garbage");
        for file in [CA_CERT, CA_KEY, SERVER_CERT, SERVER_KEY] {
            std::fs::write(dir.join(file), "not a certificate").unwrap();
        }
        assert!(needs_server_certificate(&dir, &names_of("pc"), time::OffsetDateTime::now_utc()));
        assert_eq!(ca_pem(&dir), None);
        // A new authority would lock out every client that trusts the one that was here.
        assert!(ensure(&dir, "pc", &names_of("pc")).is_err());
        for file in [CA_CERT, CA_KEY, SERVER_CERT, SERVER_KEY] {
            assert_eq!(text(dir.join(file)), "not a certificate");
        }
    }

    #[test]
    fn a_published_authority_whose_key_is_lost_is_never_replaced() {
        let (dir, time) = (scratch("lost"), SharedTime::new());
        look_at(&dir, &time, &names_of(HOST)).unwrap();
        time.advance(days(800));
        look_at(&dir, &time, &names_of(HOST)).unwrap();
        for generation in std::fs::read_dir(dir.join("generations")).unwrap().flatten() {
            std::fs::remove_file(generation.path().join(CA_KEY)).unwrap();
        }
        if windows_form() {
            std::fs::remove_file(dir.join(CA_KEY)).unwrap();
        }
        let (ca, leaf) = (text(dir.join(CA_CERT)), text(dir.join(SERVER_CERT)));
        time.advance(days(800));
        assert!(look_at(&dir, &time, &names_of(HOST)).is_err());
        assert_eq!((text(dir.join(CA_CERT)), text(dir.join(SERVER_CERT))), (ca, leaf));
        // The record alone is enough to know that an authority was here.
        for lost in ["generations", "current", CA_CERT, CA_KEY, SERVER_CERT, SERVER_KEY] {
            let path = dir.join(lost);
            let _ = std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir_all(&path));
        }
        assert!(look_at(&dir, &time, &names_of(HOST)).is_err());
        assert!(!dir.join(CA_CERT).exists());
    }

    #[test]
    fn the_flat_files_of_0_9_12_become_the_first_generation() {
        let (dir, time) = (scratch("flat"), SharedTime::new());
        look_at(&dir, &time, &names_of(HOST)).unwrap();
        flatten(&dir);
        let before = FILES.map(|name| text(dir.join(name)));
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, true));
        assert_eq!(FILES.map(|name| text(dir.join(name))), before);
        let current = current_snapshot(&dir).unwrap();
        assert_eq!(FILES.map(|name| text(current.join(name))), before);
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, false));
        // A 0.9.12 program that wrote over them afterwards is heard as well.
        flatten(&dir);
        time.advance(days(800));
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, true));
        assert_eq!(text(dir.join(CA_KEY)), before[0]);
        let previous = text(current_snapshot(&dir).unwrap().join("previous"));
        assert_eq!(text(dir.join("generations").join(previous.trim_end()).join(SERVER_CERT)), before[3]);
    }

    #[test]
    fn a_clock_that_went_back_renews_nothing_and_is_named() {
        let (dir, time) = (scratch("clock"), SharedTime::new());
        look_at(&dir, &time, &names_of(HOST)).unwrap();
        let (ca, leaf, key) = (der(&dir.join(CA_CERT)), der(&dir.join(SERVER_CERT)), text(dir.join(CA_KEY)));
        let same = || der(&dir.join(CA_CERT)) == ca && der(&dir.join(SERVER_CERT)) == leaf;
        // Before this program was built: nothing is renewed, however often it looks.
        time.set(at(1970, 1, 2));
        for _ in 0..3 {
            let looked = look_at(&dir, &time, &names_of("renamed-pc")).unwrap();
            assert!(!looked.changed && looked.warning.is_some_and(|why| why.contains("clock")), "{looked:?}");
            assert!(same());
        }
        assert!(crate::tls::load_at(&dir, &time.clock()).unwrap().is_some(), "the last pair is still served");
        // Before the last look: held once, then the clock is taken to be right.
        time.set(at(2029, 6, 1));
        let looked = look_at(&dir, &time, &names_of(HOST)).unwrap();
        assert!(!looked.changed && looked.warning.is_some_and(|why| why.contains("clock")), "{looked:?}");
        assert!(same());
        time.advance(time::Duration::hours(12));
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, true));
        assert!(accepted(&der(&dir.join(CA_CERT)), &der(&dir.join(SERVER_CERT)), time.now()));
        assert_eq!(text(dir.join(CA_KEY)), key);
    }

    #[test]
    fn a_first_start_with_a_wrong_clock_still_gets_a_certificate() {
        let (dir, time) = (scratch("first-clock"), SharedTime::new());
        time.set(at(2001, 1, 1));
        assert!(look_at(&dir, &time, &names_of(HOST)).unwrap().changed);
        let key = text(dir.join(CA_KEY));
        time.set(at(2030, 1, 1));
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, true));
        assert!(accepted(&der(&dir.join(CA_CERT)), &der(&dir.join(SERVER_CERT)), time.now()));
        assert_eq!(text(dir.join(CA_KEY)), key);
    }

    /// The certificate a server that starts now would serve, as a client takes it that trusts the
    /// authority handed out now.
    fn read_back(dir: &Path, time: &SharedTime) -> Option<CertificateDer<'static>> {
        let ca = CertificateDer::from_pem_slice(ca_pem(dir)?.as_bytes()).unwrap();
        let mut server = rustls::ServerConnection::new(crate::tls::load_at(dir, &time.clock()).unwrap()?).unwrap();
        let mut client = rustls::ClientConnection::new(client(&ca, time), "localhost".try_into().unwrap()).unwrap();
        while client.is_handshaking() {
            let mut sent = Vec::new();
            client.write_tls(&mut sent).unwrap();
            let mut sent = sent.as_slice();
            while !sent.is_empty() {
                server.read_tls(&mut sent).unwrap();
                server.process_new_packets().unwrap();
            }
            let mut answer = Vec::new();
            while server.wants_write() {
                server.write_tls(&mut answer).unwrap();
            }
            let mut answer = answer.as_slice();
            while !answer.is_empty() {
                client.read_tls(&mut answer).unwrap();
                client.process_new_packets().expect("the server would serve a pair its authority does not vouch for");
            }
        }
        Some(client.peer_certificates().unwrap()[0].clone().into_owned())
    }

    /// The authority's key in the one generation that a first issue left, current already or not.
    fn first_key(dir: &Path) -> String {
        let made: Vec<_> = std::fs::read_dir(dir.join("generations")).unwrap().map(|entry| entry.unwrap().path()).collect();
        assert_eq!(made.len(), 1, "{made:?}");
        text(made[0].join(CA_KEY))
    }

    /// Ends the writer, or lets one step fail, at each of its steps in turn: what is left serves a
    /// whole pair, and the next look finishes with the same authority.
    fn cut_everywhere(tag: &str, before: impl Fn(&Path, &SharedTime)) {
        for (fails_once, name) in [(false, "ended"), (true, "failed")] {
            let (base, time) = (scratch(&format!("{tag}-{name}-base")), SharedTime::new());
            before(&base, &time);
            let old = read_back(&base, &time);
            let authority = std::fs::read_to_string(base.join(CA_KEY)).ok();
            let work = scratch(&format!("{tag}-{name}"));
            let mut steps = 0;
            loop {
                let dir = work.join(steps.to_string());
                copy_folder(&base, &dir);
                STEPS.set(Some(steps));
                FAILS_ONCE.set(fails_once);
                let looked = look_at(&dir, &time, &names_of(HOST));
                let finished = STEPS.replace(None).is_some_and(|left| left > 0) && looked.is_ok();
                FAILS_ONCE.set(false);
                let at = format!("{tag}, {name} at step {steps}: {looked:?}");
                let there = |name: &str| dir.join(name).symlink_metadata().is_ok();
                assert!(there("authority-commit") || !there("current"), "{at}: switched before the authority was on record");
                let left = read_back(&dir, &time);
                assert!(left.is_some() || old.is_none(), "{at}: nothing to serve");
                let authority = authority.clone().or_else(|| left.is_some().then(|| first_key(&dir)));
                if !finished {
                    assert!(look_at(&dir, &time, &names_of(HOST)).is_ok(), "{at}");
                    let new = read_back(&dir, &time);
                    assert!(new.is_some(), "{at}");
                    assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, false), "{at}");
                    assert_eq!(read_back(&dir, &time), new, "{at}");
                }
                if let Some(authority) = authority {
                    assert_eq!(text(dir.join(CA_KEY)), authority, "{at}: another authority");
                }
                if finished {
                    break;
                }
                steps += 1;
            }
            assert!(steps > 20, "{tag}: only {steps} steps were seen");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_first_issue_cut_anywhere_is_finished_by_the_next_look() {
        cut_everywhere("cut-first", |_, _| {});
    }

    #[cfg(unix)]
    #[test]
    fn a_renewal_cut_anywhere_serves_a_whole_pair_and_keeps_the_authority() {
        cut_everywhere("cut-renewal", |dir, time| {
            look_at(dir, time, &names_of(HOST)).unwrap();
            time.advance(days(800));
        });
        cut_everywhere("cut-authority", |dir, time| {
            look_at(dir, time, &names_of(HOST)).unwrap();
            time.set(at(2057, 8, 28));
            look_at(dir, time, &names_of(HOST)).unwrap();
            time.advance(days(1));
        });
    }

    #[cfg(unix)]
    #[test]
    fn taking_over_flat_files_cut_anywhere_serves_a_whole_pair_and_keeps_the_authority() {
        cut_everywhere("cut-flat", |dir, time| {
            look_at(dir, time, &names_of(HOST)).unwrap();
            time.advance(days(800));
            flatten(dir);
        });
    }

    /// The form of the folder that Windows has, written and read on every system; the lock and the
    /// flushes of Windows itself are not tried here.
    #[test]
    fn the_windows_form_has_a_regular_current_file_and_copies() {
        WINDOWS_FORM.set(true);
        let (dir, time) = (scratch("windows"), SharedTime::new());
        look_at(&dir, &time, &names_of(HOST)).unwrap();
        for advance in [0, 800] {
            time.advance(days(advance));
            look_at(&dir, &time, &names_of(HOST)).unwrap();
            let current = text(dir.join("current"));
            assert!(current.len() == 33 && current.ends_with('\n'), "{current:?}");
            let generation = dir.join("generations").join(current.trim_end());
            for name in FILES {
                assert!(!dir.join(name).is_symlink(), "{name}");
                assert_eq!(text(dir.join(name)), text(generation.join(name)), "{name}");
            }
            assert_eq!(read_back(&dir, &time), Some(der(&generation.join(SERVER_CERT))));
        }
        cut_everywhere("windows-first", |_, _| {});
        cut_everywhere("windows-renewal", |dir, time| {
            look_at(dir, time, &names_of(HOST)).unwrap();
            time.advance(days(800));
        });
        WINDOWS_FORM.set(false);
    }
}
