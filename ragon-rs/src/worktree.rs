//! Where a session's edits land (specs/DREAMFERENCE_RAGON_WORKTREE.md).
//!
//! By default a session edits the user's checkout in place, as Codex's CLI and app do. Worktree
//! mode is the opt-in: a new interactive session in a git repository then starts in a fresh git
//! worktree on a branch of its own, and the user's checkout is not touched until they bring the
//! changes back with `/worktree apply` (or `ragon worktree apply`).
//!
//! The choice, first match wins:
//!
//! 1. `DREAMFERENCE_RAGON_WORKTREE=on|off`, for one session or a script.
//! 2. `ragon-worktree-mode = "worktree"|"local"` in `[desktop]` of `$CODEX_HOME/config.toml`,
//!    which `/worktree on|off` and `ragon worktree on|off` write. The desktop app reads the same key
//!    for the default of its Local/Worktree toggle, so the two agree. The launcher reads the file
//!    itself, never a repository's `.codex/config.toml`: a clone cannot move a user's edits.
//! 3. Local (in place).
//!
//! No patch is involved. The launcher runs in Codex's own process before Codex parses its
//! arguments, so it creates the worktree, moves the process into it and rewrites `-C`; Codex then
//! starts there as if the user had started it there (its trust check follows a linked worktree to
//! the main checkout, so no trust prompt). The sub-commands of `/worktree` are answered by the
//! composer's `Enter` hook (patch 0029, `compat_keys::enter`) in every mode; `/worktree` alone is
//! still Codex's own picker. Worktree mode applies to a new interactive session only: `exec`,
//! `resume`, `fork`, `review` and `app-server` are never moved, and Codex's own `--worktree` wins.
//!
//! ```text
//! $CODEX_HOME/session-worktrees/<id>/<repository>   the checkout, on branch ragon/<id>
//! $CODEX_HOME/session-worktrees/<id>/session.json   source, base, branch, pid, what was applied
//! ```
//!
//! Outside Codex's managed pool (`$CODEX_HOME/worktrees`), whose cleanup the desktop app runs.

use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;
use std::process::Output;
use std::process::Stdio;

use ragon_safegit::nested::nested_repositories;
use ragon_safegit::nested::repositories_left_by;
use serde_json::Value;
use serde_json::json;

/// The variable that overrides the setting for one session.
pub const ENV_VAR: &str = "DREAMFERENCE_RAGON_WORKTREE";

/// The key in `[desktop]` of `$CODEX_HOME/config.toml`, shared with the desktop app.
pub const KEY: &str = "ragon-worktree-mode";

/// Where the session worktrees live, under `$CODEX_HOME`.
pub const DIR: &str = "session-worktrees";

/// The record beside each checkout.
const RECORD: &str = "session.json";
const APPLY_LOCK: &str = "apply.lock";

/// Where the trees of a session's Apply receipt are kept from Git's pruning while the receipt is
/// outstanding, one ref per tree.
const RECEIPTS: &str = "refs/ragon/receipts";

/// Where a removed or discarded session's last state is kept, as the desktop app keeps its own.
const SNAPSHOTS: &str = "refs/ragon/snapshots";

/// The status line the launcher gives a TUI session when the user has chosen none: Codex's default
/// with the git branch added, so the footer always shows the folder and branch edits land in.
pub const STATUS_LINE: &[&str] = &["model-with-reasoning", "current-dir", "git-branch", "thread-name"];

const USAGE: &str = "Usage: /worktree on | off | status | apply | discard   (/worktree alone opens Ragon's worktree picker)";
const CLI_USAGE: &str = "Usage: ragon worktree [status | on | off | list | apply [<id>] | discard [<id>]]";

/// Where new sessions edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// In place, in the user's checkout: the default.
    Local,
    /// In a fresh worktree on a branch of its own.
    Worktree,
}

impl Mode {
    /// The value written in the config file, as the desktop app's toggle names it.
    pub fn value(self) -> &'static str {
        match self {
            Mode::Local => "local",
            Mode::Worktree => "worktree",
        }
    }

    /// Reads a value of the variable or the key; None for one the launcher does not know.
    pub fn parse(value: &str) -> Option<Mode> {
        match value.trim().to_ascii_lowercase().as_str() {
            "on" | "worktree" => Some(Mode::Worktree),
            "off" | "local" | "" => Some(Mode::Local),
            _ => None,
        }
    }
}

/// The setting in force for a new session, and where it came from.
pub fn mode_now(codex_home: &Path) -> (Mode, String) {
    if let Ok(value) = std::env::var(ENV_VAR)
        && !value.trim().is_empty()
        && let Some(mode) = Mode::parse(&value)
    {
        return (mode, ENV_VAR.to_string());
    }
    match configured(codex_home) {
        Some(mode) => (mode, format!("{KEY} in {}", config_path(codex_home).display())),
        None => (Mode::Local, "the default".to_string()),
    }
}

/// The key in `$CODEX_HOME/config.toml`, if set to a known value.
pub fn configured(codex_home: &Path) -> Option<Mode> {
    let text = std::fs::read_to_string(config_path(codex_home)).ok()?;
    let document: toml::Table = text.parse().ok()?;
    document.get("desktop")?.get(KEY)?.as_str().and_then(Mode::parse)
}

fn config_path(codex_home: &Path) -> PathBuf {
    codex_home.join("config.toml")
}

/// Writes the setting, keeping everything else in the file as it was.
pub fn write_mode(codex_home: &Path, mode: Mode) -> Result<PathBuf, String> {
    let path = config_path(codex_home);
    let existing = crate::read_config_for_update(&path)
        .map_err(|err| format!("could not read {}: {err}", path.display()))?;
    let mut document: toml_edit::DocumentMut =
        existing.parse().map_err(|err| format!("{} is not valid TOML: {err}", path.display()))?;
    // `desktop = { … }` is a table too: replacing it would drop its other keys.
    if !document.get("desktop").is_some_and(toml_edit::Item::is_table_like) {
        document.insert("desktop", toml_edit::Item::Table(toml_edit::Table::new()));
    }
    let Some(desktop) = document["desktop"].as_table_like_mut() else {
        return Err(format!("{}: {KEY} could not be set", path.display()));
    };
    match desktop.get_mut(KEY).and_then(toml_edit::Item::as_value_mut) {
        // In place, so the spacing and the comment beside the old value stay.
        Some(old) => {
            let decor = old.decor().clone();
            *old = mode.value().into();
            *old.decor_mut() = decor;
        }
        None => {
            desktop.insert(KEY, toml_edit::value(mode.value()));
        }
    }
    std::fs::create_dir_all(codex_home).map_err(|err| format!("could not create {}: {err}", codex_home.display()))?;
    let save = || -> std::io::Result<()> {
        use std::io::Write;

        // Follow an existing config symlink as before, but stage beside its
        // destination so the final replacement stays on the same filesystem.
        let destination = if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_symlink()) {
            path.canonicalize()?
        } else {
            path.clone()
        };
        let mut staging = tempfile::NamedTempFile::new_in(destination.parent().unwrap_or(codex_home))?;
        match std::fs::metadata(&destination) {
            Ok(meta) => staging.as_file().set_permissions(meta.permissions())?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        staging.write_all(document.to_string().as_bytes())?;
        staging.as_file().sync_all()?;
        staging.persist(destination)?;
        Ok(())
    };
    save().map_err(|err| format!("could not write {}: {err}", path.display()))?;
    Ok(path)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
struct ApplyReceipt {
    destination: OsString,
    before: String,
    after: String,
    tree: String,
    commit: Option<String>,
}

/// One session worktree, as its record says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    /// The folder holding the checkout and the record.
    pub home: PathBuf,
    pub checkout: PathBuf,
    /// The top level of the checkout it was made from: where `apply` brings the changes.
    pub source: PathBuf,
    pub base: String,
    pub branch: String,
    pub pid: u32,
    /// When that process started, so that a later one with its number is not taken for it. Not in the
    /// records of earlier versions, and unknown where it cannot be read: the pid alone counts then.
    pub pid_start: Option<u64>,
    pub created: String,
    /// The tree last applied to the source, so a second `apply` brings only what is new.
    pub applied: Option<String>,
    /// The commit the checkout was at when that tree was applied. Not in the records of earlier versions.
    pub applied_commit: Option<String>,
    pending_apply: Option<ApplyReceipt>,
}

impl Session {
    fn read(home: &Path) -> Option<Session> {
        let record: Value = serde_json::from_str(&std::fs::read_to_string(home.join(RECORD)).ok()?).ok()?;
        let text = |key: &str| record[key].as_str().map(str::to_string);
        Some(Session {
            id: text("id")?,
            home: home.to_path_buf(),
            checkout: PathBuf::from(text("checkout")?),
            source: PathBuf::from(text("source")?),
            base: text("base")?,
            branch: text("branch")?,
            pid: record["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok()).unwrap_or(0),
            pid_start: record["pid_start"].as_u64(),
            created: text("created").unwrap_or_default(),
            applied: text("applied"),
            applied_commit: text("applied_commit"),
            pending_apply: serde_json::from_value(record["pending_apply"].clone()).unwrap_or_default(),
        })
    }

    fn write(&self) -> std::io::Result<()> {
        let record = json!({
            "version": 1,
            "id": self.id,
            "checkout": self.checkout.to_string_lossy(),
            "source": self.source.to_string_lossy(),
            "base": self.base,
            "branch": self.branch,
            "pid": self.pid,
            "pid_start": self.pid_start,
            "created": self.created,
            "applied": self.applied,
            "applied_commit": self.applied_commit,
            "pending_apply": self.pending_apply,
        });
        let path = self.home.join(RECORD);
        let staging = self.home.join(format!(".{RECORD}.{}.tmp", std::process::id()));
        std::fs::write(&staging, serde_json::to_string_pretty(&record).unwrap_or_default())?;
        std::fs::rename(&staging, path)
    }

    fn has_live_user(&self, include_this_process: bool) -> bool {
        let alive = |pid, start: Option<u64>| {
            pid != 0
                && (include_this_process || pid != std::process::id())
                && process_alive(pid)
                // Another process only when both starts are known and differ.
                && start.is_none_or(|then| process_start(pid).is_none_or(|now| now == then))
        };
        if alive(self.pid, self.pid_start) {
            return true;
        }
        let entries = match std::fs::read_dir(&self.home) {
            Ok(entries) => entries,
            Err(err) => return err.kind() != std::io::ErrorKind::NotFound,
        };
        entries.into_iter().any(|entry| match entry {
            Ok(entry) => user_pid(&entry.file_name().to_string_lossy()).is_some_and(|pid| {
                alive(pid, std::fs::read_to_string(entry.path()).ok().and_then(|text| text.trim().parse().ok()))
            }),
            Err(_) => true,
        })
    }

    fn in_use_elsewhere(&self) -> bool {
        self.has_live_user(false)
    }
}

/// Every session worktree under `$CODEX_HOME`.
pub fn sessions(codex_home: &Path) -> Vec<Session> {
    let Ok(entries) = std::fs::read_dir(codex_home.join(DIR)) else { return Vec::new() };
    let mut found: Vec<Session> = entries.flatten().filter_map(|entry| Session::read(&entry.path())).collect();
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

/// The session worktree `dir` is in, if any.
pub fn session_at(codex_home: &Path, dir: &Path) -> Option<Session> {
    let root = canonical(&codex_home.join(DIR));
    let dir = canonical(dir);
    let relative = dir.strip_prefix(&root).ok()?;
    let id = relative.components().next()?;
    Session::read(&root.join(id))
}

const USER_PREFIX: &str = ".using-";

fn user_pid(name: &str) -> Option<u32> {
    let spelling = name.strip_prefix(USER_PREFIX)?;
    let pid: u32 = spelling.parse().ok()?;
    (pid.to_string() == spelling).then_some(pid)
}

/// One clean-up or discard at a time, and no start while one runs. The order for every path that takes more
/// than one lock: this one, then the session's Apply lock, then git's lock on the index, which never waits.
fn lock_cleanup(root: &Path) -> std::io::Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(".cleanup.lock"))?;
    file.lock()?;
    Ok(file)
}

/// Record local use for the life of this process. Resume and fork also call this after the
/// terminal picker has resolved their working directory.
pub fn record_use(codex_home: &Path, dir: &Path) -> std::io::Result<()> {
    let root = canonical(&codex_home.join(DIR));
    let dir = canonical(dir);
    if !dir.starts_with(&root) || dir == root {
        return Ok(());
    }
    let _lock = lock_cleanup(&root)?;
    let Some(session) = session_at(codex_home, &dir) else { return Ok(()) };
    if !dir.starts_with(canonical(&session.checkout)) {
        return Ok(());
    }
    let marker = session.home.join(format!("{USER_PREFIX}{}", std::process::id()));
    // Over a marker of an earlier process with this number too: its start is not this one's.
    let start = process_start(std::process::id()).map(|start| start.to_string()).unwrap_or_default();
    std::fs::write(marker, start)
}

/// When the process `pid` started, in the platform's own unit. None when it cannot be told.
#[cfg(not(windows))]
fn process_start(pid: u32) -> Option<u64> {
    use ragon_supervisor::footprint::{Footprint, SystemFootprint};
    SystemFootprint.started(i32::try_from(pid).ok()?)
}

#[cfg(windows)]
fn process_start(pid: u32) -> Option<u64> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: a handle the call returns is new and owned by `handle`, which closes it.
    let handle = unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle == 0 {
            return None;
        }
        OwnedHandle::from_raw_handle(handle as _)
    };
    let empty = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut ended, mut kernel, mut user) = (empty, empty, empty, empty);
    // SAFETY: the handle is this function's own; every pointer is to a local.
    let read = unsafe { GetProcessTimes(handle.as_raw_handle() as _, &mut created, &mut ended, &mut kernel, &mut user) };
    (read != 0).then(|| u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

fn canonical(path: &Path) -> PathBuf {
    plain(std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
}

/// A canonical path in the form other programs take. Windows canonicalizes to `\\?\C:\…`, which
/// `git worktree add` cannot create ("could not create leading directories of '//?/C:/…'"), so
/// every worktree session failed there; a drive path loses the prefix, and a share's
/// `\\?\UNC\server\…` becomes `\\server\…`.
fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => PathBuf::from(format!(r"\\{share}")),
            None => PathBuf::from(rest),
        },
        None => path,
    }
}

#[cfg(unix)]
pub(crate) fn process_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    // SAFETY: signal 0 only asks whether the process exists; nothing is sent.
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
pub(crate) fn process_alive(pid: u32) -> bool {
    crate::airgapped::process_alive(pid)
}

#[cfg(not(any(unix, windows)))]
fn process_alive(_pid: u32) -> bool {
    // Without a cheap check, a session worktree is treated as in use and never pruned.
    true
}

// -- start-up ---------------------------------------------------------------------------------

/// What [`prepare`] decided for a session.
pub struct Prepared {
    pub args: Vec<OsString>,
    pub user_args: Vec<String>,
    /// For the notice.
    pub lines: Vec<String>,
    /// The folder the session starts in, inside its new worktree: the launcher moves there.
    pub cwd: Option<PathBuf>,
}

/// What the launcher does for a session, before Codex parses its arguments: prunes the clean
/// leftovers of finished sessions and, in worktree mode, makes a fresh worktree for a new
/// interactive session started in `session_dir`. `-C`, when given, is rewritten to point into it.
pub fn prepare(args: Vec<OsString>, user_args: Vec<String>, codex_home: &Path, new_interactive: bool, session_dir: &Path) -> std::io::Result<Prepared> {
    record_use(codex_home, session_dir)?;
    let mut prepared = Prepared { args, user_args, lines: Vec::new(), cwd: None };
    if !new_interactive {
        return Ok(prepared);
    }
    let (changed, held) = clean_up(codex_home, session_dir);
    let kept = || kept_line(changed).into_iter().chain(held.iter().cloned());
    let (mode, _) = mode_now(codex_home);
    if mode == Mode::Local || prepared.user_args.iter().any(|arg| matches!(arg.as_str(), "--worktree" | "--ignore-user-config")) {
        prepared.lines.extend(kept());
        return Ok(prepared);
    }
    if let Some(session) = session_at(codex_home, session_dir) {
        prepared.lines.push(format!(
            "Worktree mode: this folder is already session {}'s worktree (branch {}); this session works here too.",
            session.id, session.branch
        ));
        return Ok(prepared);
    }
    match create(codex_home, session_dir) {
        Ok((session, cwd, dirty)) => {
            prepared.lines.push(format!(
                "Worktree mode: this session works in {} on branch {}, made from {} at {}. Your checkout is not changed: /worktree apply brings the changes there, /worktree discard drops them.",
                session.checkout.display(),
                session.branch,
                session.source.display(),
                short(&session.base),
            ));
            if dirty {
                prepared.lines.push(format!("Your uncommitted changes in {} are not in the worktree.", session.source.display()));
            }
            prepared.lines.extend(kept());
            let text = cwd.to_string_lossy().into_owned();
            prepared.args = with_cd(std::mem::take(&mut prepared.args).into_iter(), |arg| arg.to_str().map(str::to_string), OsString::from, &text);
            prepared.user_args = with_cd(std::mem::take(&mut prepared.user_args).into_iter(), |arg| Some(arg.clone()), |arg| arg, &text);
            prepared.cwd = Some(cwd);
        }
        Err(reason) => {
            prepared.lines.push(format!("Worktree mode is on, but {reason}: this session edits {} in place.", session_dir.display()));
        }
    }
    Ok(prepared)
}

fn kept_line(kept: usize) -> Option<String> {
    (kept > 0).then(|| {
        format!(
            "{kept} earlier worktree session{} of this repository {} changes not applied: ragon worktree list.",
            if kept == 1 { "" } else { "s" },
            if kept == 1 { "has" } else { "have" }
        )
    })
}

/// `args` with the value of `-C`/`--cd` replaced by `cwd`; unchanged when there is none (the
/// process has moved into the worktree already).
fn with_cd<T>(args: impl Iterator<Item = T>, text: impl Fn(&T) -> Option<String>, make: impl Fn(String) -> T, cwd: &str) -> Vec<T> {
    let mut out = Vec::new();
    let mut replace_next = false;
    for arg in args {
        if replace_next {
            out.push(make(cwd.to_string()));
            replace_next = false;
            continue;
        }
        match text(&arg).as_deref() {
            Some("-C" | "--cd") => {
                replace_next = true;
                out.push(arg);
            }
            Some(value) if value.starts_with("--cd=") => out.push(make(format!("--cd={cwd}"))),
            Some(value) if value.starts_with("-C") && value.len() > 2 && !value.starts_with("--") => out.push(make(format!("-C{cwd}"))),
            _ => out.push(arg),
        }
    }
    out
}

/// Makes a session worktree for the repository `dir` is in: the session's folder inside it, and
/// whether the source had uncommitted changes.
fn create(codex_home: &Path, dir: &Path) -> Result<(Session, PathBuf, bool), String> {
    let source = git_text(dir, &["rev-parse", "--show-toplevel"]).ok_or_else(|| format!("{} is not in a git repository", dir.display()))?;
    let source = canonical(Path::new(&source));
    let base = git_text(&source, &["rev-parse", "--verify", "HEAD^{commit}"]).ok_or("the repository has no commit yet")?;
    let relative = canonical(dir).strip_prefix(&source).map(Path::to_path_buf).unwrap_or_default();
    let name = source.file_name().map_or_else(|| "checkout".into(), |name| name.to_os_string());
    let root = codex_home.join(DIR);
    std::fs::create_dir_all(&root).map_err(|err| format!("{} could not be created ({err})", root.display()))?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M").to_string();
    let (id, home) = (0..64)
        .map(|_| format!("{stamp}-{:04x}", rand::random::<u16>()))
        .find_map(|id| {
            let home = root.join(&id);
            std::fs::create_dir(&home).ok().map(|()| (id, home))
        })
        .ok_or("no free session id")?;
    let checkout = home.join(name);
    let branch = format!("ragon/{id}");
    let added = git(&source, &["worktree", "add", "-q", "-b", &branch, &checkout.to_string_lossy(), &base], None);
    if !added.as_ref().is_some_and(|output| output.status.success()) {
        let _ = std::fs::remove_dir_all(&home);
        let why = added.map(|output| String::from_utf8_lossy(&output.stderr).trim().to_string()).unwrap_or_default();
        return Err(format!("git worktree add failed ({why})"));
    }
    let session = Session {
        id,
        home,
        checkout: checkout.clone(),
        source: source.clone(),
        base,
        branch,
        pid: std::process::id(),
        pid_start: process_start(std::process::id()),
        created: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        applied: None,
        applied_commit: None,
        pending_apply: None,
    };
    if let Err(err) = session.write() {
        let _ = remove_unregistered(&session, None);
        return Err(format!("the session record could not be written ({err})"));
    }
    let dirty = git_text(&source, &["status", "--porcelain"]).is_some_and(|status| !status.is_empty());
    let cwd = checkout.join(relative);
    Ok((session, if cwd.is_dir() { cwd } else { checkout }, dirty))
}

/// Removes the worktrees of finished sessions that hold nothing: no change since their base (or
/// since what was applied), no other repository, nothing that only the index has and no commits of their own. Of
/// `dir`'s repository, answers how many are kept with changes, and what to say of the others kept.
fn clean_up(codex_home: &Path, dir: &Path) -> (usize, Vec<String>) {
    let _lock = match lock_cleanup(&codex_home.join(DIR)) {
        Ok(lock) => lock,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (0, Vec::new()),
        Err(err) => return (0, vec![format!("Could not check earlier worktrees: {err}")]),
    };
    #[cfg(test)]
    tests::reached("first lock");
    let here = git_text(dir, &["rev-parse", "--show-toplevel"]).map(|top| canonical(Path::new(&top)));
    let (mut changed, mut held) = (0, Vec::new());
    for session in sessions(codex_home) {
        if session.has_live_user(true) {
            continue;
        }
        let _lock = match lock_apply(&session.home) {
            Ok(lock) => lock,
            Err(error) => {
                if here.as_deref() == Some(session.source.as_path()) {
                    held.push(format!("Worktree session {} is kept: {error}", session.id));
                }
                continue;
            }
        };
        let Some(session) = Session::read(&session.home) else { continue };
        if session.in_use_elsewhere() || session.pid == std::process::id() {
            continue;
        }
        let ours = here.as_deref() == Some(session.source.as_path());
        if session.checkout.is_dir() && has_changes(&session) {
            changed += usize::from(ours);
            continue;
        }
        // Held until the worktree is gone: what is checked from here on is what goes.
        let mut index = None;
        let held_by = held_by(&session).or_else(|| match IndexLock::take(&session, true) {
            Ok(taken) => {
                index = taken;
                None
            }
            Err(err) => Some(HeldBy { reason: format!("{err}."), steps: Vec::new() }),
        });
        // Again, with the index as it stays: it may have got a change that the files have too.
        if index.is_some() && has_changes(&session) {
            changed += usize::from(ours);
            continue;
        }
        match held_by.or_else(|| left_staged(&session)).or_else(|| left_with_commits(&session)) {
            // Also of another repository: without its record the session is not named again.
            None => match remove_locked(&session, index.as_ref()) {
                Ok(stays) => held.extend(stays.map(|stays| format!("Removed worktree session {}. {stays}", session.id))),
                Err(error) => held.push(format!("Worktree session {} is kept: {error}", session.id)),
            },
            Some(held_by) if ours => {
                held.push(format!("Worktree session {} is kept: {}", session.id, held_by.reason));
                held.extend(held_by.steps);
            }
            Some(_) => {}
        }
    }
    (changed, held)
}

/// Whether something in the checkout is neither its base nor what was last applied, or cannot be read.
fn has_changes(session: &Session) -> bool {
    let Ok(tree) = current_tree(&session.checkout) else { return true };
    let base_tree = git_text(&session.checkout, &["rev-parse", &format!("{}^{{tree}}", session.base)]);
    base_tree.as_deref() != Some(tree.as_str()) && session.applied.as_deref() != Some(tree.as_str())
}

/// Why a session's worktree is not removed, and what the user does about it.
struct HeldBy {
    reason: String,
    steps: Vec<String>,
}

/// The other git repositories that would go with a session's worktree: git does not show the work in
/// one that it ignores, or in a submodule, and a snapshot holds one only as a commit id. Without the
/// worktree's folder its git data can still have the commits of its submodules.
fn held_by(session: &Session) -> Option<HeldBy> {
    let found = if session.checkout.is_dir() {
        nested_repositories(&session.checkout, current_tree(&session.checkout).as_deref().unwrap_or("HEAD"))
    } else if session.source.exists() {
        repositories_left_by(&session.source, &session.checkout)
    } else {
        // The commit check handles a repository we cannot locate.
        return None;
    };
    let last = format!("Then: ragon worktree discard {}", session.id);
    let places = match found {
        Ok(places) => places,
        Err(err) => {
            return Some(HeldBy {
                reason: format!("could not look for other git repositories in session {} ({err}).", session.id),
                steps: moved_hint(session)
                    .map_or_else(|| vec!["Repair what the message in brackets names.".to_string(), last], |hint| vec![hint]),
            });
        }
    };
    let (name, _) = places.first()?;
    let reason = format!("{name} is a git repository of its own in session {}, and a snapshot cannot keep its files and commits.", session.id);
    let mut steps = vec!["Move each of these elsewhere, or delete it if you do not need it:".to_string()];
    for (name, place) in &places {
        // A name that is not UTF-8 is written with its bytes.
        let path = place.to_str().map_or_else(|| format!("{place:?}"), str::to_string);
        let commits = if place.starts_with(&session.checkout) {
            String::new()
        } else {
            format!("  (the commits of the submodule {name}: git clone this folder to read them)")
        };
        steps.push(format!("  {path}{commits}"));
    }
    steps.push(last);
    Some(HeldBy { reason, steps })
}

/// Why a session is kept whose index alone has a version of a file: the work tree does not show it.
fn left_staged(session: &Session) -> Option<HeldBy> {
    if !session.checkout.is_dir() {
        return None;
    }
    let reason = current_tree(&session.checkout).and_then(|tree| check_staged_versions(session, &tree)).err()?;
    Some(HeldBy { reason: format!("{reason}."), steps: vec![format!("Then: ragon worktree discard {}", session.id)] })
}

/// Refuses when a path's index entry is in neither the checkout's commit nor `tree`, its work tree: a
/// snapshot would not have it. The desktop app's `checkStagedVersions` is the same rule.
fn check_staged_versions(session: &Session, tree: &str) -> Result<(), String> {
    let changed = |against: &str| {
        let args = ["--no-optional-locks", "diff", "--cached", "--name-only", "--no-renames", "--ignore-submodules=none", "-z", against, "--"];
        let output = git(&session.checkout, &args, None)
            .filter(|output| output.status.success())
            .ok_or_else(|| format!("could not read the staged changes in {}", session.checkout.display()))?;
        // As bytes: a name need not be UTF-8.
        Ok::<_, String>(output.stdout.split(|byte| *byte == 0).filter(|name| !name.is_empty()).map(<[u8]>::to_vec).collect::<Vec<_>>())
    };
    // A branch without a commit has no HEAD to compare with.
    let head = git_text(&session.checkout, &["rev-parse", "--verify", "--quiet", "HEAD"]);
    let staged = changed(head.as_deref().unwrap_or(&session.base))?;
    #[cfg(test)]
    tests::reached("first read");
    if staged.is_empty() {
        return Ok(());
    }
    let missing: std::collections::HashSet<_> = changed(tree)?.into_iter().collect();
    let lost: Vec<_> = staged.iter().filter(|name| missing.contains(*name)).collect();
    if lost.is_empty() {
        return Ok(());
    }
    let names: Vec<_> = lost.iter().take(3).map(|name| format!("{:?}", String::from_utf8_lossy(name))).collect();
    Err(format!(
        "Only the index has the staged version of {}{}. In {}, commit the staged changes to keep them, or run git reset to drop them",
        names.join(", "),
        if lost.len() > 3 { " and more files" } else { "" },
        session.checkout.display()
    ))
}

/// Git's own lock on a checkout's index, `index.lock`: until it is dropped no other git process can
/// stage anything there. Its text names the process, so that one left by a killed Ragon can be told.
struct IndexLock {
    index: PathBuf,
    token: String,
}

const INDEX_LOCK: &str = "ragon-index-";

impl IndexLock {
    /// None without the session's folder. `recover`: no other Ragon process does the same now, so a
    /// lock that a dead one left is removed. Any other lock is somebody's, and the answer says so.
    fn take(session: &Session, recover: bool) -> Result<Option<IndexLock>, String> {
        use std::io::Write;
        if !session.checkout.is_dir() {
            return Ok(None);
        }
        let index = git_text(&session.checkout, &["rev-parse", "--git-path", "index"])
            .map(|index| session.checkout.join(index))
            .ok_or_else(|| format!("could not read the changes in {}", session.checkout.display()))?;
        let lock = IndexLock { index, token: format!("{INDEX_LOCK}{}-{:08x}", std::process::id(), rand::random::<u32>()) };
        let path = lock.path();
        if recover && lock.left_by_a_dead_process() {
            let _ = std::fs::remove_file(&path);
        }
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|err| match err.kind() {
            std::io::ErrorKind::AlreadyExists => format!(
                "another git process is changing what is staged in {}. Try again when it is done. If none is running, delete {}",
                session.checkout.display(),
                path.display()
            ),
            _ => format!("{} could not be made ({err})", path.display()),
        })?;
        if let Err(err) = file.write_all(lock.token.as_bytes()) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(format!("{} could not be written ({err})", path.display()));
        }
        Ok(Some(lock))
    }

    fn path(&self) -> PathBuf {
        self.index.with_file_name("index.lock")
    }

    fn left_by_a_dead_process(&self) -> bool {
        let text = std::fs::read_to_string(self.path()).unwrap_or_default();
        let pid = text.strip_prefix(INDEX_LOCK).and_then(|rest| rest.split('-').next()?.parse().ok());
        pid.is_some_and(|pid| !process_alive(pid))
    }

    /// Brings the index, HEAD and then, with `change`, the files and the branch to `base`. git would want
    /// the lock for itself, so `change` gets a copy of the index. In this order because the files are what
    /// the index and HEAD are checked against: while either cannot be replaced nothing has changed, and
    /// when `change` fails the next try finds nothing staged that the files lack.
    fn replace(&self, checkout: &Path, base: &str, change: impl FnOnce(&Path) -> bool) -> Result<(), String> {
        let (own, next) = (self.index.with_file_name(&self.token), self.index.with_file_name(format!("{}-next", self.token)));
        let replaced = self.replace_with(checkout, base, change, &own, &next);
        let _ = std::fs::remove_file(own);
        let _ = std::fs::remove_file(next);
        replaced
    }

    fn replace_with(&self, checkout: &Path, base: &str, change: impl FnOnce(&Path) -> bool, own: &Path, next: &Path) -> Result<(), String> {
        let failed = |err: std::io::Error| format!("{} could not be replaced ({err})", self.index.display());
        let done = |args: &[&str], index: Option<&Path>| git(checkout, args, index).is_some_and(|output| output.status.success());
        let had_index = match std::fs::copy(&self.index, own) {
            Ok(_) => true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            Err(err) => return Err(failed(err)),
        };
        if !done(&["read-tree", base], Some(next)) {
            return Err(format!("git could not read {}", short(base)));
        }
        #[cfg(test)]
        tests::reached("install");
        std::fs::rename(next, &self.index).map_err(failed)?;
        // HEAD itself, not the branch it names: that can be one of the user's.
        if !done(&["update-ref", "--no-deref", "HEAD", base], None) {
            let back = if had_index { std::fs::rename(own, &self.index) } else { std::fs::remove_file(&self.index) };
            return Err(match back {
                Ok(()) => "git could not move HEAD".to_string(),
                Err(err) => format!("git could not move HEAD, and the index before it could not be put back ({err})"),
            });
        }
        if !change(own) {
            return Err("git could not check it out".to_string());
        }
        // The same entries, with what git knows of the files now: without it the next git command looks again.
        let _ = std::fs::rename(own, &self.index);
        Ok(())
    }

    /// Takes the folder that holds the index, HEAD and this lock out of git's list in one step, before any
    /// file is deleted. File by file, as git deletes it, the lock can go before the index, and another
    /// process can then stage what goes with it. Answers the folder's new place. None: it is not this
    /// checkout's own, or the user locked the worktree, and it is left to git.
    fn retire(&self, session: &Session) -> Result<Option<PathBuf>, String> {
        let Some(admin) = self.index.parent().map(canonical) else { return Ok(None) };
        let Some(common) = admin.parent().filter(|list| list.ends_with("worktrees")).and_then(Path::parent) else { return Ok(None) };
        let named = |file: &str| std::fs::read_to_string(admin.join(file)).ok().map(|text| canonical(&admin.join(text.trim_end_matches(['\r', '\n']))));
        let ours = named("gitdir") == Some(canonical(&session.checkout.join(".git"))) && named("commondir").as_deref() == Some(common);
        if !ours || !matches!(admin.join("locked").try_exists(), Ok(false)) {
            return Ok(None);
        }
        let retired = common.join(format!("ragon-removed-{}", self.token));
        std::fs::rename(&admin, &retired)
            .map(|()| Some(retired))
            .map_err(|err| format!("{} could not be taken away ({err}).", admin.display()))
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        // With the worktree gone, the same path can be another one's already.
        if std::fs::read_to_string(self.path()).is_ok_and(|text| text == self.token) {
            let _ = std::fs::remove_file(self.path());
        }
    }
}

/// Why the next start keeps a session that shows no change: commits that were not applied and would go
/// with it.
fn left_with_commits(session: &Session) -> Option<HeldBy> {
    let mut commits = match own_commits(session) {
        Ok(commits) => commits,
        Err(err) => return Some(HeldBy { reason: format!("{err}."), steps: Vec::new() }),
    };
    let repository = repository_of(session);
    commits.retain(|(_, commit)| {
        let tree = git_text(&repository, &["rev-parse", "--verify", "--quiet", &format!("{commit}^{{tree}}")]);
        // The tree alone does not tell: commits after the apply that undo each other have it too.
        tree.is_none() || tree != session.applied || session.applied_commit.as_ref() != Some(commit)
    });
    if commits.is_empty() {
        return None;
    }
    let gone = !session.checkout.is_dir();
    let mut steps = Vec::new();
    if gone {
        steps.push(format!("  If you moved the folder, move it back to {}.", session.checkout.display()));
    }
    steps.extend(commits.iter().map(|(name, _)| format!("  To see the commits: git log {name}. To bring them to your branch: git merge {name}")));
    steps.push(format!("  To remove the session: ragon worktree discard {} (keeps them under {SNAPSHOTS}/{})", session.id, session.id));
    let reason = if gone { "its folder is gone, and no other branch has its commits." } else { "no other branch has its commits." };
    Some(HeldBy { reason: reason.to_string(), steps })
}

/// The commits that would go with a session, each with the name to give git: the
/// last one of its branch, and the one its worktree was at when that is another (in a rebase, say).
/// Not those that its base, a tag or a branch that is not a session's has too.
fn own_commits(session: &Session) -> Result<Vec<(String, String)>, String> {
    let repository = repository_of(session);
    // A moved repository can still hold the session's commits even if its checkout is gone.
    if !repository.exists() {
        return Err(moved_hint(session).unwrap_or_else(|| format!("could not locate the repository of session {}", session.id)));
    }
    let read = |args: &[&str]| {
        git_text(&repository, args)
            .ok_or_else(|| format!("could not read the commits of session {} in {}", session.id, repository.display()))
    };
    let mut found = Vec::new();
    let tip = read(&["for-each-ref", "--format=%(objectname)", &format!("refs/heads/{}", session.branch)])?;
    if !tip.is_empty() {
        found.push((session.branch.clone(), tip));
    }
    // Git may name the folder by another path to it; the session's id is in both.
    let place = Path::new(&session.id).join(session.checkout.file_name().unwrap_or_default());
    for worktree in read(&["worktree", "list", "--porcelain"])?.split("\n\n") {
        let field = |key: &str| worktree.lines().find_map(|line| line.strip_prefix(key));
        if field("worktree ").is_some_and(|path| Path::new(path).ends_with(&place))
            && let Some(head) = field("HEAD ")
            // All zeros: a branch without a commit.
            && head.bytes().any(|digit| digit != b'0')
            && found.iter().all(|(_, commit)| commit != head)
        {
            found.push((short(head).to_string(), head.to_string()));
        }
    }
    let kept_elsewhere = |commit: &str| {
        let in_base = git(&repository, &["merge-base", "--is-ancestor", commit, &session.base], None);
        // Not a stash or a snapshot: those are made to be dropped.
        let refs = ["for-each-ref", "--format=%(refname)", "--contains", commit, "refs/heads", "refs/remotes", "refs/tags"];
        in_base.is_some_and(|output| output.status.success())
            || git_text(&repository, &refs).is_some_and(|refs| refs.lines().any(|name| !name.starts_with("refs/heads/ragon/")))
    };
    found.retain(|(_, commit)| !kept_elsewhere(commit));
    Ok(found)
}

/// Keeps a commit under `refs/ragon/snapshots/<id>`, or `<id>-2` and so on when an earlier snapshot of
/// the session has that name. Answers the ref.
fn keep_commit(session: &Session, commit: &str) -> Result<String, String> {
    let repository = repository_of(session);
    let first = format!("{SNAPSHOTS}/{}", session.id);
    let mut reference = first.clone();
    let mut number = 1;
    while let Some(earlier) = git_text(&repository, &["rev-parse", "--verify", "--quiet", &reference]) {
        if earlier == commit {
            return Ok(reference);
        }
        number += 1;
        reference = format!("{first}-{number}");
    }
    // The empty old value: only when no such ref exists.
    git(&repository, &["update-ref", &reference, commit, ""], None)
        .filter(|output| output.status.success())
        .map(|_| reference.clone())
        .ok_or_else(|| format!("its commit {} could not be kept as {reference}", short(commit)))
}

fn lock_apply(home: &Path) -> Result<std::fs::File, String> {
    let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(home.join(APPLY_LOCK))
        .map_err(|error| format!("Could not open the Apply lock: {error}."))?;
    lock.lock().map_err(|error| format!("Could not lock Apply: {error}."))?;
    Ok(lock)
}

/// Withdraws the session record and removes its checkout while holding the Apply lock, and `index`, the
/// lock on the checkout's index. After an error the session is as it was.
fn remove_locked(session: &Session, index: Option<&IndexLock>) -> Result<Option<String>, String> {
    // A waiter must see that the session is gone, even if it already opened the lock file.
    match std::fs::remove_file(session.home.join(RECORD)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Could not remove the session record: {error}.")),
    }
    remove_unregistered(session, index).map_err(|error| match session.write() {
        Ok(()) => error,
        Err(err) => format!("{error} Its record could not be written again either ({err}): the worktree is {}.", session.checkout.display()),
    })
}

/// Removes a checkout whose session record was never published or has already been withdrawn.
/// Leaves other contents of the session folder in place. Git worktree prune would affect
/// every missing worktree in the repository, so remove only this checkout.
/// An error, which only `index` can bring, comes before anything is removed.
fn remove_unregistered(session: &Session, index: Option<&IndexLock>) -> Result<Option<String>, String> {
    #[cfg(test)]
    tests::reached("destroy");
    let checkout = session.checkout.to_string_lossy();
    // Asked while the checkout is there: it is what tells where a moved repository is.
    let repository = repository_of(session);
    let retired = index.map(|index| index.retire(session)).transpose()?.flatten();
    #[cfg(test)]
    tests::reached("deleting");
    unpin_receipts(session);
    let remove_entry = || git(&repository, &["worktree", "remove", "--force", &checkout], None);
    if retired.is_none() {
        let _ = remove_entry();
    }
    // What git left, of a locked worktree for one.
    let _ = std::fs::remove_dir_all(&session.checkout);
    if let Some(retired) = &retired {
        let _ = std::fs::remove_dir_all(retired);
        // As git does after the last worktree; one that holds another stays.
        let _ = std::fs::remove_dir(retired.with_file_name("worktrees"));
    } else {
        // The entry of a checkout git refused to remove, one with a broken `.git` for one. It holds the branch.
        let _ = remove_entry();
    }
    let _ = git(&repository, &["branch", "-D", &session.branch], None);
    let names = || std::fs::read_dir(&session.home).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned());
    for name in names().filter(|name| user_pid(name).is_some() || (name.starts_with(&format!(".{RECORD}.")) && name.ends_with(".tmp"))) {
        let _ = std::fs::remove_file(session.home.join(name));
    }
    // Last, with the record gone: an Apply that waits for it then finds no session.
    let _ = std::fs::remove_file(session.home.join(APPLY_LOCK));
    Ok(match std::fs::remove_dir(&session.home) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            let mut left: Vec<String> = names().collect();
            left.sort();
            let what = if left.is_empty() { err.to_string() } else { format!("it still holds {}", left.join(", ")) };
            Some(format!("The folder {} stays: {what}. Move what you need out of it, then delete it.", session.home.display()))
        }
        _ => None,
    })
}

/// `-c tui.status_line=[…]` ahead of the user's own arguments, for a TUI session whose user has
/// chosen no status line: Codex's default plus the git branch.
pub fn with_status_line(args: Vec<OsString>, user_args: &[String], codex_home: &Path, tui: bool) -> Vec<OsString> {
    let chosen_on_command_line = user_args.windows(2).any(|pair| matches!(pair[0].as_str(), "-c" | "--config") && pair[1].trim_start().starts_with("tui.status_line"))
        || user_args.iter().any(|arg| arg.starts_with("--config=tui.status_line") || arg.starts_with("-ctui.status_line"));
    if !tui || chosen_on_command_line || user_status_line(codex_home) {
        return args;
    }
    let items: Vec<String> = STATUS_LINE.iter().map(|item| format!("\"{item}\"")).collect();
    let mut args = args.into_iter();
    let mut out: Vec<OsString> = args.next().into_iter().collect();
    out.extend(["-c".into(), format!("tui.status_line=[{}]", items.join(",")).into()]);
    out.extend(args);
    out
}

fn user_status_line(codex_home: &Path) -> bool {
    std::fs::read_to_string(config_path(codex_home))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .is_some_and(|document| document.get("tui").and_then(|tui| tui.get("status_line")).is_some())
}

// -- the command ------------------------------------------------------------------------------

/// `Enter` on `/worktree <sub-command>` in the composer: the lines to show. None for anything
/// else, `/worktree` alone included, which stays Codex's picker.
pub fn enter(text: &str) -> Option<String> {
    let rest = text.trim().strip_prefix("/worktree")?;
    if !rest.starts_with(char::is_whitespace) || rest.trim().is_empty() {
        return None;
    }
    let codex_home = codex_utils_home_dir::find_codex_home().ok()?.as_path().to_path_buf();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    Some(command(&codex_home, &cwd, rest.trim(), true).0.join("\n"))
}

/// `ragon worktree …` from a shell.
pub fn run_cli(args: &[String]) -> i32 {
    let Some(codex_home) = codex_utils_home_dir::find_codex_home().ok().map(|home| home.as_path().to_path_buf()) else {
        eprintln!("ragon worktree: could not resolve CODEX_HOME");
        return 2;
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (lines, code) = command(&codex_home, &cwd, &args.join(" "), false);
    for line in lines {
        if code == 0 {
            println!("{line}");
        } else {
            eprintln!("{line}");
        }
    }
    code
}

/// One `/worktree` or `ragon worktree` request, worked in `cwd`. `in_session`: asked from inside a
/// running session, which is this process.
pub fn command(codex_home: &Path, cwd: &Path, line: &str, in_session: bool) -> (Vec<String>, i32) {
    let words: Vec<&str> = line.split_whitespace().collect();
    let usage = if in_session { USAGE } else { CLI_USAGE };
    match words.as_slice() {
        ["status" | "on" | "off" | "list" | "apply" | "discard", "--help" | "-h"] if !in_session => {
            (vec![usage.to_string()], 0)
        }
        [] | ["status"] => (status(codex_home, cwd, in_session), 0),
        ["on"] => set(codex_home, Mode::Worktree, in_session),
        ["off"] => set(codex_home, Mode::Local, in_session),
        ["list"] => (list(codex_home, cwd), 0),
        ["apply"] => match session_at(codex_home, cwd) {
            Some(session) => {
                let into = session.source.clone();
                apply_session(session, &into)
            }
            None => (vec![format!("{} is edited in place: there is nothing to apply. (ragon worktree list names the worktree sessions of this repository.)", cwd.display())], 1),
        },
        ["apply", id] => match find(codex_home, cwd, id) {
            Ok(session) => {
                let into = session_source(cwd, &session);
                apply_session(session, &into)
            }
            Err(message) => (vec![message], 1),
        },
        ["discard"] => match session_at(codex_home, cwd) {
            Some(session) => discard(&session, in_session),
            None => (vec![format!("{} is edited in place: there is no worktree to discard.", cwd.display())], 1),
        },
        ["discard", id] => match find(codex_home, cwd, id) {
            Ok(session) => {
                // Named by its id, the session this process runs in is still reset in place.
                let own = in_session && session_at(codex_home, cwd).is_some_and(|here| here.id == session.id);
                discard(&session, own)
            }
            Err(message) => (vec![message], 1),
        },
        ["help" | "-h" | "--help"] => (vec![usage.to_string()], 0),
        _ => (vec![format!("Unknown: {line}"), usage.to_string()], 2),
    }
}

/// The checkout changes are applied to: the user's current checkout of the session's repository
/// when asked from one, else the checkout the session was made from.
fn session_source(cwd: &Path, session: &Session) -> PathBuf {
    let here = git_text(cwd, &["rev-parse", "--show-toplevel"]).map(|top| canonical(Path::new(&top)));
    match here {
        Some(here) if here != session.checkout && is_of(&here, session) => here,
        _ => session.source.clone(),
    }
}

fn same_repository(a: &Path, b: &Path) -> bool {
    let common = |dir: &Path| git_text(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).map(|path| canonical(Path::new(&path)));
    common(a).is_some() && common(a) == common(b)
}

/// Whether `dir` is a checkout of the session's repository. The recorded path is where it was when
/// the session was made; after a move and `git worktree repair` only the session's checkout knows it.
fn is_of(dir: &Path, session: &Session) -> bool {
    // Without its `.git` git would answer for a repository around the folder.
    same_repository(dir, &session.source) || (session.checkout.join(".git").exists() && same_repository(dir, &session.checkout))
}

/// Where to run git for the session's branch and worktree entry: where it was made from, or, once
/// that is no longer its repository, the git folder the checkout names.
fn repository_of(session: &Session) -> PathBuf {
    let checkout = &session.checkout;
    if checkout.join(".git").exists()
        && !same_repository(&session.source, checkout)
        && let Some(common) = git_text(checkout, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
    {
        return PathBuf::from(common);
    }
    session.source.clone()
}

/// What to do about a checkout git cannot read because its repository is not where it was. Ends with
/// the way out when it is nowhere: no command removes a session whose commits cannot be looked for.
fn moved_hint(session: &Session) -> Option<String> {
    (!session.source.exists()).then(|| {
        let source = session.source.display();
        let (id, checkout, home) = (&session.id, session.checkout.display(), session.home.display());
        let (steps, copy) = if session.checkout.is_dir() {
            (
                format!("If you moved it, run git worktree repair in its new folder; if you have a backup, restore it at that path. Then apply the session, or remove it: ragon worktree discard {id}"),
                format!("copy any files you need from {checkout} and "),
            )
        } else {
            (
                format!("Move the original repository back to that path, or restore it there from a backup. Then run ragon worktree discard {id} to keep its commits and clear the session record"),
                String::new(),
            )
        };
        format!("Its repository is no longer at {source}. {steps}. If the repository is gone for good, {copy}delete the folder {home}: this drops the session")
    })
}

fn find(codex_home: &Path, cwd: &Path, id: &str) -> Result<Session, String> {
    let mut matches: Vec<Session> = sessions(codex_home).into_iter().filter(|session| session.id.starts_with(id) || session.branch == id).collect();
    match matches.len() {
        1 => Ok(matches.remove(0)),
        0 => Err(format!("No worktree session {id} (ragon worktree list, from {}).", cwd.display())),
        _ => Err(format!("{id} names several worktree sessions; give more of the id.")),
    }
}

fn set(codex_home: &Path, mode: Mode, in_session: bool) -> (Vec<String>, i32) {
    let path = match write_mode(codex_home, mode) {
        Ok(path) => path,
        Err(err) => return (vec![format!("Could not save the setting: {err}")], 1),
    };
    let mut lines = vec![match mode {
        Mode::Worktree => format!(
            "Worktree mode on ({KEY} = \"worktree\" in {}): new sessions in a git repository start in a fresh worktree on a branch of their own, and your checkout changes only when you apply. The desktop app's new threads default to Worktree too.",
            path.display()
        ),
        Mode::Local => format!(
            "Worktree mode off ({KEY} = \"local\" in {}): new sessions edit your checkout in place, as Codex does.",
            path.display()
        ),
    }];
    if in_session {
        lines.push("This session stays where it is; the footer shows the folder and branch it edits. Ragon's /worktree picker can move this conversation into a worktree now.".to_string());
    }
    if let Ok(value) = std::env::var(ENV_VAR)
        && !value.trim().is_empty()
    {
        lines.push(format!("{ENV_VAR}={value} is set, and it still wins for sessions started from this environment."));
    }
    (lines, 0)
}

fn status(codex_home: &Path, cwd: &Path, in_session: bool) -> Vec<String> {
    let (mode, source) = mode_now(codex_home);
    let setting = match mode {
        Mode::Local => "off: new sessions edit in place",
        Mode::Worktree => "on: new sessions start in a fresh worktree",
    };
    let mut lines = vec![format!("Worktree mode {setting} ({source}).")];
    let what = if in_session { "This session started in" } else { "This folder is" };
    match session_at(codex_home, cwd) {
        Some(session) => {
            lines.push(format!("{what} worktree session {}: {} on branch {}.", session.id, session.checkout.display(), session.branch));
            lines.push(format!("Made from {} at {}{}.", session.source.display(), short(&session.base), session.applied.as_ref().map(|_| ", applied there before").unwrap_or_default()));
            match pending(&session) {
                Ok(stat) if stat.is_empty() => lines.push("Nothing to apply.".to_string()),
                Ok(stat) => {
                    lines.push("Not yet applied:".to_string());
                    lines.extend(stat.lines().map(|line| format!("  {}", line.trim())));
                    lines.push("/worktree apply brings it to your checkout; /worktree discard drops it.".to_string());
                }
                Err(err) => lines.push(err),
            }
        }
        None => match git_text(cwd, &["rev-parse", "--show-toplevel"]) {
            Some(top) => {
                let branch = git_text(cwd, &["branch", "--show-current"]).filter(|name| !name.is_empty()).unwrap_or_else(|| "detached HEAD".to_string());
                lines.push(if in_session { format!("This session edits {top} in place, on {branch}.") } else { format!("This folder is edited in place: {top} on {branch}.") });
            }
            None => lines.push(if in_session {
                format!("This session edits {} in place (not a git repository).", cwd.display())
            } else {
                format!("This folder is edited in place: {} (not a git repository).", cwd.display())
            }),
        },
    }
    if in_session {
        lines.push("The footer's folder is where edits land, should Ragon's /worktree picker have moved this conversation since.".to_string());
    }
    lines
}

fn list(codex_home: &Path, cwd: &Path) -> Vec<String> {
    let here = git_text(cwd, &["rev-parse", "--show-toplevel"]).map(|top| canonical(Path::new(&top)));
    let found: Vec<Session> = sessions(codex_home)
        .into_iter()
        .filter(|session| here.as_ref().is_none_or(|here| is_of(here, session) || *here == session.checkout))
        .collect();
    if found.is_empty() {
        return vec!["No worktree sessions for this repository.".to_string()];
    }
    let (mut lines, mut any_held) = (Vec::new(), false);
    for session in found {
        let state = if session.in_use_elsewhere() { "running" } else { "finished" };
        let pending = match pending(&session) {
            Ok(stat) if stat.is_empty() => "nothing to apply".to_string(),
            Ok(stat) => stat.lines().last().unwrap_or_default().trim().to_string(),
            Err(err) => err,
        };
        lines.push(format!("{}  {}  {state}, {pending}", session.id, session.branch));
        lines.push(format!("    {}", session.checkout.display()));
        if let Some(held_by) = held_by(&session).or_else(|| left_staged(&session)) {
            any_held = true;
            lines.push(format!("    cannot be discarded: {}", held_by.reason));
        } else if (!session.checkout.is_dir() || !has_changes(&session))
            && let Some(left) = left_with_commits(&session)
        {
            lines.push(format!("    kept: {}", left.reason));
        }
    }
    let unless = if any_held { ", or says what to do first" } else { "" };
    lines.push(format!("ragon worktree apply <id> brings one's changes here; ragon worktree discard <id> removes it{unless}."));
    lines
}

/// The `--stat` of what `apply` would bring, empty when nothing.
fn pending(session: &Session) -> Result<String, String> {
    if !session.checkout.is_dir() {
        return Err(format!("its folder {} is gone", session.checkout.display()));
    }
    let tree = current_tree(&session.checkout)?;
    let from = session.applied.as_deref().unwrap_or(&session.base);
    Ok(git_text(&session.checkout, &["diff", "--stat", from, &tree]).unwrap_or_default())
}

/// The tree of everything in the checkout now, committed or not, untracked files included and
/// ignored ones left out, written without touching the checkout's own index.
fn current_tree(checkout: &Path) -> Result<String, String> {
    let index = std::env::temp_dir().join(format!("ragon-worktree-index-{}-{}", std::process::id(), rand::random::<u32>()));
    let own = git_text(checkout, &["rev-parse", "--path-format=absolute", "--git-path", "index"]);
    let copied = own.and_then(|own| {
        let modified = std::fs::metadata(&own).and_then(|metadata| metadata.modified());
        std::fs::copy(own, &index).ok()?;
        Some(modified)
    });
    let env = Some(index.as_path());
    let ready = match copied {
        // Git rechecks entries from the index's own clock tick. A fresh timestamp would
        // make it trust matching stat data even when the file's contents have changed.
        Some(modified) => modified
            .and_then(|time| std::fs::OpenOptions::new().write(true).open(&index)?.set_modified(time))
            .is_ok(),
        None => git(checkout, &["read-tree", "HEAD"], env).is_some_and(|output| output.status.success()),
    };
    let added = ready && git(checkout, &["add", "-A"], env).is_some_and(|output| output.status.success());
    let tree = if added { git(checkout, &["write-tree"], env).filter(|output| output.status.success()) } else { None };
    let _ = std::fs::remove_file(&index);
    tree.map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .ok_or_else(|| format!("could not read the changes in {}", checkout.display()))
}

fn apply_session(session: Session, into: &Path) -> (Vec<String>, i32) {
    apply_session_with(session, into, || {})
}

fn apply_session_with(session: Session, into: &Path, after_apply: impl FnOnce()) -> (Vec<String>, i32) {
    match apply_session_locked(session, into, after_apply) {
        Ok(lines) => (lines, 0),
        Err(lines) => (lines, 1),
    }
}

fn apply_session_locked(session: Session, into: &Path, after_apply: impl FnOnce()) -> Result<Vec<String>, Vec<String>> {
    let _lock = lock_apply(&session.home).map_err(|error| vec![error])?;
    let mut session = Session::read(&session.home).ok_or_else(|| vec!["Could not read the session record.".into()])?;
    let into = git_text(into, &["rev-parse", "--show-toplevel"]).map_or_else(|| into.to_path_buf(), PathBuf::from);
    if let Some(receipt) = session.pending_apply.take() {
        let object_id = |id: &str| matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit());
        if ![&receipt.before, &receipt.after, &receipt.tree].iter().all(|id| object_id(id)) {
            return Err(vec!["The interrupted Apply receipt is invalid.".into()]);
        }
        // A checkout that is gone has nothing left to finish: the receipt is dropped.
        if Path::new(&receipt.destination).is_dir() {
            if canonical(&into).as_os_str() != receipt.destination.as_os_str() {
                return Err(vec![format!("Finish the interrupted Apply in {} first.", Path::new(&receipt.destination).display())]);
            }
            recover_apply(&mut session, &into, receipt)?;
        }
    }

    // Before the tree: a commit made in between is then not taken for applied.
    let commit = git_text(&session.checkout, &["rev-parse", "--verify", "--quiet", "HEAD"]);
    let tree = current_tree(&session.checkout).map_err(|error| std::iter::once(error).chain(moved_hint(&session)).collect::<Vec<_>>())?;
    let from = session.applied.clone().unwrap_or_else(|| session.base.clone());
    let branch = session.branch.clone();
    let applied = apply_between_with(&into, &from, &tree, &branch, |patch| {
        let (before, after) = preview_apply(&into, patch)?;
        let receipt = ApplyReceipt {
            destination: canonical(&into).into_os_string(),
            before,
            after,
            tree: tree.clone(),
            commit: commit.clone(),
        };
        if !pin_receipt(&session, &into, &receipt) {
            return Err(vec!["Not applied: the trees of the Apply receipt could not be kept. Nothing was changed.".into()]);
        }
        session.pending_apply = Some(receipt);
        session.write().map_err(|error| vec![format!("Could not write the Apply receipt: {error}.")])
    });
    let mut lines = match applied {
        Ok(lines) => lines,
        Err(mut lines) => {
            // The receipt is on disk and Git failed: with the files as they were, nothing is to recover.
            if session.pending_apply.take().is_some_and(|receipt| untouched(&into, &receipt)) {
                match session.write() {
                    Ok(()) => unpin_receipts(&session),
                    Err(error) => lines.push(format!("(Could not clear the Apply receipt: {error}.)")),
                }
            }
            return Err(lines);
        }
    };
    after_apply();
    // With nothing new, commits made since the last apply were not applied.
    if git_text(&session.checkout, &["rev-parse", &format!("{from}^{{tree}}")]).is_some_and(|before| before != tree) {
        session.applied_commit = commit;
    }
    session.applied = Some(tree);
    session.pending_apply = None;
    match session.write() {
        Ok(()) => unpin_receipts(&session),
        Err(err) => lines.push(format!("(Could not note what was applied in the session record: {err}.)")),
    }
    Ok(lines)
}

/// Keeps the receipt's trees: nothing else may refer to them, and a retry reads them. Each ref is
/// named by its tree, so keeping a new receipt's trees lets go of none of an earlier one's.
fn pin_receipt(session: &Session, into: &Path, receipt: &ApplyReceipt) -> bool {
    [&receipt.before, &receipt.after, &receipt.tree].into_iter().all(|tree| {
        git(into, &["update-ref", &format!("{RECEIPTS}/{}/{tree}", session.id), tree], None).is_some_and(|output| output.status.success())
    })
}

/// Drops the refs of [`pin_receipt`], once no receipt of the session is outstanding.
fn unpin_receipts(session: &Session) {
    let pins = git_text(&session.source, &["for-each-ref", "--format=%(refname)", &format!("{RECEIPTS}/{}/", session.id)]);
    for pin in pins.unwrap_or_default().lines() {
        let _ = git(&session.source, &["update-ref", "-d", pin], None);
    }
}

/// Settles the receipt of an interrupted Apply into `into`: recorded when its files are all there,
/// refused when they have changed since, left to be applied again when none has.
fn recover_apply(session: &mut Session, into: &Path, receipt: ApplyReceipt) -> Result<(), Vec<String>> {
    let current = current_tree(into).map_err(|error| vec![error])?;
    let touched = changed_paths(into, &receipt.before, &receipt.after)?;
    if !touched.is_empty() && changed_paths(into, &receipt.after, &current)?.iter().all(|path| !touched.contains(path)) {
        session.applied = Some(receipt.tree);
        session.applied_commit = receipt.commit;
        session.write().map_err(|error| vec![format!("Could not record the recovered Apply: {error}.")])?;
        unpin_receipts(session);
    } else if changed_paths(into, &receipt.before, &current)?.iter().any(|path| touched.contains(path)) {
        return Err(changed_refusal(into, &receipt.before, &touched));
    }
    Ok(())
}

/// Why the interrupted Apply cannot be settled, and the commands that let `apply` run again.
fn changed_refusal(into: &Path, before: &str, touched: &std::collections::BTreeSet<Vec<u8>>) -> Vec<String> {
    let quote = |path: &str| {
        if path.chars().all(|c| c.is_alphanumeric() || "/._-+".contains(c)) { path.to_string() } else { format!("'{}'", path.replace('\'', "'\\''")) }
    };
    let (kept, added): (Vec<_>, Vec<_>) = touched
        .iter()
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .partition(|path| git(into, &["cat-file", "-e", &format!("{before}:{path}")], None).is_some_and(|output| output.status.success()));
    let mut lines = vec![
        format!("Not applied: the files touched by the interrupted Apply in {} have changed. Nothing was changed.", into.display()),
        "To apply again, save your edits to these files, then at the top of that checkout put them back as they were before that Apply:".to_string(),
    ];
    if !kept.is_empty() {
        let paths: Vec<_> = kept.iter().map(|path| quote(path)).collect();
        lines.push(format!("  git restore --source={before} --worktree -- {}", paths.join(" ")));
    }
    lines.extend(added.iter().map(|path| format!("  delete {path}")));
    lines
}

/// Whether every file the receipt's patch touches is as it was before it.
fn untouched(into: &Path, receipt: &ApplyReceipt) -> bool {
    let unchanged = || -> Result<bool, Vec<String>> {
        let current = current_tree(into).map_err(|error| vec![error])?;
        let touched = changed_paths(into, &receipt.before, &receipt.after)?;
        Ok(changed_paths(into, &receipt.before, &current)?.iter().all(|path| !touched.contains(path)))
    };
    unchanged().unwrap_or(false)
}

fn changed_paths(into: &Path, from: &str, to: &str) -> Result<std::collections::BTreeSet<Vec<u8>>, Vec<String>> {
    let output = git(into, &["diff", "--name-only", "-z", "--no-renames", from, to, "--"], None)
        .filter(|output| output.status.success())
        .ok_or_else(|| vec!["Could not compare the interrupted Apply with the destination.".into()])?;
    Ok(output.stdout.split(|byte| *byte == 0).filter(|path| !path.is_empty()).map(<[u8]>::to_vec).collect())
}

/// Computes the expected post-Apply tree in a private index before touching the destination.
fn preview_apply(into: &Path, patch: &[u8]) -> Result<(String, String), Vec<String>> {
    let failed = || vec!["Could not preview the Apply in a temporary Git index.".into()];
    let before = current_tree(into).map_err(|error| vec![error])?;
    let temp = tempfile::tempdir().map_err(|_| failed())?;
    let index = temp.path().join("index");
    let patch_path = temp.path().join("patch");
    std::fs::write(&patch_path, patch).map_err(|_| failed())?;
    let patch_path = patch_path.to_str().ok_or_else(failed)?;
    if !git(into, &["read-tree", &before], Some(&index)).is_some_and(|output| output.status.success())
        || !git(into, &["apply", "--cached", "--whitespace=nowarn", patch_path], Some(&index))
            .is_some_and(|output| output.status.success())
    {
        return Err(failed());
    }
    let after = git(into, &["write-tree"], Some(&index))
        .filter(|output| output.status.success())
        .ok_or_else(failed)?;
    Ok((before, String::from_utf8_lossy(&after.stdout).trim().to_string()))
}

/// Applies the difference between two commits or trees of the same repository to the checkout
/// `into`, as uncommitted changes, all or nothing: refused, with the files that conflict, when it
/// does not apply cleanly. `branch` names where the changes are, for the refusal's advice.
pub fn apply_between(into: &Path, from: &str, to: &str, branch: &str) -> Result<Vec<String>, Vec<String>> {
    apply_between_with(into, from, to, branch, |_| Ok(()))
}

fn apply_between_with(
    into: &Path, from: &str, to: &str, branch: &str,
    before_apply: impl FnOnce(&[u8]) -> Result<(), Vec<String>>,
) -> Result<Vec<String>, Vec<String>> {
    let into = git_text(into, &["rev-parse", "--show-toplevel"]).map_or_else(|| into.to_path_buf(), PathBuf::from);
    let unreadable = || vec![format!("Could not read the changes on {branch}.")];
    let tree = |revision: &str| git_text(&into, &["rev-parse", "--verify", "--end-of-options", &format!("{revision}^{{tree}}")]);
    let (from, to) = (tree(from).ok_or_else(unreadable)?, tree(to).ok_or_else(unreadable)?);
    let diff = git(&into, &["diff", "--binary", "--full-index", "--src-prefix=a/", "--dst-prefix=b/", &from, &to, "--"], None)
        .filter(|output| output.status.success())
        .ok_or_else(unreadable)?;
    ragon_automations_sched::api::check_unindexed_apply(&into, &from, &to)
        .map_err(|detail| vec![format!("Not applied: {detail} The changes on {branch} were kept.")])?;
    if diff.stdout.is_empty() {
        return Ok(vec![format!("Nothing to apply: {branch} has no change that is not in {} already.", into.display())]);
    }
    let check = git_with_input(&into, &["apply", "--check", "--whitespace=nowarn", "-"], &diff.stdout);
    if !check.as_ref().is_some_and(|output| output.status.success()) {
        let why = check.map(|output| String::from_utf8_lossy(&output.stderr).into_owned()).unwrap_or_default();
        let mut lines = vec![format!("Not applied: the changes on {branch} conflict with {}. Nothing was changed.", into.display())];
        lines.extend(why.lines().filter(|line| !line.trim().is_empty()).take(12).map(|line| format!("  {}", line.trim())));
        lines.push(format!(
            "Commit or stash your own changes to those files and apply again, or merge the branch yourself: git merge {branch}"
        ));
        return Err(lines);
    }
    before_apply(&diff.stdout)?;
    let applied = git_with_input(&into, &["apply", "--whitespace=nowarn", "-"], &diff.stdout);
    if !applied.as_ref().is_some_and(|output| output.status.success()) {
        let why = applied.map(|output| String::from_utf8_lossy(&output.stderr).trim().to_string()).unwrap_or_default();
        return Err(vec![format!("Not applied: git apply failed in {} ({why}).", into.display())]);
    }
    let stat = git_text(&into, &["diff", "--stat", &from, &to, "--"]).unwrap_or_default();
    let mut lines = vec![format!("Applied {branch} to {} as uncommitted changes: review them with git diff, then commit.", into.display())];
    lines.extend(stat.lines().map(|line| format!("  {}", line.trim())));
    Ok(lines)
}

/// Drops a session's changes, keeping its own commits, and a snapshot commit of its files while its
/// folder is there, under `refs/ragon/snapshots/<id>`.
/// From inside the running session the worktree goes back to its base (the session's folder must
/// stay); otherwise the worktree, its branch and its folder are removed, unless another git
/// repository is in it. Either way refused while only the index has a staged version.
fn discard(session: &Session, in_session: bool) -> (Vec<String>, i32) {
    // The root lock before the session's, as the clean-up at a start takes them: in the other order the two
    // could wait for each other for ever. What is checked below is read under both.
    let _cleanup = match session.home.parent().ok_or_else(|| std::io::ErrorKind::NotFound.into()).and_then(lock_cleanup) {
        Ok(lock) => lock,
        Err(error) => return (vec![format!("Not discarded: Could not lock the worktree sessions: {error}.")], 1),
    };
    #[cfg(test)]
    tests::reached("first lock");
    let _lock = match lock_apply(&session.home) {
        Ok(lock) => lock,
        Err(error) => return (vec![format!("Not discarded: {error}")], 1),
    };
    let Some(session) = Session::read(&session.home) else {
        return (vec!["Not discarded: could not read the session record.".into()], 1);
    };
    let session = &session;
    if !in_session && session.in_use_elsewhere() {
        return (vec![format!("Session {} is still running (pid {}): discard it from that session, with /worktree discard.", session.id, session.pid)], 1);
    }
    let in_place = in_session && session.checkout.is_dir();
    // Before anything is written.
    if !in_place && let Some(held_by) = held_by(session) {
        return (std::iter::once(format!("Not discarded: {}", held_by.reason)).chain(held_by.steps).collect(), 1);
    }
    // Held until the index is gone or back at the base: what is checked here is what goes.
    let index = match IndexLock::take(session, true) {
        Ok(index) => index,
        Err(err) => return (vec![format!("Not discarded: {err}.")], 1),
    };
    let mut lines = Vec::new();
    if index.is_some() {
        match snapshot(session) {
            Ok(Some(reference)) => lines.push(format!("Its last state is kept as {reference} (git log -p {reference} to see it)." )),
            Ok(None) => {}
            Err(err) => return (vec![format!("Not discarded: {err}.")], 1),
        }
    }
    let kept = own_commits(session)
        .and_then(|commits| commits.iter().map(|(_, commit)| keep_commit(session, commit)).collect::<Result<Vec<_>, _>>());
    match kept {
        Ok(references) => {
            lines.extend(references.iter().map(|reference| format!("Its commits are kept as {reference} (git log {reference} to see them).")));
        }
        Err(err) => return (vec![format!("Not discarded: {err}.")], 1),
    }
    if in_place {
        #[cfg(test)]
        tests::reached("destroy");
        // Not `reset --hard`: that would move whatever branch is checked out. The session's own
        // branch, whose commits are kept above, is the one that goes back to the base.
        let mut cleaned = false;
        let reset = index.as_ref().ok_or_else(|| "its folder is gone".to_string()).and_then(|index| {
            index.replace(&session.checkout, &session.base, |own| {
                let done = |args: &[&str]| git(&session.checkout, args, Some(own)).is_some_and(|output| output.status.success());
                let reset = done(&["checkout", "-q", "-f", "-B", &session.branch, &session.base]);
                cleaned = reset && done(&["clean", "-fdq"]);
                reset
            })
        });
        if let Some(why) = reset.err().or_else(|| (!cleaned).then(|| "git could not delete its untracked files".to_string())) {
            lines.insert(0, format!("Could not reset {} to {}: {why}.", session.checkout.display(), short(&session.base)));
            return (lines, 1);
        }
        let back = format!("Discarded: {} is back at {}.", session.checkout.display(), short(&session.base));
        match held_by(session) {
            None => lines.insert(0, format!("{back} Quit and start ragon again; the empty worktree and branch {} are removed then.", session.branch)),
            Some(held_by) => {
                lines.insert(0, format!("{back} The worktree and branch {} stay: {}", session.branch, held_by.reason));
                lines.push("To remove them, quit ragon first.".to_string());
                lines.extend(held_by.steps);
            }
        }
    } else {
        let stays = match remove_locked(session, index.as_ref()) {
            Ok(stays) => stays,
            Err(error) => {
                lines.insert(0, format!("Not discarded: {error}"));
                return (lines, 1);
            }
        };
        lines.insert(0, format!("Discarded session {}: its worktree and branch {} are removed.", session.id, session.branch));
        lines.extend(stays);
    }
    (lines, 0)
}

fn snapshot(session: &Session) -> Result<Option<String>, String> {
    let tree = current_tree(&session.checkout)?;
    check_staged_versions(session, &tree)?;
    let base_tree = git_text(&session.checkout, &["rev-parse", &format!("{}^{{tree}}", session.base)]);
    if base_tree.as_deref() == Some(tree.as_str()) {
        return Ok(None);
    }
    let message = format!("ragon worktree session {} (discarded)", session.id);
    let commit = ragon_safegit::command(&session.checkout, &["commit-tree", &tree, "-p", &session.base, "-m", &message])
        .map_err(|error| error.to_string())?
        .env("GIT_AUTHOR_NAME", "Ragon")
        .env("GIT_AUTHOR_EMAIL", "ragon@localhost")
        .env("GIT_COMMITTER_NAME", "Ragon")
        .env("GIT_COMMITTER_EMAIL", "ragon@localhost")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .ok_or("the snapshot commit could not be made")?;
    keep_commit(session, &commit).map(Some)
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

// -- git --------------------------------------------------------------------------------------

fn git(dir: &Path, args: &[&str], index: Option<&Path>) -> Option<Output> {
    let mut command = ragon_safegit::command(dir, args).ok()?;
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    ragon_safegit::run(command, std::time::Duration::from_secs(60)).ok()
}

fn git_text(dir: &Path, args: &[&str]) -> Option<String> {
    let mut all = vec!["--no-optional-locks"];
    all.extend_from_slice(args);
    git(dir, &all, None)
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim_end().to_string())
}

fn git_with_input(dir: &Path, args: &[&str], input: &[u8]) -> Option<Output> {
    use std::io::Write;
    let mut child = ragon_safegit::command(dir, args)
        .ok()?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let written = stdin.write_all(input);
    drop(stdin);
    let output = child.wait_with_output().ok()?;
    written.ok().map(|()| output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_paths_lose_windows_verbatim_prefix_for_git() {
        assert_eq!(plain(PathBuf::from(r"\\?\C:\repo")), PathBuf::from(r"C:\repo"));
        assert_eq!(plain(PathBuf::from(r"\\?\UNC\server\share")), PathBuf::from(r"\\server\share"));
        assert_eq!(plain(PathBuf::from("/var/tmp/repo")), PathBuf::from("/var/tmp/repo"));
    }

    #[test]
    fn write_mode_preserves_inline_desktop_settings() {
        let fx = Fixture::new("inline-desktop");
        let home = fx.root.join("home");
        let config = home.join("config.toml");
        let inline = "# user's note\ndesktop = { ragon-worktree-mode = \"local\", ragon-language = \"de\", unrelated = 23 } # inline table\n";
        std::fs::write(&config, inline).unwrap();
        write_mode(&home, Mode::Worktree).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), inline.replace("\"local\"", "\"worktree\""));

        let table = "[desktop]\nragon-worktree-mode = \"local\" # why\nunrelated = 23\n";
        std::fs::write(&config, table).unwrap();
        write_mode(&home, Mode::Worktree).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), table.replace("\"local\"", "\"worktree\""));
    }

    #[test]
    fn an_empty_worktree_variable_is_not_a_setting() {
        const FIXTURE: &str = "RAGON_TEST_WORKTREE_EMPTY_HOME";
        if let Some(home) = std::env::var_os(FIXTURE) {
            assert_eq!(mode_now(Path::new(&home)).0, Mode::Worktree);
            return;
        }
        // In a process of its own: the variable is the whole process's.
        let fx = Fixture::new("empty-variable");
        let home = fx.root.join("home");
        write_mode(&home, Mode::Worktree).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "worktree::tests::an_empty_worktree_variable_is_not_a_setting", "--include-ignored"])
            .env(FIXTURE, &home)
            .env(ENV_VAR, "")
            .status()
            .unwrap();
        assert!(status.success(), "an empty variable overrode the setting");
    }

    /// How many sessions the clean-up at a start keeps, for whatever reason.
    fn prune(codex_home: &Path, dir: &Path) -> usize {
        let (changed, held) = clean_up(codex_home, dir);
        changed + held.iter().filter(|line| line.starts_with("Worktree session ")).count()
    }

    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let root = std::env::temp_dir().join(format!("ragon-worktree-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("home")).unwrap_or_default();
            std::fs::create_dir_all(root.join("repo/sub")).unwrap_or_default();
            let repo = root.join("repo");
            for args in [vec!["init", "-q", "-b", "main"], vec!["config", "user.name", "t"], vec!["config", "user.email", "t@t"]] {
                git(&repo, &args, None);
            }
            std::fs::write(repo.join("auth.py"), "def login():\n    return False\n").unwrap_or_default();
            std::fs::write(repo.join("sub/keep.txt"), "keep\n").unwrap_or_default();
            git(&repo, &["add", "-A"], None);
            git(&repo, &["commit", "-qm", "init"], None);
            Fixture { root: canonical(&root) }
        }

        fn home(&self) -> PathBuf {
            self.root.join("home")
        }

        fn repo(&self) -> PathBuf {
            self.root.join("repo")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn the_default_is_in_place_and_the_setting_is_kept_in_desktop() {
        let fixture = Fixture::new("setting");
        let home = fixture.home();
        std::fs::write(home.join("config.toml"), "model = \"m\"\n\n[desktop]\ngit-worktree-root = \"/x\"\n").unwrap_or_default();
        assert_eq!(configured(&home), None);
        write_mode(&home, Mode::Worktree).unwrap_or_default();
        let text = std::fs::read_to_string(home.join("config.toml")).unwrap_or_default();
        assert!(text.contains("model = \"m\""), "{text}");
        assert!(text.contains("git-worktree-root = \"/x\""), "{text}");
        assert!(text.contains("ragon-worktree-mode = \"worktree\""), "{text}");
        assert_eq!(configured(&home), Some(Mode::Worktree));
        write_mode(&home, Mode::Local).unwrap_or_default();
        assert_eq!(configured(&home), Some(Mode::Local));
        assert_eq!(Mode::parse("on"), Some(Mode::Worktree));
        assert_eq!(Mode::parse("OFF"), Some(Mode::Local));
        assert_eq!(Mode::parse("maybe"), None);
    }

    #[cfg(unix)]
    #[test]
    fn failed_mode_write_preserves_config() {
        use std::os::unix::process::CommandExt;

        const FIXTURE: &str = "RAGON_TEST_WORKTREE_LIMIT_HOME";
        if let Some(home) = std::env::var_os(FIXTURE) {
            let error = write_mode(Path::new(&home), Mode::Worktree).unwrap_err();
            assert!(error.contains("could not write"), "{error}");
            return;
        }

        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config.toml");
        let original = format!("model = \"{}\"\n\n[desktop]\ngit-worktree-root = \"project\"\n", "x".repeat(2048));
        std::fs::write(&config, &original).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", "worktree::tests::failed_mode_write_preserves_config", "--include-ignored"])
            .env(FIXTURE, home.path());
        // SAFETY: only async-signal-safe syscalls run after fork. The limit is
        // installed in the child, so other tests can still write normally.
        unsafe {
            child.pre_exec(|| {
                let limit = libc::rlimit { rlim_cur: 1024, rlim_max: 1024 };
                if libc::signal(libc::SIGXFSZ, libc::SIG_IGN) == libc::SIG_ERR
                    || libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let output = child.output().unwrap();
        assert!(output.status.success(), "limited writer failed: {}", String::from_utf8_lossy(&output.stdout));
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"));
        assert!(std::fs::read_to_string(&config).unwrap() == original, "failed mode change altered config.toml");
    }

    #[test]
    fn a_local_session_is_left_where_it_is() {
        let fixture = Fixture::new("local");
        let user = args(&["hello"]);
        let prepared = prepare(vec!["ragon".into(), "hello".into()], user.clone(), &fixture.home(), true, &fixture.repo()).unwrap();
        assert_eq!(prepared.args, vec![OsString::from("ragon"), OsString::from("hello")]);
        assert_eq!(prepared.user_args, user);
        assert!(prepared.lines.is_empty());
        assert_eq!(prepared.cwd, None);
        assert!(sessions(&fixture.home()).is_empty());
    }

    #[test]
    fn record_write_failure_does_not_orphan_worktree() {
        let fixture = Fixture::new("record-write");
        // The real Git checkout and the session record would occupy the same path.
        let repo = fixture.root.join(RECORD);
        std::fs::rename(fixture.repo(), &repo).unwrap();
        let worktrees_before = git_text(&repo, &["worktree", "list", "--porcelain"]).unwrap();
        let branches_before = git_text(&repo, &["for-each-ref", "refs/heads/"]).unwrap();

        let error = create(&fixture.home(), &repo).err().expect("writing the session record should fail");
        assert!(error.contains("the session record could not be written"), "{error}");

        assert_eq!(
            git_text(&repo, &["worktree", "list", "--porcelain"]).unwrap(),
            worktrees_before,
            "a failed registration left a Git worktree behind",
        );
        assert_eq!(git_text(&repo, &["for-each-ref", "refs/heads/"]).unwrap(), branches_before);
        assert!(sessions(&fixture.home()).is_empty());
        assert_eq!(std::fs::read_dir(fixture.home().join(DIR)).unwrap().count(), 0);
    }

    #[test]
    fn a_session_worktree_is_made_applied_and_discarded() {
        let fixture = Fixture::new("cycle");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, cwd, dirty) = create(&home, &repo.join("sub")).unwrap_or_else(|err| panic!("{err}"));
        assert!(!dirty);
        assert!(cwd.ends_with("repo/sub"), "{}", cwd.display());
        assert!(session.branch.starts_with("ragon/"));
        assert_eq!(git_text(&session.checkout, &["branch", "--show-current"]).as_deref(), Some(session.branch.as_str()));
        assert_eq!(session_at(&home, &cwd).map(|found| found.id), Some(session.id.clone()));
        assert_eq!(session_at(&home, &repo), None);

        // The agent edits and adds a file in the worktree; the user's checkout is untouched.
        std::fs::write(session.checkout.join("auth.py"), "def login():\n    return True\n").unwrap_or_default();
        std::fs::write(session.checkout.join("new.py"), "x = 1\n").unwrap_or_default();
        assert!(std::fs::read_to_string(repo.join("auth.py")).unwrap_or_default().contains("False"));
        let (lines, code) = command(&home, &cwd, "status", true);
        assert_eq!(code, 0);
        assert!(lines.iter().any(|line| line.contains("Not yet applied")), "{lines:?}");

        let (lines, code) = command(&home, &cwd, "apply", true);
        assert_eq!(code, 0, "{lines:?}");
        assert!(std::fs::read_to_string(repo.join("auth.py")).unwrap_or_default().contains("True"));
        assert!(repo.join("new.py").is_file());
        // A second apply brings only what is new: nothing.
        let (lines, _) = command(&home, &cwd, "apply", true);
        assert!(lines[0].starts_with("Nothing to apply"), "{lines:?}");

        // A later change in the worktree that conflicts with the user's own edit is refused whole.
        std::fs::write(session.checkout.join("auth.py"), "def login():\n    return 1\n").unwrap_or_default();
        std::fs::write(session.checkout.join("other.py"), "y = 2\n").unwrap_or_default();
        std::fs::write(repo.join("auth.py"), "def login():\n    return 'mine'\n").unwrap_or_default();
        let (lines, code) = command(&home, &cwd, "apply", true);
        assert_eq!(code, 1);
        assert!(lines[0].starts_with("Not applied"), "{lines:?}");
        assert!(lines.iter().any(|line| line.contains("auth.py")), "{lines:?}");
        assert!(!repo.join("other.py").exists(), "all or nothing");

        // Discarding from inside the session resets to the base and keeps a snapshot.
        let (lines, code) = command(&home, &cwd, "discard", true);
        assert_eq!(code, 0, "{lines:?}");
        assert!(lines.iter().any(|line| line.contains("refs/ragon/snapshots/")), "{lines:?}");
        assert!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap_or_default().contains("False"));
        assert!(!session.checkout.join("new.py").exists());
    }

    #[test]
    fn finished_clean_sessions_are_pruned_and_changed_ones_kept() {
        let fixture = Fixture::new("prune");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut clean, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        let (mut changed, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(changed.checkout.join("auth.py"), "changed\n").unwrap_or_default();
        // Both sessions have ended: a pid that cannot be running.
        for session in [&mut clean, &mut changed] {
            session.pid = u32::MAX - 1;
            session.write().unwrap_or_default();
        }
        // A third whose changes were all applied holds nothing either.
        let (mut applied, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(applied.checkout.join("done.txt"), "applied\n").unwrap_or_default();
        applied.applied = current_tree(&applied.checkout).ok();
        applied.pid = u32::MAX - 1;
        applied.write().unwrap_or_default();
        assert_eq!(prune(&home, &repo), 1);
        assert!(!applied.home.exists());
        assert!(!clean.home.exists());
        assert!(git_text(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{}", clean.branch)]).is_none());
        assert!(changed.checkout.is_dir());
        let (lines, code) = command(&home, &repo, &format!("discard {}", changed.id), false);
        assert_eq!(code, 0, "{lines:?}");
        assert!(!changed.home.exists());
    }

    /// #5404: git refuses to remove a checkout whose `.git` is broken; its entry and branch go all the same.
    #[test]
    fn removing_a_session_with_a_broken_checkout_drops_its_entry_and_branch() {
        let fixture = Fixture::new("broken-checkout");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::remove_file(session.checkout.join(".git")).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(remove_locked(&session, None), Ok(None));
        let listed = git_text(&repo, &["worktree", "list", "--porcelain"]).unwrap_or_else(|| panic!("no list"));
        assert!(!listed.contains(&session.branch), "{listed}");
        assert!(git_text(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{}", session.branch)]).is_none());
    }

    #[test]
    fn worktree_mode_moves_a_new_session_and_rewrites_cd() {
        let fixture = Fixture::new("prepare");
        let (home, repo) = (fixture.home(), fixture.repo());
        write_mode(&home, Mode::Worktree).unwrap_or_default();
        let cd = repo.join("sub").to_string_lossy().into_owned();
        let user = args(&["-C", &cd, "fix it"]);
        let launch: Vec<OsString> = std::iter::once("ragon".to_string()).chain(user.clone()).map(OsString::from).collect();
        let prepared = prepare(launch, user, &home, true, &repo.join("sub")).unwrap();
        let lines = &prepared.lines;
        let session = sessions(&home).pop().unwrap_or_else(|| panic!("no session: {lines:?}"));
        let moved = session.checkout.join("sub");
        let text = moved.to_string_lossy().into_owned();
        assert_eq!(prepared.user_args, args(&["-C", &text, "fix it"]));
        assert_eq!(prepared.args[2], OsString::from(&text));
        assert_eq!(prepared.cwd, Some(moved));
        assert!(lines[0].starts_with("Worktree mode: this session works in"), "{lines:?}");
        // Codex's own --worktree, or not a new interactive session: nothing happens.
        let prepared = prepare(vec!["ragon".into()], args(&["--worktree"]), &home, true, &repo).unwrap();
        assert_eq!(prepared.cwd, None);
        let prepared = prepare(vec!["ragon".into()], args(&["exec", "x"]), &home, false, &repo).unwrap();
        assert!(prepared.lines.is_empty());
        assert_eq!(sessions(&home).len(), 1);
    }

    #[test]
    fn with_cd_rewrites_every_spelling() {
        let rewrite = |list: &[&str]| with_cd(args(list).into_iter(), |arg| Some(arg.clone()), |arg| arg, "/w");
        assert_eq!(rewrite(&["--cd", "x", "p"]), args(&["--cd", "/w", "p"]));
        assert_eq!(rewrite(&["--cd=x"]), args(&["--cd=/w"]));
        assert_eq!(rewrite(&["-Cx"]), args(&["-C/w"]));
        assert_eq!(rewrite(&["-m", "m", "hi"]), args(&["-m", "m", "hi"]));
    }

    #[test]
    fn the_status_line_names_the_branch_unless_the_user_chose_one() {
        let fixture = Fixture::new("status-line");
        let home = fixture.home();
        let out = with_status_line(vec!["ragon".into()], &[], &home, true);
        assert_eq!(out[1], OsString::from("-c"));
        assert!(out[2].to_string_lossy().contains("\"current-dir\",\"git-branch\""));
        assert_eq!(with_status_line(vec!["ragon".into()], &[], &home, false).len(), 1);
        assert_eq!(with_status_line(vec!["ragon".into()], &args(&["-c", "tui.status_line=[]"]), &home, true).len(), 1);
        std::fs::write(home.join("config.toml"), "[tui]\nstatus_line = [\"model\"]\n").unwrap_or_default();
        assert_eq!(with_status_line(vec!["ragon".into()], &[], &home, true).len(), 1);
    }

    #[test]
    fn enter_leaves_the_bare_command_to_codex() {
        assert_eq!(enter("/worktree"), None);
        assert_eq!(enter("  /worktree  "), None);
        assert_eq!(enter("/worktrees on"), None);
        assert_eq!(enter("fix /worktree on"), None);
    }

    #[test]
    fn a_new_session_is_not_nested_and_says_what_the_worktree_leaves_out() {
        let fixture = Fixture::new("nested");
        let (home, repo) = (fixture.home(), fixture.repo());
        write_mode(&home, Mode::Worktree).unwrap_or_default();
        // Uncommitted changes in the source are not carried over, and the notice says so.
        std::fs::write(repo.join("auth.py"), "def login():\n    return 'wip'\n").unwrap_or_default();
        let prepared = prepare(vec!["ragon".into()], Vec::new(), &home, true, &repo).unwrap();
        let lines = &prepared.lines;
        assert!(lines.iter().any(|line| line.starts_with("Your uncommitted changes in") && line.ends_with("are not in the worktree.")), "{lines:?}");
        let session = sessions(&home).pop().unwrap_or_else(|| panic!("no session: {lines:?}"));
        assert!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap_or_default().contains("False"));
        // A session started inside a session worktree works there.
        let prepared = prepare(vec!["ragon".into()], Vec::new(), &home, true, &session.checkout).unwrap();
        assert_eq!(prepared.cwd, None);
        assert!(prepared.lines[0].starts_with(&format!("Worktree mode: this folder is already session {}'s worktree", session.id)), "{:?}", prepared.lines);
        // Codex's --ignore-user-config leaves the session where it is.
        let prepared = prepare(vec!["ragon".into()], args(&["--ignore-user-config"]), &home, true, &repo).unwrap();
        assert_eq!(prepared.cwd, None);
        // Outside a git repository the session edits in place, and says why.
        let plain = fixture.root.join("plain");
        std::fs::create_dir_all(&plain).unwrap_or_default();
        let prepared = prepare(vec!["ragon".into()], Vec::new(), &home, true, &plain).unwrap();
        assert_eq!(prepared.cwd, None);
        assert!(prepared.lines[0].starts_with("Worktree mode is on, but") && prepared.lines[0].ends_with("in place."), "{:?}", prepared.lines);
        assert_eq!(sessions(&home).len(), 1);
    }

    #[test]
    fn ignored_files_are_left_out_of_apply() {
        let fixture = Fixture::new("ignored");
        let (home, repo) = (fixture.home(), fixture.repo());
        std::fs::write(repo.join(".gitignore"), "*.log\n").unwrap_or_default();
        git(&repo, &["add", "-A"], None);
        git(&repo, &["commit", "-qm", "ignore logs"], None);
        let (session, cwd, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("run.log"), "noise\n").unwrap_or_default();
        std::fs::write(session.checkout.join("new.py"), "x = 1\n").unwrap_or_default();
        let (lines, code) = command(&home, &cwd, "apply", true);
        assert_eq!(code, 0, "{lines:?}");
        assert!(repo.join("new.py").is_file());
        assert!(!repo.join("run.log").exists(), "{lines:?}");
    }

    #[test]
    fn a_shell_lists_applies_by_id_and_hears_of_kept_sessions() {
        let fixture = Fixture::new("shell");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("auth.py"), "def login():\n    return True\n").unwrap_or_default();
        session.pid = u32::MAX - 1;
        session.write().unwrap_or_default();
        // A new session in the repository is told of the finished one that holds changes.
        let prepared = prepare(vec!["ragon".into()], Vec::new(), &home, true, &repo).unwrap();
        assert_eq!(prepared.lines, vec!["1 earlier worktree session of this repository has changes not applied: ragon worktree list.".to_string()]);
        assert_eq!(kept_line(2).as_deref(), Some("2 earlier worktree sessions of this repository have changes not applied: ragon worktree list."));
        // `ragon worktree list`: each session, whether it runs, and what it holds.
        let (lines, code) = command(&home, &repo, "list", false);
        assert_eq!(code, 0);
        assert!(lines[0].starts_with(&format!("{}  {}  finished, 1 file changed", session.id, session.branch)), "{lines:?}");
        assert_eq!(lines[1].trim(), session.checkout.display().to_string());
        // `ragon worktree apply <id>` from the user's checkout brings it there.
        let (lines, code) = command(&home, &repo, &format!("apply {}", session.id), false);
        assert_eq!(code, 0, "{lines:?}");
        assert!(lines[0].starts_with(&format!("Applied {} to", session.branch)), "{lines:?}");
        assert!(std::fs::read_to_string(repo.join("auth.py")).unwrap_or_default().contains("True"));
        // Status in place names the folder and branch, and leaves the footer the authority.
        let (lines, _) = command(&home, &repo, "status", true);
        assert_eq!(lines[0], "Worktree mode off: new sessions edit in place (the default).");
        // git names the folder with forward slashes on Windows too.
        assert_eq!(lines[1].replace('\\', "/"), format!("This session edits {} in place, on main.", repo.display()).replace('\\', "/"));
        assert!(lines[2].starts_with("The footer's folder is where edits land"), "{lines:?}");
    }

    #[test]
    fn on_and_off_save_the_setting_and_leave_the_running_session() {
        let fixture = Fixture::new("on-off");
        let home = fixture.home();
        let (lines, code) = command(&home, &fixture.repo(), "on", true);
        assert_eq!(code, 0);
        assert!(lines[0].starts_with("Worktree mode on (ragon-worktree-mode = \"worktree\""), "{lines:?}");
        assert!(lines[1].starts_with("This session stays where it is"), "{lines:?}");
        assert_eq!(configured(&home), Some(Mode::Worktree));
        let (lines, code) = command(&home, &fixture.repo(), "off", false);
        assert_eq!(code, 0);
        assert!(lines[0].starts_with("Worktree mode off"), "{lines:?}");
        assert!(!lines.iter().any(|line| line.starts_with("This session stays")), "{lines:?}");
        assert_eq!(configured(&home), Some(Mode::Local));
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_does_not_discard_a_running_session() {
        let fixture = Fixture::new("running");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("auth.py"), "changed\n").unwrap_or_default();
        // Another live process owns it: the test's parent.
        session.pid = std::os::unix::process::parent_id();
        session.pid_start = process_start(session.pid);
        session.write().unwrap_or_default();
        let (lines, code) = command(&home, &repo, &format!("discard {}", session.id), false);
        assert_eq!(code, 1);
        assert!(lines[0].contains("is still running"), "{lines:?}");
        assert!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap_or_default().contains("changed"));
        // Nor from a shell standing in its folder.
        let (lines, code) = command(&home, &session.checkout, "discard", false);
        assert_eq!(code, 1);
        assert!(lines[0].contains("is still running"), "{lines:?}");
        assert!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap_or_default().contains("changed"));
        assert_eq!(prune(&home, &repo), 0, "a running session is never pruned");
        assert!(session.checkout.is_dir());
    }

    #[test]
    fn a_setting_is_read_trimmed_and_an_empty_key_means_in_place() {
        let fixture = Fixture::new("parse");
        let home = fixture.home();
        assert_eq!(Mode::parse(" Worktree\n"), Some(Mode::Worktree));
        assert_eq!(Mode::parse(" off "), Some(Mode::Local));
        std::fs::write(home.join("config.toml"), "[desktop]\nragon-worktree-mode = \"\"\n").unwrap_or_default();
        assert_eq!(configured(&home), Some(Mode::Local));
        assert_eq!(mode_now(&home).1, format!("{KEY} in {}", home.join("config.toml").display()));
    }

    /// The variable and `CODEX_HOME` come from the process environment, which the tests share, so
    /// the checks that set them run in a child process of their own.
    #[test]
    fn the_variable_wins_over_the_setting_for_one_session() {
        const CHILD: &str = "RAGON_WORKTREE_TEST_CHILD";
        if let Some(home) = std::env::var_os(CHILD) {
            let home = PathBuf::from(home);
            assert_eq!(mode_now(&home), (Mode::Worktree, ENV_VAR.to_string()));
            assert_eq!(enter("  /worktree help").as_deref(), Some(USAGE));
            return;
        }
        let fixture = Fixture::new("variable");
        let home = fixture.home();
        write_mode(&home, Mode::Local).unwrap_or_default();
        let exe = std::env::current_exe().unwrap_or_else(|err| panic!("{err}"));
        let output = std::process::Command::new(exe)
            .args(["--exact", "worktree::tests::the_variable_wins_over_the_setting_for_one_session", "--nocapture"])
            .env(CHILD, &home)
            .env("CODEX_HOME", &home)
            .env(ENV_VAR, " On ")
            .output()
            .unwrap_or_else(|err| panic!("{err}"));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
        assert!(stdout.contains("1 passed"), "{stdout}");
    }

    #[test]
    fn the_setting_replaces_a_desktop_key_that_is_not_a_table_and_leaves_bad_toml_alone() {
        let fixture = Fixture::new("bad-config");
        let home = fixture.home();
        let path = home.join("config.toml");
        std::fs::write(&path, "model = \"m\"\ndesktop = 1\n").unwrap_or_default();
        write_mode(&home, Mode::Worktree).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(configured(&home), Some(Mode::Worktree));
        assert!(std::fs::read_to_string(&path).unwrap_or_default().contains("model = \"m\""));
        // A file that is not TOML is not overwritten, and the command says so.
        std::fs::write(&path, "model = [\n").unwrap_or_default();
        let (lines, code) = command(&home, &fixture.repo(), "on", false);
        assert_eq!(code, 1);
        assert!(lines[0].starts_with("Could not save the setting:") && lines[0].contains("is not valid TOML"), "{lines:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap_or_default(), "model = [\n");
    }

    #[test]
    fn a_session_another_process_works_in_is_not_removed() {
        let fixture = Fixture::new("resumed");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        session.pid = 0;
        session.write().unwrap();

        let (mut unused, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        unused.pid = 0;
        unused.write().unwrap();

        prepare(vec!["ragon".into()], args(&["resume"]), &home, false, &session.checkout.join("sub")).unwrap();
        prepare(vec!["ragon".into()], Vec::new(), &home, true, &repo).unwrap();

        assert!(session.checkout.is_dir(), "the resumed session lost its checkout");
        assert!(!unused.checkout.exists(), "an unused clean checkout should still be removed");
    }

    #[cfg(unix)]
    #[test]
    fn a_finished_session_whose_pid_belongs_to_another_process_is_not_running() {
        let fixture = Fixture::new("reused-pid");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("auth.py"), "changed\n").unwrap();
        // A process that started after the session's own has its number now.
        std::thread::sleep(std::time::Duration::from_millis(100));
        let mut other = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        session.pid = other.id();
        session.write().unwrap();
        let running = session.in_use_elsewhere();
        let (lines, code) = command(&home, &repo, &format!("discard {}", session.id), false);
        let _ = other.kill();
        let _ = other.wait();
        assert!(!running, "another program's pid kept the session");
        assert_eq!(code, 0, "{lines:?}");
        assert!(!session.home.exists());
    }

    /// The same for the marker of a process that resumed the session: it names the start of its writer.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_marker_whose_pid_belongs_to_another_process_does_not_count() {
        let fixture = Fixture::new("reused-marker");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        session.pid = 0;
        session.write().unwrap();
        let mut other = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let marker = session.home.join(format!("{USER_PREFIX}{}", other.id()));
        // Without a start, as earlier versions wrote it: the pid alone counts.
        std::fs::write(&marker, "").unwrap();
        let unnamed = session.in_use_elsewhere();
        std::fs::write(&marker, "1").unwrap();
        let reused = session.in_use_elsewhere();
        let _ = other.kill();
        let _ = other.wait();
        assert!(unnamed, "a marker without a start must keep counting");
        assert!(!reused, "another program's pid kept the session");
    }

    #[test]
    fn a_marker_left_by_an_earlier_process_with_this_pid_is_written_again() {
        let fixture = Fixture::new("stale-marker");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        assert!(session.pid_start.is_some(), "this platform tells when a process started");
        session.pid_start = Some(1);
        assert!(!session.has_live_user(true), "another process's pid_start kept the session");
        session.pid = 0;
        session.pid_start = None;
        session.write().unwrap();
        std::fs::write(session.home.join(format!("{USER_PREFIX}{}", std::process::id())), "1").unwrap();
        assert!(!session.has_live_user(true), "an earlier process's marker kept the session");
        record_use(&home, &session.checkout).unwrap();
        assert!(session.has_live_user(true), "the resumed session counts as finished");
    }

    #[cfg(unix)]
    #[test]
    fn a_record_without_a_pid_is_finished_and_a_process_of_another_user_is_running() {
        let fixture = Fixture::new("pid");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        // pid 1 always runs; a user who may not signal it hears EPERM, which still means running.
        session.pid = 1;
        session.pid_start = process_start(1);
        session.write().unwrap_or_default();
        assert!(session.in_use_elsewhere());
        assert_eq!(prune(&home, &repo), 0);
        assert!(session.checkout.is_dir());
        // A record without a pid is of a finished session: a clean one is pruned.
        session.pid = 0;
        session.write().unwrap_or_default();
        assert!(!session.in_use_elsewhere());
        assert_eq!(prune(&home, &repo), 0);
        assert!(!session.home.exists());
    }

    #[test]
    fn a_session_is_found_from_a_path_that_is_not_canonical() {
        let fixture = Fixture::new("roundabout");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, cwd, _) = create(&home, &repo.join("sub")).unwrap_or_else(|err| panic!("{err}"));
        let inside = cwd.strip_prefix(&fixture.root).unwrap_or_else(|err| panic!("{err}"));
        let roundabout = repo.join("..").join(inside);
        assert_eq!(session_at(&home, &roundabout).map(|found| found.id), Some(session.id));
    }

    #[test]
    fn worktree_mode_also_tells_of_kept_sessions() {
        let fixture = Fixture::new("kept");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut earlier, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(earlier.checkout.join("auth.py"), "changed\n").unwrap_or_default();
        earlier.pid = u32::MAX - 1;
        earlier.write().unwrap_or_default();
        write_mode(&home, Mode::Worktree).unwrap_or_default();
        let prepared = prepare(vec!["ragon".into()], Vec::new(), &home, true, &repo).unwrap();
        assert!(prepared.cwd.is_some(), "{:?}", prepared.lines);
        assert_eq!(prepared.lines.last(), kept_line(1).as_ref(), "{:?}", prepared.lines);
    }

    #[test]
    fn with_cd_leaves_config_flags_alone() {
        let rewrite = |list: &[&str]| with_cd(args(list).into_iter(), |arg| Some(arg.clone()), |arg| arg, "/w");
        assert_eq!(rewrite(&["-c", "model=x", "-cmodel=y", "hi"]), args(&["-c", "model=x", "-cmodel=y", "hi"]));
    }

    #[test]
    fn a_folder_the_base_commit_lacks_starts_the_session_at_the_top() {
        let fixture = Fixture::new("untracked-dir");
        let (home, repo) = (fixture.home(), fixture.repo());
        std::fs::create_dir_all(repo.join("scratch")).unwrap_or_default();
        std::fs::write(repo.join("scratch/notes.txt"), "wip\n").unwrap_or_default();
        let (session, cwd, dirty) = create(&home, &repo.join("scratch")).unwrap_or_else(|err| panic!("{err}"));
        assert!(dirty);
        assert_eq!(cwd, session.checkout);
    }

    /// A second repository beside the fixture's, with one commit.
    fn other_repository(fixture: &Fixture, name: &str) -> PathBuf {
        let other = fixture.root.join(name);
        std::fs::create_dir_all(&other).unwrap_or_default();
        for args in [vec!["init", "-q", "-b", "main"], vec!["config", "user.name", "t"], vec!["config", "user.email", "t@t"]] {
            git(&other, &args, None);
        }
        std::fs::write(other.join("other.txt"), "other\n").unwrap_or_default();
        git(&other, &["add", "-A"], None);
        git(&other, &["commit", "-qm", "init"], None);
        other
    }

    #[test]
    fn prune_drops_a_session_whose_folder_is_gone_and_counts_only_this_repository() {
        let fixture = Fixture::new("gone");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut gone, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        gone.pid = u32::MAX - 1;
        gone.write().unwrap_or_default();
        std::fs::remove_dir_all(&gone.checkout).unwrap_or_default();
        // A finished session of another repository that holds changes.
        let other = other_repository(&fixture, "other");
        let (mut elsewhere, _, _) = create(&home, &other).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(elsewhere.checkout.join("other.txt"), "changed\n").unwrap_or_default();
        elsewhere.pid = u32::MAX - 1;
        elsewhere.write().unwrap_or_default();
        assert_eq!(prune(&home, &repo), 0);
        assert!(!gone.home.exists());
        assert!(git_text(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{}", gone.branch)]).is_none());
        assert!(elsewhere.checkout.is_dir());
        assert_eq!(prune(&home, &other), 1);
    }

    #[test]
    fn the_status_line_is_left_to_every_spelling_of_a_config_flag() {
        let fixture = Fixture::new("status-flags");
        let home = fixture.home();
        for user in [args(&["--config", "tui.status_line=[]"]), args(&["--config=tui.status_line=[]"]), args(&["-ctui.status_line=[]"])] {
            assert_eq!(with_status_line(vec!["ragon".into()], &user, &home, true).len(), 1, "{user:?}");
        }
    }

    #[test]
    fn nested_worktree_help_does_not_dispatch_an_action() {
        let fixture = Fixture::new("nested-help");
        let (home, repo) = (fixture.home(), fixture.repo());
        for action in ["status", "on", "off", "list", "apply", "discard"] {
            for flag in ["--help", "-h"] {
                let (lines, code) = command(&home, &repo, &format!("{action} {flag}"), false);
                assert_eq!((lines, code), (vec![CLI_USAGE.to_string()], 0), "{action} {flag}");
            }
        }
        let (lines, code) = command(&home, &repo, "status --help", true);
        assert_eq!((lines, code), (vec!["Unknown: status --help".to_string(), USAGE.to_string()], 2));
    }

    #[test]
    fn bug_5600_worktree_status_names_ragon() {
        let home = tempfile::tempdir().unwrap();
        let (lines, exit) = command(home.path(), home.path(), "status", true);
        assert_eq!(exit, 0);
        let status = lines.join("\n");
        assert!(status.contains("Ragon's /worktree picker"), "{status}");
    }

    #[test]
    fn a_bare_command_is_status_and_apply_or_discard_in_place_fails() {
        let fixture = Fixture::new("in-place");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (lines, code) = command(&home, &repo, "", false);
        assert_eq!(code, 0);
        assert_eq!(lines[0], "Worktree mode off: new sessions edit in place (the default).");
        let (lines, code) = command(&home, &repo, "apply", false);
        assert_eq!(code, 1);
        assert!(lines[0].contains("is edited in place: there is nothing to apply"), "{lines:?}");
        let (lines, code) = command(&home, &repo, "discard", false);
        assert_eq!(code, 1);
        assert!(lines[0].contains("is edited in place: there is no worktree to discard"), "{lines:?}");
        let (lines, code) = command(&home, &repo, "apply nope", false);
        assert_eq!(code, 1);
        assert!(lines[0].starts_with("No worktree session nope"), "{lines:?}");
        let (lines, code) = command(&home, &repo, "frobnicate", false);
        assert_eq!(code, 2);
        assert_eq!(lines, vec!["Unknown: frobnicate".to_string(), CLI_USAGE.to_string()]);
    }

    #[test]
    fn apply_by_id_goes_to_the_checkout_of_the_repository_it_is_asked_from() {
        let fixture = Fixture::new("apply-into");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        let apply = format!("apply {}", session.id);
        // From another checkout of the same repository: there, not the source.
        let linked = fixture.root.join("linked");
        git(&repo, &["worktree", "add", "-q", "-b", "mine", &linked.to_string_lossy()], None);
        std::fs::write(session.checkout.join("one.py"), "1\n").unwrap_or_default();
        let (lines, code) = command(&home, &linked.join("sub"), &apply, false);
        assert_eq!(code, 0, "{lines:?}");
        assert!(linked.join("one.py").is_file() && !repo.join("one.py").exists(), "{lines:?}");
        // From the session's own checkout: the source.
        std::fs::write(session.checkout.join("two.py"), "2\n").unwrap_or_default();
        let (lines, code) = command(&home, &session.checkout, &apply, false);
        assert_eq!(code, 0, "{lines:?}");
        assert!(repo.join("two.py").is_file(), "{lines:?}");
        // From another repository: the source.
        let other = other_repository(&fixture, "other");
        std::fs::write(session.checkout.join("three.py"), "3\n").unwrap_or_default();
        let (lines, code) = command(&home, &other, &apply, false);
        assert_eq!(code, 0, "{lines:?}");
        assert!(repo.join("three.py").is_file() && !other.join("three.py").exists(), "{lines:?}");
    }

    #[test]
    fn prune_keeps_a_session_that_git_cannot_read() {
        let fixture = Fixture::new("unreadable");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("auth.py"), "changed\n").unwrap_or_default();
        session.pid = u32::MAX - 1;
        session.write().unwrap_or_default();
        // Its link to the repository is broken: what it holds cannot be read, so it is kept.
        std::fs::write(session.checkout.join(".git"), "gitdir: /nonexistent\n").unwrap_or_default();
        assert_eq!(prune(&home, &repo), 1);
        assert_eq!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap_or_default(), "changed\n");
    }

    #[test]
    fn a_session_is_named_by_a_prefix_of_its_id_or_its_branch_but_not_ambiguously() {
        let fixture = Fixture::new("names");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (first, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        let (second, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(first.checkout.join("one.py"), "1\n").unwrap_or_default();
        std::fs::write(second.checkout.join("two.py"), "2\n").unwrap_or_default();
        let shared = first.id.chars().zip(second.id.chars()).take_while(|(a, b)| a == b).count();
        let (lines, code) = command(&home, &repo, &format!("apply {}", &first.id[..shared]), false);
        assert_eq!(code, 1);
        assert!(lines[0].contains("names several worktree sessions"), "{lines:?}");
        assert!(!repo.join("one.py").exists() && !repo.join("two.py").exists());
        let (lines, code) = command(&home, &repo, &format!("apply {}", &first.id[..shared + 1]), false);
        assert_eq!(code, 0, "{lines:?}");
        assert!(repo.join("one.py").is_file());
        let (lines, code) = command(&home, &repo, &format!("apply {}", second.branch), false);
        assert_eq!(code, 0, "{lines:?}");
        assert!(repo.join("two.py").is_file());
    }

    #[test]
    fn apply_leaves_the_worktree_index_alone_and_status_then_has_nothing_to_apply() {
        let fixture = Fixture::new("index");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, cwd, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("new.py"), "x = 1\n").unwrap_or_default();
        let (lines, code) = command(&home, &cwd, "apply", true);
        assert_eq!(code, 0, "{lines:?}");
        // The worktree's own index was not touched: the new file is still untracked there.
        assert_eq!(git_text(&session.checkout, &["status", "--porcelain"]).as_deref(), Some("?? new.py"));
        let (lines, _) = command(&home, &cwd, "status", true);
        assert!(lines.iter().any(|line| line == "Nothing to apply."), "{lines:?}");
    }

    #[test]
    fn apply_recovers_after_patch_write_before_receipt() {
        let fixture = Fixture::new("apply-receipt");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        let changed = "def login():\n    return True\n";
        std::fs::write(session.checkout.join("auth.py"), changed).unwrap();
        let index = git_text(&repo, &["ls-files", "--stage"]).unwrap();
        let interrupted = std::panic::catch_unwind(|| {
            apply_session_with(session.clone(), &repo, || panic!("interrupted after Git wrote"));
        });
        assert!(interrupted.is_err());
        assert_eq!(std::fs::read_to_string(repo.join("auth.py")).unwrap(), changed);
        std::fs::write(repo.join("unrelated.txt"), "keep this edit\n").unwrap();

        let (lines, code) = command(&home, &repo, &format!("apply {}", session.id), false);

        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(std::fs::read_to_string(repo.join("auth.py")).unwrap(), changed);
        assert_eq!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap(), changed);
        assert_eq!(std::fs::read_to_string(repo.join("unrelated.txt")).unwrap(), "keep this edit\n");
        assert_eq!(git_text(&repo, &["ls-files", "--stage"]).unwrap(), index);
        assert!(Session::read(&session.home).unwrap().applied.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_git_apply_does_not_block_the_next_apply() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new("apply-failed");
        let (home, repo) = (fixture.home(), fixture.repo());
        let lines = |last: &str| format!("first\n{}{last}\n", "same\n".repeat(20));
        std::fs::write(repo.join("sub/long.txt"), lines("last")).unwrap();
        git(&repo, &["add", "-A"], None);
        git(&repo, &["commit", "-qm", "long"], None);
        let (session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("sub/long.txt"), lines("theirs")).unwrap();
        // `git apply --check` passes, but the file cannot be replaced.
        let locked = |mode| std::fs::set_permissions(repo.join("sub"), std::fs::Permissions::from_mode(mode)).unwrap();
        locked(0o555);
        let (refused, code) = command(&home, &repo, &format!("apply {}", session.id), false);
        locked(0o755);
        assert_eq!(code, 1, "{refused:?}");
        assert!(refused[0].starts_with("Not applied: git apply failed"), "{refused:?}");
        std::fs::write(repo.join("sub/long.txt"), lines("last").replace("first", "mine")).unwrap();

        let (applied, code) = command(&home, &repo, &format!("apply {}", session.id), false);

        assert_eq!(code, 0, "{applied:?}");
        assert_eq!(std::fs::read_to_string(repo.join("sub/long.txt")).unwrap(), lines("theirs").replace("first", "mine"));
    }

    /// Runs `apply` into `into` and stops the process's part of it right after Git wrote.
    fn interrupted_apply(session: &Session, into: &Path) {
        let interrupted = std::panic::catch_unwind(|| {
            apply_session_with(session.clone(), into, || panic!("interrupted after Git wrote"));
        });
        assert!(interrupted.is_err());
    }

    #[test]
    fn the_changed_files_refusal_names_a_way_to_apply_again() {
        let fixture = Fixture::new("apply-changed");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        let changed = "def login():\n    return True\n";
        std::fs::write(session.checkout.join("auth.py"), changed).unwrap();
        std::fs::write(session.checkout.join("added.py"), "x = 1\n").unwrap();
        interrupted_apply(&session, &repo);
        std::fs::write(repo.join("auth.py"), "def login():\n    return None\n").unwrap();

        let (refused, code) = command(&home, &repo, &format!("apply {}", session.id), false);
        assert_eq!(code, 1, "{refused:?}");
        // Do what it says: restore what was there, delete what Apply added.
        let restore = refused.iter().find_map(|line| line.trim().strip_prefix("git restore ")).unwrap_or_else(|| panic!("{refused:?}"));
        let args: Vec<&str> = std::iter::once("restore").chain(restore.split(' ')).collect();
        assert!(git(&repo, &args, None).is_some_and(|output| output.status.success()), "{refused:?}");
        assert!(refused.iter().any(|line| line.trim() == "delete added.py"), "{refused:?}");
        std::fs::remove_file(repo.join("added.py")).unwrap();

        let (applied, code) = command(&home, &repo, &format!("apply {}", session.id), false);

        assert_eq!(code, 0, "{applied:?}");
        assert_eq!(std::fs::read_to_string(repo.join("auth.py")).unwrap(), changed);
        assert_eq!(std::fs::read_to_string(repo.join("added.py")).unwrap(), "x = 1\n");
    }

    #[test]
    fn an_interrupted_apply_into_a_removed_checkout_does_not_block_others() {
        let fixture = Fixture::new("apply-gone");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        let changed = "def login():\n    return True\n";
        std::fs::write(session.checkout.join("auth.py"), changed).unwrap();
        let other = fixture.root.join("other");
        git(&repo, &["worktree", "add", "-q", "--detach", &other.to_string_lossy()], None);
        interrupted_apply(&session, &other);
        std::fs::remove_dir_all(&other).unwrap();

        let (applied, code) = command(&home, &repo, &format!("apply {}", session.id), false);

        assert_eq!(code, 0, "{applied:?}");
        assert_eq!(std::fs::read_to_string(repo.join("auth.py")).unwrap(), changed);
    }

    #[test]
    fn an_interrupted_apply_survives_git_pruning() {
        let fixture = Fixture::new("apply-pruned");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        let changed = "def login():\n    return True\n";
        std::fs::write(session.checkout.join("auth.py"), changed).unwrap();
        // Neither receipt tree is one that a commit or an index has.
        std::fs::write(repo.join("mine.txt"), "before\n").unwrap();
        interrupted_apply(&session, &repo);
        std::fs::write(repo.join("later.txt"), "after\n").unwrap();
        let prune = || assert!(git(&repo, &["prune", "--expire=now"], None).is_some_and(|output| output.status.success()));
        let pins = || git_text(&repo, &["for-each-ref", "refs/ragon/receipts"]).unwrap_or_default();
        prune();

        let (applied, code) = command(&home, &repo, &format!("apply {}", session.id), false);

        assert_eq!(code, 0, "{applied:?}");
        assert_eq!(std::fs::read_to_string(repo.join("auth.py")).unwrap(), changed);
        assert_eq!(pins(), "", "the pins go with the receipt");

        std::fs::write(session.checkout.join("auth.py"), "def login():\n    return 1\n").unwrap();
        interrupted_apply(&session, &repo);
        assert_ne!(pins(), "");
        let (lines, code) = discard(&session, false);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(pins(), "", "the pins go with the session");
    }

    #[test]
    fn a_removal_waits_for_the_apply_in_progress() {
        let fixture = Fixture::new("apply-removal");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("auth.py"), "def login():\n    return True\n").unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        let mut remover = None;

        let (lines, code) = apply_session_with(session.clone(), &repo, || {
            let other = session.clone();
            remover = Some(std::thread::spawn(move || {
                let outcome = discard(&other, false);
                let _ = done.send(());
                outcome
            }));
            assert!(finished.recv_timeout(std::time::Duration::from_secs(3)).is_err(), "removed while Apply ran");
            assert!(session.home.join(APPLY_LOCK).is_file() && session.home.join(RECORD).is_file());
            assert!(
                git_text(&repo, &["rev-parse", "--verify", &format!("{SNAPSHOTS}/{}", session.id)]).is_none(),
                "discard created its snapshot while Apply ran"
            );
        });

        assert_eq!(code, 0, "{lines:?}");
        assert!(!lines.iter().any(|line| line.contains("Could not")), "{lines:?}");
        let (lines, code) = remover.unwrap().join().unwrap();
        assert_eq!(code, 0, "{lines:?}");
        assert!(!session.home.exists(), "{lines:?}");
    }

    #[test]
    fn in_session_discard_waits_for_apply() {
        let fixture = Fixture::new("apply-discard-in-place");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, cwd, _) = create(&home, &repo).unwrap();
        let changed = "def login():\n    return True\n";
        std::fs::write(session.checkout.join("auth.py"), changed).unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        let mut discarder = None;
        let (lines, code) = apply_session_with(session.clone(), &repo, || {
            discarder = Some(std::thread::spawn(move || {
                let outcome = command(&home, &cwd, "discard", true);
                let _ = done.send(());
                outcome
            }));
            assert!(finished.recv_timeout(std::time::Duration::from_secs(3)).is_err(), "reset while Apply ran");
            assert_eq!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap(), changed);
        });
        assert_eq!(code, 0, "{lines:?}");
        let (lines, code) = discarder.unwrap().join().unwrap();
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(std::fs::read_to_string(repo.join("auth.py")).unwrap(), changed);
        assert_eq!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap(), "def login():\n    return False\n");
    }

    #[test]
    fn discard_refuses_when_the_apply_lock_cannot_open() {
        let fixture = Fixture::new("discard-lock-error");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, cwd, _) = create(&home, &repo).unwrap();
        let edited = session.checkout.join("auth.py");
        std::fs::write(&edited, "changed\n").unwrap();
        std::fs::create_dir(session.home.join(APPLY_LOCK)).unwrap();
        for in_session in [true, false] {
            let (lines, code) = command(&home, &cwd, "discard", in_session);
            assert_eq!(code, 1, "{lines:?}");
            assert!(lines.join(" ").contains("lock"), "{lines:?}");
            assert_eq!(std::fs::read_to_string(&edited).unwrap(), "changed\n");
            assert!(session.home.join(RECORD).is_file());
        }
    }

    #[test]
    fn discard_refuses_a_session_whose_record_disappeared() {
        let fixture = Fixture::new("discard-stale-session");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, _, _) = create(&home, &repo).unwrap();
        std::fs::remove_file(session.home.join(RECORD)).unwrap();
        let (lines, code) = discard(&session, false);
        assert_eq!(code, 1, "{lines:?}");
        assert!(lines.join(" ").contains("session record"), "{lines:?}");
        assert!(session.checkout.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn discard_keeps_the_lock_and_checkout_when_the_record_cannot_be_removed() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new("discard-record-permissions");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, cwd, _) = create(&home, &repo).unwrap();
        let lock = session.home.join(APPLY_LOCK);
        std::fs::File::create(&lock).unwrap();
        let original = std::fs::metadata(&session.home).unwrap().permissions();
        std::fs::set_permissions(&session.home, std::fs::Permissions::from_mode(0o500)).unwrap();
        let (lines, code) = command(&home, &cwd, "discard", false);
        std::fs::set_permissions(&session.home, original).unwrap();
        assert_eq!(code, 1, "{lines:?}");
        assert!(lines.join(" ").contains("session record"), "{lines:?}");
        assert!(lock.is_file() && session.home.join(RECORD).is_file() && session.checkout.is_dir());
    }

    #[test]
    fn apply_keeps_what_the_user_committed_since_the_session_began() {
        let fixture = Fixture::new("user-commits");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, cwd, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("auth.py"), "def login():\n    return True\n").unwrap_or_default();
        std::fs::write(repo.join("theirs.py"), "mine = 1\n").unwrap_or_default();
        git(&repo, &["add", "-A"], None);
        git(&repo, &["commit", "-qm", "the user's own work"], None);
        let (lines, code) = command(&home, &cwd, "apply", true);
        assert_eq!(code, 0, "{lines:?}");
        assert!(repo.join("theirs.py").is_file(), "{lines:?}");
        assert_eq!(git_text(&repo, &["status", "--porcelain"]).as_deref(), Some(" M auth.py"));
    }

    #[test]
    fn apply_ignores_diff_noprefix() {
        let fixture = Fixture::new("apply-noprefix");
        let repo = fixture.repo();
        let run_git = |args: &[&str]| {
            let output = git(&repo, args, None).unwrap();
            assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        };
        // The launcher test runs in its own home, with its own global Git config.
        run_git(&["config", "--global", "core.autocrlf", "true"]);
        run_git(&["config", "diff.noprefix", "true"]);
        run_git(&["config", "core.autocrlf", "false"]);
        let base = git_text(&repo, &["rev-parse", "HEAD"]).unwrap();
        run_git(&["checkout", "-qb", "side"]);
        std::fs::write(repo.join("sub/new.txt"), "added in sub\n").unwrap();
        run_git(&["add", "sub/new.txt"]);
        run_git(&["commit", "-qm", "add nested file"]);
        let side = git_text(&repo, &["rev-parse", "HEAD"]).unwrap();
        run_git(&["checkout", "-q", "main"]);
        apply_between(&repo, &base, &side, "side").unwrap_or_else(|lines| panic!("{lines:?}"));
        assert!(!repo.join("new.txt").exists(), "apply wrote the file at the repository root");
        assert_eq!(std::fs::read_to_string(repo.join("sub/new.txt")).unwrap(), "added in sub\n");
    }

    #[test]
    fn apply_between_lands_at_the_top_from_a_subfolder_and_refuses_an_unknown_commit() {
        let fixture = Fixture::new("between");
        let repo = fixture.repo();
        let base = git_text(&repo, &["rev-parse", "HEAD"]).unwrap_or_default();
        git(&repo, &["checkout", "-q", "-b", "side"], None);
        std::fs::write(repo.join("auth.py"), "def login():\n    return True\n").unwrap_or_default();
        git(&repo, &["commit", "-qam", "side"], None);
        let side = git_text(&repo, &["rev-parse", "HEAD"]).unwrap_or_default();
        git(&repo, &["checkout", "-q", "main"], None);
        let lines = apply_between(&repo.join("sub"), &base, &side, "side").unwrap_or_else(|lines| panic!("{lines:?}"));
        // git names the folder with forward slashes on Windows too.
        assert!(lines[0].replace('\\', "/").starts_with(&format!("Applied side to {} as", repo.display()).replace('\\', "/")), "{lines:?}");
        assert!(std::fs::read_to_string(repo.join("auth.py")).unwrap_or_default().contains("True"));
        assert_eq!(apply_between(&repo, "no-such-commit", &side, "side"), Err(vec!["Could not read the changes on side.".to_string()]));
    }

    #[test]
    fn a_refused_apply_keeps_the_users_file_and_advises_merging_the_branch() {
        let fixture = Fixture::new("refused");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, cwd, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("new.py"), "theirs\n").unwrap_or_default();
        std::fs::write(repo.join("new.py"), "mine\n").unwrap_or_default();
        let (lines, code) = command(&home, &cwd, "apply", true);
        assert_eq!(code, 1);
        assert!(lines[0].starts_with(&format!("Not applied: the changes on {} conflict with", session.branch)), "{lines:?}");
        assert!(lines.iter().any(|line| line.contains("new.py")), "{lines:?}");
        assert!(lines.last().is_some_and(|line| line.ends_with(&format!("git merge {}", session.branch))), "{lines:?}");
        assert_eq!(std::fs::read_to_string(repo.join("new.py")).unwrap_or_default(), "mine\n");
    }

    #[test]
    fn binary_files_and_trailing_whitespace_are_applied_as_they_are() {
        let fixture = Fixture::new("bytes");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, cwd, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        let bytes: Vec<u8> = (0..=255).collect();
        std::fs::write(session.checkout.join("blob.bin"), &bytes).unwrap_or_default();
        std::fs::write(session.checkout.join("spaces.txt"), "trailing  \n\tmixed \t\n").unwrap_or_default();
        let (lines, code) = command(&home, &cwd, "apply", true);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(std::fs::read(repo.join("blob.bin")).unwrap_or_default(), bytes);
        // A Windows git checks files out with CRLF (core.autocrlf); the whitespace itself must survive.
        assert_eq!(std::fs::read_to_string(repo.join("spaces.txt")).unwrap_or_default().replace("\r\n", "\n"), "trailing  \n\tmixed \t\n");
    }

    #[test]
    fn commits_in_the_worktree_are_applied_and_discarded_too() {
        let fixture = Fixture::new("agent-commits");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, cwd, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("auth.py"), "def login():\n    return True\n").unwrap_or_default();
        git(&session.checkout, &["commit", "-qam", "the agent's commit"], None);
        std::fs::write(session.checkout.join("later.py"), "y = 2\n").unwrap_or_default();
        let (lines, code) = command(&home, &cwd, "apply", true);
        assert_eq!(code, 0, "{lines:?}");
        assert!(std::fs::read_to_string(repo.join("auth.py")).unwrap_or_default().contains("True"));
        assert!(repo.join("later.py").is_file());
        let (lines, code) = command(&home, &cwd, "discard", true);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(git_text(&session.checkout, &["rev-parse", "HEAD"]), Some(session.base.clone()));
        assert!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap_or_default().contains("False"));
        assert!(!session.checkout.join("later.py").exists());
    }

    #[test]
    fn a_clean_discard_keeps_no_snapshot() {
        let fixture = Fixture::new("clean-discard");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, cwd, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        let (lines, code) = command(&home, &cwd, "discard", true);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(git_text(&repo, &["for-each-ref", SNAPSHOTS]).as_deref(), Some(""));
        assert!(session.checkout.is_dir());
    }

    #[test]
    fn a_session_of_a_moved_repository_can_be_applied_or_discarded() {
        let fixture = Fixture::new("moved");
        let (home, repo) = (fixture.home(), fixture.repo());
        run_git(&repo, &["config", "core.autocrlf", "true"]);
        let (mut session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        session.pid = 0;
        session.write().unwrap();
        std::fs::write(session.checkout.join("auth.py"), "changed\n").unwrap();
        let moved = fixture.root.join("moved");
        std::fs::rename(&repo, &moved).unwrap();

        // Before git knows where the repository is now, both refusals say how to tell it.
        for action in ["apply", "discard"] {
            let (lines, code) = command(&home, &moved, &format!("{action} {}", session.id), false);
            assert_eq!(code, 1, "{lines:?}");
            assert!(lines.iter().any(|line| line.contains("git worktree repair")), "{action}: {lines:?}");
        }
        run_git(&moved, &["worktree", "repair"]);

        let (lines, _) = command(&home, &moved, "list", false);
        assert!(lines[0].starts_with(&session.id), "{lines:?}");
        let (lines, code) = command(&home, &moved, &format!("apply {}", session.id), false);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(std::fs::read_to_string(moved.join("auth.py")).unwrap().replace("\r\n", "\n"), "changed\n");
        let (lines, code) = command(&home, &moved, &format!("discard {}", session.id), false);
        assert_eq!(code, 0, "{lines:?}");
        assert!(!session.home.exists());
        assert_eq!(run_git(&moved, &["branch", "--list", &session.branch]).trim(), "");
        assert!(!run_git(&moved, &["worktree", "list", "--porcelain"]).contains(&session.id));
    }

    #[test]
    fn a_discard_after_the_repository_moved_keeps_the_commits_of_the_session() {
        let fixture = Fixture::new("moved-commits");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        session.pid = 0;
        session.write().unwrap();
        std::fs::write(session.checkout.join("auth.py"), "committed\n").unwrap();
        run_git(&session.checkout, &["commit", "-qam", "the agent's commit"]);
        let commit = run_git(&session.checkout, &["rev-parse", "HEAD"]);
        // Back to the base, so that only the commit has the work.
        std::fs::write(session.checkout.join("auth.py"), run_git(&repo, &["show", "HEAD:auth.py"]) + "\n").unwrap();
        let moved = fixture.root.join("moved");
        std::fs::rename(&repo, &moved).unwrap();
        run_git(&moved, &["worktree", "repair"]);

        clean_up(&home, &moved);
        assert!(session.checkout.is_dir(), "startup cleanup removed a session with its own commit");

        let (lines, code) = command(&home, &moved, &format!("discard {}", session.id), false);
        assert_eq!(code, 0, "{lines:?}");
        let kept = run_git(&moved, &["for-each-ref", "--format=%(objectname)", SNAPSHOTS]);
        assert!(kept.lines().any(|kept| kept == commit.trim()), "the session's commit is lost: {lines:?}");
    }

    #[test]
    fn a_missing_source_and_checkout_keep_the_session_record() {
        let fixture = Fixture::new("source-and-checkout-gone");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, commit) = session_with_a_commit(&fixture);
        let moved = fixture.root.join("moved");
        std::fs::remove_dir_all(&session.checkout).unwrap();
        std::fs::rename(&repo, &moved).unwrap();

        let (lines, code) = command(&home, &moved, &format!("discard {}", session.id), false);
        assert_eq!(code, 1, "discard must refuse when it cannot read the session's commits: {lines:?}");
        assert!(lines.iter().any(|line| line.contains("restore") && line.contains(repo.to_str().unwrap())), "{lines:?}");
        assert!(session.home.join(RECORD).is_file());

        clean_up(&home, &moved);
        assert!(session.home.join(RECORD).is_file(), "startup cleanup removed the recovery record");

        std::fs::rename(&moved, &repo).unwrap();
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(refs_with(&fixture, &commit), [snapshot_of(&session)]);
        assert!(!session.home.exists());
    }

    #[test]
    fn a_session_of_a_deleted_repository_goes_with_the_folder_the_refusal_names() {
        the_named_folder_drops_the_session("deleted-source", false);
    }

    #[test]
    fn a_session_of_a_deleted_repository_and_checkout_goes_with_the_folder_the_refusal_names() {
        the_named_folder_drops_the_session("deleted-both", true);
    }

    fn the_named_folder_drops_the_session(name: &str, checkout_gone: bool) {
        let fixture = Fixture::new(name);
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, _) = session_with_a_commit(&fixture);
        if checkout_gone {
            std::fs::remove_dir_all(&session.checkout).unwrap();
        }
        std::fs::remove_dir_all(&repo).unwrap();

        let discard = format!("discard {}", session.id);
        let (lines, code) = command(&home, &fixture.root, &discard, false);
        assert_eq!(code, 1, "{lines:?}");
        assert!(session.home.join(RECORD).is_file());
        let way_out = format!("delete the folder {}: this drops the session", session.home.display());
        // Last: a command after it would name a session that is gone by then.
        assert!(lines.last().is_some_and(|line| line.contains(&way_out)), "{lines:?}");

        std::fs::remove_dir_all(&session.home).unwrap();
        let (lines, _) = command(&home, &fixture.root, "list", false);
        assert!(!lines.iter().any(|line| line.contains(&session.id)), "{lines:?}");
        let (lines, _) = command(&home, &fixture.root, &discard, false);
        assert!(lines[0].starts_with("No worktree session"), "{lines:?}");
        assert_eq!(clean_up(&home, &fixture.root), (0, Vec::new()));
    }

    #[test]
    fn the_list_leaves_out_the_sessions_of_another_repository() {
        let fixture = Fixture::new("list-other");
        let (home, repo) = (fixture.home(), fixture.repo());
        let other = other_repository(&fixture, "other");
        create(&home, &other).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(list(&home, &repo), vec!["No worktree sessions for this repository.".to_string()]);
        assert_eq!(list(&home, &other).len(), 3);
    }

    #[test]
    fn nothing_to_apply_is_not_a_failure() {
        let fixture = Fixture::new("nothing");
        let repo = fixture.repo();
        let head = git_text(&repo, &["rev-parse", "HEAD"]).unwrap_or_default();
        let lines = apply_between(&repo, &head, &head, "b").unwrap_or_else(|lines| panic!("{lines:?}"));
        assert!(lines[0].starts_with("Nothing to apply"), "{lines:?}");
    }

    #[cfg(unix)]
    #[test]
    fn discard_from_inside_the_session_goes_on_while_its_record_names_another_process() {
        let fixture = Fixture::new("discard-inside");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("auth.py"), "changed\n").unwrap_or_default();
        // Discard must use the recorded owner even when given a stale session.
        let mut recorded = session.clone();
        recorded.pid = 1;
        recorded.pid_start = process_start(1);
        recorded.write().unwrap();
        assert_eq!(discard(&session, false).1, 1);
        let (lines, code) = discard(&session, true);
        assert_eq!(code, 0, "{lines:?}");
        assert!(lines[0].starts_with("Discarded:"), "{lines:?}");
        assert_ne!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap_or_default(), "changed\n");
    }

    #[test]
    fn a_discard_that_cannot_keep_a_snapshot_removes_nothing() {
        let fixture = Fixture::new("no-snapshot");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, _, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("auth.py"), "changed\n").unwrap_or_default();
        // Its link to the repository is broken: its changes cannot be read, so nothing is dropped.
        std::fs::write(session.checkout.join(".git"), "gitdir: /nonexistent\n").unwrap_or_default();
        let (lines, code) = discard(&session, false);
        assert_eq!(code, 1, "{lines:?}");
        assert!(lines[0].starts_with("Not discarded"), "{lines:?}");
        assert_eq!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap_or_default(), "changed\n");
    }

    #[test]
    fn discard_by_its_own_id_from_inside_the_session_keeps_its_folder() {
        let fixture = Fixture::new("discard-own-id");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut session, cwd, _) = create(&home, &repo).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(session.checkout.join("auth.py"), "changed\n").unwrap_or_default();
        session.pid = std::process::id();
        session.write().unwrap_or_default();
        // Named by its id, the session this process runs in is still reset in place, as with a bare discard.
        let (lines, code) = command(&home, &cwd, &format!("discard {}", session.id), true);
        assert_eq!(code, 0, "{lines:?}");
        assert!(lines[0].starts_with("Discarded:"), "{lines:?}");
        assert!(session.checkout.is_dir());
        assert_ne!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap_or_default(), "changed\n");
    }

    #[test]
    #[ignore = "bug #5489"]
    fn discard_of_a_locked_worktree_says_what_stays() {
        let fixture = Fixture::new("discard-locked");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (mut session, _, _) = create(&home, &repo).expect("create session");
        session.pid = u32::MAX - 1;
        session.write().expect("record finished session");
        let checkout = session.checkout.to_string_lossy();
        run_git(&repo, &["worktree", "lock", &checkout]);

        let (lines, code) = command(&home, &repo, &format!("discard {}", session.id), false);

        let branch = format!("refs/heads/{}", session.branch);
        assert!(
            git_text(&repo, &["rev-parse", "--verify", &branch]).is_some(),
            "expected locked branch to remain",
        );
        assert_ne!(
            code, 0,
            "discard reported exit 0 while locked branch {} remained: {lines:?}", session.branch,
        );
        assert!(
            !lines.iter().any(|line| line.contains("are removed")),
            "discard claimed removal while locked branch {} remained: {lines:?}",
            session.branch,
        );
        assert!(session.home.join(RECORD).is_file(), "locked session lost its record");
        assert!(session.checkout.is_dir(), "the folder of the locked worktree was deleted");
        assert!(
            lines.iter().any(|line| line.contains(&session.branch)),
            "discard did not name the branch that stays: {lines:?}",
        );
    }

    /// A finished session of a repository that names the submodule `sub` and ignores `build/`.
    fn session_with_submodule(fixture: &Fixture) -> Session {
        let (home, repo) = (fixture.home(), fixture.repo());
        let upstream = other_repository(fixture, "upstream");
        run_git(&repo, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &upstream.to_string_lossy(), "sub_module"]);
        std::fs::write(repo.join(".gitignore"), "build/\n").unwrap();
        run_git(&repo, &["add", "-A"]);
        run_git(&repo, &["commit", "-qm", "submodule"]);
        let (mut session, _, _) = create(&home, &repo).unwrap();
        session.pid = u32::MAX - 1;
        session.write().unwrap();
        session
    }

    fn run_git(dir: &Path, args: &[&str]) -> String {
        let output = git(dir, args, None).unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim_end().to_string()
    }

    /// A repository with one commit; answers the commit.
    fn init_with_commit(dir: &Path) -> String {
        init_empty(dir);
        commit_work(dir)
    }

    fn init_empty(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        run_git(dir, &["init", "-q", "-b", "main"]);
    }

    fn commit_work(dir: &Path) -> String {
        run_git(dir, &["config", "user.name", "t"]);
        run_git(dir, &["config", "user.email", "t@t"]);
        std::fs::write(dir.join("work.rs"), "work\n").unwrap();
        run_git(dir, &["add", "-A"]);
        run_git(dir, &["commit", "-qm", "work"]);
        run_git(dir, &["rev-parse", "HEAD"])
    }

    /// `ragon worktree discard <id>` from the user's checkout fails, names the folder and changes nothing.
    fn assert_discard_refused(fixture: &Fixture, session: &Session, folder: &str) {
        let (home, repo) = (fixture.home(), fixture.repo());
        let (lines, code) = command(&home, &repo, &format!("discard {}", session.id), false);
        assert!(session.checkout.is_dir(), "the worktree is gone: {lines:?}");
        assert_eq!(code, 1, "{lines:?}");
        assert!(lines[0].starts_with(&format!("Not discarded: {folder} ")), "{lines:?}");
        assert_eq!(run_git(&repo, &["for-each-ref", SNAPSHOTS]), "", "no snapshot of a refused discard");
        assert_eq!(run_git(&session.checkout, &["branch", "--show-current"]), session.branch);
        assert!(sessions(&home).iter().any(|kept| kept.id == session.id), "the session keeps its record");
    }

    fn nested_commit_refuses_discard(name: &str, folder: &str) {
        let fixture = Fixture::new(name);
        let session = session_with_submodule(&fixture);
        let lib = session.checkout.join(folder);
        let commit = init_with_commit(&lib);
        assert_discard_refused(&fixture, &session, folder);
        assert_eq!(run_git(&lib, &["rev-parse", "HEAD"]), commit);
    }

    #[test]
    fn discard_is_refused_while_a_nested_repository_has_a_commit() {
        nested_commit_refuses_discard("nested-shown", "lib");
    }

    /// The snapshot leaves an ignored folder out without a word.
    #[test]
    fn discard_is_refused_while_a_nested_repository_in_an_ignored_folder_has_a_commit() {
        nested_commit_refuses_discard("nested-ignored", "build/lib");
    }

    fn nested_draft_refuses_discard(name: &str, folder: &str) {
        let fixture = Fixture::new(name);
        let session = session_with_submodule(&fixture);
        let lib = session.checkout.join(folder);
        init_empty(&lib);
        std::fs::write(lib.join("draft.rs"), "draft\n").unwrap();
        assert_discard_refused(&fixture, &session, folder);
        assert_eq!(std::fs::read_to_string(lib.join("draft.rs")).unwrap(), "draft\n");
    }

    #[test]
    fn discard_is_refused_while_a_nested_repository_has_only_an_uncommitted_file() {
        nested_draft_refuses_discard("draft-shown", "lib");
    }

    #[test]
    fn discard_is_refused_while_a_nested_repository_in_an_ignored_folder_has_only_an_uncommitted_file() {
        nested_draft_refuses_discard("draft-ignored", "build/lib");
    }

    fn check_out_submodule(session: &Session) -> PathBuf {
        run_git(&session.checkout, &["-c", "protocol.file.allow=always", "submodule", "update", "-q", "--init"]);
        session.checkout.join("sub_module")
    }

    #[test]
    fn apply_refuses_unsupported_gitlinks_before_mutating_checkout() {
        let fixture = Fixture::new("apply-submodule");
        let session = session_with_submodule(&fixture);
        let repo = fixture.repo();
        run_git(&repo, &["-c", "protocol.file.allow=always", "submodule", "update", "--init"]);
        let base = run_git(&repo, &["rev-parse", "HEAD"]);
        let old_pin = run_git(&repo.join("sub_module"), &["rev-parse", "HEAD"]);
        let submodule = check_out_submodule(&session);
        let new_pin = commit_work(&submodule);
        std::fs::write(session.checkout.join("ordinary.txt"), "keep the draft\n").unwrap();
        run_git(&session.checkout, &["add", "-A"]);
        run_git(&session.checkout, &["commit", "-qm", "advance the submodule"]);
        let source = run_git(&session.checkout, &["rev-parse", "HEAD"]);

        let refused = apply_between(&repo, &base, &source, &session.branch)
            .expect_err("applying a gitlink should fail before writing normal files");
        assert!(refused.join("\n").contains("sub_module"), "{refused:?}");
        assert!(!repo.join("ordinary.txt").exists());
        assert_eq!(run_git(&repo.join("sub_module"), &["rev-parse", "HEAD"]), old_pin);
        assert_eq!(run_git(&submodule, &["rev-parse", "HEAD"]), new_pin);
        assert_eq!(run_git(&session.checkout, &["rev-parse", "HEAD"]), source);
    }

    #[test]
    fn apply_refuses_a_git_lfs_path_before_writing_a_pointer() {
        let fixture = Fixture::new("apply-lfs");
        let repo = fixture.repo();
        let base = run_git(&repo, &["rev-parse", "HEAD"]);
        run_git(&repo, &["switch", "-qc", "large-file"]);
        std::fs::write(repo.join(".gitattributes"), "*.bin filter=lfs\n").unwrap();
        let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 12\n", "a".repeat(64));
        std::fs::write(repo.join("data.bin"), pointer).unwrap();
        run_git(&repo, &["add", "-A"]);
        run_git(&repo, &["commit", "-qm", "add the large file pointer"]);
        let source = run_git(&repo, &["rev-parse", "HEAD"]);
        run_git(&repo, &["switch", "-q", "main"]);

        let refused = apply_between(&repo, &base, &source, "large-file")
            .expect_err("applying an LFS path should fail before writing the pointer");
        assert!(refused.join("\n").contains("data.bin"), "{refused:?}");
        assert!(!repo.join("data.bin").exists());
        assert!(!repo.join(".gitattributes").exists());
        assert_eq!(run_git(&repo, &["rev-parse", "large-file"]), source);
    }

    #[test]
    fn discard_is_refused_while_a_submodule_has_a_commit_of_its_own() {
        let fixture = Fixture::new("submodule-commit");
        let session = session_with_submodule(&fixture);
        let sub = check_out_submodule(&session);
        let commit = commit_work(&sub);
        assert_discard_refused(&fixture, &session, "sub_module");
        assert_eq!(run_git(&sub, &["rev-parse", "HEAD"]), commit);
    }

    /// The submodule's folder is empty: its commit is only in the git data that goes with the worktree.
    #[test]
    fn discard_is_refused_while_only_the_git_data_of_a_submodule_has_its_commit() {
        let fixture = Fixture::new("submodule-deinit");
        let session = session_with_submodule(&fixture);
        let sub = check_out_submodule(&session);
        let commit = commit_work(&sub);
        let git_dir = PathBuf::from(run_git(&sub, &["rev-parse", "--absolute-git-dir"]));
        run_git(&session.checkout, &["submodule", "deinit", "-q", "-f", "sub_module"]);
        assert_discard_refused(&fixture, &session, "sub_module");
        assert_eq!(run_git(&git_dir, &["rev-parse", "HEAD"]), commit);
    }

    /// Git sees no change in the session, so the next start would take it for an empty one. A discard
    /// from inside resets the worktree in place and leaves its removal to that start.
    fn next_start_keeps(fixture: &Fixture, session: &Session, held: &Path) {
        std::fs::write(held.join("draft.rs"), "draft\n").unwrap();
        let (home, repo) = (fixture.home(), fixture.repo());
        let (lines, code) = command(&home, &session.checkout, "discard", true);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(std::fs::read_to_string(held.join("draft.rs")).unwrap_or_default(), "draft\n", "after the discard");
        let kept = prune(&home, &repo);
        assert_eq!(std::fs::read_to_string(held.join("draft.rs")).unwrap_or_default(), "draft\n", "after the next start");
        assert_eq!(kept, 1);
    }

    #[test]
    fn the_next_start_keeps_a_session_with_a_nested_repository_in_an_ignored_folder() {
        let fixture = Fixture::new("start-ignored");
        let session = session_with_submodule(&fixture);
        let lib = session.checkout.join("build/lib");
        init_with_commit(&lib);
        next_start_keeps(&fixture, &session, &lib);
    }

    #[test]
    fn the_next_start_keeps_a_session_with_an_uncommitted_file_in_a_submodule() {
        let fixture = Fixture::new("start-submodule");
        let session = session_with_submodule(&fixture);
        let sub = check_out_submodule(&session);
        next_start_keeps(&fixture, &session, &sub);
    }

    #[test]
    fn discard_still_removes_a_session_whose_submodule_was_never_checked_out() {
        let fixture = Fixture::new("submodule-absent");
        let (home, repo) = (fixture.home(), fixture.repo());
        let session = session_with_submodule(&fixture);
        std::fs::write(session.checkout.join("auth.py"), "changed\n").unwrap();
        // Build output that only looks a little like a repository.
        std::fs::create_dir_all(session.checkout.join("build/objects")).unwrap();
        std::fs::write(session.checkout.join("build/objects/a.o"), "x").unwrap();
        let (lines, code) = command(&home, &repo, &format!("discard {}", session.id), false);
        assert_eq!(code, 0, "{lines:?}");
        assert!(!session.home.exists());
        assert_eq!(run_git(&repo, &["show", &format!("{SNAPSHOTS}/{}:auth.py", session.id)]), "changed");
        assert_eq!(run_git(&repo, &["branch", "--list", &session.branch]), "");
    }

    /// `ragon worktree discard <id>` from the user's checkout.
    fn discard_by_id(fixture: &Fixture, session: &Session) -> (Vec<String>, i32) {
        command(&fixture.home(), &fixture.repo(), &format!("discard {}", session.id), false)
    }

    #[test]
    fn discard_keeps_noncanonical_usage_markers() {
        let fixture = Fixture::new("discard-noncanonical-markers");
        let (mut session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        session.pid = u32::MAX - 1;
        session.write().unwrap();
        let marker = session.home.join(format!("{USER_PREFIX}{}", session.pid));
        let with_plus = session.home.join(format!("{USER_PREFIX}+{}", session.pid));
        let with_zero = session.home.join(format!("{USER_PREFIX}0{}", session.pid));
        for file in [&marker, &with_plus, &with_zero] {
            std::fs::write(file, "preserve custom files").unwrap();
        }

        let (lines, code) = discard_by_id(&fixture, &session);

        assert_eq!(code, 0, "{lines:?}");
        assert!(!session.checkout.exists() && !marker.exists(), "{lines:?}");
        for file in [&with_plus, &with_zero] {
            let name = file.file_name().unwrap().to_string_lossy();
            assert!(file.is_file(), "{name} was removed: {lines:?}");
            assert!(lines.join("\n").contains(name.as_ref()), "{lines:?}");
        }
    }

    /// A finished session with `staged` in the index and `work` in the file; the index alone has the staged text.
    fn session_with_staged(fixture: &Fixture, staged: &str, work: Option<&str>) -> Session {
        let (mut session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        session.pid = u32::MAX - 1;
        session.write().unwrap();
        let file = session.checkout.join("auth.py");
        let before = std::fs::read(&file).unwrap();
        std::fs::write(&file, staged).unwrap();
        run_git(&session.checkout, &["add", "auth.py"]);
        std::fs::write(&file, work.map_or(before, |work| work.as_bytes().to_vec())).unwrap();
        assert_eq!(run_git(&session.checkout, &["show", ":auth.py"]), staged.trim_end());
        session
    }

    fn assert_staged_stays(fixture: &Fixture, session: &Session, lines: &[String]) {
        assert!(session.checkout.is_dir(), "the worktree is gone: {lines:?}");
        assert_eq!(run_git(&session.checkout, &["show", ":auth.py"]), "staged", "{lines:?}");
        assert_eq!(run_git(&fixture.repo(), &["for-each-ref", SNAPSHOTS]), "", "nothing was written: {lines:?}");
        let text = lines.join("\n");
        assert!(text.contains("Only the index has the staged version of \"auth.py\""), "says why: {text}");
    }

    /// Committing the staged version, as the message says, frees the session and keeps the version.
    fn commit_frees(fixture: &Fixture, session: &Session) {
        run_git(&session.checkout, &["commit", "-qm", "the staged version"]);
        let commit = run_git(&session.checkout, &["rev-parse", "HEAD"]);
        let (lines, code) = discard_by_id(fixture, session);
        assert_eq!(code, 0, "{lines:?}");
        assert!(!session.home.exists());
        let kept = run_git(&fixture.repo(), &["for-each-ref", "--format=%(objectname)", SNAPSHOTS]);
        assert!(kept.lines().any(|kept| kept == commit), "{lines:?}");
    }

    #[test]
    fn discard_is_refused_while_only_the_index_has_a_staged_version() {
        for (name, work) in [("staged-only", None), ("staged-then-edited", Some("edited\n"))] {
            let fixture = Fixture::new(name);
            let session = session_with_staged(&fixture, "staged\n", work);
            assert_eq!(has_changes(&session), work.is_some());
            let (lines, code) = discard_by_id(&fixture, &session);
            assert_staged_stays(&fixture, &session, &lines);
            assert_eq!(code, 1, "{lines:?}");
            commit_frees(&fixture, &session);
        }
    }

    #[test]
    fn discard_refuses_a_same_size_edit_in_the_index_clock_tick() {
        let fixture = Fixture::new("same-size-staged-edit");
        let (mut session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        session.pid = u32::MAX - 1;
        session.write().unwrap();
        let checkout = &session.checkout;
        let file = checkout.join("auth.py");
        let index = run_git(checkout, &["rev-parse", "--path-format=absolute", "--git-path", "index"]);
        // Model a filesystem where the stat data matches after the edit. The original index
        // and the staged file share a timestamp, so Git must compare the contents.
        run_git(checkout, &["config", "core.trustctime", "false"]);
        let tick = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        let times = std::fs::FileTimes::new().set_modified(tick);
        std::fs::write(&file, "staged\n").unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_times(times).unwrap();
        run_git(checkout, &["add", "auth.py"]);
        std::fs::File::options().write(true).open(index).unwrap().set_times(times).unwrap();
        std::fs::write(&file, "edited\n").unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_times(times).unwrap();

        let (lines, code) = discard_by_id(&fixture, &session);
        assert_staged_stays(&fixture, &session, &lines);
        assert_eq!(code, 1, "{lines:?}");
    }

    #[test]
    fn discard_from_inside_is_refused_while_only_the_index_has_a_staged_version() {
        for (name, work) in [("inside-staged-only", None), ("inside-staged-then-edited", Some("edited\n"))] {
            let fixture = Fixture::new(name);
            let session = session_with_staged(&fixture, "staged\n", work);
            let (lines, code) = command(&fixture.home(), &session.checkout, "discard", true);
            assert_staged_stays(&fixture, &session, &lines);
            assert_eq!(code, 1, "{lines:?}");
        }
    }

    #[test]
    fn the_next_start_keeps_a_session_while_only_the_index_has_a_staged_version() {
        let fixture = Fixture::new("start-staged-only");
        let (home, repo) = (fixture.home(), fixture.repo());
        let session = session_with_staged(&fixture, "staged\n", None);
        assert!(!has_changes(&session), "the work tree alone shows no change");
        let prepared = prepare(vec!["ragon".into()], Vec::new(), &home, true, &repo).unwrap();
        assert_staged_stays(&fixture, &session, &prepared.lines);
        let (listed, _) = command(&home, &repo, "list", false);
        assert_staged_stays(&fixture, &session, &listed);
        commit_frees(&fixture, &session);
    }

    thread_local! {
        /// What a test does when this thread reaches a named point of the code above, once.
        static AT: std::cell::RefCell<Option<(&'static str, Box<dyn FnOnce()>)>> = const { std::cell::RefCell::new(None) };
    }

    pub(super) fn reached(point: &str) {
        let due = AT.with_borrow_mut(|at| at.take_if(|(wanted, _)| *wanted == point));
        if let Some((_, act)) = due {
            act();
        }
    }

    type Answer = std::rc::Rc<std::cell::RefCell<Option<Output>>>;

    /// Another git process that stages `late.py` at `point`, a file the work tree never has; its answer.
    fn stage_late_at(point: &'static str, fixture: &Fixture, session: &Session) -> Answer {
        let text = fixture.home().join("late.txt");
        std::fs::write(&text, "late\n").unwrap();
        let blob = run_git(&fixture.repo(), &["hash-object", "-w", &text.to_string_lossy()]);
        let entry = format!("100644,{blob},late.py");
        let checkout = session.checkout.clone();
        let answer = Answer::default();
        let told = answer.clone();
        let act = move || {
            let output = std::process::Command::new("git").current_dir(&checkout).args(["update-index", "--add", "--cacheinfo", &entry]).output();
            *told.borrow_mut() = Some(output.unwrap());
        };
        AT.set(Some((point, Box::new(act))));
        answer
    }

    /// What the other process staged is not lost: git refused it there, or the checkout's index still has it.
    fn assert_late_not_lost(session: &Session, answer: &Answer, case: &str) {
        let answer = answer.borrow_mut().take().unwrap_or_else(|| panic!("{case}: the point was not reached"));
        if answer.status.success() {
            let kept = session.checkout.is_dir() && run_git(&session.checkout, &["ls-files", "late.py"]) == "late.py";
            assert!(kept, "{case}: a version that was staged without an error is gone");
        } else {
            let why = String::from_utf8_lossy(&answer.stderr);
            assert!(why.contains("index.lock"), "{case}: {why}");
        }
    }

    const POINTS: [&str; 2] = ["first read", "destroy"];

    #[test]
    fn discard_loses_nothing_that_another_process_stages_meanwhile() {
        for point in POINTS {
            for first in [None, Some("staged\n")] {
                let fixture = Fixture::new("late-discard");
                let session = session_with_staged(&fixture, first.unwrap_or("def login():\n    return False\n"), first);
                let answer = stage_late_at(point, &fixture, &session);
                let (lines, code) = discard_by_id(&fixture, &session);
                assert_late_not_lost(&session, &answer, &format!("{point}, {first:?}: {lines:?}"));
                assert_eq!((code, session.home.exists()), (0, false), "{lines:?}");
            }
        }
    }

    #[test]
    fn discard_from_inside_loses_nothing_that_another_process_stages_meanwhile() {
        for point in POINTS {
            for first in [None, Some("staged\n")] {
                let fixture = Fixture::new("late-inside");
                let session = session_with_staged(&fixture, first.unwrap_or("def login():\n    return False\n"), first);
                std::fs::write(session.checkout.join("new.py"), "new\n").unwrap();
                let answer = stage_late_at(point, &fixture, &session);
                let (lines, code) = command(&fixture.home(), &session.checkout, "discard", true);
                assert_late_not_lost(&session, &answer, &format!("{point}, {first:?}: {lines:?}"));
                assert_eq!(code, 0, "{lines:?}");
                // Back at the base, and the index is free again.
                assert_eq!(run_git(&session.checkout, &["status", "--porcelain"]), "");
                std::fs::write(session.checkout.join("new.py"), "new\n").unwrap();
                run_git(&session.checkout, &["add", "new.py"]);
            }
        }
    }

    #[test]
    fn the_next_start_loses_nothing_that_another_process_stages_meanwhile() {
        for point in POINTS {
            let fixture = Fixture::new("late-start");
            let (mut session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
            session.pid = u32::MAX - 1;
            session.write().unwrap();
            let answer = stage_late_at(point, &fixture, &session);
            clean_up(&fixture.home(), &fixture.repo());
            assert_late_not_lost(&session, &answer, point);
            assert!(!session.home.exists(), "{point}");
        }
    }

    /// One process discards a finished session by id while another cleans up at its start. Each stops where
    /// it has its first lock until the other has one too, or 2 s: both must still end.
    #[test]
    fn a_discard_and_a_clean_up_of_the_same_session_both_end() {
        const PART: &str = "RAGON_TEST_WORKTREE_LOCK_PART";
        const ROOT: &str = "RAGON_TEST_WORKTREE_LOCK_ROOT";
        const ID: &str = "RAGON_TEST_WORKTREE_LOCK_SESSION";
        const PARTS: [&str; 2] = ["discard", "clean-up"];
        let has_lock = |root: &Path, part: &str| root.join(format!("{part}.has-a-lock"));
        if let Ok(part) = std::env::var(PART) {
            let root = PathBuf::from(std::env::var_os(ROOT).unwrap());
            let other = PARTS.into_iter().find(|other| *other != part).unwrap();
            let (mine, other) = (has_lock(&root, &part), has_lock(&root, other));
            AT.set(Some(("first lock", Box::new(move || {
                std::fs::write(mine, "").unwrap();
                let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while !other.exists() && std::time::Instant::now() < until {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }))));
            let (home, repo) = (root.join("home"), root.join("repo"));
            let lines = if part == "discard" {
                command(&home, &repo, &format!("discard {}", std::env::var(ID).unwrap()), false).0
            } else {
                clean_up(&home, &repo).1
            };
            std::fs::write(root.join(format!("{part}.said")), lines.join("\n")).unwrap();
            return;
        }

        for case in ["work", "staged", "nothing"] {
            let fixture = Fixture::new(&format!("two-locks-{case}"));
            let text = if case == "staged" { "staged\n" } else { "def login():\n    return False\n" };
            let session = session_with_staged(&fixture, text, None);
            if case == "work" {
                std::fs::write(session.checkout.join("auth.py"), "work\n").unwrap();
            }
            let mut children = PARTS.map(|part| {
                let child = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "worktree::tests::a_discard_and_a_clean_up_of_the_same_session_both_end", "--include-ignored"])
                    .envs([(PART, part), (ID, session.id.as_str())])
                    .env(ROOT, &fixture.root)
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap();
                (part, child)
            });
            let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
            let mut ended = PARTS.map(|_| None);
            while ended.iter().any(Option::is_none) && std::time::Instant::now() < until {
                for ((_, child), ended) in children.iter_mut().zip(&mut ended) {
                    *ended = child.try_wait().unwrap();
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            for ((_, child), ended) in children.iter_mut().zip(&ended) {
                if ended.is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            for ((part, _), ended) in children.iter().zip(&ended) {
                let locks = PARTS.map(|part| (part, has_lock(&fixture.root, part).exists()));
                let ended = ended.unwrap_or_else(|| panic!("{case}: the {part} did not end in 60 s; who had a lock: {locks:?}"));
                assert!(ended.success(), "{case}: the {part} failed: {ended}");
            }
            let said = PARTS.map(|part| std::fs::read_to_string(fixture.root.join(format!("{part}.said"))).unwrap());
            if case == "staged" {
                assert_staged_stays(&fixture, &session, &said);
                continue;
            }
            assert!(!session.home.exists(), "{case}: {said:?}");
            assert_eq!(run_git(&fixture.repo(), &["branch", "--list", &session.branch]), "", "{case}: {said:?}");
            if case == "work" {
                assert_eq!(run_git(&fixture.repo(), &["show", &format!("{SNAPSHOTS}/{}:auth.py", session.id)]), "work", "{said:?}");
            }
        }
    }

    #[test]
    fn a_discard_without_its_locks_changes_nothing() {
        for (case, inside) in [("root", false), ("root", true), ("session", false), ("session", true)] {
            let fixture = Fixture::new("no-lock");
            let session = session_with_staged(&fixture, "staged\n", Some("staged\n"));
            std::fs::write(session.checkout.join("new.py"), "new\n").unwrap();
            // A folder of that name cannot be opened as the lock.
            let lock = if case == "root" { session.home.parent().unwrap().join(".cleanup.lock") } else { session.home.join(APPLY_LOCK) };
            let _ = std::fs::remove_file(&lock);
            std::fs::create_dir(&lock).unwrap();
            let before = run_git(&session.checkout, &["status", "--porcelain"]);
            let (lines, code) = if inside {
                command(&fixture.home(), &session.checkout, "discard", true)
            } else {
                discard_by_id(&fixture, &session)
            };
            assert_eq!(code, 1, "{case}, inside {inside}: {lines:?}");
            assert!(lines[0].starts_with("Not discarded: Could not "), "{case}, inside {inside}: {lines:?}");
            assert_eq!(run_git(&session.checkout, &["status", "--porcelain"]), before, "{case}, inside {inside}");
            assert_eq!(run_git(&fixture.repo(), &["for-each-ref", SNAPSHOTS]), "", "{case}, inside {inside}");
            assert!(Session::read(&session.home).is_some(), "{case}, inside {inside}");
        }
    }

    /// Has the lock taken away as the worktree goes, and `late.py` staged right then, by the folder that
    /// holds the index: deleting that folder file by file, git may take `index.lock` before `index`.
    fn stage_once_unlocked(fixture: &Fixture, session: &Session) -> (PathBuf, Answer) {
        let admin = PathBuf::from(run_git(&session.checkout, &["rev-parse", "--absolute-git-dir"]));
        let text = fixture.home().join("late.txt");
        std::fs::write(&text, "late\n").unwrap();
        let blob = run_git(&fixture.repo(), &["hash-object", "-w", &text.to_string_lossy()]);
        let (git_dir, repo, answer) = (admin.clone(), fixture.repo(), Answer::default());
        let told = answer.clone();
        let act = move || {
            let _ = std::fs::remove_file(git_dir.join("index.lock"));
            let output = std::process::Command::new("git")
                .current_dir(&repo)
                .arg("--git-dir")
                .arg(&git_dir)
                .args(["update-index", "--add", "--cacheinfo", &format!("100644,{blob},late.py")])
                .output();
            *told.borrow_mut() = Some(output.unwrap());
        };
        AT.set(Some(("deleting", Box::new(act))));
        (admin, answer)
    }

    fn assert_no_index_outlives_its_lock(admin: &Path, answer: &Answer, case: &str) {
        let answer = answer.borrow_mut().take().unwrap_or_else(|| panic!("{case}: the point was not reached"));
        let staged = answer.status.success();
        assert!(!staged, "{case}: a version was staged without an error while the worktree was deleted, and is gone");
        assert!(!admin.exists(), "{case}");
        let left = admin.parent().and_then(Path::parent).unwrap().read_dir().unwrap().flatten().map(|entry| entry.file_name());
        let left: Vec<_> = left.filter(|name| name.to_string_lossy().starts_with("ragon-")).collect();
        assert!(left.is_empty(), "{case}: {left:?}");
    }

    #[test]
    fn a_discard_leaves_no_index_to_stage_in_once_its_lock_goes() {
        let fixture = Fixture::new("unlocked-discard");
        let session = session_with_staged(&fixture, "staged\n", Some("staged\n"));
        let (admin, answer) = stage_once_unlocked(&fixture, &session);
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_no_index_outlives_its_lock(&admin, &answer, &format!("{lines:?}"));
        assert_eq!((code, session.home.exists()), (0, false), "{lines:?}");
        assert_eq!(run_git(&fixture.repo(), &["branch", "--list", &session.branch]), "");
    }

    #[test]
    fn the_next_start_leaves_no_index_to_stage_in_once_its_lock_goes() {
        let fixture = Fixture::new("unlocked-start");
        let (mut session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        session.pid = u32::MAX - 1;
        session.write().unwrap();
        let (admin, answer) = stage_once_unlocked(&fixture, &session);
        let (_, held) = clean_up(&fixture.home(), &fixture.repo());
        assert_no_index_outlives_its_lock(&admin, &answer, &format!("{held:?}"));
        assert!(!session.home.exists(), "{held:?}");
        assert_eq!(run_git(&fixture.repo(), &["branch", "--list", &session.branch]), "");
    }

    /// The folder that holds the index cannot leave git's list in one step: nothing is deleted, and the
    /// session is still listed for the next try.
    #[cfg(unix)]
    #[test]
    fn a_worktree_whose_git_folder_cannot_be_taken_away_stays_whole() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new("admin-stays");
        let session = session_with_staged(&fixture, "staged\n", Some("staged\n"));
        let common = fixture.repo().join(".git");
        let worktrees = common.join("worktrees");
        let allow = {
            let worktrees = worktrees.clone();
            move |mode| std::fs::set_permissions(&worktrees, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        let deny = allow.clone();
        AT.set(Some(("destroy", Box::new(move || deny(0o555)))));
        let (lines, code) = discard_by_id(&fixture, &session);
        allow(0o755);
        assert_eq!(code, 1, "{lines:?}");
        assert!(lines[0].starts_with("Not discarded: "), "{lines:?}");
        assert_eq!(std::fs::read_to_string(session.checkout.join("auth.py")).unwrap(), "staged\n", "{lines:?}");
        assert_eq!(run_git(&session.checkout, &["show", ":auth.py"]), "staged", "{lines:?}");
        let (listed, _) = command(&fixture.home(), &fixture.repo(), "list", false);
        assert!(listed.join("\n").contains(&session.id), "{listed:?}");
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!((code, session.home.exists()), (0, false), "{lines:?}");
    }

    /// A session with a commit of its own and edits on top, and what a failed reset must leave as it is.
    fn session_with_work(fixture: &Fixture) -> (Session, impl Fn() -> [String; 5]) {
        let (session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        let checkout = session.checkout.clone();
        std::fs::write(checkout.join("auth.py"), "committed\n").unwrap();
        run_git(&checkout, &["commit", "-qam", "own work"]);
        std::fs::write(checkout.join("auth.py"), "edited\n").unwrap();
        std::fs::write(checkout.join("new.py"), "new\n").unwrap();
        let state = move || {
            [
                run_git(&checkout, &["rev-parse", "HEAD"]),
                run_git(&checkout, &["symbolic-ref", "HEAD"]),
                run_git(&checkout, &["status", "--porcelain"]),
                std::fs::read_to_string(checkout.join("auth.py")).unwrap(),
                std::fs::read_to_string(checkout.join("new.py")).unwrap_or_default(),
            ]
        };
        (session, state)
    }

    /// The answer names every ref made for the state, and the next discard goes through.
    fn assert_reset_failed_and_can_be_retried(fixture: &Fixture, session: &Session, lines: &[String]) {
        let text = lines.join("\n");
        assert!(lines[0].starts_with("Could not reset"), "{text}");
        let refs = run_git(&fixture.repo(), &["for-each-ref", "--format=%(refname)", SNAPSHOTS]);
        assert_eq!(refs.lines().count(), 2, "the files and the commit are kept: {refs}");
        for name in refs.lines() {
            assert!(text.contains(name), "{name} is not named: {text}");
        }
        let (lines, code) = command(&fixture.home(), &session.checkout, "discard", true);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(run_git(&session.checkout, &["rev-parse", "HEAD"]), session.base);
        assert_eq!(run_git(&session.checkout, &["status", "--porcelain"]), "");
    }

    /// The new index cannot be put in place: nothing else has moved to the base either.
    #[test]
    fn a_discard_from_inside_changes_nothing_when_the_index_cannot_be_replaced() {
        let fixture = Fixture::new("index-not-replaced");
        let (session, state) = session_with_work(&fixture);
        let before = state();
        let index = PathBuf::from(run_git(&session.checkout, &["rev-parse", "--absolute-git-dir"])).join("index");
        let aside = index.with_file_name("index.aside");
        let (from, to) = (index.clone(), aside.clone());
        let act = move || {
            std::fs::rename(&from, &to).unwrap();
            // No file can take the place of a folder that holds something.
            std::fs::create_dir_all(from.join("in the way")).unwrap();
        };
        AT.set(Some(("install", Box::new(act))));
        let (lines, code) = command(&fixture.home(), &session.checkout, "discard", true);
        std::fs::remove_dir_all(&index).unwrap();
        std::fs::rename(&aside, &index).unwrap();
        assert_eq!(code, 1, "{lines:?}");
        assert_eq!(state(), before, "{lines:?}");
        assert_reset_failed_and_can_be_retried(&fixture, &session, &lines);
    }

    /// Git cannot move HEAD, after the index was put in place: the old index is back.
    #[test]
    fn a_discard_from_inside_puts_the_index_back_when_head_cannot_move() {
        let fixture = Fixture::new("head-not-moved");
        let (session, state) = session_with_work(&fixture);
        run_git(&session.checkout, &["add", "new.py"]);
        let before = state();
        let admin = PathBuf::from(run_git(&session.checkout, &["rev-parse", "--absolute-git-dir"]));
        let staged = run_git(&session.checkout, &["ls-files", "-s"]);
        std::fs::write(admin.join("HEAD.lock"), "").unwrap();
        let (lines, code) = command(&fixture.home(), &session.checkout, "discard", true);
        std::fs::remove_file(admin.join("HEAD.lock")).unwrap();
        assert_eq!(code, 1, "{lines:?}");
        assert_eq!(state(), before, "{lines:?}");
        assert_eq!(run_git(&session.checkout, &["ls-files", "-s"]), staged, "{lines:?}");
        let left = admin.read_dir().unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned());
        assert_eq!(left.filter(|name| name.starts_with(INDEX_LOCK) || name == "index.lock").count(), 0);
        assert_reset_failed_and_can_be_retried(&fixture, &session, &lines);
    }

    /// Git cannot move the branch, with the files at the base already: the next discard is not refused for
    /// what was staged, and the work is in the refs that the answer names.
    #[test]
    fn a_discard_from_inside_can_be_repeated_when_the_branch_cannot_move() {
        let fixture = Fixture::new("branch-not-moved");
        let (session, state) = session_with_work(&fixture);
        run_git(&session.checkout, &["add", "new.py"]);
        let tip = state()[0].clone();
        let lock = fixture.repo().join(".git/refs/heads").join(format!("{}.lock", session.branch));
        std::fs::write(&lock, "").unwrap();
        let (lines, code) = command(&fixture.home(), &session.checkout, "discard", true);
        std::fs::remove_file(lock).unwrap();
        assert_eq!(code, 1, "{lines:?}");
        assert_eq!(run_git(&fixture.repo(), &["rev-parse", &session.branch]), tip, "{lines:?}");
        assert_reset_failed_and_can_be_retried(&fixture, &session, &lines);
    }

    /// Another process's lock stays and is named; one that a killed Ragon left does not hold the session.
    #[test]
    fn a_held_index_keeps_the_session_and_a_dead_ragons_lock_does_not() {
        for in_session in [false, true] {
            let fixture = Fixture::new("held-index");
            let (home, repo) = (fixture.home(), fixture.repo());
            let session = session_with_staged(&fixture, "staged\n", Some("staged\n"));
            let lock = PathBuf::from(run_git(&session.checkout, &["rev-parse", "--absolute-git-dir"])).join("index.lock");
            let discard = || command(&home, if in_session { &session.checkout } else { &repo }, &format!("discard {}", session.id), in_session);
            for text in ["", &format!("{INDEX_LOCK}{}-1", std::process::id())] {
                std::fs::write(&lock, text).unwrap();
                let (lines, code) = discard();
                assert_eq!(code, 1, "{lines:?}");
                assert!(lines.join("\n").contains("index.lock"), "{lines:?}");
                assert_eq!(std::fs::read_to_string(&lock).unwrap(), text);
                assert_eq!(run_git(&session.checkout, &["show", ":auth.py"]), "staged");
                assert_eq!(run_git(&repo, &["for-each-ref", SNAPSHOTS]), "");
            }
            std::fs::write(&lock, format!("{INDEX_LOCK}{}-1", u32::MAX - 1)).unwrap();
            let (lines, code) = discard();
            assert_eq!(code, 0, "{lines:?}");
            assert!(!lock.exists());
        }
        // The clean-up at a start, of a session without a change.
        let fixture = Fixture::new("held-index-start");
        let (mut session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        session.pid = u32::MAX - 1;
        session.write().unwrap();
        let lock = PathBuf::from(run_git(&session.checkout, &["rev-parse", "--absolute-git-dir"])).join("index.lock");
        std::fs::write(&lock, "").unwrap();
        let (_, held) = clean_up(&fixture.home(), &fixture.repo());
        assert!(held.join("\n").contains("index.lock") && session.checkout.is_dir(), "{held:?}");
        std::fs::remove_file(&lock).unwrap();
        clean_up(&fixture.home(), &fixture.repo());
        assert!(!session.home.exists());
    }

    /// A staged version that the work tree or a commit has too is kept by the discard itself.
    #[test]
    fn discard_goes_on_when_the_staged_version_is_kept_elsewhere() {
        let fixture = Fixture::new("staged-and-kept");
        let session = session_with_staged(&fixture, "staged\n", Some("staged\n"));
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(run_git(&fixture.repo(), &["show", &format!("{SNAPSHOTS}/{}:auth.py", session.id)]), "staged");

        // Committed, then edited further without staging.
        let session = session_with_staged(&fixture, "staged\n", Some("edited\n"));
        run_git(&session.checkout, &["commit", "-qm", "the staged version"]);
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(code, 0, "{lines:?}");
        assert!(!session.home.exists());
    }

    /// A session whose only work is a draft in the folder of a submodule that was never checked out,
    /// under a name that is not UTF-8. Linux only: the file systems of macOS and Windows have no such name.
    #[cfg(target_os = "linux")]
    fn draft_under_a_name_that_is_not_utf8(fixture: &Fixture) -> (Session, PathBuf) {
        use std::os::unix::ffi::OsStrExt;
        let repo = fixture.repo();
        let mut link = format!("160000 {}\t", run_git(&repo, &["rev-parse", "HEAD"])).into_bytes();
        link.extend_from_slice(b"sub\xff\n");
        assert!(git_with_input(&repo, &["update-index", "--add", "--index-info"], &link).unwrap().status.success());
        run_git(&repo, &["commit", "-qm", "a submodule whose name is not UTF-8"]);
        let (mut session, _, _) = create(&fixture.home(), &repo).unwrap();
        session.pid = u32::MAX - 1;
        session.write().unwrap();
        let folder = session.checkout.join(std::ffi::OsStr::from_bytes(b"sub\xff"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("draft.rs"), "draft\n").unwrap();
        (session, folder.join("draft.rs"))
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn discard_is_refused_while_a_submodule_folder_whose_name_is_not_utf8_has_a_draft() {
        let fixture = Fixture::new("bytes-discard");
        let (session, draft) = draft_under_a_name_that_is_not_utf8(&fixture);
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(std::fs::read_to_string(&draft).unwrap_or_default(), "draft\n", "{lines:?}");
        assert_eq!(code, 1, "{lines:?}");
        // The name is written so that it can be told from another.
        assert!(lines.iter().any(|line| line.contains(r"sub\xFF")), "{lines:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_next_start_keeps_a_session_with_a_draft_in_a_submodule_folder_whose_name_is_not_utf8() {
        let fixture = Fixture::new("bytes-start");
        let (_, draft) = draft_under_a_name_that_is_not_utf8(&fixture);
        assert_eq!(prune(&fixture.home(), &fixture.repo()), 1);
        assert_eq!(std::fs::read_to_string(&draft).unwrap_or_default(), "draft\n");
    }

    /// Two sessions whose folders are gone: the first one's submodule has a commit that only its git
    /// data holds, the second one has nothing. Answers both, that git data and the commit.
    fn two_sessions_without_folders(fixture: &Fixture) -> (Session, Session, PathBuf, String) {
        let session = session_with_submodule(fixture);
        let sub = check_out_submodule(&session);
        let commit = commit_work(&sub);
        let git_data = PathBuf::from(run_git(&sub, &["rev-parse", "--absolute-git-dir"]));
        let (mut empty, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        empty.pid = u32::MAX - 1;
        empty.write().unwrap();
        for gone in [&session, &empty] {
            std::fs::remove_dir_all(&gone.checkout).unwrap();
        }
        (session, empty, git_data, commit)
    }

    /// The commit a clone of a submodule's git data has, and that its file is there.
    fn commit_in(fixture: &Fixture, git_data: &Path) -> String {
        let clone = fixture.root.join(format!("clone-{:x}", rand::random::<u32>()));
        // The bytes of the commit, whatever line ends the machine's Git writes (CRLF on Windows).
        run_git(&fixture.root, &["clone", "-q", "-c", "core.autocrlf=false", &git_data.to_string_lossy(), &clone.to_string_lossy()]);
        assert_eq!(std::fs::read_to_string(clone.join("work.rs")).unwrap_or_default(), "work\n");
        run_git(&clone, &["rev-parse", "HEAD"])
    }

    fn branch_of(fixture: &Fixture, session: &Session) -> String {
        run_git(&fixture.repo(), &["for-each-ref", "--format=%(refname:short)", &format!("refs/heads/{}", session.branch)])
    }

    #[test]
    fn discard_is_refused_while_the_folder_is_gone_and_the_git_data_has_a_submodule_commit() {
        let fixture = Fixture::new("gone-discard");
        let (session, _, git_data, commit) = two_sessions_without_folders(&fixture);
        let (lines, code) = discard_by_id(&fixture, &session);
        assert!(git_data.is_dir(), "the commit is gone: {lines:?}");
        assert_eq!(code, 1, "{lines:?}");
        assert_eq!(commit_in(&fixture, &git_data), commit);
        assert_eq!(branch_of(&fixture, &session), session.branch);
        assert!(session.home.join(RECORD).is_file());
    }

    /// Git's own clean-up is for the whole repository: it would take the other session's data along.
    #[test]
    fn discarding_a_session_whose_folder_is_gone_leaves_the_git_data_of_another() {
        let fixture = Fixture::new("gone-other");
        let (_, empty, git_data, commit) = two_sessions_without_folders(&fixture);
        let (lines, code) = discard_by_id(&fixture, &empty);
        assert_eq!(code, 0, "{lines:?}");
        assert!(!empty.home.exists());
        assert_eq!(branch_of(&fixture, &empty), "");
        assert!(git_data.is_dir(), "the other session's commit is gone: {lines:?}");
        assert_eq!(commit_in(&fixture, &git_data), commit);
    }

    #[test]
    fn the_next_start_keeps_a_session_whose_folder_is_gone_while_its_git_data_has_a_submodule_commit() {
        let fixture = Fixture::new("gone-start");
        let (session, empty, git_data, commit) = two_sessions_without_folders(&fixture);
        let kept = prune(&fixture.home(), &fixture.repo());
        assert!(git_data.is_dir(), "the commit is gone");
        assert_eq!(kept, 1);
        assert_eq!(commit_in(&fixture, &git_data), commit);
        assert_eq!(branch_of(&fixture, &session), session.branch);
        assert!(session.home.join(RECORD).is_file());
        // The empty one goes, with its branch.
        assert!(!empty.home.exists());
        assert_eq!(branch_of(&fixture, &empty), "");
    }

    /// The names of a bare repository's parts, as ordinary files and as folders of build output.
    fn write_ordinary_names(session: &Session) {
        for file in ["notes/objects", "notes/refs", "notes/HEAD", "game/objects/ab/tree.o", "game/refs/index.txt", "game/HEAD"] {
            let file = session.checkout.join("build").join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "ordinary\n").unwrap();
        }
    }

    #[test]
    fn discard_removes_a_session_with_ordinary_files_named_like_a_repositorys_parts() {
        let fixture = Fixture::new("names-discard");
        let session = session_with_submodule(&fixture);
        write_ordinary_names(&session);
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(code, 0, "{lines:?}");
        assert!(!session.home.exists());
    }

    #[test]
    fn the_next_start_removes_a_session_with_ordinary_files_named_like_a_repositorys_parts() {
        let fixture = Fixture::new("names-start");
        let session = session_with_submodule(&fixture);
        write_ordinary_names(&session);
        assert_eq!(prune(&fixture.home(), &fixture.repo()), 0);
        assert!(!session.home.exists());
    }

    /// A bare repository in an ignored folder that has lost `lost`; its commit is nowhere else.
    fn damaged_store(session: &Session, lost: &[&str]) -> (PathBuf, String) {
        let work = session.home.join("work");
        let commit = init_with_commit(&work);
        let store = session.checkout.join("build/store");
        run_git(&session.home, &["clone", "-q", "--bare", "--no-hardlinks", &work.to_string_lossy(), &store.to_string_lossy()]);
        run_git(&store, &["pack-refs", "--all"]);
        std::fs::remove_dir_all(&work).unwrap();
        for name in lost {
            let part = store.join(name);
            if part.is_dir() { std::fs::remove_dir_all(part).unwrap() } else { std::fs::remove_file(part).unwrap() }
        }
        (store, commit)
    }

    /// Puts back what git needs to open the store, and reads the commit of its branch.
    fn commit_of_damaged(store: &Path) -> String {
        std::fs::create_dir_all(store.join("refs")).unwrap();
        std::fs::write(store.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(run_git(store, &["show", "main:work.rs"]), "work");
        run_git(store, &["rev-parse", "main"])
    }

    fn discard_keeps_damaged(name: &str, lost: &[&str]) {
        let fixture = Fixture::new(name);
        let session = session_with_submodule(&fixture);
        let (store, commit) = damaged_store(&session, lost);
        assert_discard_refused(&fixture, &session, "build/store");
        assert_eq!(commit_of_damaged(&store), commit);
    }

    fn next_start_keeps_damaged(name: &str, lost: &[&str]) {
        let fixture = Fixture::new(name);
        let session = session_with_submodule(&fixture);
        let (store, commit) = damaged_store(&session, lost);
        let kept = prune(&fixture.home(), &fixture.repo());
        assert!(store.is_dir(), "the store is gone");
        assert_eq!(kept, 1);
        assert_eq!(commit_of_damaged(&store), commit);
    }

    #[test]
    fn discard_is_refused_while_a_store_without_head_and_refs_has_a_commit() {
        discard_keeps_damaged("store-discard", &["HEAD", "refs"]);
    }

    #[test]
    fn the_next_start_keeps_a_session_with_a_store_without_head_and_refs() {
        next_start_keeps_damaged("store-start", &["HEAD", "refs"]);
    }

    #[test]
    fn discard_is_refused_while_a_repository_without_head_has_a_commit() {
        discard_keeps_damaged("headless-discard", &["HEAD"]);
    }

    #[test]
    fn the_next_start_keeps_a_session_with_a_repository_without_head() {
        next_start_keeps_damaged("headless-start", &["HEAD"]);
    }

    /// The message names the session and `places`; doing what it says frees the session.
    fn follow_the_steps(fixture: &Fixture, session: &Session, lines: &[String], places: &[&Path]) {
        let text = lines.join("\n").replace('\\', "/");
        assert!(text.contains(&format!("ession {}", session.id)), "names the session: {text}");
        assert!(text.contains("is a git repository of its own"), "says why: {text}");
        assert!(text.contains(&format!("ragon worktree discard {}", session.id)), "says what to do last: {text}");
        for (index, place) in places.iter().enumerate() {
            let named = place.to_string_lossy().replace('\\', "/");
            assert!(lines.iter().any(|line| line.replace('\\', "/").split_whitespace().next() == Some(named.as_str())), "names {named}: {text}");
            std::fs::rename(place, fixture.root.join(format!("moved-{index}"))).unwrap();
        }
        let (lines, code) = discard_by_id(fixture, session);
        assert_eq!(code, 0, "after the steps: {lines:?}");
        assert!(!session.home.exists());
        assert_eq!(branch_of(fixture, session), "");
    }

    #[test]
    fn the_refusal_names_the_folder_and_the_git_data_of_a_submodule_and_its_steps_free_the_session() {
        let fixture = Fixture::new("steps-submodule");
        let session = session_with_submodule(&fixture);
        let sub = check_out_submodule(&session);
        let commit = commit_work(&sub);
        let git_data = PathBuf::from(run_git(&sub, &["rev-parse", "--absolute-git-dir"]));
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(code, 1, "{lines:?}");
        // Only a clone reads the commit from there once the folder is moved.
        assert!(lines.iter().any(|line| line.contains("git clone")), "{lines:?}");
        follow_the_steps(&fixture, &session, &lines, &[&sub, &git_data]);
        assert_eq!(commit_in(&fixture, &fixture.root.join("moved-1")), commit);
    }

    #[test]
    fn the_refusal_for_a_session_without_its_folder_names_the_git_data_and_its_steps_free_the_session() {
        let fixture = Fixture::new("steps-gone");
        let (session, _, git_data, commit) = two_sessions_without_folders(&fixture);
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(code, 1, "{lines:?}");
        follow_the_steps(&fixture, &session, &lines, &[&git_data]);
        assert_eq!(commit_in(&fixture, &fixture.root.join("moved-0")), commit);
    }

    /// Nothing is left to apply in such a session, so a notice about changes would lead nowhere.
    #[test]
    fn the_start_notice_and_the_list_say_why_a_session_is_kept_and_how_to_free_it() {
        let fixture = Fixture::new("steps-start");
        let (home, repo) = (fixture.home(), fixture.repo());
        let session = session_with_submodule(&fixture);
        let lib = session.checkout.join("build/lib");
        init_with_commit(&lib);
        let (listed, _) = command(&home, &repo, "list", false);
        assert!(listed.iter().any(|line| line.contains("build/lib is a git repository of its own")), "{listed:?}");
        assert!(!listed.iter().any(|line| line.ends_with("discard <id> removes it.")), "{listed:?}");
        let prepared = prepare(vec!["ragon".into()], Vec::new(), &home, true, &repo).unwrap();
        assert!(!prepared.lines.iter().any(|line| line.contains("changes not applied")), "{:?}", prepared.lines);
        follow_the_steps(&fixture, &session, &prepared.lines, &[&lib]);
    }

    #[test]
    fn discard_from_inside_does_not_promise_to_remove_a_session_that_the_next_start_keeps() {
        let fixture = Fixture::new("steps-inside");
        let session = session_with_submodule(&fixture);
        let lib = session.checkout.join("build/lib");
        init_with_commit(&lib);
        let (lines, code) = command(&fixture.home(), &session.checkout, "discard", true);
        assert_eq!(code, 0, "{lines:?}");
        assert!(lines[0].starts_with("Discarded:"), "{lines:?}");
        assert!(!lines.iter().any(|line| line.contains("are removed")), "{lines:?}");
        assert_eq!(prune(&fixture.home(), &fixture.repo()), 1);
        follow_the_steps(&fixture, &session, &lines, &[&lib]);
    }

    /// Moves a session's checkout to a sibling inside the session's folder, as a rename in a file
    /// manager does, with an uncommitted `draft.rs` in `folder` of it. Answers the draft's new path.
    fn rename_with_draft(session: &Session, folder: &str) -> PathBuf {
        std::fs::write(session.checkout.join(folder).join("draft.rs"), "draft\n").unwrap();
        let renamed = session.home.join("renamed");
        std::fs::rename(&session.checkout, &renamed).unwrap();
        renamed.join(folder).join("draft.rs")
    }

    /// The draft is as it was, and a line names the folder that stays and what is in it.
    fn assert_draft_stays(session: &Session, draft: &Path, lines: &[String]) {
        assert_eq!(std::fs::read_to_string(draft).unwrap_or_default(), "draft\n", "the draft is gone: {lines:?}");
        let home = session.home.to_string_lossy();
        assert!(lines.iter().any(|line| line.contains(&format!("{home} stays")) && line.contains("renamed")), "names the folder: {lines:?}");
        assert!(!session.home.join(RECORD).exists(), "what the session made goes: {lines:?}");
    }

    /// Moves every place the lines name out of the session, as they say.
    fn move_named_places(fixture: &Fixture, lines: &[String]) {
        let places: Vec<PathBuf> = lines
            .iter()
            .filter_map(|line| line.strip_prefix("  "))
            .map(|line| PathBuf::from(line.split("  (").next().unwrap_or_default()))
            .collect();
        assert!(!places.is_empty(), "{lines:?}");
        for (index, place) in places.iter().enumerate() {
            std::fs::rename(place, fixture.root.join(format!("moved-{index}"))).unwrap();
        }
    }

    #[test]
    fn discard_keeps_the_draft_in_a_submodule_of_a_checkout_renamed_inside_the_session_folder() {
        let fixture = Fixture::new("renamed-discard");
        let session = session_with_submodule(&fixture);
        let commit = commit_work(&check_out_submodule(&session));
        let draft = rename_with_draft(&session, "sub_module");
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(code, 1, "{lines:?}");
        move_named_places(&fixture, &lines);
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_draft_stays(&session, &draft, &lines);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(commit_in(&fixture, &fixture.root.join("moved-0")), commit);
    }

    #[test]
    fn the_next_start_keeps_the_draft_in_a_submodule_of_a_checkout_renamed_inside_the_session_folder() {
        let fixture = Fixture::new("renamed-start");
        let session = session_with_submodule(&fixture);
        let commit = commit_work(&check_out_submodule(&session));
        let draft = rename_with_draft(&session, "sub_module");
        let start = || prepare(vec!["ragon".into()], Vec::new(), &fixture.home(), true, &fixture.repo()).unwrap().lines;
        move_named_places(&fixture, &start());
        assert_draft_stays(&session, &draft, &start());
        assert_eq!(commit_in(&fixture, &fixture.root.join("moved-0")), commit);
    }

    #[test]
    fn discard_keeps_a_checkout_renamed_inside_the_session_folder() {
        let fixture = Fixture::new("renamed-plain-discard");
        let (mut session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        session.pid = u32::MAX - 1;
        session.write().unwrap();
        let draft = rename_with_draft(&session, "sub");
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_draft_stays(&session, &draft, &lines);
        assert_eq!(code, 0, "{lines:?}");
    }

    /// Said at a start in any repository: without its record the session is not listed again.
    #[test]
    fn the_next_start_keeps_a_checkout_renamed_inside_the_session_folder() {
        let fixture = Fixture::new("renamed-plain-start");
        let (mut session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        session.pid = u32::MAX - 1;
        session.write().unwrap();
        let draft = rename_with_draft(&session, "sub");
        let other = other_repository(&fixture, "other");
        let prepared = prepare(vec!["ragon".into()], Vec::new(), &fixture.home(), true, &other).unwrap();
        assert_draft_stays(&session, &draft, &prepared.lines);
    }

    /// A finished session with a commit of its own, its folder still there. Answers it and the commit.
    fn session_with_a_commit(fixture: &Fixture) -> (Session, String) {
        let (mut session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        session.pid = u32::MAX - 1;
        session.write().unwrap();
        let commit = commit_work(&session.checkout);
        (session, commit)
    }

    /// The refs that have a commit: git still finds one that no ref has, until it cleans up.
    fn refs_with(fixture: &Fixture, commit: &str) -> Vec<String> {
        let refs = run_git(&fixture.repo(), &["for-each-ref", "--format=%(refname)", "--contains", commit]);
        refs.lines().map(str::to_string).collect()
    }

    #[test]
    fn prune_keeps_commits_when_the_session_tree_matches_its_base() {
        let fixture = Fixture::new("prune-cancelling-commits");
        let (session, _) = session_with_a_commit(&fixture);
        run_git(&session.checkout, &["revert", "--no-edit", "HEAD"]);
        let tip = run_git(&session.checkout, &["rev-parse", "HEAD"]);
        assert_ne!(tip, session.base);
        let base_tree = run_git(&fixture.repo(), &["rev-parse", "HEAD^{tree}"]);
        assert_eq!(current_tree(&session.checkout).expect("session tree"), base_tree);

        next_start(&fixture);

        assert!(!refs_with(&fixture, &tip).is_empty(), "session commits lost their last named ref");
    }

    #[test]
    fn discard_keeps_the_single_commits_of_a_session_whose_folder_is_there() {
        let fixture = Fixture::new("discard-commits");
        let (session, commit) = session_with_a_commit(&fixture);
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(code, 0, "{lines:?}");
        assert!(!refs_with(&fixture, &commit).is_empty(), "the discard dropped the session's commit: {lines:?}");
    }

    #[test]
    fn discard_from_inside_leaves_another_branch_where_it_is() {
        let fixture = Fixture::new("discard-other-branch");
        let (session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        run_git(&session.checkout, &["checkout", "-q", "-b", "mine"]);
        let commit = commit_work(&session.checkout);
        let (lines, code) = discard(&session, true);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(run_git(&fixture.repo(), &["rev-parse", "mine"]), commit, "the discard moved another branch: {lines:?}");
    }

    #[test]
    fn a_second_discard_leaves_the_first_snapshot() {
        let fixture = Fixture::new("discard-twice");
        let (session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        std::fs::write(session.checkout.join("first.txt"), "first\n").unwrap();
        assert_eq!(discard(&session, true).1, 0);
        let first = run_git(&fixture.repo(), &["rev-parse", &snapshot_of(&session)]);
        std::fs::write(session.checkout.join("second.txt"), "second\n").unwrap();
        let (lines, code) = discard(&session, true);
        assert_eq!(code, 0, "{lines:?}");
        assert!(!refs_with(&fixture, &first).is_empty(), "the second discard overwrote the first snapshot: {lines:?}");
    }

    /// The recorded tree is named by a ref of the source's own worktree, so that Git reads it where
    /// the changes are applied and fails to read it in the session: the second read of an apply that
    /// finds nothing new fails, as when the folder vanishes between the two.
    #[test]
    fn an_apply_whose_second_read_fails_does_not_count_the_commits_as_applied() {
        let fixture = Fixture::new("apply-unread");
        let (mut session, commit) = session_with_a_commit(&fixture);
        run_git(&fixture.repo(), &["update-ref", "refs/worktree/applied", &commit]);
        session.applied = Some("refs/worktree/applied".to_string());
        session.write().unwrap();
        let record = session.home.join(RECORD);
        let (lines, code) = apply_session(session, &fixture.repo());
        assert_eq!(code, 0, "{lines:?}");
        let written: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(record).unwrap()).unwrap();
        assert!(written["applied_commit"].is_null(), "a commit that was not applied is recorded as applied: {written}");
    }

    #[test]
    fn the_next_start_removes_a_session_whose_folder_is_there_and_whose_commits_were_applied() {
        let fixture = Fixture::new("there-applied");
        let (session, commit) = session_with_a_commit(&fixture);
        let (home, branch) = (session.home.clone(), format!("refs/heads/{}", session.branch));
        apply_by_id(&fixture, &session);
        let lines = next_start(&fixture);
        assert!(!home.exists() && !refs_with(&fixture, &commit).contains(&branch), "{lines:?}");
    }

    #[test]
    fn the_next_start_removes_a_session_whose_folder_is_there_and_whose_commits_were_merged() {
        let fixture = Fixture::new("there-merged");
        let (session, commit) = session_with_a_commit(&fixture);
        run_git(&session.checkout, &["revert", "--no-edit", "HEAD"]);
        run_git(&fixture.repo(), &["merge", "-q", "--ff-only", &session.branch]);
        let lines = next_start(&fixture);
        assert!(!session.home.exists(), "{lines:?}");
        assert!(!refs_with(&fixture, &commit).is_empty());
    }

    fn snapshot_of(session: &Session) -> String {
        format!("{SNAPSHOTS}/{}", session.id)
    }

    /// What the next start says.
    fn next_start(fixture: &Fixture) -> Vec<String> {
        prepare(vec!["ragon".into()], Vec::new(), &fixture.home(), true, &fixture.repo()).unwrap().lines
    }

    fn assert_start_keeps_the_commit(fixture: &Fixture, session: &Session, commit: &str) {
        let lines = next_start(fixture);
        assert_eq!(refs_with(fixture, commit), [format!("refs/heads/{}", session.branch)], "{lines:?}");
        assert!(session.home.join(RECORD).is_file());
        assert!(lines[0].starts_with(&format!("Worktree session {} is kept: ", session.id)), "{lines:?}");
        // The notice leads out: its last step frees the session and still keeps the commit.
        let discard = format!("ragon worktree discard {}", session.id);
        assert!(lines.last().unwrap().contains(&discard), "{lines:?}");
        assert!(lines.last().unwrap().contains(&snapshot_of(session)), "{lines:?}");
        let (lines, code) = discard_by_id(fixture, session);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(refs_with(fixture, commit), [snapshot_of(session)]);
        assert!(!session.home.exists());
        assert_eq!(next_start(fixture), Vec::<String>::new());
    }

    #[test]
    fn the_next_start_keeps_the_commits_of_a_session_whose_folder_was_deleted() {
        let fixture = Fixture::new("commits-deleted");
        let (session, commit) = session_with_a_commit(&fixture);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        assert_start_keeps_the_commit(&fixture, &session, &commit);
    }

    #[test]
    fn the_next_start_keeps_the_commits_of_a_session_whose_folder_was_moved() {
        let fixture = Fixture::new("commits-moved");
        let (session, commit) = session_with_a_commit(&fixture);
        let moved = fixture.root.join("moved");
        std::fs::rename(&session.checkout, &moved).unwrap();
        let lines = next_start(&fixture);
        assert_eq!(refs_with(&fixture, &commit), [format!("refs/heads/{}", session.branch)], "{lines:?}");
        assert!(lines.iter().any(|line| line.contains("move it back") && line.contains(&*session.checkout.to_string_lossy())), "{lines:?}");
        // Moved back, it is a session as before.
        std::fs::rename(&moved, &session.checkout).unwrap();
        assert_eq!(run_git(&session.checkout, &["status", "--porcelain"]), "");
        assert_eq!(next_start(&fixture), ["1 earlier worktree session of this repository has changes not applied: ragon worktree list."]);
        std::fs::rename(&session.checkout, &moved).unwrap();
        assert_start_keeps_the_commit(&fixture, &session, &commit);
    }

    /// Git's own clean-up may have dropped the git data of the missing folder before.
    #[test]
    fn discard_keeps_the_commits_of_a_session_whose_folder_is_gone_and_says_where() {
        let fixture = Fixture::new("commits-discard");
        let (session, commit) = session_with_a_commit(&fixture);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        run_git(&fixture.repo(), &["worktree", "prune"]);
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(refs_with(&fixture, &commit), [snapshot_of(&session)], "{lines:?}");
        assert_eq!(run_git(&fixture.repo(), &["rev-parse", &snapshot_of(&session)]), commit);
        assert!(lines[0].starts_with(&format!("Discarded session {}", session.id)), "{lines:?}");
        assert!(lines[1..].iter().any(|line| line.contains(&snapshot_of(&session))), "{lines:?}");
        assert!(!session.home.exists());
    }

    #[test]
    fn a_discard_that_cannot_keep_the_commits_of_a_session_without_its_folder_removes_nothing() {
        let fixture = Fixture::new("commits-no-snapshot");
        let (session, commit) = session_with_a_commit(&fixture);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        // A ref with the name of the folder of the snapshots: git cannot make one below it.
        run_git(&fixture.repo(), &["update-ref", SNAPSHOTS, "HEAD"]);
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(refs_with(&fixture, &commit), [format!("refs/heads/{}", session.branch)], "{lines:?}");
        assert_eq!(code, 1, "{lines:?}");
        assert!(lines[0].starts_with("Not discarded: "), "{lines:?}");
        assert!(session.home.join(RECORD).is_file());
    }

    #[test]
    fn a_discard_without_the_folder_leaves_an_earlier_snapshot_of_the_session() {
        let fixture = Fixture::new("commits-second-snapshot");
        let (home, repo) = (fixture.home(), fixture.repo());
        let (session, _) = session_with_a_commit(&fixture);
        let (lines, code) = command(&home, &session.checkout, "discard", true);
        assert_eq!(code, 0, "{lines:?}");
        let earlier = run_git(&repo, &["rev-parse", &snapshot_of(&session)]);
        std::fs::write(session.checkout.join("second.rs"), "second\n").unwrap();
        let commit = commit_work(&session.checkout);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(code, 0, "{lines:?}");
        assert_eq!(run_git(&repo, &["rev-parse", &snapshot_of(&session)]), earlier);
        let kept = refs_with(&fixture, &commit);
        assert_eq!(kept.len(), 1, "{lines:?}");
        assert!(kept[0].starts_with(SNAPSHOTS) && lines.iter().any(|line| line.contains(&kept[0])), "{kept:?} {lines:?}");
    }

    /// The worktree's git data is all that names such a commit, as in the middle of a rebase.
    #[test]
    fn a_commit_outside_the_branch_of_a_session_whose_folder_is_gone_is_kept_too() {
        let fixture = Fixture::new("commits-detached");
        let (session, on_branch) = session_with_a_commit(&fixture);
        run_git(&session.checkout, &["checkout", "-q", "--detach", &session.base]);
        std::fs::write(session.checkout.join("detached.rs"), "detached\n").unwrap();
        let detached = commit_work(&session.checkout);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        let lines = next_start(&fixture);
        let listed = run_git(&fixture.repo(), &["worktree", "list", "--porcelain"]);
        assert!(listed.contains(&detached), "{lines:?} {listed}");
        assert!(lines.iter().any(|line| line.contains(short(&detached))), "{lines:?}");
        let (lines, code) = discard_by_id(&fixture, &session);
        assert_eq!(code, 0, "{lines:?}");
        for commit in [&on_branch, &detached] {
            let kept = refs_with(&fixture, commit);
            assert_eq!(kept.len(), 1, "{lines:?}");
            assert!(kept[0].starts_with(SNAPSHOTS) && lines.iter().any(|line| line.contains(&kept[0])), "{kept:?} {lines:?}");
        }
    }

    #[test]
    fn commits_after_the_last_apply_keep_a_session_whose_folder_is_gone() {
        let fixture = Fixture::new("commits-after-apply");
        let (session, _) = session_with_a_commit(&fixture);
        let (lines, code) = command(&fixture.home(), &fixture.repo(), &format!("apply {}", session.id), false);
        assert_eq!(code, 0, "{lines:?}");
        std::fs::write(session.checkout.join("later.rs"), "later\n").unwrap();
        let later = commit_work(&session.checkout);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        assert_start_keeps_the_commit(&fixture, &session, &later);
    }

    /// The files are those of the base again, but the commits are in no other branch.
    #[test]
    fn commits_that_undo_each_other_keep_a_session_whose_folder_is_gone() {
        let fixture = Fixture::new("commits-undone");
        let (session, _) = session_with_a_commit(&fixture);
        run_git(&session.checkout, &["revert", "--no-edit", "HEAD"]);
        let tip = run_git(&session.checkout, &["rev-parse", "HEAD"]);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        assert_start_keeps_the_commit(&fixture, &session, &tip);
    }

    fn apply_by_id(fixture: &Fixture, session: &Session) {
        let (lines, code) = command(&fixture.home(), &fixture.repo(), &format!("apply {}", session.id), false);
        assert_eq!(code, 0, "{lines:?}");
    }

    /// A commit and its revert: the files are those of before. Answers the revert.
    fn commit_and_revert(session: &Session) -> String {
        std::fs::write(session.checkout.join("later.rs"), "later\n").unwrap();
        commit_work(&session.checkout);
        run_git(&session.checkout, &["revert", "--no-edit", "HEAD"]);
        run_git(&session.checkout, &["rev-parse", "HEAD"])
    }

    /// The last commit has the tree that was applied, but it is not the commit that was.
    #[test]
    fn commits_that_undo_each_other_after_the_last_apply_keep_a_session_whose_folder_is_gone() {
        let fixture = Fixture::new("commits-undone-after-apply");
        let (session, _) = session_with_a_commit(&fixture);
        apply_by_id(&fixture, &session);
        let tip = commit_and_revert(&session);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        assert_start_keeps_the_commit(&fixture, &session, &tip);
    }

    /// An apply that finds the same files brings none of the commits made since.
    #[test]
    fn an_apply_with_nothing_new_does_not_count_the_commits_of_a_session_as_applied() {
        let fixture = Fixture::new("commits-undone-apply-again");
        let (session, _) = session_with_a_commit(&fixture);
        apply_by_id(&fixture, &session);
        let tip = commit_and_revert(&session);
        apply_by_id(&fixture, &session);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        assert_start_keeps_the_commit(&fixture, &session, &tip);
    }

    #[test]
    fn a_first_apply_with_nothing_new_does_not_count_the_commits_of_a_session_as_applied() {
        let fixture = Fixture::new("commits-undone-first-apply");
        let (session, _) = session_with_a_commit(&fixture);
        run_git(&session.checkout, &["revert", "--no-edit", "HEAD"]);
        let tip = run_git(&session.checkout, &["rev-parse", "HEAD"]);
        apply_by_id(&fixture, &session);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        assert_start_keeps_the_commit(&fixture, &session, &tip);
    }

    /// A record of an earlier version names only the tree: nothing shows which commit was applied.
    #[test]
    fn a_record_without_the_applied_commit_keeps_a_session_whose_folder_is_gone() {
        let fixture = Fixture::new("commits-older-record");
        let (session, _) = session_with_a_commit(&fixture);
        apply_by_id(&fixture, &session);
        let path = session.home.join(RECORD);
        let mut record: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        record.as_object_mut().unwrap().remove("applied_commit");
        assert!(record["applied"].is_string());
        std::fs::write(&path, record.to_string()).unwrap();
        let tip = commit_and_revert(&session);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        assert_start_keeps_the_commit(&fixture, &session, &tip);
    }

    /// A stash made in the session has its commits too, until it is popped.
    #[test]
    fn a_stash_does_not_stand_in_for_the_branch_of_a_session_whose_folder_is_gone() {
        let fixture = Fixture::new("commits-stash");
        let (session, commit) = session_with_a_commit(&fixture);
        std::fs::write(session.checkout.join("work.rs"), "stashed\n").unwrap();
        run_git(&session.checkout, &["stash", "-q"]);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        next_start(&fixture);
        run_git(&fixture.repo(), &["stash", "drop", "-q"]);
        assert_eq!(refs_with(&fixture, &commit), [format!("refs/heads/{}", session.branch)]);
    }

    #[test]
    fn the_list_says_that_a_session_whose_folder_is_gone_has_commits() {
        let fixture = Fixture::new("commits-list");
        let (session, _) = session_with_a_commit(&fixture);
        std::fs::remove_dir_all(&session.checkout).unwrap();
        let (lines, _) = command(&fixture.home(), &fixture.repo(), "list", false);
        assert!(lines.iter().any(|line| line.contains("no other branch has its commits")), "{lines:?}");
    }

    fn assert_start_removes(fixture: &Fixture, session: &Session) {
        std::fs::remove_dir_all(&session.checkout).unwrap();
        assert_eq!(next_start(fixture), Vec::<String>::new());
        assert!(!session.home.exists());
        assert_eq!(branch_of(fixture, session), "");
        assert_eq!(run_git(&fixture.repo(), &["for-each-ref", SNAPSHOTS]), "");
    }

    #[test]
    fn the_next_start_removes_a_session_whose_folder_is_gone_and_whose_commits_were_applied() {
        let fixture = Fixture::new("commits-applied");
        let (session, _) = session_with_a_commit(&fixture);
        let (lines, code) = command(&fixture.home(), &fixture.repo(), &format!("apply {}", session.id), false);
        assert_eq!(code, 0, "{lines:?}");
        assert_start_removes(&fixture, &session);
    }

    #[test]
    fn the_next_start_removes_a_session_whose_folder_is_gone_and_whose_commits_were_merged() {
        let fixture = Fixture::new("commits-merged");
        let (session, commit) = session_with_a_commit(&fixture);
        run_git(&fixture.repo(), &["merge", "-q", "--no-ff", "--no-edit", &session.branch]);
        assert_start_removes(&fixture, &session);
        assert_eq!(refs_with(&fixture, &commit), ["refs/heads/main"]);
    }

    /// The user has rewritten the base since: no branch has it, but it is not the session's work.
    #[test]
    fn the_next_start_removes_a_session_whose_folder_is_gone_and_that_has_only_its_base() {
        let fixture = Fixture::new("commits-none");
        let (mut session, _, _) = create(&fixture.home(), &fixture.repo()).unwrap();
        session.pid = u32::MAX - 1;
        session.write().unwrap();
        run_git(&fixture.repo(), &["commit", "-q", "--amend", "-m", "rewritten"]);
        assert_start_removes(&fixture, &session);
    }

    /// #6247: a folder on a share canonicalizes to `\\?\UNC\…`, which `git worktree add` cannot use.
    #[test]
    fn a_share_path_loses_the_verbatim_unc_prefix() {
        assert_eq!(plain(PathBuf::from(r"\\?\UNC\server\share\x")), PathBuf::from(r"\\server\share\x"));
    }
}
