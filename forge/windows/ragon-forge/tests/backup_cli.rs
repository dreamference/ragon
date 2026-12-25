//! `ragon-forge backup` and `restore --check` end to end, with a stand-in for `forgejo dump` that
//! packs a prepared folder: a dump without the sealing keys in its `app.ini` fails the backup and
//! the previous set, which holds them, stays and still restores.
#![cfg(unix)]

use std::path::Path;
use std::process::{Command, Output};

use ragon_forge_native::settings::Paths;
use ragon_forge_native::sqlite;

const SEALED: &str = "[security]\nSECRET_KEY = sk-1\nINTERNAL_TOKEN = it-1\n[oauth2]\nJWT_SECRET = jwt-1\n[server]\nLFS_JWT_SECRET = lfs-1\n";

/// `forgejo dump ... --file F` packs `<install>/dump-from` into F; its `repos` links to the live
/// repositories, which go in as files (`-h`), as Forgejo's dump copies the repository tree.
const FAKE_FORGEJO: &str = r#"#!/bin/sh
here=$(dirname "$0")
# `forgejo admin regenerate hooks` after a restore: succeeds, and leaves a trace of its own.
if [ "$1" = "admin" ]; then echo "$@" >> "$here/admin-calls"; exit 0; fi
while [ $# -gt 0 ]; do
  if [ "$1" = "--file" ]; then out=$2; fi
  shift
done
exec tar -czhf "$out" -C "$here/dump-from" .
"#;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@forge.invalid"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn forge(root: &Path, install: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ragon-forge"))
        .args(args)
        .arg("--root")
        .arg(root)
        .env("RAGON_FORGE_INSTALL", install)
        .output()
        .unwrap()
}

fn sets(paths: &Paths) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(paths.dumps())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != ".backup.lock")
        .collect();
    names.sort();
    names
}

#[test]
fn a_backup_without_the_sealing_keys_keeps_the_set_that_has_them() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("forge");
    let paths = Paths::at(&root);
    std::fs::create_dir_all(paths.database().parent().unwrap()).unwrap();
    sqlite::execute(&paths.database(), "CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (1);").unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    std::fs::write(work.join("a.txt"), "hi\n").unwrap();
    git(&work, &["add", "a.txt"]);
    git(&work, &["commit", "-q", "-m", "one"]);
    let repo = paths.repositories().join("forge-admin").join("p1.git");
    std::fs::create_dir_all(repo.parent().unwrap()).unwrap();
    git(dir.path(), &["clone", "-q", "--bare", work.to_str().unwrap(), repo.to_str().unwrap()]);

    let install = dir.path().join("install");
    let from = install.join("dump-from");
    std::fs::create_dir_all(from.join("custom/conf")).unwrap();
    std::fs::write(install.join("forgejo"), FAKE_FORGEJO).unwrap();
    std::fs::set_permissions(install.join("forgejo"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(from.join("forgejo-db.sql"), "CREATE TABLE t (x INTEGER);\n").unwrap();
    std::fs::write(from.join("custom/conf/app.ini"), SEALED).unwrap();
    std::os::unix::fs::symlink(paths.repositories(), from.join("repos")).unwrap();

    // A per-repository scope override, a backup input that exists only in the secrets folder.
    let override_json = r#"{"default_scope": "off", "repositories": {"forge-admin/p1": {"scope": "full"}}}"#;
    std::fs::create_dir_all(paths.secrets()).unwrap();
    std::fs::write(paths.secrets().join("repositories.json"), override_json).unwrap();

    let first = forge(&root, &install, &["backup", "--node-id", "n"]);
    assert!(first.status.success(), "{}", String::from_utf8_lossy(&first.stderr));
    let good = sets(&paths);
    assert_eq!(good.len(), 1);
    let check = forge(&root, &install, &["restore", "--check"]);
    assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
    // The set named after the flags is the operand, not `--root`.
    let named = paths.dumps().join(&good[0]);
    let check = forge(&root, &install, &["restore", "--check", named.to_str().unwrap()]);
    assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));

    // The next night's dump lost its app.ini (or kept it without the keys).
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::remove_file(from.join("custom/conf/app.ini")).unwrap();
    let second = forge(&root, &install, &["backup", "--node-id", "n"]);
    let err = String::from_utf8_lossy(&second.stderr);
    assert_eq!(second.status.code(), Some(3), "{err}");
    assert!(err.contains("sealing keys") && err.contains("previous set is unchanged"), "{err}");
    assert_eq!(sets(&paths), good, "the set with the keys stays, nothing half-made is left");
    let check = forge(&root, &install, &["restore", "--check"]);
    assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));

    // A night where the override is there but does not read: the backup fails, the set that has
    // it stays (a run as root reads it anyway, so that part is skipped there).
    std::fs::write(from.join("custom/conf/app.ini"), SEALED).unwrap();
    let held = paths.secrets().join("repositories.json");
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&held).is_err() {
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let night = forge(&root, &install, &["backup", "--node-id", "n"]);
        let err = String::from_utf8_lossy(&night.stderr);
        assert_eq!(night.status.code(), Some(3), "{err}");
        assert!(err.contains("repositories.json") && err.contains("does not read"), "{err}");
        assert_eq!(sets(&paths), good, "the set with the override stays");
    }
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o600)).unwrap();
    let kept: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(paths.dumps().join(&good[0]).join("secrets.json")).unwrap())
            .unwrap();
    assert_eq!(kept["repositories.json"], override_json, "the kept set carries the override");

    // A later night: the keys are back, but a blob the branch reaches is gone from the repository.
    let blob = Command::new("git").arg("-C").arg(&repo).args(["rev-parse", "main:a.txt"]).output().unwrap();
    let blob = String::from_utf8_lossy(&blob.stdout).trim().to_string();
    let loose = repo.join("objects").join(&blob[..2]).join(&blob[2..]);
    std::fs::remove_file(&loose).expect("the blob is a loose object in the test's repository");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let third = forge(&root, &install, &["backup", "--node-id", "n"]);
    let err = String::from_utf8_lossy(&third.stderr);
    assert_eq!(third.status.code(), Some(3), "{err}");
    assert!(err.contains("previous set is unchanged"), "{err}");
    assert_eq!(sets(&paths), good, "the readable set stays");
    // The kept set still gives the file back.
    let out = dir.path().join("from-kept");
    ragon_forge_native::backup::unpack(&paths.dumps().join(&good[0]), &out).unwrap();
    let kept = out.join("git/repositories/forge-admin/p1.git");
    let show = Command::new("git").arg("--git-dir").arg(&kept).args(["show", "main:a.txt"]).output().unwrap();
    assert!(show.status.success(), "{}", String::from_utf8_lossy(&show.stderr));
    assert_eq!(show.stdout, b"hi\n");
    // And a set taken from the damaged repository would not pass the restore check either.
    let damaged = ragon_forge_native::backup::repositories_sound(&paths.repositories(), Path::new("git"));
    assert!(damaged.unwrap_err().contains("missing or damaged"));
}

/// A forge with one repository, a stand-in `forgejo`, and the override secret, as the backup test has.
fn live_forge(dir: &Path) -> (std::path::PathBuf, Paths, std::path::PathBuf, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let root = dir.join("forge");
    let paths = Paths::at(&root);
    std::fs::create_dir_all(paths.database().parent().unwrap()).unwrap();
    sqlite::execute(&paths.database(), "CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (1);").unwrap();
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    std::fs::write(work.join("a.txt"), "hi\n").unwrap();
    git(&work, &["add", "a.txt"]);
    git(&work, &["commit", "-q", "-m", "one"]);
    let repo = paths.repositories().join("forge-admin").join("p1.git");
    std::fs::create_dir_all(repo.parent().unwrap()).unwrap();
    git(dir, &["clone", "-q", "--bare", work.to_str().unwrap(), repo.to_str().unwrap()]);
    let install = dir.join("install");
    let from = install.join("dump-from");
    std::fs::create_dir_all(from.join("custom/conf")).unwrap();
    std::fs::write(install.join("forgejo"), FAKE_FORGEJO).unwrap();
    std::fs::set_permissions(install.join("forgejo"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(from.join("forgejo-db.sql"), "CREATE TABLE t (x INTEGER);\n").unwrap();
    std::fs::write(from.join("custom/conf/app.ini"), SEALED).unwrap();
    std::os::unix::fs::symlink(paths.repositories(), from.join("repos")).unwrap();
    std::fs::create_dir_all(paths.secrets()).unwrap();
    std::fs::write(paths.secrets().join("repositories.json"), r#"{"default_scope": "full"}"#).unwrap();
    (root, paths, install, repo)
}

/// `restore SET` puts the data of a backup back: the database, the repository, the secrets; the
/// damaged data folder is kept aside, and the forge's hooks are regenerated.
#[test]
fn restore_set_brings_back_the_data_of_a_backup_and_keeps_the_damaged_folder() {
    let dir = tempfile::tempdir().unwrap();
    let (root, paths, install, repo) = live_forge(dir.path());
    let taken = forge(&root, &install, &["backup", "--node-id", "n"]);
    assert!(taken.status.success(), "{}", String::from_utf8_lossy(&taken.stderr));
    let set = paths.dumps().join(&sets(&paths)[0]);
    let good_db = std::fs::read(set.join("forgejo.db")).unwrap();

    // The damage: the repository is lost, the database has a row the set does not, a secret is gone.
    std::fs::remove_dir_all(&repo).unwrap();
    sqlite::execute(&paths.database(), "INSERT INTO t VALUES (2);").unwrap();
    std::fs::remove_file(paths.secrets().join("repositories.json")).unwrap();
    let damaged_db = std::fs::read(paths.database()).unwrap();
    assert_ne!(damaged_db, good_db);

    let out = forge(&root, &install, &["restore", set.to_str().unwrap()]);
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{stderr}");
    assert!(stdout.contains("forge restored from"), "{stdout}");
    // The data is the set's again.
    assert_eq!(std::fs::read(paths.database()).unwrap(), good_db);
    assert_eq!(sqlite::integrity(&paths.database()).unwrap(), "ok");
    let show = Command::new("git").arg("--git-dir").arg(&repo).args(["show", "main:a.txt"]).output().unwrap();
    assert!(show.status.success(), "{}", String::from_utf8_lossy(&show.stderr));
    assert_eq!(show.stdout, b"hi\n");
    assert_eq!(
        std::fs::read_to_string(paths.secrets().join("repositories.json")).unwrap(),
        r#"{"default_scope": "full"}"#
    );
    // The sealing keys came back in the re-rendered app.ini, and the hooks were regenerated.
    let ini = std::fs::read_to_string(paths.app_ini()).unwrap();
    assert!(ini.contains("SECRET_KEY = sk-1") && ini.contains("INTERNAL_TOKEN = it-1"), "{ini}");
    let calls = std::fs::read_to_string(install.join("admin-calls")).unwrap();
    assert!(calls.trim().starts_with("admin regenerate hooks --config "), "{calls}");
    // What was there before is kept, not deleted.
    let aside = stdout.lines().find_map(|l| l.strip_prefix("the previous data folder is kept at ")).unwrap();
    assert_eq!(std::fs::read(Path::new(aside).join("data/forgejo.db")).unwrap(), damaged_db);
}

/// A set that does not restore is refused before anything is moved.
#[test]
fn restore_set_with_a_broken_set_leaves_the_data_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (root, paths, install, _repo) = live_forge(dir.path());
    let taken = forge(&root, &install, &["backup", "--node-id", "n"]);
    assert!(taken.status.success(), "{}", String::from_utf8_lossy(&taken.stderr));
    let set = paths.dumps().join(&sets(&paths)[0]);
    std::fs::write(set.join("dump.tar.gz"), b"not an archive").unwrap();
    let before = std::fs::read(paths.database()).unwrap();
    let out = forge(&root, &install, &["restore", set.to_str().unwrap()]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("does not restore"), "{err}");
    assert_eq!(std::fs::read(paths.database()).unwrap(), before, "the live data is untouched");
    assert!(!root.join("data.restoring-0").exists());
    let leftovers: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("data."))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}
