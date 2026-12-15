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
pub fn repository_refs(root: &Path, git: &Path) -> Option<Refs> {
    let mut found = Refs::new();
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
    for repo in repos {
        let out = Command::new(git)
            .arg("-C")
            .arg(&repo)
            .args(["for-each-ref", "--format=%(refname) %(objectname)"])
            .env("GIT_CONFIG_NOSYSTEM", "1")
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

/// Takes a set of this node's forge into `paths.dumps()`, keeping only the newest set there.
pub fn take(forgejo: &Forgejo, git: &Path, node_id: &str) -> Result<PathBuf, String> {
    let paths = &forgejo.paths;
    let name = set_name(now());
    let scratch = paths.data().join("dumps");
    fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    let produced = scratch.join(format!("{name}.tar.gz"));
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
    publish(&paths.dumps(), &name, &produced, &paths.database(), |folder| {
        let manifest = json!({"set": name, "node": node_id, "taken": now(), "refs": refs});
        fs::write(folder.join("manifest.json"), serde_json::to_string_pretty(&manifest).unwrap_or_default())
            .map_err(|e| e.to_string())?;
        let mut secrets = serde_json::Map::new();
        for key in SECRET_FILES.iter().chain([&DENYLIST_KEY]) {
            if let Some(value) = read_secret(paths, key) {
                secrets.insert((*key).to_string(), Value::String(value));
            }
        }
        write_private(&folder.join("secrets.json"), &Value::Object(secrets).to_string()).map_err(|e| e.to_string())?;
        for (full, repo_refs) in &refs {
            let Some((owner, repo)) = full.split_once('/') else { continue };
            let dir = paths.repositories().join(owner).join(format!("{repo}.git"));
            if !repo_refs.is_empty() && size(&dir) < BUNDLE_LIMIT_BYTES {
                let _ = Command::new(git)
                    .arg("-C")
                    .arg(&dir)
                    .args(["bundle", "create", "--quiet"])
                    .arg(folder.join("bundles").join(format!("{owner}__{repo}.bundle")))
                    .arg("--all")
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .output();
            }
        }
        Ok(())
    })
}

/// Builds the set in a hidden folder beside the kept one: the dump, a database snapshot that
/// passes SQLite's integrity check, then what `fill` writes (manifest, secrets, bundles). Only
/// a set that `unpack` would accept is renamed into place, and only then are the older sets
/// removed, so a failed step fails the backup and leaves the previous good set as it was.
fn publish(
    dumps: &Path,
    name: &str,
    produced: &Path,
    database: &Path,
    fill: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let partial = dumps.join(format!(".{name}.partial"));
    let folder = dumps.join(name);
    let built = (|| {
        let _ = fs::remove_dir_all(&partial);
        fs::create_dir_all(partial.join("bundles")).map_err(|e| e.to_string())?;
        fs::rename(produced, partial.join("dump.tar.gz")).map_err(|e| e.to_string())?;
        let db = partial.join("forgejo.db");
        sqlite::snapshot(database, &db).map_err(|e| format!("the database snapshot failed: {e}"))?;
        match sqlite::integrity(&db)? {
            ok if ok == "ok" => {}
            bad => return Err(format!("the database snapshot fails its integrity check: {bad}")),
        }
        fill(&partial)?;
        manifest(&partial)?;
        if !partial.join("secrets.json").is_file() {
            return Err("the set has no secrets file".into());
        }
        fs::rename(&partial, &folder).map_err(|e| e.to_string())
    })();
    if let Err(why) = built {
        let _ = fs::remove_file(produced);
        let _ = fs::remove_dir_all(&partial);
        return Err(format!("{why}; no set was kept and the previous set is unchanged"));
    }
    for older in fs::read_dir(dumps).into_iter().flatten().flatten() {
        let n = older.file_name().to_string_lossy().into_owned();
        if older.path().is_dir() && n != name && is_set_name(&n) {
            let _ = fs::remove_dir_all(older.path());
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
        let ini = [extract.join(APP_INI_RELATIVE), extract.join("app.ini")].into_iter().find(|p| p.is_file());
        let target_ini = target.join(APP_INI_RELATIVE);
        fs::create_dir_all(target_ini.parent().unwrap_or(target)).map_err(|e| e.to_string())?;
        if let Some(ini) = ini {
            fs::copy(ini, &target_ini).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&extract);
    result.map(|()| manifest)
}

/// Whether a set restores, touching nothing running: restored into a scratch folder, the database
/// checked, every ref compared with the manifest.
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
        Ok(())
    })();
    let _ = fs::remove_dir_all(&target);
    result
}

/// Replaces this node's data folder with the set's (the forge must be stopped), moving the
/// current one aside; restores the set's secrets, re-renders `app.ini` and rewrites the hooks.
/// Returns where the previous data folder went.
pub fn install(set: &Path, forgejo: &Forgejo, host: &str, run_user: &str) -> Result<Option<PathBuf>, String> {
    let paths: &Paths = &forgejo.paths;
    let data = paths.data();
    let building = paths.root.join(format!("data.restoring-{}", now()));
    if let Err(e) = unpack(set, &building) {
        let _ = fs::remove_dir_all(&building);
        return Err(format!("{} does not restore: {e}", set.file_name().unwrap_or_default().to_string_lossy()));
    }
    let aside = if data.exists() {
        let to = paths.root.join(format!("data.before-{}", &set_name(now())[6..]));
        fs::rename(&data, &to).map_err(|e| e.to_string())?;
        Some(to)
    } else {
        None
    };
    fs::rename(&building, &data).map_err(|e| e.to_string())?;
    let text = fs::read_to_string(set.join("secrets.json")).unwrap_or_default();
    if let Ok(Value::Object(secrets)) = serde_json::from_str::<Value>(&text) {
        for key in SECRET_FILES.iter().chain([&DENYLIST_KEY]) {
            if let Some(value) = secrets.get(*key).and_then(Value::as_str).filter(|v| !v.is_empty()) {
                write_secret(paths, key, value).map_err(|e| e.to_string())?;
            }
        }
    }
    crate::app_ini::write(paths, host, crate::settings::ROLE_RECORD, run_user).map_err(|e| e.to_string())?;
    if !forgejo.regenerate_hooks() {
        return Err(
            "the data is in place, but `forgejo admin regenerate hooks` failed: pushes would not run the hooks".into(),
        );
    }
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

    fn good_fill(folder: &Path) -> Result<(), String> {
        fs::write(folder.join("manifest.json"), r#"{"set": "x", "refs": {"a/b": {"refs/heads/main": "0"}}}"#)
            .map_err(|e| e.to_string())?;
        fs::write(folder.join("secrets.json"), "{}").map_err(|e| e.to_string())
    }

    fn previous_set(dumps: &Path) -> PathBuf {
        let old = dumps.join("forge-20261214-063000");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("manifest.json"), "kept").unwrap();
        old
    }

    #[test]
    fn a_failed_snapshot_fails_the_backup_and_keeps_the_previous_set() {
        let dir = tempfile::tempdir().unwrap();
        let dumps = dir.path().join("dumps");
        let old = previous_set(&dumps);
        let produced = dir.path().join("new.tar.gz");
        fs::write(&produced, "dump").unwrap();
        let missing_db = dir.path().join("no-such.db");
        let err = publish(&dumps, "forge-20261215-063000", &produced, &missing_db, good_fill).unwrap_err();
        assert!(err.contains("snapshot") && err.contains("previous set is unchanged"), "{err}");
        assert_eq!(fs::read_to_string(old.join("manifest.json")).unwrap(), "kept");
        let left: Vec<_> = fs::read_dir(&dumps).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, vec![old.file_name().unwrap().to_owned()], "no new or partial set is left");
        assert!(!produced.exists());
    }

    #[test]
    fn a_set_without_refs_is_not_published_either() {
        let dir = tempfile::tempdir().unwrap();
        let dumps = dir.path().join("dumps");
        let old = previous_set(&dumps);
        let db = dir.path().join("live.db");
        sqlite::execute(&db, "CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (1);").unwrap();
        let produced = dir.path().join("new.tar.gz");
        fs::write(&produced, "dump").unwrap();
        let no_refs = |f: &Path| fs::write(f.join("manifest.json"), "{}").map_err(|e| e.to_string());
        assert!(publish(&dumps, "forge-20261215-063000", &produced, &db, no_refs).is_err());
        assert!(old.is_dir() && !dumps.join("forge-20261215-063000").exists());
    }

    #[test]
    fn a_validated_set_replaces_the_previous_one() {
        let dir = tempfile::tempdir().unwrap();
        let dumps = dir.path().join("dumps");
        let old = previous_set(&dumps);
        let db = dir.path().join("live.db");
        sqlite::execute(&db, "CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (1);").unwrap();
        let produced = dir.path().join("new.tar.gz");
        fs::write(&produced, "dump").unwrap();
        let set = publish(&dumps, "forge-20261215-063000", &produced, &db, good_fill).unwrap();
        assert!(set.join("forgejo.db").is_file() && set.join("dump.tar.gz").is_file());
        assert_eq!(sqlite::integrity(&set.join("forgejo.db")).unwrap(), "ok");
        assert!(!old.exists(), "the older set goes only after the new one is in place");
        assert!(!dumps.join(".forge-20261215-063000.partial").exists());
    }
}
