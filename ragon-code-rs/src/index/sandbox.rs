//! The indexing sandbox (spec §9.1): bwrap with no network, the home directory hidden, `/run`
//! hidden (the Docker socket and the user's systemd bus live there, and a Unix socket on a
//! read-only bind is still connectable), and nothing writable except the run's scratch directory
//! and the few paths a plan names explicitly.
//!
//! The argument list is built by a pure function, so its safety properties are tested on the list
//! itself: tmpfs mounts come before every bind (bwrap hides a bind made under a later tmpfs), and
//! no read-write bind lies outside the allowed set.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// What one indexer may see and write.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Spec {
    /// Start with an empty root plus the system runtime and explicit binds.
    #[serde(default)]
    pub restricted_root: bool,
    /// The user's home directory: replaced by an empty tmpfs.
    pub home: PathBuf,
    /// Further directories replaced by an empty tmpfs, for a tool that writes there whatever
    /// `HOME` says.
    #[serde(default)]
    pub hidden: Vec<PathBuf>,
    /// The run's own directory: the only place the indexer writes by default.
    pub scratch: PathBuf,
    /// Bound back read-only after the tmpfs mounts: the source, toolchains, caches, tools.
    pub read_only: Vec<PathBuf>,
    /// Bound read-write. Each must be under `scratch`, or listed in `writable_outside_scratch`.
    pub writable: Vec<PathBuf>,
    /// Read-write binds allowed outside scratch, with the reason (codebase-memory's own cache).
    pub writable_outside_scratch: Vec<(PathBuf, String)>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    pub argv: Vec<String>,
}

/// bwrap's full path: it is started without a `PATH`.
pub fn bwrap() -> String {
    ragon_safegit::programs::find("bwrap").map_or_else(
        |_| "/usr/bin/bwrap".to_string(),
        |path| path.to_string_lossy().into_owned(),
    )
}

/// The bwrap command line for a spec. bwrap stays process 1 of the run with the environment it was
/// started with, which `--clearenv` leaves alone: `env -i` gives it none.
pub fn bwrap_args(spec: &Spec) -> Vec<String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let bwrap = bwrap();
    let mut args: Vec<String> = [
        "/usr/bin/env",
        "-i",
        &bwrap,
        "--die-with-parent",
        "--new-session",
        "--unshare-net",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
    ]
    .iter()
    .map(|a| a.to_string())
    .collect();
    if spec.restricted_root {
        // Keep the shell, linker, compiler support and the scope's memory counter available.
        // None of the host's data directories are mounted by default.
        for path in [
            "/bin",
            "/sbin",
            "/lib",
            "/lib64",
            "/usr/bin",
            "/usr/lib",
            "/usr/lib64",
            "/usr/libexec",
            "/usr/include",
            "/usr/share",
            "/etc/alternatives",
            "/etc/ld.so.cache",
            "/sys/fs/cgroup",
        ] {
            args.extend(["--ro-bind-try".into(), path.into(), path.into()]);
        }
    } else {
        args.extend(["--ro-bind".into(), "/".into(), "/".into()]);
    }
    args.extend([
        "--dev".into(),
        "/dev".into(),
        "--proc".into(),
        "/proc".into(),
    ]);
    // Every tmpfs first: a bind made before a tmpfs that covers it would be hidden again.
    for dir in ["/tmp", "/run", "/var/tmp", "/dev/shm"] {
        args.extend(["--tmpfs".to_string(), dir.to_string()]);
    }
    // Parents first: a tmpfs over an outer directory would cover an inner one made before it.
    let mut emptied: Vec<&PathBuf> = spec.hidden.iter().chain([&spec.home]).collect();
    emptied.sort_by_key(|dir| dir.components().count());
    for dir in emptied {
        args.extend(["--tmpfs".to_string(), s(dir)]);
    }
    // Then the binds, parents before children, read-only before read-write at the same depth.
    let mut binds: Vec<(PathBuf, bool)> =
        spec.read_only.iter().map(|p| (p.clone(), false)).collect();
    binds.push((spec.scratch.clone(), true));
    binds.extend(spec.writable.iter().map(|p| (p.clone(), true)));
    binds.extend(
        spec.writable_outside_scratch
            .iter()
            .map(|(p, _)| (p.clone(), true)),
    );
    binds.sort_by_key(|(p, rw)| (p.components().count(), *rw));
    binds.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    for (path, writable) in binds {
        let flag = if writable { "--bind" } else { "--ro-bind" };
        args.extend([flag.to_string(), s(&path), s(&path)]);
    }
    if spec.restricted_root {
        args.extend(["--remount-ro".into(), "/".into()]);
    }
    args.push("--clearenv".to_string());
    for (key, value) in &spec.env {
        args.extend(["--setenv".to_string(), key.clone(), value.clone()]);
    }
    args.extend(["--chdir".to_string(), s(&spec.cwd), "--".to_string()]);
    args.extend(spec.argv.iter().cloned());
    args
}

/// The read-write binds of an argument list that are neither the scratch directory (or under it)
/// nor explicitly allowed. Empty for a safe list.
pub fn unexpected_writable(args: &[String], spec: &Spec) -> Vec<String> {
    let allowed: Vec<&PathBuf> = spec
        .writable_outside_scratch
        .iter()
        .map(|(p, _)| p)
        .collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--" {
            break;
        }
        if args[i] == "--bind" {
            let path = PathBuf::from(&args[i + 1]);
            if !path.starts_with(&spec.scratch) && !allowed.contains(&&path) {
                out.push(args[i + 1].clone());
            }
            i += 3;
            continue;
        }
        i += 1;
    }
    out
}

/// Where an index run may write, whatever its own spec allows.
#[derive(Debug, Clone)]
pub struct Limits {
    /// The folder that holds the scratch directories; a run's own lies below it.
    pub scratch_base: PathBuf,
    /// The folders a spec may name in `writable_outside_scratch`.
    pub outside: Vec<PathBuf>,
}

/// The read-write binds of a spec's sandbox that `limits` does not allow. Empty for a run that
/// may start.
pub fn over_limits(spec: &Spec, limits: &Limits) -> Vec<String> {
    // `starts_with` compares names: a `..` would lead out of the folder a path begins with.
    let below = |p: &Path, base: &Path| {
        p.strip_prefix(base).is_ok_and(|rest| {
            rest.components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
        })
    };
    let mut out = unexpected_writable(&bwrap_args(spec), spec);
    if spec.scratch == limits.scratch_base || !below(&spec.scratch, &limits.scratch_base) {
        out.push(spec.scratch.to_string_lossy().into_owned());
    }
    out.extend(
        spec.writable
            .iter()
            .filter(|p| !below(p, &spec.scratch))
            .map(|p| p.to_string_lossy().into_owned()),
    );
    out.extend(
        spec.writable_outside_scratch
            .iter()
            .filter(|(p, _)| !limits.outside.contains(p))
            .map(|(p, _)| p.to_string_lossy().into_owned()),
    );
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Spec {
        Spec {
            restricted_root: false,
            home: "/home/u".into(),
            hidden: vec![],
            scratch: "/tmp/ragon-index-x".into(),
            read_only: vec![
                "/home/u/.cargo".into(),
                "/home/u/.rustup".into(),
                "/home/u/src/repo".into(),
            ],
            writable: vec!["/tmp/ragon-index-x/out".into()],
            writable_outside_scratch: vec![],
            env: vec![("PATH".into(), "/usr/bin".into())],
            cwd: "/home/u/src/repo".into(),
            argv: vec!["rust-analyzer".into(), "scip".into(), ".".into()],
        }
    }

    #[test]
    fn nothing_writable_outside_scratch() {
        let spec = spec();
        let args = bwrap_args(&spec);
        assert!(unexpected_writable(&args, &spec).is_empty(), "{args:?}");
        let mut bad = spec.clone();
        bad.writable.push("/home/u/.cargo".into());
        assert_eq!(
            unexpected_writable(&bwrap_args(&bad), &bad),
            vec!["/home/u/.cargo".to_string()]
        );
    }

    #[test]
    fn a_spec_is_held_to_the_limits_not_to_its_own_list() {
        let limits = Limits {
            scratch_base: "/tmp".into(),
            outside: vec!["/home/u/.cache/cbm".into()],
        };
        let mut good = spec();
        good.writable_outside_scratch = vec![("/home/u/.cache/cbm".into(), "graph".into())];
        assert!(over_limits(&good, &limits).is_empty());
        let over = |change: &dyn Fn(&mut Spec)| {
            let mut spec = good.clone();
            change(&mut spec);
            over_limits(&spec, &limits)
        };
        assert_eq!(over(&|s| s.scratch = "/tmp".into()), ["/tmp"]);
        assert_eq!(over(&|s| s.scratch = "/".into()), ["/"]);
        assert_eq!(
            over(&|s| s.writable.push("/home/u/src".into())),
            ["/home/u/src"]
        );
        assert_eq!(
            over(&|s| s
                .writable_outside_scratch
                .push(("/home/u".into(), "x".into()))),
            ["/home/u"]
        );
        assert_eq!(
            over(&|s| s.writable.push("/tmp/ragon-index-x/../../home/u".into())),
            ["/tmp/ragon-index-x/../../home/u"]
        );
    }

    #[test]
    fn tmpfs_mounts_come_before_every_bind() {
        let args = bwrap_args(&spec());
        let last_tmpfs = args.iter().rposition(|a| a == "--tmpfs").unwrap();
        // The only bind before the tmpfs mounts is the read-only root `/ /` itself.
        let early: Vec<usize> = args[..last_tmpfs]
            .iter()
            .enumerate()
            .filter(|(_, a)| *a == "--bind" || *a == "--ro-bind")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(early.len(), 1, "{args:?}");
        assert_eq!(&args[early[0] + 1..early[0] + 3], ["/", "/"]);
        // So the scratch directory under /tmp and the toolchain under $HOME stay visible.
        let scratch = args.iter().position(|a| a == "/tmp/ragon-index-x").unwrap();
        let cargo = args.iter().position(|a| a == "/home/u/.cargo").unwrap();
        assert!(scratch > last_tmpfs && cargo > last_tmpfs);
    }

    #[test]
    fn no_network_no_run_no_home() {
        let args = bwrap_args(&spec());
        assert!(args.contains(&"--unshare-net".to_string()));
        let tmpfs: Vec<&String> = args
            .windows(2)
            .filter(|w| w[0] == "--tmpfs")
            .map(|w| &w[1])
            .collect();
        for hidden in ["/run", "/tmp", "/var/tmp", "/dev/shm", "/home/u"] {
            assert!(
                tmpfs.iter().any(|t| *t == hidden),
                "{hidden} not hidden: {args:?}"
            );
        }
        assert!(args.contains(&"--clearenv".to_string()));
    }

    #[test]
    fn binds_are_sorted_by_depth_deduplicated_and_checked_only_before_double_dash() {
        let mut s = spec();
        s.read_only = vec![
            "/home/u/src/repo/sub".into(),
            "/home/u/src/repo".into(),
            "/home/u/src/repo".into(),
        ];
        s.writable_outside_scratch = vec![("/home/u/.cache/cbm".into(), "graph cache".into())];
        s.argv = vec!["cmd".into(), "--bind".into(), "/etc".into(), "/etc".into()];
        let args = bwrap_args(&s);
        let parent_pos = args.iter().position(|a| a == "/home/u/src/repo").unwrap();
        let child_pos = args
            .iter()
            .position(|a| a == "/home/u/src/repo/sub")
            .unwrap();
        assert!(
            parent_pos < child_pos,
            "parent mount must precede child mount"
        );
        assert_eq!(
            args.iter()
                .filter(|a| a.as_str() == "/home/u/src/repo")
                .count(),
            3,
            "two for --ro-bind + one for --chdir"
        );
        assert!(
            unexpected_writable(&args, &s).is_empty(),
            "--bind after `--` and writable_outside_scratch are allowed"
        );
    }

    /// In a real sandbox: process 1 is bubblewrap itself, and keeps what it was started with.
    #[cfg(target_os = "linux")]
    #[test]
    fn process_one_has_no_variables_of_the_starter() {
        use std::process::Command;
        let works = Command::new("bwrap")
            .args([
                "--unshare-net",
                "--unshare-pid",
                "--ro-bind",
                "/",
                "/",
                "--proc",
                "/proc",
                "true",
            ])
            .output()
            .is_ok_and(|out| out.status.success());
        if !works {
            assert!(
                std::env::var_os("RAGON_REQUIRE_BWRAP").is_none(),
                "bubblewrap does not work here, and RAGON_REQUIRE_BWRAP is set"
            );
            eprintln!("skipped: bubblewrap does not work here");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().join("scratch");
        let home = dir.path().join("home");
        for folder in [&scratch, &home] {
            std::fs::create_dir(folder).unwrap();
        }
        // Counts only: a failure must not put this machine's environment in a log.
        let script = "echo \"own=${RAGON_TEST_OUTSIDE-unset}\"; \
                      echo \"found=$(grep -c RAGON_TEST_OUTSIDE /proc/1/environ) \
                      size=$(wc -c < /proc/1/environ)\"";
        let args = bwrap_args(&Spec {
            home,
            scratch: scratch.clone(),
            env: vec![("PATH".into(), "/usr/bin:/bin".into())],
            cwd: scratch,
            argv: vec!["/bin/sh".into(), "-c".into(), script.into()],
            ..Spec::default()
        });
        let out = Command::new(&args[0])
            .args(&args[1..])
            .env("RAGON_TEST_OUTSIDE", "made-up-5227")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "own=unset\nfound=0 size=0\n"
        );
    }
}
