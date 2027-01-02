//! Bare git object store operations, symlink-safe worktree walking, and atomic file restoration.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::{SnapshotRecord, UndoError};
use super::workspace::os;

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

    pub(crate) fn starts_with_dir(&self, dir: &Self) -> bool {
        self.0.len() > dir.0.len()
            && self.0.starts_with(&dir.0)
            && self.0[dir.0.len()] == b'/'
    }
}

fn validate_component_bytes(part: &[u8]) -> Result<(), UndoError> {
    if part.is_empty() || part == b"." || part == b".." || part.contains(&0) {
        return Err(UndoError::InvalidPath(format!(
            "disallowed path component {:?}",
            String::from_utf8_lossy(part)
        )));
    }
    if is_git_reserved_name(part) {
        return Err(UndoError::InvalidPath("reserved .git component".into()));
    }
    if !os::valid_name(part) {
        return Err(UndoError::InvalidPath(
            "a path component with a character that no file name has here".into(),
        ));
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

/// Verifies `ragon_home` and creates/verifies `<ragon_home>/desk/undo/<folder_id>` with private
/// (`0o700` on Unix) permissions, refusing symbolic links and foreign owners at every step.
/// Windows does it by handle: `os::private_store`.
#[cfg(unix)]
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

#[cfg(unix)]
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

/// On Windows only for what is inside the store, whose access list it gets.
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
            #[cfg(unix)]
            {
                verify_owner(&meta, path)?;
                tighten_dir_0700(path, &meta)?;
            }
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
            #[cfg(unix)]
            {
                verify_owner(&meta, path)?;
                tighten_dir_0700(path, &meta)?;
            }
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


#[cfg(unix)]
fn create_dir_0700_recursive(path: &Path) -> Result<(), UndoError> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    Ok(())
}


fn create_dir_0700_single(path: &Path) -> Result<(), UndoError> {
    #[allow(unused_mut)]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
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

#[cfg(windows)]
fn try_open_and_lock(lock_path: &Path) -> Result<Option<File>, UndoError> {
    let file = os::open_lock(lock_path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(err)) => Err(UndoError::Io(err)),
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
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    // Flushing the file writes out the journal, and the new name with it.
    #[cfg(windows)]
    OpenOptions::new().write(true).open(path)?.sync_all()?;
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
        let mut cmd = git_command(store_dir, &["init", "--bare", "--template=", "-q"])?;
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

fn git_command(store_dir: &Path, args: &[&str]) -> io::Result<Command> {
    let mut cmd = ragon_safegit::programs::start("git").into_program()?;
    cmd.args(ragon_safegit::config_args(None));
    let hooks_arg = format!("core.hooksPath={}", store_dir.join("empty-hooks").display());
    cmd.args([
        "-c",
        "core.sharedRepository=0600",
        "-c",
        "core.fsync=all",
        "-c",
        "core.fsyncMethod=fsync",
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
    #[cfg(windows)]
    cmd.args(["-c", "core.longpaths=true"]);
    cmd.arg("--git-dir").arg(store_dir);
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
    Ok(cmd)
}

fn run_git_with_stdin(cmd: Command, input: &[u8], timeout: Duration) -> Result<Output, UndoError> {
    run_git_with_reader(cmd, io::Cursor::new(input.to_vec()), timeout)
}

fn run_git_with_reader(
    mut cmd: Command,
    mut input: impl Read + Send + 'static,
    timeout: Duration,
) -> Result<Output, UndoError> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let (mut child, tree) = ragon_safegit::ProcessTree::spawn(&mut cmd)?;
    let mut pipe = child.stdin.take().expect("piped git stdin");
    let writer = std::thread::spawn(move || io::copy(&mut input, &mut pipe));
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = pipe {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out_handle = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let err_handle = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        // A wrapper can exit first. Keep its process group until the pipes have closed.
        if writer.is_finished()
            && out_handle.is_finished()
            && err_handle.is_finished()
            && let Some(status) = child.try_wait()?
        {
            break status;
        }
        if Instant::now() >= deadline {
            tree.kill();
            let _ = child.kill();
            let _ = child.wait();
            return Err(UndoError::Git(format!(
                "git command timed out after {}s",
                timeout.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let written = writer
        .join()
        .map_err(|_| UndoError::Git("git input worker panicked".into()))?;
    if status.success() {
        written?;
    }
    Ok(Output {
        status,
        stdout: out_handle.join().unwrap_or_default(),
        stderr: err_handle.join().unwrap_or_default(),
    })
}

pub(super) fn run_git_checked(
    store_dir: &Path,
    args: &[&str],
    input: &[u8],
) -> Result<Vec<u8>, UndoError> {
    run_git_checked_with_index(store_dir, args, input, None)
}

fn run_git_checked_with_index(
    store_dir: &Path,
    args: &[&str],
    input: &[u8],
    index: Option<&Path>,
) -> Result<Vec<u8>, UndoError> {
    let mut command = git_command(store_dir, args)?;
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let out = run_git_with_stdin(command, input, GIT_TIMEOUT)?;
    if !out.status.success() {
        return Err(UndoError::Git(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out.stdout)
}

pub(super) fn hash_blob(
    store: &Path,
    input: impl Read + Send + 'static,
) -> Result<String, UndoError> {
    let cmd = git_command(store, &["hash-object", "-w", "--no-filters", "--stdin"])?;
    let output = run_git_with_reader(cmd, input, GIT_TIMEOUT)?;
    let oid = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || !is_valid_oid(&oid) {
        return Err(UndoError::Git(format!(
            "cannot hash snapshot blob: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(oid)
}

/// Feed checked object IDs to a fresh index. An interrupted Git process can leave
/// its native lock behind, so the index must never be reused by another snapshot.
pub(super) fn write_snapshot_tree(
    store_dir: &Path,
    id: u64,
    entries: &BTreeMap<RelPath, TreeEntry>,
) -> Result<String, UndoError> {
    let scratch = tempfile::Builder::new().prefix("ragon-desk-index-").tempdir()?;
    let index = scratch.path().join("index");
    let run = |args: &[&str], input: &[u8]| {
        run_git_checked_with_index(store_dir, args, input, Some(&index))
    };
    run(&["read-tree", "--empty"], &[])?;
    let mut index_info = Vec::new();
    for (rel, entry) in entries {
        write!(index_info, "{} {}\t", entry.mode, entry.oid)?;
        index_info.extend_from_slice(rel.as_bytes());
        index_info.push(0);
    }
    run(&["update-index", "-z", "--index-info"], &index_info)?;
    let tree_out = run(&["write-tree"], &[])?;
    let tree = String::from_utf8_lossy(&tree_out).trim().to_string();
    if !is_valid_oid(&tree) {
        return Err(UndoError::Git(format!("unexpected tree oid {tree:?}")));
    }
    let ref_name = snapshot_ref(id);
    run_git_checked(store_dir, &["update-ref", &ref_name, &tree], &[])?;
    Ok(tree)
}

/// Git syncs newly written object data, but may reuse loose objects from an older
/// store. Flush those files and their directory entries before publishing a recovery ID.
pub(super) fn sync_recovery(store: &Path, id: u64, streams: bool) -> Result<(), UndoError> {
    fn sync_objects(path: &Path) -> Result<(), UndoError> {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                sync_objects(&entry.path())?;
            } else if kind.is_file() {
                // On Windows there is no older store: Git flushed each object of this one when it
                // wrote it (`core.fsync=all`), and a flush needs a right a read-only file does not give.
                #[cfg(unix)]
                File::open(entry.path())?.sync_all()?;
            } else {
                return Err(UndoError::UnsafeStore("unexpected entry in Git object store".into()));
            }
        }
        #[cfg(unix)]
        File::open(path)?.sync_all()?;
        Ok(())
    }

    fn open_to_sync(path: &Path) -> io::Result<File> {
        OpenOptions::new().read(true).write(cfg!(windows)).open(path)
    }

    sync_objects(&store.join("objects"))?;
    for name in std::iter::once(snapshot_ref(id)).chain(streams.then(|| streams_ref(id))) {
        match open_to_sync(&store.join(&name)) {
            Ok(file) => file.sync_all()?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                run_git_checked(store, &["show-ref", "--verify", &name], &[])?;
                open_to_sync(&store.join("packed-refs"))?.sync_all()?;
            }
            Err(err) => return Err(err.into()),
        }
    }
    #[cfg(unix)]
    for dir in ["refs/snapshots", "refs", "."] {
        File::open(store.join(dir))?.sync_all()?;
    }
    Ok(())
}

pub(crate) fn snapshot_ref(id: u64) -> String {
    format!("refs/snapshots/{id}")
}

fn streams_ref(id: u64) -> String {
    format!("refs/streams/{id}")
}

fn is_valid_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn tree_exists(store_dir: &Path, id: u64) -> bool {
    let spec = format!("{}^{{tree}}", snapshot_ref(id));
    run_git_checked(store_dir, &["cat-file", "-e", &spec], &[]).is_ok()
}

/// Lets go of a snapshot. What only it held is removed by the next [`prune_unreachable_objects`].
pub(crate) fn delete_snapshot_refs(store_dir: &Path, record: &SnapshotRecord) -> Result<(), UndoError> {
    run_git_checked(store_dir, &["update-ref", "-d", &snapshot_ref(record.id)], &[])?;
    // Also without a list in the record: an interrupted snapshot of the same id may have left one.
    run_git_checked(store_dir, &["update-ref", "-d", &streams_ref(record.id)], &[])?;
    Ok(())
}

/// The name of the list in the tree of [`write_streams`]; its other entries are named by object ID.
const STREAM_LIST: &str = "streams";

/// What stands between a path and a stream's name in the list: a byte no path of Windows has, and
/// elsewhere what no path below a folder holds, as a name there may have a `:`.
const STREAM_NAME_AFTER: &[u8] = if cfg!(windows) { b":" } else { b"//" };

/// Keeps which file has which named streams, in a tree of its own beside the snapshot's: a Git path
/// cannot name a stream. Answers with the tree, or `None` where no file has any.
pub(super) fn write_streams(
    store_dir: &Path,
    id: u64,
    entries: &BTreeMap<RelPath, TreeEntry>,
) -> Result<Option<String>, UndoError> {
    let mut list = Vec::new();
    let mut objects = BTreeSet::new();
    for (rel, entry) in entries {
        for (name, oid) in &entry.streams {
            write!(list, "{oid} ")?;
            list.extend_from_slice(rel.as_bytes());
            list.extend_from_slice(STREAM_NAME_AFTER);
            list.extend_from_slice(name);
            list.push(0);
            objects.insert(oid);
        }
    }
    if list.is_empty() {
        // An interrupted snapshot may have left a list under this id, which no record would name.
        run_git_checked(store_dir, &["update-ref", "-d", &streams_ref(id)], &[])?;
        return Ok(None);
    }
    let list = hash_blob(store_dir, io::Cursor::new(list))?;
    // The tree names every object, so that none is pruned while the snapshot is kept.
    let mut tree = format!("100644 blob {list}\t{STREAM_LIST}\0");
    for oid in objects {
        tree.push_str(&format!("100644 blob {oid}\t{oid}\0"));
    }
    let made = run_git_checked(store_dir, &["mktree", "-z"], tree.as_bytes())?;
    let made = String::from_utf8_lossy(&made).trim().to_string();
    if !is_valid_oid(&made) {
        return Err(UndoError::Git(format!("unexpected tree oid {made:?}")));
    }
    run_git_checked(store_dir, &["update-ref", &streams_ref(id), &made], &[])?;
    Ok(Some(made))
}

/// The files of a snapshot with their named streams. A list that is gone or damaged is an error.
pub(super) fn read_snapshot(
    store_dir: &Path,
    record: &SnapshotRecord,
) -> Result<BTreeMap<RelPath, TreeEntry>, UndoError> {
    let mut entries = read_snapshot_tree(store_dir, record.id)?;
    let Some(tree) = record.streams.as_ref().or(record.attributes.as_ref()) else {
        return Ok(entries);
    };
    let damaged = || UndoError::Git("the stored list of named streams is damaged".into());
    if !is_valid_oid(tree) {
        return Err(damaged());
    }
    let list = run_git_checked(store_dir, &["cat-file", "blob", &format!("{tree}:{STREAM_LIST}")], &[])?;
    for line in list.split(|b| *b == 0).filter(|line| !line.is_empty()) {
        let at = |byte| line.iter().position(|b| *b == byte).ok_or_else(damaged);
        // No object ID has a space.
        let space = at(b' ')?;
        let after = line.windows(STREAM_NAME_AFTER.len()).position(|w| w == STREAM_NAME_AFTER).ok_or_else(damaged)?;
        let oid = std::str::from_utf8(&line[..space]).map_err(|_| damaged())?;
        let rel = RelPath::from_bytes(line.get(space + 1..after).ok_or_else(damaged)?)?;
        if !is_valid_oid(oid) {
            return Err(damaged());
        }
        let entry = entries.get_mut(&rel).ok_or_else(damaged)?;
        entry.streams.insert(line[after + STREAM_NAME_AFTER.len()..].to_vec(), oid.to_string());
    }
    Ok(entries)
}

/// Reclaims unreachable loose and packed objects inside `<store_dir>`.
pub(crate) fn prune_unreachable_objects(store_dir: &Path) -> Result<(), UndoError> {
    // Only the retained refs should keep objects alive. Ignore any index left
    // by an older version, without touching it or an older writer's lock.
    let scratch = tempfile::Builder::new().prefix("ragon-desk-index-").tempdir()?;
    let index = scratch.path().join("index");
    let pack_dir = store_dir.join("objects").join("pack");
    let has_packs = fs::read_dir(&pack_dir)
        .ok()
        .is_some_and(|mut it| it.any(|e| e.ok().is_some_and(|f| f.path().extension() == Some(OsStr::new("pack")))));
    if has_packs {
        run_git_checked_with_index(
            store_dir,
            &["repack", "-ad", "-q", "--window=0", "--depth=0"],
            &[],
            Some(&index),
        )?;
    }
    run_git_checked_with_index(store_dir, &["prune", "--expire=now"], &[], Some(&index))?;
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
    /// The object of each named stream (Windows). [`read_snapshot`] fills it.
    pub(crate) streams: BTreeMap<Vec<u8>, String>,
}

/// Reads all blob and symlink entries of `refs/snapshots/<id>`.
pub(crate) fn read_snapshot_tree(
    store_dir: &Path,
    id: u64,
) -> Result<BTreeMap<RelPath, TreeEntry>, UndoError> {
    let ref_name = snapshot_ref(id);
    let raw = run_git_checked(store_dir, &["ls-tree", "-r", "-z", &ref_name], &[])?;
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
                streams: BTreeMap::new(),
            },
        );
    }
    Ok(entries)
}

/// A stored blob of at most `max` bytes, whole.
#[cfg(unix)]
pub(super) fn read_blob(store_dir: &Path, oid: &str, max: u64) -> Result<Vec<u8>, UndoError> {
    let size = run_git_checked(store_dir, &["cat-file", "-s", oid], &[])?;
    let size = std::str::from_utf8(&size).ok().and_then(|s| s.trim().parse::<u64>().ok());
    if !size.is_some_and(|size| size <= max) {
        return Err(UndoError::Git("invalid stored attribute length".into()));
    }
    run_git_checked(store_dir, &["cat-file", "blob", oid], &[])
}

/// Stream a bounded blob into an exclusively opened private file.
pub(super) fn stream_blob(store_dir: &Path, oid: &str, tmp_file: File, max_file_bytes: u64) -> Result<(), UndoError> {
    let mut cmd = git_command(store_dir, &["cat-file", "blob", oid])?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return Err(UndoError::Io(err));
        }
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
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
                    return Err(UndoError::Io(err));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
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
                return Err(UndoError::Io(err));
            }
            _ => {
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err(UndoError::Git("stream copy worker panicked".into()));
            }
        },
    };
    let err_bytes = stderr_handle.and_then(|h| h.join().ok()).unwrap_or_default();

    if copied > max_file_bytes {
        return Err(UndoError::Git(format!(
            "snapshot blob {oid} exceeds max_file_bytes ({max_file_bytes})"
        )));
    }
    if !status.success() {
        return Err(UndoError::Git(format!(
            "git cat-file blob {oid} failed: {}",
            String::from_utf8_lossy(&err_bytes).trim()
        )));
    }

    Ok(())
}

/// Strips the selected folder from an absolute path, preserving its untrusted suffix.
pub(super) fn candidate_relative<'a>(canonical_folder: &Path, candidate: &'a Path) -> Option<&'a Path> {
    if !candidate.is_absolute() {
        return Some(candidate);
    }
    if let Ok(relative) = candidate.strip_prefix(canonical_folder) {
        return Some(relative);
    }

    // The folder may be kept in the plain form (`C:\…`) and named in the long one (`\\?\C:\…`).
    #[cfg(windows)]
    {
        let mut folder = canonical_folder.components();
        let mut named = candidate.components();
        if let (Some(Component::Prefix(kept)), Some(Component::Prefix(given))) =
            (folder.next(), named.next())
            && os::drive(kept).is_some()
            && os::drive(kept) == os::drive(given)
        {
            return named.as_path().strip_prefix(folder.as_path()).ok();
        }
    }

    // Only the two macOS system aliases may stand in for the canonical root prefix.
    // Never canonicalize the candidate or any component within the selected folder.
    #[cfg(target_os = "macos")]
    for (alias, canonical) in [("/var", "/private/var"), ("/tmp", "/private/tmp")] {
        if let Ok(folder_tail) = canonical_folder.strip_prefix(canonical)
            && let Ok(relative) = candidate.strip_prefix(Path::new(alias).join(folder_tail))
            && fs::canonicalize(alias).is_ok_and(|root| root == Path::new(canonical))
        {
            return Some(relative);
        }
    }

    None
}

/// Resolves `candidate` relative to `canonical_folder` without following workspace symlinks,
/// rejecting outside paths, symlink or non-directory traversal, and `.git`.
pub(crate) fn resolve_candidate_inside_folder(
    canonical_folder: &Path,
    candidate: &Path,
) -> Result<Option<(RelPath, PathBuf)>, UndoError> {
    match candidate_relative(canonical_folder, candidate) {
        Some(relative) => walk_candidate_components(canonical_folder, relative.components()),
        None => Ok(None),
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
                let part_bytes = &*os::name_bytes(part);
                if is_git_reserved_name(part_bytes) {
                    return Ok(None);
                }
                validate_component_bytes(part_bytes)?;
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
                stack.push(part_bytes.to_vec());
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

#[cfg(test)]
mod git_reader_tests {
    use super::*;

    #[test]
    fn git_reader_timeout_ends_the_child_holding_stdout() {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("started");
        #[cfg(unix)]
        let mut wrapper = {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 4 & echo started > \"$MARKER\"; wait"]);
            command
        };
        #[cfg(windows)]
        let mut wrapper = {
            use std::os::windows::process::CommandExt;

            let mut command = Command::new("cmd.exe");
            command.args(["/d", "/c"]).raw_arg(
                r#"echo started > "%MARKER%" & powershell.exe -NoProfile -Command Start-Sleep -Seconds 4"#,
            );
            command
        };
        wrapper.env("MARKER", &marker);

        let start = Instant::now();
        let error = run_git_with_reader(wrapper, io::empty(), Duration::from_secs(1)).unwrap_err();
        assert!(fs::read_to_string(marker).unwrap().contains("started"));
        assert!(error.to_string().contains("timed out"), "{error}");
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "Git's child kept its output pipe open for {:?}",
            start.elapsed()
        );
    }

    /// Bug #6235: the program that the wrapper started is gone after the limit, not only the wrapper.
    #[cfg(windows)]
    #[test]
    fn git_reader_timeout_ends_the_descendant_on_windows() {
        use std::os::windows::process::CommandExt;

        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("pid");
        let mut wrapper = Command::new("cmd.exe");
        wrapper.args(["/d", "/c"]).raw_arg(
            r#"powershell.exe -NoProfile -Command "Set-Content -LiteralPath $env:MARKER -Value $PID; Start-Sleep -Seconds 600""#,
        );
        wrapper.env("MARKER", &marker);

        let error = run_git_with_reader(wrapper, io::empty(), Duration::from_secs(20)).unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
        let pid = fs::read_to_string(marker).unwrap().trim().to_string();
        let filter = format!("PID eq {pid}");
        let listed = || {
            let output = Command::new("tasklist")
                .args(["/nh", "/fo", "csv", "/fi", &filter])
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8_lossy(&output.stdout).contains(&format!("\"{pid}\""))
        };
        let give_up = Instant::now() + Duration::from_secs(5);
        while listed() && Instant::now() < give_up {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !listed(),
            "the program the wrapper started still runs: {pid}"
        );
    }
}
