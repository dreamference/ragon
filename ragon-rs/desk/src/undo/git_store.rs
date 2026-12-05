//! Bare git object store operations, symlink-safe worktree walking, and atomic file restoration.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::{Limits, OversizedFile, SnapshotRecord, UndoError};

/// Maximum time to wait for the per-folder undo lock before failing.
const LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum time a single git command on the undo store may run (`cat-file` of 200 MiB included).
const GIT_TIMEOUT: Duration = Duration::from_secs(60);

/// Git environment variables that redirect repository internals even when `--git-dir` is passed.
const REMOVED_GIT_REPO_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_TEMPLATE_DIR",
    "GIT_NAMESPACE",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_GRAFT_FILE",
];

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A validated `/`-separated path relative to the desk folder.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct RelPath(Vec<u8>);

impl RelPath {
    pub(crate) fn from_bytes(raw: &[u8]) -> Result<Self, UndoError> {
        if raw.is_empty() {
            return Err(UndoError::InvalidPath("empty relative path".into()));
        }
        for part in raw.split(|&b| b == b'/') {
            validate_component_bytes(part)?;
        }
        Ok(Self(raw.to_vec()))
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn display_lossy(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }

    pub(crate) fn child(&self, component: &[u8]) -> Result<Self, UndoError> {
        validate_component_bytes(component)?;
        let mut buf = Vec::with_capacity(self.0.len() + 1 + component.len());
        buf.extend_from_slice(&self.0);
        buf.push(b'/');
        buf.extend_from_slice(component);
        Ok(Self(buf))
    }

    pub(crate) fn root_child(component: &[u8]) -> Result<Self, UndoError> {
        validate_component_bytes(component)?;
        Ok(Self(component.to_vec()))
    }

    /// Strict directory ancestors from shallowest (`a`) to deepest (`a/b` for `a/b/c`).
    pub(crate) fn ancestors(&self) -> Vec<Self> {
        let mut out = Vec::new();
        for (idx, &byte) in self.0.iter().enumerate() {
            if byte == b'/' {
                out.push(Self(self.0[..idx].to_vec()));
            }
        }
        out
    }

    pub(crate) fn depth(&self) -> usize {
        self.0.iter().filter(|&&b| b == b'/').count()
    }

    pub(crate) fn starts_with_dir(&self, dir: &Self) -> bool {
        self.0.len() > dir.0.len()
            && self.0.starts_with(&dir.0)
            && self.0[dir.0.len()] == b'/'
    }

    pub(crate) fn components_os(&self) -> Result<Vec<OsString>, UndoError> {
        self.0.split(|&b| b == b'/').map(bytes_to_os_string).collect()
    }
}

fn validate_component_bytes(part: &[u8]) -> Result<(), UndoError> {
    if part.is_empty() || part == b"." || part == b".." || part.contains(&0) {
        return Err(UndoError::InvalidPath(format!(
            "disallowed path component {:?}",
            String::from_utf8_lossy(part)
        )));
    }
    if cfg!(windows) && (part.contains(&b'\\') || part.contains(&b':') || std::str::from_utf8(part).is_err()) {
        return Err(UndoError::InvalidPath(format!(
            "disallowed Windows path component {:?}",
            String::from_utf8_lossy(part)
        )));
    }
    if is_git_reserved_name(part) {
        return Err(UndoError::InvalidPath("reserved .git component".into()));
    }
    Ok(())
}

/// Whether `name` denotes `.git` under case-insensitive or NTFS-shortened rules (`core.protectNTFS`).
pub(crate) fn is_git_reserved_name(name: &[u8]) -> bool {
    let mut end = name.len();
    while end > 0 && matches!(name[end - 1], b'.' | b' ') {
        end -= 1;
    }
    let trimmed = &name[..end];
    trimmed.eq_ignore_ascii_case(b".git") || trimmed.eq_ignore_ascii_case(b"git~1")
}

#[cfg(unix)]
fn os_str_to_bytes(s: &OsStr) -> Result<Vec<u8>, UndoError> {
    use std::os::unix::ffi::OsStrExt;
    Ok(s.as_bytes().to_vec())
}

#[cfg(not(unix))]
fn os_str_to_bytes(s: &OsStr) -> Result<Vec<u8>, UndoError> {
    s.to_str()
        .map(|text| text.as_bytes().to_vec())
        .ok_or_else(|| UndoError::InvalidPath("non-UTF-8 path component on Windows".into()))
}

#[cfg(unix)]
fn bytes_to_os_string(bytes: &[u8]) -> Result<OsString, UndoError> {
    use std::os::unix::ffi::OsStrExt;
    Ok(OsStr::from_bytes(bytes).to_os_string())
}

#[cfg(not(unix))]
fn bytes_to_os_string(bytes: &[u8]) -> Result<OsString, UndoError> {
    std::str::from_utf8(bytes)
        .map(OsString::from)
        .map_err(|_| UndoError::InvalidPath("non-UTF-8 path component on Windows".into()))
}

/// Strips Windows verbatim prefixes (`\\?\C:\...` -> `C:\...`, `\\?\UNC\a\b` -> `\\a\b`) so `git`
/// accepts `--work-tree` and `--git-dir` on Windows while keeping canonical identity.
pub(crate) fn normalize_canonical_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str() {
            if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    path
}

/// Verifies `ragon_home` and creates/verifies `<ragon_home>/desk/undo/<folder_id>` with private
/// (`0o700` on Unix) permissions, refusing symbolic links and foreign owners at every step.
pub(crate) fn ensure_private_store_hierarchy(
    ragon_home: &Path,
    folder_id: &str,
) -> Result<PathBuf, UndoError> {
    ensure_home_base(ragon_home)?;
    let desk_dir = ragon_home.join("desk");
    ensure_private_dir(&desk_dir)?;
    let undo_dir = desk_dir.join("undo");
    ensure_private_dir(&undo_dir)?;
    let store_dir = undo_dir.join(folder_id);
    ensure_private_dir(&store_dir)?;
    Ok(store_dir)
}

fn ensure_home_base(ragon_home: &Path) -> Result<(), UndoError> {
    match fs::symlink_metadata(ragon_home) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(UndoError::UnsafeStore(format!(
                    "refusing symbolic link at {}",
                    ragon_home.display()
                )));
            }
            if !meta.is_dir() {
                return Err(UndoError::UnsafeStore(format!(
                    "{} is not a directory",
                    ragon_home.display()
                )));
            }
            verify_owner(&meta, ragon_home)?;
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => create_dir_0700_recursive(ragon_home),
        Err(err) => Err(UndoError::Io(err)),
    }
}

pub(crate) fn ensure_private_dir(path: &Path) -> Result<(), UndoError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(UndoError::UnsafeStore(format!(
                    "refusing symbolic link in store path {}",
                    path.display()
                )));
            }
            if !meta.is_dir() {
                return Err(UndoError::UnsafeStore(format!(
                    "store path {} is not a directory",
                    path.display()
                )));
            }
            verify_owner(&meta, path)?;
            tighten_dir_0700(path, &meta)?;
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            create_dir_0700_single(path)?;
            let meta = fs::symlink_metadata(path)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(UndoError::UnsafeStore(format!(
                    "store path {} changed unexpectedly during creation",
                    path.display()
                )));
            }
            verify_owner(&meta, path)?;
            tighten_dir_0700(path, &meta)?;
            Ok(())
        }
        Err(err) => Err(UndoError::Io(err)),
    }
}

#[cfg(unix)]
fn verify_owner(meta: &fs::Metadata, path: &Path) -> Result<(), UndoError> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: `geteuid` has no preconditions and reads process credentials only.
    let euid = unsafe { libc::geteuid() };
    if meta.uid() != euid {
        return Err(UndoError::UnsafeStore(format!(
            "store path {} is owned by uid {}, expected {}",
            path.display(),
            meta.uid(),
            euid
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_owner(_meta: &fs::Metadata, _path: &Path) -> Result<(), UndoError> {
    Ok(())
}

#[cfg(unix)]
fn tighten_dir_0700(path: &Path, meta: &fs::Metadata) -> Result<(), UndoError> {
    use std::os::unix::fs::PermissionsExt;
    if meta.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let checked = fs::symlink_metadata(path)?;
    if checked.file_type().is_symlink() || (checked.permissions().mode() & 0o077 != 0) {
        return Err(UndoError::UnsafeStore(format!(
            "could not enforce 0700 permissions on {}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn tighten_dir_0700(_path: &Path, _meta: &fs::Metadata) -> Result<(), UndoError> {
    Ok(())
}

#[cfg(unix)]
fn create_dir_0700_recursive(path: &Path) -> Result<(), UndoError> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    Ok(())
}

#[cfg(not(unix))]
fn create_dir_0700_recursive(path: &Path) -> Result<(), UndoError> {
    fs::create_dir_all(path)?;
    Ok(())
}

#[cfg(unix)]
fn create_dir_0700_single(path: &Path) -> Result<(), UndoError> {
    use std::os::unix::fs::DirBuilderExt;
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(UndoError::Io(err)),
    }
}

#[cfg(not(unix))]
fn create_dir_0700_single(path: &Path) -> Result<(), UndoError> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(UndoError::Io(err)),
    }
}

/// Exclusive per-folder file lock (`<store_dir>/.lock`), released on drop.
pub(crate) struct StoreLock {
    _file: File,
}

impl StoreLock {
    pub(crate) fn acquire(store_dir: &Path) -> Result<Self, UndoError> {
        let lock_path = store_dir.join(".lock");
        let deadline = Instant::now() + LOCK_TIMEOUT;
        loop {
            if let Some(file) = try_open_and_lock(&lock_path)? {
                return Ok(Self { _file: file });
            }
            if Instant::now() >= deadline {
                return Err(UndoError::Git(format!(
                    "timed out waiting for undo store lock at {}",
                    lock_path.display()
                )));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(unix)]
fn try_open_and_lock(lock_path: &Path) -> Result<Option<File>, UndoError> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(lock_path)?;
    // SAFETY: `file` is a valid open descriptor owned here; `LOCK_NB` never blocks indefinitely.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        return Ok(Some(file));
    }
    let err = io::Error::last_os_error();
    if matches!(err.raw_os_error(), Some(libc::EWOULDBLOCK) | Some(libc::EINTR))
        || err.kind() == io::ErrorKind::WouldBlock
    {
        Ok(None)
    } else {
        Err(UndoError::Io(err))
    }
}

#[cfg(windows)]
fn try_open_and_lock(lock_path: &Path) -> Result<Option<File>, UndoError> {
    use std::os::windows::fs::OpenOptionsExt;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    match OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .share_mode(0)
        .open(lock_path)
    {
        Ok(file) => Ok(Some(file)),
        Err(err) if err.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(None),
        Err(err) => Err(UndoError::Io(err)),
    }
}

#[cfg(not(any(unix, windows)))]
fn try_open_and_lock(lock_path: &Path) -> Result<Option<File>, UndoError> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)?;
    Ok(Some(file))
}

/// Atomically writes `bytes` to `path` inside the private store (`0o600` on Unix, never following symlinks).
pub(crate) fn write_private_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), UndoError> {
    let parent = path
        .parent()
        .ok_or_else(|| UndoError::UnsafeStore(format!("path {} has no parent", path.display())))?;
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(UndoError::UnsafeStore(format!(
            "refusing symbolic link at {}",
            path.display()
        )));
    }
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".tmp.{}.{}.{}",
        path.file_name().and_then(OsStr::to_str).unwrap_or("state"),
        std::process::id(),
        seq
    );
    let tmp_path = parent.join(tmp_name);
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts.open(&tmp_path)?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_data()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(UndoError::Io(err));
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(UndoError::Io(err));
    }
    Ok(())
}

/// Reads a private metadata file inside `<store_dir>`, refusing symlinks.
pub(crate) fn read_private_file(path: &Path) -> Result<Option<Vec<u8>>, UndoError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(UndoError::UnsafeStore(format!(
                    "refusing symbolic link at {}",
                    path.display()
                )));
            }
            Ok(Some(fs::read(path)?))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(UndoError::Io(err)),
    }
}

/// Initializes `<store_dir>` as a hardened bare git object store if not yet initialized, and refreshes
/// its isolation files (`empty.gitconfig`, `empty-hooks/`, `info/attributes`, `info/exclude`).
pub(crate) fn ensure_bare_repo(store_dir: &Path) -> Result<(), UndoError> {
    ensure_private_dir(&store_dir.join("empty-hooks"))?;
    write_private_file_atomic(&store_dir.join("empty.gitconfig"), b"")?;

    if !store_dir.join("HEAD").exists() {
        let mut cmd = git_command(store_dir, None, &["init", "--bare", "--template=", "-q"]);
        cmd.arg(store_dir);
        let out = run_git_with_stdin(cmd, &[], GIT_TIMEOUT)?;
        if !out.status.success() {
            return Err(UndoError::Git(format!(
                "git init --bare failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
    }

    let info_dir = store_dir.join("info");
    ensure_private_dir(&info_dir)?;
    // `$GIT_DIR/info/attributes` outranks every `.gitattributes` inside the work tree (`gitattributes(5)`),
    // preventing clean/smudge filters, CRLF conversion and `working-tree-encoding` traps.
    write_private_file_atomic(
        &info_dir.join("attributes"),
        b"* -text -ident -filter -diff -merge -working-tree-encoding\n",
    )?;
    write_private_file_atomic(&info_dir.join("exclude"), b"")?;
    Ok(())
}

fn git_command(store_dir: &Path, work_tree: Option<&Path>, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.args(ragon_safegit::config_args(None));
    let hooks_arg = format!("core.hooksPath={}", store_dir.join("empty-hooks").display());
    cmd.args([
        "-c",
        "core.sharedRepository=0600",
        "-c",
        "core.autocrlf=false",
        "-c",
        "core.safecrlf=false",
        "-c",
        "core.symlinks=true",
        "-c",
        "core.protectNTFS=true",
        "-c",
        &hooks_arg,
    ]);
    cmd.arg("--git-dir").arg(store_dir);
    if let Some(wt) = work_tree {
        cmd.arg("--work-tree").arg(wt);
    }
    cmd.args(ragon_safegit::safe_flags(args));
    ragon_safegit::apply_env(&mut cmd);
    for key in REMOVED_GIT_REPO_ENV {
        cmd.env_remove(key);
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", store_dir.join("empty.gitconfig"))
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("LC_ALL", "C");
    cmd
}

fn run_git_with_stdin(mut cmd: Command, input: &[u8], timeout: Duration) -> Result<Output, UndoError> {
    let has_stdin = !input.is_empty();
    cmd.stdin(if has_stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let writer = if has_stdin {
        let payload = input.to_vec();
        let mut pipe = child.stdin.take();
        Some(std::thread::spawn(move || {
            if let Some(ref mut w) = pipe {
                let _ = w.write_all(&payload);
            }
        }))
    } else {
        None
    };
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = pipe {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out_handle = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err_handle = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(w) = writer {
                let _ = w.join();
            }
            let _ = (out_handle.join(), err_handle.join());
            return Err(UndoError::Git(format!(
                "git command timed out after {}s",
                timeout.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    if let Some(w) = writer {
        let _ = w.join();
    }
    Ok(Output {
        status,
        stdout: out_handle.join().unwrap_or_default(),
        stderr: err_handle.join().unwrap_or_default(),
    })
}

fn run_git_checked(
    store_dir: &Path,
    work_tree: Option<&Path>,
    args: &[&str],
    input: &[u8],
) -> Result<Vec<u8>, UndoError> {
    let out = run_git_with_stdin(git_command(store_dir, work_tree, args), input, GIT_TIMEOUT)?;
    if !out.status.success() {
        return Err(UndoError::Git(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out.stdout)
}

/// Summary of scanning the desk folder prior to indexing.
pub(crate) struct FolderWalk {
    pub(crate) present: BTreeSet<RelPath>,
    pub(crate) empty_dirs: Vec<String>,
    pub(crate) oversized: Vec<OversizedFile>,
}

/// Walks `folder` with `symlink_metadata` only: never follows directory symlinks, skips `.git`,
/// skips special files (FIFOs/sockets/devices), and records files strictly larger than `max_file_bytes`.
pub(crate) fn walk_folder(folder: &Path, max_file_bytes: u64) -> Result<FolderWalk, UndoError> {
    let mut walk = FolderWalk {
        present: BTreeSet::new(),
        empty_dirs: Vec::new(),
        oversized: Vec::new(),
    };
    let _ = walk_dir_inner(folder, None, max_file_bytes, &mut walk)?;
    walk.empty_dirs.sort();
    walk.oversized.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(walk)
}

/// Returns whether this directory contained any entry at all on disk.
fn walk_dir_inner(
    dir: &Path,
    prefix: Option<&RelPath>,
    max_file_bytes: u64,
    walk: &mut FolderWalk,
) -> Result<bool, UndoError> {
    let mut entries: Vec<(Vec<u8>, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = os_str_to_bytes(&entry.file_name())?;
        entries.push((name, entry.path()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut had_any_entry = false;
    for (name, path) in entries {
        if is_git_reserved_name(&name) {
            had_any_entry = true;
            continue;
        }
        let rel = match prefix {
            Some(parent) => parent.child(&name)?,
            None => RelPath::root_child(&name)?,
        };
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(UndoError::Io(err)),
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            had_any_entry = true;
            walk.present.insert(rel);
        } else if ft.is_dir() {
            had_any_entry = true;
            let non_empty = walk_dir_inner(&path, Some(&rel), max_file_bytes, walk)?;
            if !non_empty {
                walk.empty_dirs.push(rel.display_lossy());
            }
        } else if ft.is_file() {
            had_any_entry = true;
            let size = meta.len();
            if size > max_file_bytes {
                walk.oversized.push(OversizedFile {
                    path: rel.display_lossy(),
                    bytes: size,
                });
            } else {
                walk.present.insert(rel);
            }
        }
        // FIFOs, sockets and device nodes are ignored so opening them can never hang or fail indexing.
    }
    Ok(had_any_entry)
}

/// Updates `<store_dir>/index` from `walk`, writes a tree object, and stores `refs/snapshots/<id>`.
pub(crate) fn write_snapshot_tree(
    store_dir: &Path,
    folder: &Path,
    id: u64,
    walk: &FolderWalk,
) -> Result<String, UndoError> {
    let current_raw = run_git_checked(store_dir, None, &["ls-files", "-z"], &[])?;
    let mut current_index: BTreeSet<Vec<u8>> = BTreeSet::new();
    for item in current_raw.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        current_index.insert(item.to_vec());
    }

    let present_raw: BTreeSet<&[u8]> = walk.present.iter().map(RelPath::as_bytes).collect();
    let mut remove_stdin = Vec::new();
    for old_path in &current_index {
        if !present_raw.contains(old_path.as_slice()) {
            remove_stdin.extend_from_slice(old_path);
            remove_stdin.push(0);
        }
    }
    if !remove_stdin.is_empty() {
        let empty_wt = store_dir.join("empty-hooks");
        run_git_checked(
            store_dir,
            Some(&empty_wt),
            &["update-index", "--force-remove", "-z", "--stdin"],
            &remove_stdin,
        )?;
    }

    if !walk.present.is_empty() {
        let mut add_stdin = Vec::new();
        for path in &walk.present {
            add_stdin.extend_from_slice(path.as_bytes());
            add_stdin.push(0);
        }
        run_git_checked(
            store_dir,
            Some(folder),
            &["update-index", "--add", "--replace", "-z", "--stdin"],
            &add_stdin,
        )?;
    }

    let tree_out = run_git_checked(store_dir, None, &["write-tree"], &[])?;
    let tree = String::from_utf8_lossy(&tree_out).trim().to_string();
    if !is_valid_oid(&tree) {
        return Err(UndoError::Git(format!("unexpected tree oid {tree:?}")));
    }
    let ref_name = snapshot_ref(id);
    run_git_checked(store_dir, None, &["update-ref", &ref_name, &tree], &[])?;
    Ok(tree)
}

pub(crate) fn snapshot_ref(id: u64) -> String {
    format!("refs/snapshots/{id}")
}

fn is_valid_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn tree_exists(store_dir: &Path, id: u64) -> bool {
    let spec = format!("{}^{{tree}}", snapshot_ref(id));
    run_git_checked(store_dir, None, &["cat-file", "-e", &spec], &[]).is_ok()
}

pub(crate) fn delete_snapshot_ref(store_dir: &Path, id: u64) -> Result<(), UndoError> {
    let ref_name = snapshot_ref(id);
    let _ = run_git_checked(store_dir, None, &["update-ref", "-d", &ref_name], &[])?;
    Ok(())
}

pub(crate) fn reset_index_empty(store_dir: &Path) -> Result<(), UndoError> {
    let _ = run_git_checked(store_dir, None, &["read-tree", "--empty"], &[])?;
    Ok(())
}

pub(crate) fn sync_index_to_snapshot(
    store_dir: &Path,
    folder: &Path,
    id: u64,
) -> Result<(), UndoError> {
    let ref_name = snapshot_ref(id);
    run_git_checked(store_dir, None, &["read-tree", &ref_name], &[])?;
    // Best-effort stat-cache refresh so the next snapshot sees unchanged files without re-reading.
    let _ = run_git_with_stdin(
        git_command(store_dir, Some(folder), &["update-index", "-q", "--refresh"]),
        &[],
        GIT_TIMEOUT,
    );
    Ok(())
}

/// Reclaims unreachable loose and packed objects inside `<store_dir>`.
pub(crate) fn prune_unreachable_objects(store_dir: &Path) -> Result<(), UndoError> {
    let pack_dir = store_dir.join("objects").join("pack");
    let has_packs = fs::read_dir(&pack_dir)
        .ok()
        .is_some_and(|mut it| it.any(|e| e.ok().is_some_and(|f| f.path().extension() == Some(OsStr::new("pack")))));
    if has_packs {
        run_git_checked(
            store_dir,
            None,
            &["repack", "-ad", "-q", "--window=0", "--depth=0"],
            &[],
        )?;
    }
    run_git_checked(store_dir, None, &["prune", "--expire=now"], &[])?;
    Ok(())
}

/// Total on-disk bytes inside `store_dir` (`symlink_metadata` recursive sum).
pub(crate) fn directory_bytes(dir: &Path) -> Result<u64, UndoError> {
    let mut total: u64 = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(UndoError::Io(err)),
        };
        if meta.is_dir() && !meta.file_type().is_symlink() {
            total = total.saturating_add(directory_bytes(&path)?);
        } else {
            total = total.saturating_add(meta.len());
        }
    }
    Ok(total)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeEntry {
    pub(crate) mode: String,
    pub(crate) oid: String,
}

/// Reads all blob and symlink entries of `refs/snapshots/<id>`.
pub(crate) fn read_snapshot_tree(
    store_dir: &Path,
    id: u64,
) -> Result<BTreeMap<RelPath, TreeEntry>, UndoError> {
    let ref_name = snapshot_ref(id);
    let raw = run_git_checked(store_dir, None, &["ls-tree", "-r", "-z", &ref_name], &[])?;
    let mut entries = BTreeMap::new();
    for record in raw.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let Some(tab_pos) = record.iter().position(|&b| b == b'\t') else {
            return Err(UndoError::Git("malformed ls-tree entry (missing tab)".into()));
        };
        let header = std::str::from_utf8(&record[..tab_pos])
            .map_err(|_| UndoError::Git("non-UTF-8 ls-tree header".into()))?;
        let path_bytes = &record[tab_pos + 1..];
        let mut parts = header.split_whitespace();
        let (Some(mode), Some(_kind), Some(oid)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(UndoError::Git(format!("malformed ls-tree header {header:?}")));
        };
        if !matches!(mode, "100644" | "100755" | "120000") || !is_valid_oid(oid) {
            return Err(UndoError::Git(format!(
                "unsupported tree entry mode={mode:?} oid={oid:?}"
            )));
        }
        let rel = RelPath::from_bytes(path_bytes)?;
        entries.insert(
            rel,
            TreeEntry {
                mode: mode.to_string(),
                oid: oid.to_string(),
            },
        );
    }
    Ok(entries)
}

/// Restores `folder` to `target` without touching `.git` or traversing symlinks.
/// Returns relative paths of `> max_file_bytes` files left in place because they cannot be stored.
pub(crate) fn restore_snapshot_to_folder(
    store_dir: &Path,
    folder: &Path,
    target: &SnapshotRecord,
    present_id: u64,
    limits: Limits,
) -> Result<Vec<String>, UndoError> {
    let target_entries = read_snapshot_tree(store_dir, target.id)?;
    let present_entries = read_snapshot_tree(store_dir, present_id)?;

    let mut target_dirs: BTreeSet<RelPath> = BTreeSet::new();
    for rel in target_entries.keys() {
        for anc in rel.ancestors() {
            target_dirs.insert(anc);
        }
    }
    for empty in &target.empty_dirs {
        let rel = RelPath::from_bytes(empty.as_bytes())?;
        for anc in rel.ancestors() {
            target_dirs.insert(anc);
        }
        target_dirs.insert(rel);
    }
    for dir in &target_dirs {
        if target_entries.contains_key(dir) {
            return Err(UndoError::Git(format!(
                "snapshot #{} has conflicting file and directory at {}",
                target.id,
                dir.display_lossy()
            )));
        }
    }

    let target_oversized: BTreeSet<&str> = target.oversized.iter().map(|o| o.path.as_str()).collect();
    let mut preserved_oversized: Vec<String> = Vec::new();

    clean_worktree_dir(
        folder,
        None,
        &target_entries,
        &target_dirs,
        &target_oversized,
        limits.max_file_bytes,
        &mut preserved_oversized,
    )?;

    let mut ordered_dirs: Vec<&RelPath> = target_dirs.iter().collect();
    ordered_dirs.sort_by_key(|p| p.depth());
    for dir_rel in ordered_dirs {
        let _ = ensure_verified_subdir(folder, dir_rel)?;
    }

    // Write all regular files first, then symlinks.
    for (rel, entry) in &target_entries {
        if entry.mode == "120000" {
            continue;
        }
        let leaf_path = verified_leaf_path(folder, rel)?;
        if present_entries.get(rel) == Some(entry)
            && fs::symlink_metadata(&leaf_path).is_ok_and(|m| m.file_type().is_file())
        {
            ensure_file_mode(&leaf_path, &entry.mode)?;
            continue;
        }
        stream_blob_to_leaf(
            store_dir,
            &entry.oid,
            &leaf_path,
            &entry.mode,
            limits.max_file_bytes,
        )?;
    }

    for (rel, entry) in &target_entries {
        if entry.mode != "120000" {
            continue;
        }
        let leaf_path = verified_leaf_path(folder, rel)?;
        if present_entries.get(rel) == Some(entry)
            && fs::symlink_metadata(&leaf_path).is_ok_and(|m| m.file_type().is_symlink())
        {
            continue;
        }
        let link_bytes = run_git_checked(store_dir, None, &["cat-file", "blob", &entry.oid], &[])?;
        write_symlink_leaf(&leaf_path, &link_bytes)?;
    }

    preserved_oversized.sort();
    Ok(preserved_oversized)
}

fn clean_worktree_dir(
    dir: &Path,
    prefix: Option<&RelPath>,
    target_entries: &BTreeMap<RelPath, TreeEntry>,
    target_dirs: &BTreeSet<RelPath>,
    target_oversized: &BTreeSet<&str>,
    max_file_bytes: u64,
    preserved_oversized: &mut Vec<String>,
) -> Result<bool, UndoError> {
    let mut kept_any = false;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = os_str_to_bytes(&entry.file_name())?;
        if is_git_reserved_name(&name) {
            kept_any = true;
            continue;
        }
        let rel = match prefix {
            Some(parent) => parent.child(&name)?,
            None => RelPath::root_child(&name)?,
        };
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(UndoError::Io(err)),
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            let stays_symlink = target_entries.get(&rel).is_some_and(|e| e.mode == "120000");
            if stays_symlink {
                kept_any = true;
            } else {
                remove_symlink_entry(&path)?;
            }
        } else if ft.is_dir() {
            #[cfg(unix)]
            make_dir_owner_writable(&path, &meta);
            let child_kept = clean_worktree_dir(
                &path,
                Some(&rel),
                target_entries,
                target_dirs,
                target_oversized,
                max_file_bytes,
                preserved_oversized,
            )?;
            if target_dirs.contains(&rel) {
                kept_any = true;
            } else if child_kept {
                if target_entries.contains_key(&rel) {
                    return Err(UndoError::UnsafeFolder(format!(
                        "cannot replace directory {} with a file because it retains unstored items (.git or >200 MiB file)",
                        rel.display_lossy()
                    )));
                }
                kept_any = true;
            } else {
                remove_dir_writable(&path)?;
            }
        } else if ft.is_file() {
            if target_entries.get(&rel).is_some_and(|e| e.mode != "120000") {
                kept_any = true;
            } else if target_dirs.contains(&rel) || target_entries.get(&rel).is_some_and(|e| e.mode == "120000") {
                if meta.len() > max_file_bytes {
                    return Err(UndoError::UnsafeFolder(format!(
                        "refusing to delete unstored >200 MiB file at {}",
                        rel.display_lossy()
                    )));
                }
                remove_file_writable(&path)?;
            } else {
                let rel_str = rel.display_lossy();
                if target_oversized.contains(rel_str.as_str()) {
                    kept_any = true;
                } else if meta.len() > max_file_bytes {
                    preserved_oversized.push(rel_str);
                    kept_any = true;
                } else {
                    remove_file_writable(&path)?;
                }
            }
        } else {
            remove_file_writable(&path)?;
        }
    }
    Ok(kept_any)
}

/// Walks components of `dir_rel` from `folder`, creating missing directories and refusing symlinks.
fn ensure_verified_subdir(folder: &Path, dir_rel: &RelPath) -> Result<PathBuf, UndoError> {
    let mut cur = folder.to_path_buf();
    for comp in dir_rel.components_os()? {
        cur.push(&comp);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    remove_symlink_entry(&cur)?;
                    fs::create_dir(&cur)?;
                } else if !meta.is_dir() {
                    remove_file_writable(&cur)?;
                    fs::create_dir(&cur)?;
                } else {
                    #[cfg(unix)]
                    make_dir_owner_writable(&cur, &meta);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&cur)?;
            }
            Err(err) => return Err(UndoError::Io(err)),
        }
        let checked = fs::symlink_metadata(&cur)?;
        if checked.file_type().is_symlink() || !checked.is_dir() {
            return Err(UndoError::UnsafeFolder(format!(
                "ancestor {} inside desk folder is not a real directory",
                cur.display()
            )));
        }
    }
    Ok(cur)
}

fn verified_leaf_path(folder: &Path, rel: &RelPath) -> Result<PathBuf, UndoError> {
    let comps = rel.components_os()?;
    let (leaf, parents) = comps
        .split_last()
        .ok_or_else(|| UndoError::InvalidPath("empty relative path".into()))?;
    let mut parent_dir = folder.to_path_buf();
    if !parents.is_empty() {
        let ancestors = rel.ancestors();
        if let Some(deepest_dir) = ancestors.last() {
            parent_dir = ensure_verified_subdir(folder, deepest_dir)?;
        }
    } else {
        let checked = fs::symlink_metadata(&parent_dir)?;
        if checked.file_type().is_symlink() || !checked.is_dir() {
            return Err(UndoError::UnsafeFolder(format!(
                "desk folder {} is not a real directory",
                parent_dir.display()
            )));
        }
    }
    Ok(parent_dir.join(leaf))
}

/// Streams `<oid>` from git directly into a sibling temporary file (8 KiB copy buffer, bounded by
/// `max_file_bytes` and `GIT_TIMEOUT`) and renames atomically onto `leaf_path`, never following a
/// symlink at `leaf_path`.
fn stream_blob_to_leaf(
    store_dir: &Path,
    oid: &str,
    leaf_path: &Path,
    mode: &str,
    max_file_bytes: u64,
) -> Result<(), UndoError> {
    let parent = leaf_path
        .parent()
        .ok_or_else(|| UndoError::InvalidPath("leaf has no parent".into()))?;
    let parent_meta = fs::symlink_metadata(parent)?;
    if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
        return Err(UndoError::UnsafeFolder(format!(
            "refusing write through non-directory parent {}",
            parent.display()
        )));
    }

    let (tmp_path, tmp_file) = open_leaf_temp(parent, mode)?;

    let mut cmd = git_command(store_dir, None, &["cat-file", "blob", oid]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(UndoError::Io(err));
        }
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_file(&tmp_path);
        return Err(UndoError::Git("missing git cat-file stdout".into()));
    };
    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err_pipe.read_to_end(&mut buf);
            buf
        })
    });
    let cap = max_file_bytes.saturating_add(1);
    let mut copy_handle = Some(std::thread::spawn(move || -> io::Result<u64> {
        let mut out_file = tmp_file;
        let mut limited = stdout.take(cap);
        let n = io::copy(&mut limited, &mut out_file)?;
        out_file.sync_data()?;
        Ok(n)
    }));
    let mut copied_bytes: Option<u64> = None;

    let deadline = Instant::now() + GIT_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {}
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(ch) = copy_handle.take() {
                    let _ = ch.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                let _ = fs::remove_file(&tmp_path);
                return Err(UndoError::Io(err));
            }
        }
        if copy_handle.as_ref().is_some_and(std::thread::JoinHandle::is_finished)
            && let Some(ch) = copy_handle.take()
        {
            match ch.join() {
                Ok(Ok(n)) if n > max_file_bytes => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    let _ = fs::remove_file(&tmp_path);
                    return Err(UndoError::Git(format!(
                        "snapshot blob {oid} exceeds max_file_bytes ({max_file_bytes})"
                    )));
                }
                Ok(Ok(n)) => copied_bytes = Some(n),
                Ok(Err(err)) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    let _ = fs::remove_file(&tmp_path);
                    return Err(UndoError::Io(err));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    let _ = fs::remove_file(&tmp_path);
                    return Err(UndoError::Git("stream copy worker panicked".into()));
                }
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(ch) = copy_handle.take() {
                let _ = ch.join();
            }
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            let _ = fs::remove_file(&tmp_path);
            return Err(UndoError::Git(format!(
                "git cat-file timed out after {}s",
                GIT_TIMEOUT.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(5));
    };

    let copied = match copied_bytes {
        Some(n) => n,
        None => match copy_handle.take().map(std::thread::JoinHandle::join) {
            Some(Ok(Ok(n))) => n,
            Some(Ok(Err(err))) => {
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                let _ = fs::remove_file(&tmp_path);
                return Err(UndoError::Io(err));
            }
            _ => {
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                let _ = fs::remove_file(&tmp_path);
                return Err(UndoError::Git("stream copy worker panicked".into()));
            }
        },
    };
    let err_bytes = stderr_handle.and_then(|h| h.join().ok()).unwrap_or_default();

    if copied > max_file_bytes {
        let _ = fs::remove_file(&tmp_path);
        return Err(UndoError::Git(format!(
            "snapshot blob {oid} exceeds max_file_bytes ({max_file_bytes})"
        )));
    }
    if !status.success() {
        let _ = fs::remove_file(&tmp_path);
        return Err(UndoError::Git(format!(
            "git cat-file blob {oid} failed: {}",
            String::from_utf8_lossy(&err_bytes).trim()
        )));
    }

    ensure_file_mode(&tmp_path, mode)?;

    // On Windows, clear readonly or existing symlink at destination before rename.
    #[cfg(windows)]
    if let Ok(existing) = fs::symlink_metadata(leaf_path) {
        if existing.file_type().is_symlink() {
            remove_symlink_entry(leaf_path)?;
        } else if existing.permissions().readonly() {
            let mut perms = existing.permissions();
            perms.set_readonly(false);
            let _ = fs::set_permissions(leaf_path, perms);
        }
    }

    if let Err(err) = fs::rename(&tmp_path, leaf_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(UndoError::Io(err));
    }
    Ok(())
}

fn open_leaf_temp(parent: &Path, mode: &str) -> Result<(PathBuf, File), UndoError> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".ragon-undo-tmp-{pid}-{seq}"));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let unix_mode = if mode == "100755" { 0o755 } else { 0o644 };
            opts.mode(unix_mode).custom_flags(libc::O_NOFOLLOW);
        }
        #[cfg(not(unix))]
        let _ = mode;
        match opts.open(&tmp_path) {
            Ok(f) => return Ok((tmp_path, f)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(UndoError::Io(err)),
        }
    }
    Err(UndoError::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique temporary file in desk folder",
    )))
}

#[cfg(unix)]
fn ensure_file_mode(path: &Path, mode: &str) -> Result<(), UndoError> {
    use std::os::unix::fs::PermissionsExt;
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(UndoError::UnsafeFolder(format!(
            "unexpected symlink at {}",
            path.display()
        )));
    }
    let want_exec = mode == "100755";
    let cur = meta.permissions().mode() & 0o777;
    let has_exec = (cur & 0o100) != 0;
    if want_exec != has_exec {
        let next = if want_exec {
            (cur | 0o111) & 0o755
        } else {
            (cur & !0o111) | 0o600
        };
        fs::set_permissions(path, fs::Permissions::from_mode(next))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_file_mode(_path: &Path, _mode: &str) -> Result<(), UndoError> {
    Ok(())
}

#[cfg(unix)]
fn write_symlink_leaf(leaf_path: &Path, link_bytes: &[u8]) -> Result<(), UndoError> {
    use std::os::unix::ffi::OsStrExt;
    if link_bytes.is_empty() || link_bytes.contains(&0) {
        return Err(UndoError::InvalidPath("invalid symlink target in snapshot".into()));
    }
    if fs::symlink_metadata(leaf_path).is_ok() {
        remove_any_leaf(leaf_path)?;
    }
    std::os::unix::fs::symlink(OsStr::from_bytes(link_bytes), leaf_path)?;
    Ok(())
}

#[cfg(not(unix))]
fn write_symlink_leaf(leaf_path: &Path, link_bytes: &[u8]) -> Result<(), UndoError> {
    // On Windows where unprivileged symlinks may be disabled, store only UTF-8 file symlinks when permitted.
    let target = std::str::from_utf8(link_bytes)
        .map_err(|_| UndoError::InvalidPath("non-UTF-8 symlink target on Windows".into()))?;
    if fs::symlink_metadata(leaf_path).is_ok() {
        remove_any_leaf(leaf_path)?;
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, leaf_path)?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (leaf_path, target);
        Err(UndoError::InvalidPath("symlinks unsupported on target".into()))
    }
}

fn remove_any_leaf(path: &Path) -> Result<(), UndoError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        remove_symlink_entry(path)
    } else if meta.is_dir() {
        remove_dir_writable(path)
    } else {
        remove_file_writable(path)
    }
}

fn remove_symlink_entry(path: &Path) -> Result<(), UndoError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        #[cfg(windows)]
        Err(_) => Ok(fs::remove_dir(path)?),
        #[cfg(not(windows))]
        Err(err) => Err(UndoError::Io(err)),
    }
}

fn remove_file_writable(path: &Path) -> Result<(), UndoError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            if let Ok(meta) = fs::symlink_metadata(path)
                && !meta.file_type().is_symlink()
                && meta.permissions().readonly()
            {
                let mut perms = meta.permissions();
                perms.set_readonly(false);
                let _ = fs::set_permissions(path, perms);
                if fs::remove_file(path).is_ok() {
                    return Ok(());
                }
            }
            Err(UndoError::Io(first_err))
        }
    }
}

fn remove_dir_writable(path: &Path) -> Result<(), UndoError> {
    #[cfg(unix)]
    if let Ok(meta) = fs::symlink_metadata(path) {
        make_dir_owner_writable(path, &meta);
    }
    fs::remove_dir(path)?;
    Ok(())
}

#[cfg(unix)]
fn make_dir_owner_writable(path: &Path, meta: &fs::Metadata) {
    use std::os::unix::fs::PermissionsExt;
    if !meta.file_type().is_symlink() {
        let mode = meta.permissions().mode() & 0o777;
        if (mode & 0o700) != 0o700 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
        }
    }
}

/// Resolves `candidate` relative to `canonical_folder` without following symlinks at any component,
/// rejecting paths outside `canonical_folder`, paths traversing any symlink or non-directory, and `.git`.
pub(crate) fn resolve_candidate_inside_folder(
    canonical_folder: &Path,
    candidate: &Path,
) -> Result<Option<(RelPath, PathBuf)>, UndoError> {
    if candidate.is_absolute() {
        if let Ok(rel_tail) = candidate.strip_prefix(canonical_folder) {
            return walk_candidate_components(canonical_folder, rel_tail.components());
        }
        let mut prefix = PathBuf::new();
        let mut comps = candidate.components();
        while let Some(comp) = comps.next() {
            prefix.push(comp.as_os_str());
            if let Ok(canon) = fs::canonicalize(&prefix)
                && normalize_canonical_path(canon) == canonical_folder
            {
                return walk_candidate_components(canonical_folder, comps);
            }
        }
        Ok(None)
    } else {
        walk_candidate_components(canonical_folder, candidate.components())
    }
}

fn walk_candidate_components<'a>(
    canonical_folder: &Path,
    comps: impl Iterator<Item = Component<'a>>,
) -> Result<Option<(RelPath, PathBuf)>, UndoError> {
    let mut cur = canonical_folder.to_path_buf();
    let mut stack: Vec<Vec<u8>> = Vec::new();
    let mut cur_is_dir = true;

    for comp in comps {
        match comp {
            Component::Prefix(_) | Component::RootDir => return Ok(None),
            Component::CurDir => {
                if !cur_is_dir {
                    return Ok(None);
                }
            }
            Component::ParentDir => {
                if !cur_is_dir || stack.is_empty() {
                    return Ok(None);
                }
                stack.pop();
                let _ = cur.pop();
                cur_is_dir = true;
            }
            Component::Normal(part) => {
                if !cur_is_dir {
                    return Ok(None);
                }
                let part_bytes = os_str_to_bytes(part)?;
                if is_git_reserved_name(&part_bytes) {
                    return Ok(None);
                }
                validate_component_bytes(&part_bytes)?;
                cur.push(part);
                match fs::symlink_metadata(&cur) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Ok(None);
                        }
                        if !meta.is_dir() && !meta.is_file() {
                            return Ok(None);
                        }
                        cur_is_dir = meta.is_dir();
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                    Err(err) => return Err(UndoError::Io(err)),
                }
                stack.push(part_bytes);
            }
        }
    }

    if stack.is_empty() {
        return Ok(None);
    }
    let mut rel_acc: Option<RelPath> = None;
    for part_bytes in &stack {
        rel_acc = Some(match rel_acc {
            Some(prev) => prev.child(part_bytes)?,
            None => RelPath::root_child(part_bytes)?,
        });
    }
    Ok(rel_acc.map(|rel| (rel, cur)))
}
