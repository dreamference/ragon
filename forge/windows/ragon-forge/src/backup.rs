//! Backup sets in the Linux nodes' format (dreamference/forge/forge_backup.py, FORGEJO §6), so a set
//! taken on a native node restores on a Linux node and the other way round (owner answer Q23).
//!
//! A set is a folder `forge-<UTC YYYYmmdd-HHMMSS>` holding Forgejo's own dump (`dump.tar.gz`: the
//! database as SQL, the data folder, the repositories), a SQLite snapshot (`forgejo.db`), a manifest
//! of every repository's refs (`manifest.json`), the forge's secrets (`secrets.json`) and a
//! `git bundle --all` of each small repository (`bundles/<owner>__<repo>.bundle`). A restore puts the
//! dump's data and repositories in place with the snapshot as the database, keeps the set's secrets,
//! re-renders `app.ini` for this node (never the dump's: its paths are the other platform's) and
//! rewrites the repositories' hooks for this node's forge binary. It never deletes the data folder it
//! replaces: that is moved aside.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::forgejo::{Forgejo, read_secret, write_secret};
use crate::settings::{APP_INI_RELATIVE, DATABASE_RELATIVE, Paths, REPOSITORIES_RELATIVE, write_private};
use crate::sqlite;

/// The secrets a set carries, as on Linux.
pub const SECRET_FILES: [&str; 6] =
    ["owner-password", "admin-password", "admin-token", "mirror-token", "repositories.json", "github-mirror.json"];
pub const DENYLIST_KEY: &str = "anonymity-denylist";
/// Beside the data folder while a restore swaps it: which folders it moves, and whose set it is
/// (the Linux nodes' file, forge_backup.py SWAP_JOURNAL).
const SWAP_JOURNAL: &str = "restore-journal.json";
pub const BUNDLE_LIMIT_BYTES: u64 = 200 * 1000 * 1000;

pub type Refs = BTreeMap<String, BTreeMap<String, String>>;

/// `forge-YYYYmmdd-HHMMSS` for a UNIX time, in UTC.
pub fn set_name(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("forge-{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

pub fn is_set_name(name: &str) -> bool {
    let b = name.as_bytes();
    name.len() == 21
        && name.starts_with("forge-")
        && b[14] == b'-'
        && b[6..14].iter().chain(&b[15..]).all(u8::is_ascii_digit)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Every repository's refs below `root` (`<owner>/<name>.git`), or None when git could not read
/// one (its refs would read as none, like a repository with no commit).
/// The `<owner>/<name>.git` folders under `root`, sorted.
fn repository_dirs(root: &Path) -> Vec<PathBuf> {
    let mut repos: Vec<PathBuf> = Vec::new();
    for owner in fs::read_dir(root).into_iter().flatten().flatten() {
        if owner.path().is_dir() {
            for repo in fs::read_dir(owner.path()).into_iter().flatten().flatten() {
                if repo.path().is_dir() && repo.file_name().to_string_lossy().ends_with(".git") {
                    repos.push(repo.path());
                }
            }
        }
    }
    repos.sort();
    repos
}

fn git_command(git: &Path) -> std::io::Result<Command> {
    let mut cmd = ragon_safegit::programs::given(git)?.into_program()?;
    // `GIT_CONFIG_NOSYSTEM=1` drops MinGit's system `/etc/gitconfig`, where Windows `core.longpaths`
    // normally lives; restore-check and retention paths easily exceed 260 characters (`MAX_PATH`).
    cmd.args(["-c", "core.longpaths=true"]).env("GIT_CONFIG_NOSYSTEM", "1");
    Ok(cmd)
}

/// Removes a scratch or superseded folder tree, clearing read-only bits first so `0444` Git
/// objects and packfiles do not block `remove_dir_all` on Windows NTFS.
pub fn remove_tree(path: &Path) {
    fn make_writable(entry: &Path) {
        let Ok(meta) = fs::symlink_metadata(entry) else { return };
        if meta.file_type().is_symlink() {
            return;
        }
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = perms.mode();
                perms.set_mode(mode | if meta.is_dir() { 0o700 } else { 0o200 });
            }
            #[cfg(not(unix))]
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = fs::set_permissions(entry, perms);
        }
        if meta.is_dir() {
            for child in fs::read_dir(entry).into_iter().flatten().flatten() {
                make_writable(&child.path());
            }
        }
    }
    make_writable(path);
    let _ = fs::remove_dir_all(path);
}

/// Every object every ref reaches is present and reads back to its id (`git fsck --full`, no
/// dangling report): refs that match the manifest prove nothing about the blobs behind them.
pub fn repositories_sound(root: &Path, git: &Path) -> Result<(), String> {
    for repo in repository_dirs(root) {
        let out = git_command(git)
            .map_err(|e| format!("git fsck did not run: {e}"))?
            .arg("-C")
            .arg(&repo)
            .args(["fsck", "--full", "--no-dangling", "--no-progress"])
            .output()
            .map_err(|e| format!("git fsck did not run: {e}"))?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr);
            let first = why.lines().find(|l| !l.trim().is_empty()).unwrap_or("no detail");
            return Err(format!("{} has missing or damaged objects: {first}", repo.display()));
        }
    }
    Ok(())
}

pub fn repository_refs(root: &Path, git: &Path) -> Option<Refs> {
    let mut found = Refs::new();
    for repo in repository_dirs(root) {
        let out = git_command(git)
            .ok()?
            .arg("-C")
            .arg(&repo)
            .args(["for-each-ref", "--format=%(refname) %(objectname)"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let refs = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.split_once(' ').map(|(r, o)| (r.to_string(), o.to_string())))
            .collect();
        let owner = repo.parent()?.file_name()?.to_string_lossy().into_owned();
        let name = repo.file_name()?.to_string_lossy().trim_end_matches(".git").to_string();
        found.insert(format!("{owner}/{name}"), refs);
    }
    Some(found)
}

fn size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else { return 0 };
    if !meta.is_dir() {
        return meta.len();
    }
    fs::read_dir(path).into_iter().flatten().flatten().map(|e| size(&e.path())).sum()
}

/// Holds the node's backup lock (`<dumps>/.backup.lock`, an OS file lock, so it covers every
/// process: the nightly task, a manual `ragon-forge backup`, a restore check); released on drop.
#[derive(Debug)]
pub struct BackupLock {
    _file: fs::File,
}

/// Takes the backup lock, or says that another backup holds it (this one then takes nothing).
pub fn lock(dumps: &Path) -> Result<BackupLock, String> {
    fs::create_dir_all(dumps).map_err(|e| e.to_string())?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dumps.join(".backup.lock"))
        .map_err(|e| format!("the backup lock: {e}"))?;
    match file.try_lock() {
        Ok(()) => Ok(BackupLock { _file: file }),
        Err(fs::TryLockError::WouldBlock) => {
            Err("another backup is running on this node, so this one took nothing".into())
        }
        Err(fs::TryLockError::Error(e)) => Err(format!("the backup lock: {e}")),
    }
}

/// Takes a set of this node's forge into `paths.dumps()`, keeping only the newest set there. One
/// backup at a time on the node (`lock`); every file it stages carries its process id.
pub fn take(forgejo: &Forgejo, git: &Path, node_id: &str) -> Result<PathBuf, String> {
    let paths = &forgejo.paths;
    let _lock = lock(&paths.dumps())?;
    let name = set_name(now());
    let scratch = paths.data().join("dumps");
    fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    let produced = scratch.join(format!("{name}-{}.tar.gz", std::process::id()));
    // The refs before and after the dump must agree, or the manifest would not be the dump's.
    let before = repository_refs(&paths.repositories(), git);
    let file = produced.to_string_lossy().into_owned();
    let out = forgejo
        .run(&["dump", "--quiet", "--type", "tar.gz", "--skip-log", "--skip-index", "--file", &file])
        .map_err(|e| format!("forgejo dump did not run: {e}"))?;
    if !out.status.success() || !produced.is_file() {
        let _ = fs::remove_file(&produced);
        let why =
            String::from_utf8_lossy(if out.stderr.is_empty() { &out.stdout } else { &out.stderr }).trim().to_string();
        return Err(format!(
            "forgejo dump failed: {}",
            why.chars().rev().take(300).collect::<String>().chars().rev().collect::<String>()
        ));
    }
    let refs = repository_refs(&paths.repositories(), git);
    let (Some(before), Some(refs)) = (before, refs) else {
        let _ = fs::remove_file(&produced);
        return Err("git could not read a repository, so the set would have no refs to check".into());
    };
    if before != refs {
        let _ = fs::remove_file(&produced);
        return Err("a push landed during the dump, so no set was kept; the next run takes one".into());
    }
    publish(&paths.dumps(), &name, &produced, &paths.database(), git, |folder| {
        let manifest = json!({"set": name, "node": node_id, "taken": now(), "refs": refs});
        fs::write(folder.join("manifest.json"), serde_json::to_string_pretty(&manifest).unwrap_or_default())
            .map_err(|e| e.to_string())?;
        let mut secrets = serde_json::Map::new();
        for key in SECRET_FILES.iter().chain([&DENYLIST_KEY]) {
            if let Some(value) = read_secret(paths, key)? {
                secrets.insert((*key).to_string(), Value::String(value));
            }
        }
        write_private(&folder.join("secrets.json"), &Value::Object(secrets).to_string()).map_err(|e| e.to_string())?;
        for (full, repo_refs) in &refs {
            let Some((owner, repo)) = full.split_once('/') else { continue };
            let dir = paths.repositories().join(owner).join(format!("{repo}.git"));
            if !repo_refs.is_empty() && size(&dir) < BUNDLE_LIMIT_BYTES {
                let out = git_command(git)
                    .map_err(|e| format!("git bundle did not run: {e}"))?
                    .arg("-C")
                    .arg(&dir)
                    .args(["bundle", "create", "--quiet"])
                    .arg(folder.join("bundles").join(format!("{owner}__{repo}.bundle")))
                    .arg("--all")
                    .output()
                    .map_err(|e| format!("git bundle did not run: {e}"))?;
                if !out.status.success() {
                    return Err(format!(
                        "the bundle of {full} failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
            }
        }
        Ok(())
    })
}

/// Builds the set in a hidden folder beside the kept one: the dump, a database snapshot, then what
/// `fill` writes (manifest, secrets, bundles). The staged set must pass the restore check (`check`:
/// the archive unpacked as a restore does, the database's integrity, the refs against the
/// manifest) before it is renamed into place; only then are the sets older than it removed (never
/// a newer one). A failed step fails the backup and leaves the previous good set as it was.
/// The caller holds the backup lock.
fn publish(
    dumps: &Path,
    name: &str,
    produced: &Path,
    database: &Path,
    git: &Path,
    fill: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let partial = dumps.join(format!(".{name}-{}.partial", std::process::id()));
    let folder = dumps.join(name);
    let built = (|| {
        if folder.exists() {
            return Err(format!("a set named {name} is already there"));
        }
        remove_tree(&partial);
        fs::create_dir_all(partial.join("bundles")).map_err(|e| e.to_string())?;
        fs::rename(produced, partial.join("dump.tar.gz")).map_err(|e| e.to_string())?;
        sqlite::snapshot(database, &partial.join("forgejo.db"))
            .map_err(|e| format!("the database snapshot failed: {e}"))?;
        fill(&partial)?;
        check(&partial, dumps, git).map_err(|e| format!("the new set does not restore: {e}"))?;
        fs::rename(&partial, &folder).map_err(|e| e.to_string())
    })();
    if let Err(why) = built {
        let _ = fs::remove_file(produced);
        remove_tree(&partial);
        return Err(format!("{why}; no set was kept and the previous set is unchanged"));
    }
    for older in fs::read_dir(dumps).into_iter().flatten().flatten() {
        let n = older.file_name().to_string_lossy().into_owned();
        if older.path().is_dir() && is_set_name(&n) && n.as_str() < name {
            remove_tree(&older.path());
        }
    }
    Ok(folder)
}

/// The set's manifest, refused when it lists no refs (a received set is another node's word).
pub fn manifest(set: &Path) -> Result<Value, String> {
    let value: Value = serde_json::from_str(&fs::read_to_string(set.join("manifest.json")).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let ok = value.get("refs").and_then(Value::as_object).is_some_and(|r| r.values().all(Value::is_object));
    if !ok {
        return Err("the set's manifest lists no refs".into());
    }
    Ok(value)
}

fn manifest_refs(value: &Value) -> Refs {
    value["refs"]
        .as_object()
        .map(|repos| {
            repos
                .iter()
                .map(|(k, v)| {
                    let refs = v.as_object().map(|m| {
                        m.iter().map(|(r, o)| (r.clone(), o.as_str().unwrap_or_default().to_string())).collect()
                    });
                    (k.clone(), refs.unwrap_or_default())
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Builds a data folder at `target` (which must not exist) from a set: the dump's data and
/// repositories in place and the snapshot as the database. Returns the manifest.
pub fn unpack(set: &Path, target: &Path) -> Result<Value, String> {
    let manifest = manifest(set)?;
    let secrets =
        fs::read_to_string(set.join("secrets.json")).map_err(|_| "the set's secrets are not readable".to_string())?;
    serde_json::from_str::<Value>(&secrets).map_err(|_| "the set's secrets are not readable".to_string())?;
    if !set.join("forgejo.db").is_file() {
        // Rebuilding SQLite from the dump's SQL needs Forgejo's unistr(); the Linux side does it.
        return Err("the set has no database snapshot (forgejo.db); restore it on a Linux node".into());
    }
    let parent = target.parent().ok_or("the target has no parent folder")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let extract = parent.join(format!(".forge-restore-{}-{}", std::process::id(), now()));
    let result = (|| {
        fs::create_dir_all(&extract).map_err(|e| e.to_string())?;
        let file = fs::File::open(set.join("dump.tar.gz")).map_err(|e| format!("the set has no dump: {e}"))?;
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
        archive.set_preserve_permissions(false);
        // unpack() refuses entries that would land outside `extract` (absolute paths, `..`).
        archive.unpack(&extract).map_err(|e| format!("the dump does not unpack: {e}"))?;
        if !extract.join("forgejo-db.sql").is_file() {
            return Err("the dump holds no database".to_string());
        }
        fs::create_dir_all(target).map_err(|e| e.to_string())?;
        if extract.join("data").is_dir() {
            fs::rename(extract.join("data"), target.join("data")).map_err(|e| e.to_string())?;
        }
        for stale in fs::read_dir(target.join("data")).into_iter().flatten().flatten() {
            if stale.file_name().to_string_lossy().starts_with("forgejo.db") {
                let _ = fs::remove_file(stale.path());
            }
        }
        let repos = target.join(REPOSITORIES_RELATIVE);
        fs::create_dir_all(repos.parent().unwrap_or(target)).map_err(|e| e.to_string())?;
        if extract.join("repos").is_dir() {
            fs::rename(extract.join("repos"), &repos).map_err(|e| e.to_string())?;
        } else {
            fs::create_dir_all(&repos).map_err(|e| e.to_string())?;
        }
        let database = target.join(DATABASE_RELATIVE);
        fs::create_dir_all(database.parent().unwrap_or(target)).map_err(|e| e.to_string())?;
        fs::copy(set.join("forgejo.db"), &database).map_err(|e| e.to_string())?;
        // The dump's app.ini carries the secrets the database is sealed with: kept, so the re-render
        // after the restore reads them back (its paths are the other platform's and are rewritten).
        // Without them a restore would generate fresh keys and the database's sealed values (2FA
        // secrets, tokens) would no longer open, so a dump without them is not a set (as on Linux,
        // forge_backup.py, which requires the file).
        let ini = [extract.join(APP_INI_RELATIVE), extract.join("app.ini")]
            .into_iter()
            .find(|p| p.is_file())
            .ok_or("the dump holds no app.ini, so the database's sealing keys would be lost")?;
        let held = crate::app_ini::read_secrets(&ini).map_err(|e| format!("the dump's app.ini: {e}"))?;
        let missing: Vec<String> = crate::app_ini::SECRET_KEYS
            .iter()
            .map(|(section, key)| format!("{section}.{key}"))
            .filter(|name| !held.contains_key(name))
            .collect();
        if !missing.is_empty() {
            return Err(format!("the dump's app.ini lacks the sealing keys {missing:?}"));
        }
        let target_ini = target.join(APP_INI_RELATIVE);
        fs::create_dir_all(target_ini.parent().unwrap_or(target)).map_err(|e| e.to_string())?;
        fs::copy(ini, &target_ini).map_err(|e| e.to_string())?;
        Ok(())
    })();
    remove_tree(&extract);
    result.map(|()| manifest)
}

/// Whether a set restores, touching nothing running: restored into a scratch folder, the database
/// checked, every ref compared with the manifest, every object the refs reach present and sound.
pub fn check(set: &Path, scratch_parent: &Path, git: &Path) -> Result<(), String> {
    let target = scratch_parent.join(format!(".forge-check-{}-{}", std::process::id(), now()));
    let result = (|| {
        let manifest = unpack(set, &target)?;
        let verdict = sqlite::integrity(&target.join(DATABASE_RELATIVE))?;
        if verdict != "ok" {
            return Err(format!("the database is damaged: {verdict}"));
        }
        let refs = repository_refs(&target.join(REPOSITORIES_RELATIVE), git)
            .ok_or("git could not read a restored repository")?;
        let want = manifest_refs(&manifest);
        if refs != want {
            let differ: Vec<&String> =
                want.keys().chain(refs.keys()).filter(|k| want.get(*k) != refs.get(*k)).collect();
            return Err(format!("the refs differ from the manifest for {differ:?}"));
        }
        repositories_sound(&target.join(REPOSITORIES_RELATIVE), git)
    })();
    remove_tree(&target);
    result
}

/// Renames one of the data folders. The tests cut a restore off here, or let the rename fail.
fn move_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    tests::before_move(from)?;
    fs::rename(from, to)
}

/// Waits until a folder and everything in it is on the disk and not only in memory.
fn flush_tree(path: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            flush_tree(&entry?.path())?;
        }
        return flush_folder(path);
    }
    if !meta.is_file() {
        return Ok(());
    }
    // Windows flushes only a file that is open for writing, which a read-only one (a Git object) refuses.
    let read_only = cfg!(windows) && meta.permissions().readonly();
    if read_only {
        let mut writable = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        writable.set_readonly(false);
        fs::set_permissions(path, writable)?;
    }
    fs::OpenOptions::new().read(true).write(cfg!(windows)).open(path)?.sync_all()?;
    if read_only {
        fs::set_permissions(path, meta.permissions())?;
    }
    Ok(())
}

/// Waits until a folder's list of names is on the disk. NTFS keeps the order of renames itself.
fn flush_folder(path: &Path) -> std::io::Result<()> {
    if cfg!(windows) { Ok(()) } else { fs::File::open(path)?.sync_all() }
}

/// Keeps on the disk what `install` is about to move, for `settle_folders`.
fn write_journal(paths: &Paths, set: &Path, building: &Path, aside: Option<&Path>) -> std::io::Result<()> {
    flush_tree(building)?;
    let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let set = std::path::absolute(set)?;
    let swap = json!({"set": set.to_string_lossy(), "building": name(building), "aside": aside.map(name)});
    write_private(&paths.root.join(SWAP_JOURNAL), &swap.to_string())?;
    flush_folder(&paths.root)
}

/// Forgets the swap, once the renames it names are on the disk.
fn drop_journal(paths: &Paths) -> std::io::Result<()> {
    flush_folder(&paths.root)?;
    fs::remove_file(paths.root.join(SWAP_JOURNAL))?;
    flush_folder(&paths.root)
}

/// Finishes the renames of a restore that was broken off: the set's data goes in place when it is
/// still there; otherwise the data of before comes back. Returns the set whose data is in place and
/// still needs `finish`. The caller holds the lock.
fn settle_folders(paths: &Paths) -> Result<Option<PathBuf>, String> {
    let journal = paths.root.join(SWAP_JOURNAL);
    let text = match fs::read_to_string(&journal) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{} does not read: {e}", journal.display())),
    };
    let unreadable = || format!("{} cannot be read, so the restore it is about is not finished", journal.display());
    let swap: Value = serde_json::from_str(&text).map_err(|_| unreadable())?;
    let beside = |key: &str| {
        let name = swap[key].as_str().filter(|n| Path::new(n).file_name() == Some(n.as_ref()));
        name.map(|n| paths.root.join(n)).ok_or_else(unreadable)
    };
    let set = PathBuf::from(swap["set"].as_str().ok_or_else(unreadable)?);
    let building = beside("building")?;
    let aside = if swap.get("aside").is_some_and(Value::is_null) { None } else { Some(beside("aside")?) };

    let data = paths.data();
    let kept = aside.as_ref().is_some_and(|a| a.exists());
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let undone = paths.root.join(format!("data.undone-{nanos}"));
    // A start prepares an empty data folder; a set's always holds this one (`unpack`).
    let mut in_place = paths.repositories().is_dir() && (aside.is_none() || kept);
    let settled = (|| {
        if building.is_dir() {
            if data.exists() {
                move_folder(&data, aside.as_ref().filter(|_| !kept).unwrap_or(&undone))?;
            }
            move_folder(&building, &data)?;
            in_place = true;
        } else if let Some(aside) = aside.as_ref().filter(|_| kept && !in_place) {
            if data.exists() {
                move_folder(&data, &undone)?;
            }
            move_folder(aside, &data)?;
        }
        if in_place { Ok(()) } else { drop_journal(paths) }
    })();
    settled.map_err(|e: std::io::Error| format!("a restore that was broken off cannot be finished: {e}"))?;
    Ok(in_place.then_some(set))
}

/// Finishes a restore that a power cut or a kill broke off, before the forge starts. An error means
/// that the forge must not start; the next call tries again.
pub fn settle_swap(forgejo: &Forgejo, host: &str, run_user: &str) -> Result<(), String> {
    let paths = &forgejo.paths;
    if !paths.root.join(SWAP_JOURNAL).exists() {
        return Ok(());
    }
    // A restore that still runs holds the lock.
    let _lock = lock(&paths.dumps()).map_err(|e| format!("a restore is not finished: {e}"))?;
    match settle_folders(paths)? {
        Some(set) if !set.join("secrets.json").exists() => {
            // The set went after its data was put in place: the forge starts with the secrets it has.
            eprintln!("forge: {} is gone, so its secrets were not restored", set.display());
            finish(None, forgejo, host, run_user)
        }
        Some(set) => finish(Some(&set), forgejo, host, run_user),
        None => Ok(()),
    }
}

/// What a restore does once the set's data is in place: the set's secrets, `app.ini` and the hooks.
/// The journal stays until all of it is done.
fn finish(set: Option<&Path>, forgejo: &Forgejo, host: &str, run_user: &str) -> Result<(), String> {
    let paths = &forgejo.paths;
    if let Some(set) = set {
        let text = fs::read_to_string(set.join("secrets.json")).map_err(|e| format!("the set's secrets: {e}"))?;
        if let Ok(Value::Object(secrets)) = serde_json::from_str::<Value>(&text) {
            for key in SECRET_FILES.iter().chain([&DENYLIST_KEY]) {
                if let Some(value) = secrets.get(*key).and_then(Value::as_str).filter(|v| !v.is_empty()) {
                    write_secret(paths, key, value).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    crate::app_ini::write(paths, host, crate::settings::ROLE_RECORD, run_user).map_err(|e| e.to_string())?;
    if !forgejo.regenerate_hooks() {
        return Err(
            "the data is in place, but `forgejo admin regenerate hooks` failed: pushes would not run the hooks".into(),
        );
    }
    drop_journal(paths).map_err(|e| format!("the data is in place, but {SWAP_JOURNAL} is still there: {e}"))
}

/// Replaces this node's data folder with the set's (the forge must be stopped), moving the
/// current one aside; restores the set's secrets, re-renders `app.ini` and rewrites the hooks.
/// Returns where the previous data folder went. Broken off in the middle, it is finished by
/// `settle_swap` at the next start.
pub fn install(set: &Path, forgejo: &Forgejo, host: &str, run_user: &str) -> Result<Option<PathBuf>, String> {
    let paths: &Paths = &forgejo.paths;
    let _lock = lock(&paths.dumps()).map_err(|e| format!("the restore did not start: {e}"))?;
    // The journal of an earlier restore stays until this one's takes its place.
    settle_folders(paths)?;
    let data = paths.data();
    let building = paths.root.join(format!("data.restoring-{}", now()));
    if let Err(e) = unpack(set, &building) {
        remove_tree(&building);
        return Err(format!("{} does not restore: {e}", set.file_name().unwrap_or_default().to_string_lossy()));
    }
    let aside = data.exists().then(|| paths.root.join(format!("data.before-{}", &set_name(now())[6..])));
    if let Err(e) = write_journal(paths, set, &building, aside.as_deref()) {
        remove_tree(&building);
        return Err(format!("the restore's journal: {e}"));
    }
    let mut moved = false;
    let swapped = (|| {
        if let Some(aside) = &aside {
            move_folder(&data, aside)?;
            moved = true;
        }
        move_folder(&building, &data)
    })();
    if let Err(e) = swapped {
        // The data of before comes back at once. Should that fail too, the journal stays for the next start.
        if let Some(aside) = aside.as_ref().filter(|_| moved) {
            move_folder(aside, &data).map_err(|back| format!("{e}; the former data folder is not back: {back}"))?;
        }
        // Before the new data goes: the next start would finish with what is left of it.
        drop_journal(paths).map_err(|left| format!("{e}; {SWAP_JOURNAL} is still there: {left}"))?;
        remove_tree(&building);
        return Err(e.to_string());
    }
    finish(Some(set), forgejo, host, run_user)?;
    Ok(aside)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_names_are_utc_and_recognised() {
        assert_eq!(set_name(0), "forge-19700101-000000");
        assert_eq!(set_name(1_797_345_678), "forge-20261215-144118");
        assert!(is_set_name("forge-20261215-063000"));
        assert!(!is_set_name("forge-2026121-063000x") && !is_set_name("other-20261215-063000"));
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = git_command(Path::new("git"))
            .unwrap()
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@forge.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    /// A live database and a repository of record with one commit, as a forge has them.
    fn forge(dir: &Path) -> (PathBuf, PathBuf) {
        let db = dir.join("live.db");
        sqlite::execute(&db, "CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (1);").unwrap();
        let work = dir.join("work");
        fs::create_dir_all(&work).unwrap();
        git(&work, &["init", "-q", "-b", "main"]);
        fs::write(work.join("a.txt"), "hi\n").unwrap();
        git(&work, &["add", "a.txt"]);
        git(&work, &["commit", "-q", "-m", "one"]);
        let repos = dir.join("repositories");
        fs::create_dir_all(repos.join("forge-admin")).unwrap();
        git(dir, &["clone", "-q", "--bare", "work", "repositories/forge-admin/p1.git"]);
        (db, repos)
    }

    const SEALED: &str = "[security]\nSECRET_KEY = sk-1\nINTERNAL_TOKEN = it-1\n[oauth2]\nJWT_SECRET = jwt-1\n\
                          [server]\nLFS_JWT_SECRET = lfs-1\n";

    /// A real `forgejo dump` layout: the SQL, `app.ini` with its sealing keys, the repositories.
    fn dump(path: &Path, repos: &Path) {
        dump_with(path, repos, Some(SEALED));
    }

    fn dump_with(path: &Path, repos: &Path, ini: Option<&str>) {
        let file = fs::File::create(path).unwrap();
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(file, flate2::Compression::fast()));
        let sql = b"CREATE TABLE t (x INTEGER);\n";
        let mut header = tar::Header::new_gnu();
        header.set_size(sql.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, "forgejo-db.sql", &sql[..]).unwrap();
        if let Some(ini) = ini {
            let mut header = tar::Header::new_gnu();
            header.set_size(ini.len() as u64);
            header.set_mode(0o600);
            tar.append_data(&mut header, "custom/conf/app.ini", ini.as_bytes()).unwrap();
        }
        tar.append_dir_all("repos", repos).unwrap();
        tar.into_inner().unwrap().finish().unwrap();
    }

    fn fill(refs: Refs) -> impl FnOnce(&Path) -> Result<(), String> {
        move |folder: &Path| {
            let manifest = json!({"set": "x", "node": "n", "refs": refs});
            fs::write(folder.join("manifest.json"), manifest.to_string()).map_err(|e| e.to_string())?;
            fs::write(folder.join("secrets.json"), "{}").map_err(|e| e.to_string())
        }
    }

    const OLD: &str = "forge-20261214-063000";
    const NEW: &str = "forge-20261215-063000";

    /// A forge and a previous set taken from it that passes the restore check.
    fn with_good_set(dir: &Path) -> (PathBuf, PathBuf, PathBuf, Refs) {
        let (db, repos) = forge(dir);
        let refs = repository_refs(&repos, Path::new("git")).unwrap();
        assert_eq!(refs.len(), 1);
        let dumps = dir.join("dumps");
        let produced = dir.join("old.tar.gz");
        dump(&produced, &repos);
        let old = publish(&dumps, OLD, &produced, &db, Path::new("git"), fill(refs.clone())).unwrap();
        check(&old, &dumps, Path::new("git")).unwrap();
        (db, repos, dumps, refs)
    }

    fn only_old_left(dumps: &Path) {
        let left: Vec<_> = fs::read_dir(dumps)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n != ".backup.lock")
            .collect();
        assert_eq!(left, [OLD], "no new, partial or check folder is left");
        check(&dumps.join(OLD), dumps, Path::new("git")).unwrap();
    }

    #[test]
    fn a_restorable_set_replaces_the_previous_one() {
        let dir = tempfile::tempdir().unwrap();
        let (db, repos, dumps, refs) = with_good_set(dir.path());
        let produced = dir.path().join("new.tar.gz");
        dump(&produced, &repos);
        let set = publish(&dumps, NEW, &produced, &db, Path::new("git"), fill(refs)).unwrap();
        check(&set, &dumps, Path::new("git")).unwrap();
        assert!(!dumps.join(OLD).exists(), "the older set goes only after the new one restores");
    }

    #[test]
    fn a_bad_archive_fails_the_backup_and_keeps_the_good_set() {
        let dir = tempfile::tempdir().unwrap();
        let (db, repos, dumps, refs) = with_good_set(dir.path());
        let produced = dir.path().join("new.tar.gz");
        fs::write(&produced, "dump").unwrap();
        let err = publish(&dumps, NEW, &produced, &db, Path::new("git"), fill(refs.clone())).unwrap_err();
        assert!(err.contains("does not restore") && err.contains("previous set is unchanged"), "{err}");
        only_old_left(&dumps);
        assert!(!produced.exists());
        // A real archive whose repositories are not the manifest's (a push between dump and refs).
        dump(&produced, &repos);
        let mut moved = refs;
        moved.values_mut().for_each(|r| r.values_mut().for_each(|o| *o = "0".repeat(40)));
        let err = publish(&dumps, NEW, &produced, &db, Path::new("git"), fill(moved)).unwrap_err();
        assert!(err.contains("refs differ"), "{err}");
        only_old_left(&dumps);
    }

    #[test]
    fn a_missing_blob_fails_the_backup_and_the_kept_set_still_reads() {
        let dir = tempfile::tempdir().unwrap();
        let (db, repos, dumps, refs) = with_good_set(dir.path());
        let repo = repos.join("forge-admin/p1.git");
        let blob = Command::new("git").arg("-C").arg(&repo).args(["rev-parse", "main:a.txt"]).output().unwrap();
        let blob = String::from_utf8_lossy(&blob.stdout).trim().to_string();
        fs::remove_file(repo.join("objects").join(&blob[..2]).join(&blob[2..])).unwrap();
        // The refs are untouched, so only the object check can tell; no bundle is made here.
        assert_eq!(repository_refs(&repos, Path::new("git")).unwrap(), refs);
        let produced = dir.path().join("new.tar.gz");
        dump(&produced, &repos);
        let err = publish(&dumps, NEW, &produced, &db, Path::new("git"), fill(refs)).unwrap_err();
        assert!(err.contains("missing or damaged") && err.contains("previous set is unchanged"), "{err}");
        only_old_left(&dumps);
        let out = dir.path().join("from-kept");
        unpack(&dumps.join(OLD), &out).unwrap();
        let show = Command::new("git")
            .arg("--git-dir")
            .arg(out.join(REPOSITORIES_RELATIVE).join("forge-admin/p1.git"))
            .args(["show", "main:a.txt"])
            .output()
            .unwrap();
        assert_eq!(show.stdout, b"hi\n", "{}", String::from_utf8_lossy(&show.stderr));
    }

    #[test]
    fn a_failed_snapshot_fails_the_backup_and_keeps_the_good_set() {
        let dir = tempfile::tempdir().unwrap();
        let (_, repos, dumps, refs) = with_good_set(dir.path());
        let produced = dir.path().join("new.tar.gz");
        dump(&produced, &repos);
        let missing = dir.path().join("no-such.db");
        let err = publish(&dumps, NEW, &produced, &missing, Path::new("git"), fill(refs)).unwrap_err();
        assert!(err.contains("snapshot") && err.contains("previous set is unchanged"), "{err}");
        only_old_left(&dumps);
    }

    #[test]
    fn a_newer_set_is_never_pruned_and_a_taken_name_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (db, repos, dumps, refs) = with_good_set(dir.path());
        let newer = dumps.join("forge-20261216-063000");
        fs::create_dir_all(&newer).unwrap();
        let produced = dir.path().join("new.tar.gz");
        dump(&produced, &repos);
        publish(&dumps, NEW, &produced, &db, Path::new("git"), fill(refs.clone())).unwrap();
        assert!(newer.is_dir() && dumps.join(NEW).is_dir() && !dumps.join(OLD).exists());
        dump(&produced, &repos);
        let err = publish(&dumps, NEW, &produced, &db, Path::new("git"), fill(refs)).unwrap_err();
        assert!(err.contains("already there"), "{err}");
        check(&dumps.join(NEW), &dumps, Path::new("git")).unwrap();
    }

    #[test]
    fn a_dump_without_its_sealing_keys_fails_the_backup_and_keeps_the_good_set() {
        let dir = tempfile::tempdir().unwrap();
        let (db, repos, dumps, refs) = with_good_set(dir.path());
        let restored = dir.path().join("restored");
        unpack(&dumps.join(OLD), &restored).unwrap();
        let keys = crate::app_ini::read_secrets(&restored.join(APP_INI_RELATIVE)).unwrap();
        assert_eq!(keys["security.SECRET_KEY"], "sk-1", "the good set restores the sealing key");
        let produced = dir.path().join("new.tar.gz");
        for ini in [None, Some("[security]\nSECRET_KEY = sk-1\n")] {
            dump_with(&produced, &repos, ini);
            let err = publish(&dumps, NEW, &produced, &db, Path::new("git"), fill(refs.clone())).unwrap_err();
            assert!(err.contains("sealing keys") && err.contains("previous set is unchanged"), "{err}");
            only_old_left(&dumps);
        }
    }

    #[test]
    fn overlapping_backups_take_turns() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path().join("forge"));
        let held = lock(&paths.dumps()).unwrap();
        // A second process opens the lock file on its own handle: the same as a second open here.
        assert!(lock(&paths.dumps()).unwrap_err().contains("another backup"));
        let forgejo = Forgejo::new(&paths, &dir.path().join("install"));
        let err = take(&forgejo, Path::new("git"), "n").unwrap_err();
        assert!(err.contains("another backup"), "{err}");
        assert!(!paths.data().join("dumps").exists(), "the refused backup staged nothing");
        drop(held);
        let again = std::thread::spawn({
            let dumps = paths.dumps();
            move || lock(&dumps).is_ok()
        });
        assert!(again.join().unwrap());
    }

    #[test]
    fn read_only_git_objects_and_long_paths_clean_up_and_pass_fsck() {
        let dir = tempfile::tempdir().unwrap();
        let deep = dir.path().join("a".repeat(40)).join("b".repeat(40));
        fs::create_dir_all(&deep).unwrap();
        let (db, repos) = forge(&deep);
        git(&repos.join("forge-admin/p1.git"), &["commit-graph", "write", "--reachable"]);
        repositories_sound(&repos, Path::new("git")).unwrap();
        let refs = repository_refs(&repos, Path::new("git")).unwrap();

        let dumps = deep.join("dumps");
        let produced = deep.join("old.tar.gz");
        dump(&produced, &repos);
        publish(&dumps, OLD, &produced, &db, Path::new("git"), fill(refs)).unwrap();

        // Read-only `0444` files inside a failed `.partial` tree are still removed cleanly.
        dump(&produced, &repos);
        let err = publish(&dumps, NEW, &produced, &db, Path::new("git"), |partial| {
            let ro_dir = partial.join("objects").join("pack");
            fs::create_dir_all(&ro_dir).unwrap();
            let ro_file = ro_dir.join("pack-0000.idx");
            fs::write(&ro_file, b"ro").unwrap();
            let mut perms = fs::metadata(&ro_file).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(&ro_file, perms).unwrap();
            Err("simulated failure with read-only object".into())
        })
        .unwrap_err();
        assert!(err.contains("simulated failure") && err.contains("previous set is unchanged"), "{err}");
        only_old_left(&dumps);
        remove_tree(&deep);
        assert!(!deep.exists());
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Stop {
        /// The process ends before the rename: no line of `install` runs after it.
        Cut,
        /// The rename itself fails.
        Fail,
    }

    thread_local! {
        /// Before which rename the restore stops, by the start of the moved folder's name; once.
        static STOP: std::cell::Cell<Option<(&'static str, Stop)>> = const { std::cell::Cell::new(None) };
    }

    pub(super) fn before_move(from: &Path) -> std::io::Result<()> {
        let Some((name, stop)) = STOP.get() else { return Ok(()) };
        if !from.file_name().unwrap().to_string_lossy().starts_with(name) {
            return Ok(());
        }
        STOP.set(None);
        assert!(stop == Stop::Fail, "the restore is cut off here");
        Err(std::io::Error::other("the rename fails here"))
    }

    const FIRST_RENAME: &str = "data";
    const SECOND_RENAME: &str = "data.restoring-";
    const JOURNAL: &str = "restore-journal.json";

    /// Keeps its calls in `calls`; `admin regenerate hooks` fails while `hooks-fail` is there.
    const FAKE_FORGEJO: &str = r#"use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let here = std::env::current_exe().unwrap();
    let calls = here.with_file_name("calls");
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(calls).unwrap();
    writeln!(log, "{}", args[0]).unwrap();
    std::process::exit((args[0] == "admin" && here.with_file_name("hooks-fail").exists()) as i32);
}
"#;

    /// A node whose data folder holds `former.txt`, and a set with a repository and a secret.
    struct Node {
        _dir: tempfile::TempDir,
        forgejo: Forgejo,
        install: PathBuf,
        set: PathBuf,
    }

    impl Node {
        fn new() -> Node {
            let dir = tempfile::tempdir().unwrap();
            let (_, _, dumps, _) = with_good_set(dir.path());
            let set = dumps.join(OLD);
            fs::write(set.join("secrets.json"), r#"{"admin-token": "the-set's"}"#).unwrap();
            let install = dir.path().join("install");
            fs::create_dir_all(&install).unwrap();
            let paths = Paths::at(dir.path().join("forge"));
            let forgejo = Forgejo::new(&paths, &install);
            let source = dir.path().join("forgejo.rs");
            fs::write(&source, FAKE_FORGEJO).unwrap();
            let out = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
                .args(["--edition", "2024", "-o"])
                .arg(&forgejo.program)
                .arg(&source)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            fs::create_dir_all(paths.repositories()).unwrap();
            fs::write(paths.data().join("former.txt"), "former").unwrap();
            write_secret(&paths, "admin-token", "the-former").unwrap();
            Node { _dir: dir, forgejo, install, set }
        }

        fn restore(&self) -> Result<Option<PathBuf>, String> {
            install(&self.set, &self.forgejo, "n", "ragon")
        }

        fn cut_restore_before(&self, rename: &'static str) {
            STOP.set(Some((rename, Stop::Cut)));
            let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.restore()));
            assert!(cut.is_err() && STOP.get().is_none(), "the restore was not cut off");
        }

        /// The service's start, to the end of the stand-in for Forgejo.
        fn start(&self) -> i32 {
            let serve = crate::serve::Serve {
                host: "n".into(),
                node_id: "n".into(),
                run_user: "ragon".into(),
                ports: crate::app_ini::Ports { http: 1, ssh: 2 },
                found: Some(Vec::new()),
                ready_within: std::time::Duration::ZERO,
            };
            crate::serve::serve(&self.forgejo.paths, &self.install, &serve)
        }

        fn calls(&self) -> Vec<String> {
            let calls = fs::read_to_string(self.install.join("calls")).unwrap_or_default();
            calls.lines().map(str::to_string).collect()
        }

        /// The folders beside the data folder whose names start so.
        fn beside(&self, name: &str) -> Vec<PathBuf> {
            let all = fs::read_dir(&self.forgejo.paths.root).unwrap().flatten().map(|e| e.path());
            all.filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(name)).collect()
        }

        fn has_the_sets_data(&self) -> bool {
            let paths = &self.forgejo.paths;
            paths.repositories().join("forge-admin/p1.git").is_dir() && !paths.data().join("former.txt").exists()
        }

        fn has_the_former_data(&self) -> bool {
            self.forgejo.paths.data().join("former.txt").is_file()
        }

        fn token(&self) -> Option<String> {
            read_secret(&self.forgejo.paths, "admin-token").unwrap()
        }
    }

    #[test]
    fn an_interrupted_swap_is_finished_at_the_next_start() {
        // An installer's run (`secure`) or an older version leaves an empty data folder in the gap.
        for (rename, empty_data) in [(SECOND_RENAME, false), (SECOND_RENAME, true), (FIRST_RENAME, false)] {
            let node = Node::new();
            node.cut_restore_before(rename);
            if empty_data {
                crate::settings::make_folders(&node.forgejo.paths).unwrap();
            }
            assert_eq!(node.start(), 0);
            assert!(node.has_the_sets_data(), "bug #6807: the forge started without the set's data ({rename})");
            assert_eq!(node.token().as_deref(), Some("the-set's"));
            assert_eq!(node.calls(), ["admin", "web"], "the hooks are written before Forgejo runs");
            let kept = node.beside("data.before-");
            assert!(kept.len() == 1 && kept[0].join("former.txt").is_file(), "{kept:?}");
            assert!(node.beside("data.restoring-").is_empty() && node.beside(JOURNAL).is_empty());
        }
    }

    #[test]
    fn an_interrupted_swap_whose_new_data_is_gone_puts_the_former_folder_back() {
        for empty_data in [false, true] {
            let node = Node::new();
            node.cut_restore_before(SECOND_RENAME);
            remove_tree(&node.beside("data.restoring-")[0]);
            if empty_data {
                crate::settings::make_folders(&node.forgejo.paths).unwrap();
            }
            assert_eq!(node.start(), 0);
            assert!(node.has_the_former_data(), "bug #6807: the forge started without its former data");
            assert_eq!(node.token().as_deref(), Some("the-former"));
            assert!(node.beside("data.before-").is_empty() && node.beside(JOURNAL).is_empty());
        }
    }

    #[test]
    fn a_failed_rename_puts_the_former_folder_back_at_once() {
        for rename in [SECOND_RENAME, FIRST_RENAME] {
            let node = Node::new();
            STOP.set(Some((rename, Stop::Fail)));
            let why = node.restore().unwrap_err();
            assert!(why.contains("the rename fails here"), "{why}");
            assert!(node.has_the_former_data(), "bug #6807: the former data folder is not back");
            assert!(node.beside("data.").is_empty() && node.beside(JOURNAL).is_empty());
            assert_eq!(node.start(), 0);
            assert!(node.has_the_former_data(), "a restore that was put back is not finished later");
        }
    }

    #[test]
    fn a_swap_that_cannot_be_settled_keeps_the_forge_stopped() {
        let node = Node::new();
        node.cut_restore_before(SECOND_RENAME);
        // A restore that still runs holds the lock.
        let running = lock(&node.forgejo.paths.dumps()).unwrap();
        assert_eq!(node.start(), crate::serve::REFUSED, "bug #6807: the forge started in the middle of a restore");
        drop(running);
        let journal = node.forgejo.paths.root.join(JOURNAL);
        let whole = fs::read_to_string(&journal).unwrap();
        for damaged in ["", "{}", &whole.replace("data.", "../data.")] {
            fs::write(&journal, damaged).unwrap();
            assert_eq!(node.start(), crate::serve::REFUSED, "{damaged}");
        }
        assert!(node.calls().is_empty() && !node.forgejo.paths.data().exists());
        fs::write(&journal, whole).unwrap();
        assert_eq!(node.start(), 0);
        assert!(node.has_the_sets_data());
    }

    #[test]
    fn a_restore_cut_off_after_the_swap_gets_its_secrets_and_hooks_at_the_next_start() {
        let node = Node::new();
        let hooks_fail = node.install.join("hooks-fail");
        fs::write(&hooks_fail, "").unwrap();
        assert!(node.restore().unwrap_err().contains("regenerate hooks"));
        write_secret(&node.forgejo.paths, "admin-token", "the-former").unwrap();
        assert_eq!(node.start(), crate::serve::REFUSED, "bug #6807: the forge started without its hooks");
        fs::remove_file(&hooks_fail).unwrap();
        assert_eq!(node.start(), 0);
        assert_eq!(node.calls(), ["admin", "admin", "admin", "web"]);
        assert!(node.has_the_sets_data() && node.token().as_deref() == Some("the-set's"));
        assert!(node.beside(JOURNAL).is_empty());
    }

    #[test]
    fn a_second_restore_first_settles_the_one_that_was_broken_off() {
        let node = Node::new();
        node.cut_restore_before(SECOND_RENAME);
        // The folders kept aside are named by the second.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let aside = node.restore().unwrap();
        assert!(aside.is_some(), "bug #6807: the second restore found no data folder");
        assert!(node.has_the_sets_data() && node.beside("data.restoring-").is_empty());
        let kept = node.beside("data.before-");
        assert!(kept.len() == 2 && kept.iter().any(|k| k.join("former.txt").is_file()), "{kept:?}");
        assert!(node.beside(JOURNAL).is_empty());
    }
}
