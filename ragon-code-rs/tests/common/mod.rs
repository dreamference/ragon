//! A fixture repository for the router's tests: the sources of tests/fixtures/code_index/src in a
//! fresh git repository, with the recorded stores installed as a real index run would install
//! them. Nothing here needs codebase-memory, scip-python, rust-analyzer or the scip CLI.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

use ragon_code::index::store;
use ragon_code::manifest::{GraphSnapshot, RunEntry};
use ragon_code::paths::Repo;

pub fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/code_index")
}

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub repo: Repo,
    pub graph_db: PathBuf,
    pub project: String,
    pub home: PathBuf,
}

/// The git every fixture repository is built with.
pub fn git_program() -> Command {
    let mut command = Command::new("git");
    // Nothing of the caller's: GIT_DIR would send `add -A` into their repository, and their
    // configuration may hold hooks and signing.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command.env("GIT_CONFIG_NOSYSTEM", "1").env(
        "GIT_CONFIG_GLOBAL",
        if cfg!(windows) { "NUL" } else { "/dev/null" },
    );
    command
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_program()
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@localhost",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A path as git and a person spell it: without the `\\?\` prefix `canonicalize` adds on Windows.
pub fn plain_path(path: &str) -> String {
    match path.strip_prefix(r"\\?\") {
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => rest.to_string(),
        },
        None => path.to_string(),
    }
}

/// The `[projects."<path>"]` header of the Codex configuration for `path`.
pub fn project_table(path: &str) -> String {
    // Quoted by TOML's own rule: a Windows path is full of backslashes.
    let key = toml::Value::String(plain_path(path));
    format!("[projects.{key}]")
}

/// `path` for a git configuration file, which reads a backslash as an escape.
pub fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Builds the fixture repository with both layers installed at its first commit.
pub fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    copy_tree(&fixture_dir().join("src"), &root);
    git(&root, &["init", "-q"]);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "fixture"]);
    let repo = Repo {
        root: root.clone(),
        main_root: root.clone(),
        is_git: true,
    };
    let stores = fixture_dir().join("stores");
    let graph_db = dir.path().join("graph.db");
    std::fs::copy(stores.join("graph.db"), &graph_db).unwrap();
    let project = rusqlite::Connection::open(&graph_db)
        .unwrap()
        .query_row(
            "SELECT name FROM projects WHERE name NOT LIKE '%::%'",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap();
    let commit = git(&root, &["rev-parse", "HEAD"]);
    for (indexer, root_dir, name) in [
        ("scip-python", "shapes", "shapes"),
        ("rust-analyzer", "geom", "geom"),
        ("scip-typescript", "tsgeom", "tsgeom"),
    ] {
        let work = dir.path().join(format!("{name}.db"));
        std::fs::copy(stores.join(format!("{name}.db")), &work).unwrap();
        let prefix = format!("{root_dir}/");
        let entry = RunEntry {
            indexer: indexer.to_string(),
            root: root_dir.to_string(),
            path_prefix: prefix.clone(),
            version: "fixture".to_string(),
            commit: Some(commit.clone()),
            file_hashes: store::stamp_root(&repo, ""),
            ..RunEntry::default()
        };
        store::install(&repo, entry, &work, &stores.join(format!("{name}.scip"))).unwrap();
    }
    GraphSnapshot {
        commit: Some(commit),
        status: "ok".into(),
        ..GraphSnapshot::default()
    }
    .save(&repo.scip_dir())
    .unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    Fixture {
        dir,
        repo,
        graph_db,
        project,
        home,
    }
}

impl Fixture {
    /// Runs the built `ragon-code` in the fixture repository, with the recorded graph.
    pub fn run(&self, args: &[&str]) -> (i32, String) {
        self.run_in(&self.repo.root, args, &[])
    }

    pub fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> (i32, String) {
        self.run_in(&self.repo.root, args, env)
    }

    pub fn run_in(&self, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> (i32, String) {
        let mut command = self.command_in(cwd, args);
        for (key, value) in env {
            command.env(key, value);
        }
        let out = command.output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.code().unwrap_or(-1), text)
    }

    /// The command, isolated from the machine, for callers that spawn it themselves.
    pub fn command(&self, args: &[&str]) -> Command {
        self.command_in(&self.repo.root, args)
    }

    fn command_in(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ragon-code"));
        command
            .args(args)
            .current_dir(cwd)
            .env("RAGON_CODE_GRAPH_DB", &self.graph_db)
            .env("RAGON_CODE_PROJECT", &self.project)
            .env("HOME", &self.home)
            .env_remove("DREAMFERENCE_CONFIG_PATH")
            .env_remove("CODEX_HOME")
            .env_remove("RAGON_CODE_STATE_DIR")
            .env_remove("RAGON_CODE_ROOT")
            // Nothing a test runs may reach the machine's own runtime directory, tools or caches.
            .env("XDG_RUNTIME_DIR", self.dir.path().join("run"))
            // No systemd bus: as inside Codex's sandbox, and so no test can create a real scope.
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .env("RAGON_CODE_TOOLS_DIR", self.dir.path().join("no-tools"))
            .env(
                "RAGON_CODE_INDEXERS_DIR",
                self.dir.path().join("no-indexers"),
            )
            .env("RAGON_CODE_SCRATCH_DIR", self.dir.path().join("scratch"))
            .env("CBM_CACHE_DIR", self.dir.path().join("cbm-cache"));
        command
    }

    pub fn write(&self, rel: &str, content: &str) {
        let path = self.repo.root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    pub fn append(&self, rel: &str, content: &str) {
        let mut text = std::fs::read_to_string(self.repo.root.join(rel)).unwrap();
        text.push_str(content);
        self.write(rel, &text);
    }

    pub fn commit(&self, message: &str) {
        git(&self.repo.root, &["add", "-A"]);
        git(&self.repo.root, &["commit", "-qm", message]);
    }
}

/// A systemd user manager of a test's own, with its own runtime directory, so an index run's
/// slice, scopes and admission locks are not the account's. The account's manager only hosts it,
/// as one delegated unit; a command is started by the private manager, inside that unit's cgroup,
/// so the scopes it asks for can be made there. Its environment is empty but for what is given.
#[cfg(target_os = "linux")]
pub struct PrivateUserManager {
    dir: tempfile::TempDir,
    host_runtime: PathBuf,
    unit: String,
}

#[cfg(target_os = "linux")]
impl PrivateUserManager {
    /// None where `host_runtime` reaches no user manager that can start another.
    pub fn start(host_runtime: &Path) -> Option<PrivateUserManager> {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let systemd = ["/usr/lib/systemd/systemd", "/lib/systemd/systemd"]
            .into_iter()
            .find(|p| Path::new(p).exists())?;
        // Short: the manager's sockets must fit in a socket address.
        let dir = tempfile::Builder::new()
            .prefix("um")
            .tempdir_in("/tmp")
            .unwrap();
        for name in ["run", "home"] {
            let path = dir.path().join(name);
            std::fs::create_dir(&path).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let manager = PrivateUserManager {
            host_runtime: host_runtime.to_path_buf(),
            unit: format!(
                "ragon-test-manager-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ),
            dir,
        };
        let runtime = manager.runtime();
        let started = Command::new("systemd-run")
            .args(["--user", "--quiet", "--collect", "-p", "Delegate=yes"])
            // Gone by itself if a killed test never stops it.
            .args(["-p", "RuntimeMaxSec=1800"])
            .arg(format!("--unit={}", manager.unit))
            .arg(format!("--setenv=XDG_RUNTIME_DIR={}", runtime.display()))
            .arg(format!(
                "--setenv=HOME={}",
                manager.dir.path().join("home").display()
            ))
            .arg(format!(
                "--setenv=DBUS_SESSION_BUS_ADDRESS=unix:path={}/bus",
                runtime.display()
            ))
            .args([systemd, "--user"])
            .env("XDG_RUNTIME_DIR", host_runtime)
            .output()
            .is_ok_and(|out| out.status.success());
        if !started {
            return None;
        }
        for _ in 0..200 {
            if manager
                .systemctl(&["show-environment"])
                .output()
                .is_ok_and(|out| out.status.success())
            {
                return Some(manager);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        None
    }

    pub fn runtime(&self) -> PathBuf {
        self.dir.path().join("run")
    }

    /// `systemctl --user` of the private manager.
    pub fn systemctl(&self, args: &[&str]) -> Command {
        let mut command = Command::new("systemctl");
        command
            .arg("--user")
            .args(args)
            .env("XDG_RUNTIME_DIR", self.runtime())
            .env_remove("DBUS_SESSION_BUS_ADDRESS");
        command
    }

    /// `program` run by the private manager in `cwd`, its output and exit status passed back,
    /// with `env` (a later value of a name wins) and nothing else inherited.
    pub fn command(
        &self,
        cwd: &Path,
        program: &str,
        env: &[(&str, std::ffi::OsString)],
        args: &[&str],
    ) -> Command {
        let mut command = Command::new("systemd-run");
        command
            .args([
                "--user",
                "--quiet",
                "--collect",
                "--wait",
                "--pipe",
                "--same-dir",
            ])
            .args(["--", "/usr/bin/env", "-i"])
            .current_dir(cwd)
            .env("XDG_RUNTIME_DIR", self.runtime())
            .env_remove("DBUS_SESSION_BUS_ADDRESS");
        let runtime = ("XDG_RUNTIME_DIR", self.runtime().into_os_string());
        for (name, value) in std::iter::once(&runtime).chain(env) {
            let mut pair = std::ffi::OsString::from(format!("{name}="));
            pair.push(value);
            command.arg(pair);
        }
        command.arg(program).args(args);
        command
    }
}

#[cfg(target_os = "linux")]
impl Drop for PrivateUserManager {
    fn drop(&mut self) {
        let _ = Command::new("systemctl")
            .args(["--user", "stop", &self.unit])
            .env("XDG_RUNTIME_DIR", &self.host_runtime)
            .output();
    }
}
