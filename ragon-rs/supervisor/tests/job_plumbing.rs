//! Gaps in the 0.9.11 job plumbing: the jobs folder override, the `job-list` projection, signalling
//! a job's processes, the runner wake-up and the new `server job` flags.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ragon_supervisor::footprint::{Footprint, SIGKILL, signal_job, signal_job_with};
use ragon_supervisor::job_cli;
use ragon_supervisor::job_exec::Sandbox;
use ragon_supervisor::job_runner::{RunningJob, Runner, Spawner};
use ragon_supervisor::job_socket::Wake;
use ragon_supervisor::jobs::{self, NodePolicy, Store};
use ragon_supervisor::json::{self, Value};

const SUPERVISOR: &str = env!("CARGO_BIN_EXE_ragon-supervisor");
const JOB: &str = "20261201-0000-001";

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rsj-plumb-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A jobs folder holding one record for [`JOB`].
fn jobs_with_record(dir: &std::path::Path) {
    let record = json::parse(&format!(r#"{{"id": "{JOB}", "status": "done"}}"#)).unwrap();
    Store::new(dir).write(&record).unwrap();
}

/// `ragon-supervisor server job <args>` with the given environment; returns (exit code, stdout, stderr).
fn job(args: &[&str], env: &[(&str, &std::path::Path)], clear: &[&str]) -> (i32, String, String) {
    let mut cmd = Command::new(SUPERVISOR);
    cmd.args(["server", "job"]).args(args);
    for k in clear {
        cmd.env_remove(k);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
}

/// The environment goes to a subprocess: the harness's own threads never see it change.
#[test]
fn jobs_dir_env_overrides_and_empty_is_ignored() {
    let root = temp("env");
    let (over, codex) = (root.join("over"), root.join("codex"));
    jobs_with_record(&over);
    jobs_with_record(&codex.join("jobs"));
    let empty = std::path::Path::new("");
    // RAGON_JOBS_DIR names the folder (it wins over CODEX_HOME, which has the record too).
    let (code, out, _) = job(&["status", JOB], &[("RAGON_JOBS_DIR", &over), ("CODEX_HOME", &root.join("none"))], &[]);
    assert_eq!((code, out.contains(JOB)), (0, true));
    // An empty override is ignored: the folder is the CODEX_HOME one (the Mac node's is fixed).
    if !cfg!(target_os = "macos") {
        let (code, out, _) = job(&["status", JOB], &[("RAGON_JOBS_DIR", empty), ("CODEX_HOME", &codex)], &[]);
        assert_eq!((code, out.contains(JOB)), (0, true), "empty override falls through to CODEX_HOME/jobs");
        let (code, _, err) = job(&["status", JOB], &[("RAGON_JOBS_DIR", empty), ("CODEX_HOME", &root.join("none"))], &[]);
        assert_eq!(code, 1, "{err}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// #2973: the jobs folder is in the one home folder of every part of Ragon: `HOME`, and without it, or with it empty, the
/// profile folder. A Mac node's jobs folder is fixed, and a Windows node's is under ProgramData (one_home.rs).
#[cfg(target_os = "linux")]
#[test]
fn the_jobs_folder_is_in_the_one_home_folder() {
    let root = temp("one-home");
    let (home, profile, empty) = (root.join("home"), root.join("profile"), std::path::Path::new(""));
    let clear = ["RAGON_JOBS_DIR", "CODEX_HOME", "HOME"];
    let found = |env: &[(&str, &std::path::Path)]| job(&["status", JOB], env, &clear).0;
    jobs_with_record(&profile.join(".ragon/jobs"));
    assert_eq!(found(&[("USERPROFILE", &profile)]), 0, "no HOME");
    assert_eq!(found(&[("HOME", empty), ("USERPROFILE", &profile)]), 0, "HOME is empty");
    assert_eq!(found(&[("HOME", &home), ("USERPROFILE", &profile)]), 1, "HOME goes before the profile");
    jobs_with_record(&home.join(".ragon/jobs"));
    assert_eq!(found(&[("HOME", &home), ("USERPROFILE", &root.join("none"))]), 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn list_entry_projects_the_listed_keys_and_prune_after() {
    let record = json::parse(
        r#"{"id": "20261201-0000-001", "status": "done", "command": "make", "finished": "2026-11-25T10:00:00Z",
            "exit_code": 0, "secret_token": "hidden"}"#,
    )
    .unwrap();
    let entry = job_cli::list_entry(&record);
    assert_eq!(entry.get("id").and_then(Value::as_str), Some("20261201-0000-001"));
    assert_eq!(entry.get("status").and_then(Value::as_str), Some("done"));
    assert!(entry.get("secret_token").is_none(), "only the listed keys are shown");
    assert!(entry.get("branch").is_some_and(Value::is_null), "a missing key is null, not absent");
    assert_eq!(entry.get("prune_after").and_then(Value::as_str), Some("2026-12-09T10:00:00Z"));
    // A running job has no prune time.
    let running = json::parse(r#"{"id": "x", "status": "running"}"#).unwrap();
    assert!(job_cli::list_entry(&running).get("prune_after").is_some_and(Value::is_null));
}

/// The reserved ids (0: the caller's own group, 1: init, negatives) are never signalled; asserted on
/// a recording backend, so a regression cannot reach a real process.
#[test]
fn signal_job_never_targets_the_reserved_ids() {
    let record = |pgid: i32, pids: &[i32]| {
        let mut sent = Vec::new();
        signal_job_with(pgid, &pids.iter().copied().collect(), SIGKILL, |target, sig| sent.push((target, sig)));
        sent
    };
    assert!(record(0, &[0, 1, -4]).is_empty(), "group 0 and pids 0, 1, -4 are skipped");
    assert!(record(1, &[1]).is_empty());
    assert!(record(-9, &[]).is_empty());
    assert_eq!(record(1234, &[0, 1, 77]), vec![(-1234, SIGKILL), (77, SIGKILL)], "group first, then the listed pids");
}

#[test]
fn signal_job_kills_the_group_and_the_listed_pids() {
    // A child leading its own group dies by the group signal.
    let mut grouped = Command::new("sleep").arg("60").process_group(0).stderr(Stdio::null()).spawn().unwrap();
    let pgid = grouped.id() as i32;
    signal_job(pgid, &BTreeSet::new(), SIGKILL);
    assert_eq!(grouped.wait().unwrap().signal(), Some(SIGKILL));
    // A child that left the group is still caught through the pid list.
    let mut loose = Command::new("sleep").arg("60").process_group(0).stderr(Stdio::null()).spawn().unwrap();
    let pid = loose.id() as i32;
    signal_job(0, &[pid].into_iter().collect(), SIGKILL);
    assert_eq!(loose.wait().unwrap().signal(), Some(SIGKILL));
}

#[test]
fn footprint_total_sums_the_job_pids() {
    struct Fake;
    impl Footprint for Fake {
        fn pids(&self, pgid: i32, leader: i32) -> BTreeSet<i32> {
            [pgid, leader, 7].into_iter().collect()
        }
        fn bytes(&self, pid: i32) -> u64 {
            pid as u64 * 100
        }
    }
    // pids {3, 5, 7} (a pgid equal to the leader counts once)
    assert_eq!(Fake.total(3, 5), 1500);
    assert_eq!(Fake.total(5, 5), 1200);
}

#[test]
fn wake_is_remembered_consumed_and_times_out() {
    let wake = Wake::default();
    wake.notify();
    let t = Instant::now();
    wake.wait_timeout(Duration::from_secs(5));
    assert!(t.elapsed() < Duration::from_secs(2), "a pending notify returns at once");
    let t = Instant::now();
    wake.wait_timeout(Duration::from_millis(150));
    assert!(t.elapsed() >= Duration::from_millis(100), "the notify was consumed");
    let wake = Arc::new(Wake::default());
    let other = Arc::clone(&wake);
    let h = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        other.notify();
    });
    let t = Instant::now();
    wake.wait_timeout(Duration::from_secs(10));
    assert!(t.elapsed() < Duration::from_secs(5), "a notify from another thread wakes the wait");
    h.join().unwrap();
}

/// A job that never ends by itself: reports its start, and records the kill.
struct Hanging {
    killed: Arc<AtomicBool>,
}

impl RunningJob for Hanging {
    fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
        Ok(self.killed.load(Ordering::SeqCst).then_some(137))
    }
    fn memory_tripped(&mut self) -> bool {
        false
    }
    fn kill(&mut self) -> std::io::Result<()> {
        self.killed.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn peak_memory(&mut self) -> Option<u64> {
        None
    }
}

struct HangingSpawner {
    started: std::sync::mpsc::Sender<()>,
    killed: Arc<AtomicBool>,
}

impl Spawner for HangingSpawner {
    fn spawn(&self, _argv: &[String], _memory: u64, _log: &std::path::Path) -> std::io::Result<Box<dyn RunningJob>> {
        let _ = self.started.send(());
        Ok(Box::new(Hanging { killed: Arc::clone(&self.killed) }))
    }
}

/// Stop behaviour with a started job: the runner runs until `stop` is set, then kills the job and
/// records it failed with the service-stopped note. Waits are bounded. (The wake itself is covered
/// by `wake_is_remembered_consumed_and_times_out`.)
#[test]
fn run_with_wake_stop_kills_a_started_job_and_records_it() {
    let root = temp("wake");
    let store = Store::new(&root);
    let node = NodePolicy { airgap: "off".into(), can_airgap: true, xcode_select: None };
    let request = json::parse(&format!(
        r#"{{"id": "{JOB}", "repo": "demo", "commit": "{}", "command": ["sleep", "600"], "memory": "1G"}}"#,
        "a".repeat(40)
    ))
    .unwrap();
    store.submit(&request, &node, "2026-12-01T00:00:00Z").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let killed = Arc::new(AtomicBool::new(false));
    let spawner = HangingSpawner { started: tx, killed: Arc::clone(&killed) };
    let mut runner = Runner::new(store.clone(), spawner, Vec::new(), Sandbox::None);
    let stop = Arc::new(AtomicBool::new(false));
    let wake = Arc::new(Wake::default());
    let (s, w) = (Arc::clone(&stop), Arc::clone(&wake));
    let h = std::thread::spawn(move || {
        // Synchronize on the job having started, then request the stop.
        let started = rx.recv_timeout(Duration::from_secs(20)).is_ok();
        s.store(true, Ordering::SeqCst);
        w.notify();
        started
    });
    let t = Instant::now();
    runner.run_with_wake(&stop, &wake);
    assert!(h.join().unwrap(), "the queued job was started by the runner");
    assert!(t.elapsed() < Duration::from_secs(25), "the runner returned after stop");
    assert!(killed.load(Ordering::SeqCst), "shutdown killed the running job");
    assert!(runner.active_ids().is_empty());
    let record = store.read(JOB).unwrap();
    assert_eq!(jobs::status_of(&record), "failed");
    assert!(
        record.get("note").and_then(Value::as_str).is_some_and(|n| n.contains("the node's service stopped")),
        "{}",
        record.to_json()
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn new_job_flags_report_their_own_errors() {
    let root = temp("flags");
    jobs_with_record(&root);
    let dir = root.to_str().unwrap();
    let run = |extra: &[&str]| {
        let mut args = vec!["exec", "--jobs-dir", dir];
        args.extend_from_slice(extra);
        job(&args, &[], &[])
    };
    // A valid id, so a pass could only come from the flag's own diagnostic.
    let (code, _, err) = run(&["--job-uid", "root", JOB]);
    assert!(code == 2 && err.contains("--job-uid needs a number"), "{code} {err}");
    let (code, _, err) = run(&[JOB, "--socket"]);
    assert!(code == 2 && err.contains("--socket needs a value"), "{code} {err}");
    let (code, _, err) = run(&[JOB, "--xcode-select"]);
    assert!(code == 2 && err.contains("--xcode-select needs a value"), "{code} {err}");
    let (code, _, err) = run(&["--sandbox", "chroot", JOB]);
    assert!(code == 2 && err.contains("unknown sandbox \"chroot\" (none, unelevated or seatbelt)"), "{code} {err}");
    let _ = std::fs::remove_dir_all(&root);
}

/// `server job logs <id> --offset <n>` prints the job's output from byte `n`, and no more.
#[test]
fn logs_with_an_offset_prints_the_output_from_that_byte() {
    let dir = temp("logs-offset");
    jobs_with_record(&dir);
    let output = b"first line\nsecond line\nthird line\n";
    std::fs::write(Store::new(&dir).job_dir(JOB).unwrap().join(jobs::OUTPUT_LOG), output).unwrap();
    let logs = |offset: usize| {
        let offset = offset.to_string();
        job(&["logs", JOB, "--offset", &offset, "--jobs-dir", dir.to_str().unwrap()], &[], &[])
    };
    for offset in [11, 0, output.len()] {
        let (code, out, err) = logs(offset);
        assert_eq!((code, out.as_bytes()), (0, &output[offset..]), "--offset {offset}: {err}");
    }
}

/// Leaves a command nothing of its caller's Git: no `GIT_*` variable, no user or system configuration.
fn without_callers_git(cmd: &mut Command, home: &std::path::Path) {
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd.env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
}

/// The prune test below, run by a caller whose Git variables name another repository or a broken
/// configuration, still passes and writes nothing there.
#[test]
fn server_job_prune_test_keeps_to_its_own_repository() {
    let root = temp("prune-caller");
    let control = root.join("control.git");
    let mut init = Command::new("git");
    init.args(["init", "--bare", "--quiet"]).arg(&control);
    without_callers_git(&mut init, &root);
    assert!(init.status().unwrap().success());
    let broken = root.join("broken.gitconfig");
    std::fs::write(&broken, "[broken\n").unwrap();

    for (name, value) in [
        ("GIT_COMMON_DIR", control.clone()),
        ("GIT_OBJECT_DIRECTORY", control.join("objects")),
        ("GIT_CONFIG_GLOBAL", broken),
    ] {
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "server_job_prune_removes_only_the_jobs_past_their_keep",
            ])
            .env(name, value)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && text.contains("1 passed"),
            "with {name}:\n{text}"
        );
        // `objects` holds only the empty `info` and `pack` that `init` made.
        let written: Vec<_> = std::fs::read_dir(control.join("objects"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|n| n != "info" && n != "pack")
            .collect();
        assert!(
            written.is_empty(),
            "with {name}, written to the caller's repository: {written:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// `server job prune` removes what is past its keep (the record folder and the job's refs in its
/// repository), prints those ids, and leaves every other job alone, however old.
#[test]
fn server_job_prune_removes_only_the_jobs_past_their_keep() {
    let root = temp("prune-verb");
    let repo = root.join("repos").join("app.git");
    let git = |args: &[&str]| {
        let mut cmd = Command::new("git");
        without_callers_git(&mut cmd, &root);
        let out = cmd
            .arg("--git-dir")
            .arg(&repo)
            .args(args)
            .envs([
                ("GIT_AUTHOR_NAME", "a"),
                ("GIT_AUTHOR_EMAIL", "a@example.invalid"),
            ])
            .envs([
                ("GIT_COMMITTER_NAME", "a"),
                ("GIT_COMMITTER_EMAIL", "a@example.invalid"),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    std::fs::create_dir_all(&repo).unwrap();
    git(&["init", "--bare", "--quiet"]);
    let tree = git(&["mktree"]);
    let commit = git(&["commit-tree", &tree, "-m", "base"]);

    let old = "2015-01-01T00:00:00Z";
    let new = ragon_supervisor::job_exec::now();
    type Job<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);
    let jobs: [Job; 6] = [
        ("20150101-0000-001", "done", &[("finished", old)]),
        (
            "20150101-0000-002",
            "failed",
            &[("finished", new.as_str()), ("fetched", old)],
        ),
        ("20150101-0000-003", "done", &[("finished", new.as_str())]),
        (
            "20150101-0000-004",
            "done",
            &[("finished", old), ("fetched", new.as_str())],
        ),
        ("20150101-0000-005", "running", &[("submitted", old)]),
        ("20150101-0000-006", "queued", &[("submitted", old)]),
    ];
    for (id, status, times) in jobs {
        let mut fields = vec![
            ("id".to_string(), Value::str(id)),
            ("status".to_string(), Value::str(status)),
            ("repo".to_string(), Value::str("app")),
        ];
        fields.extend(
            times
                .iter()
                .map(|(key, at)| (key.to_string(), Value::str(*at))),
        );
        Store::new(&root).write(&Value::Object(fields)).unwrap();
        git(&["update-ref", &format!("refs/jobs/{id}"), &commit]);
        git(&["update-ref", &format!("refs/heads/job/{id}"), &commit]);
    }

    let dir = root.display().to_string();
    let mut prune = Command::new(SUPERVISOR);
    prune.args(["server", "job", "prune", "--jobs-dir", &dir]);
    without_callers_git(&mut prune, &root);
    let pruned = prune.output().unwrap();
    let (out, err) = (
        String::from_utf8_lossy(&pruned.stdout),
        String::from_utf8_lossy(&pruned.stderr),
    );
    assert_eq!(pruned.status.code(), Some(0), "{err}");
    let mut removed: Vec<&str> = out.lines().collect();
    removed.sort_unstable();
    assert_eq!(removed, ["20150101-0000-001", "20150101-0000-002"], "{err}");
    let refs = git(&["for-each-ref", "--format=%(refname)"]);
    for (id, _, _) in jobs {
        let kept = !removed.contains(&id);
        assert_eq!(root.join(id).is_dir(), kept, "folder of {id}");
        assert_eq!(
            refs.contains(&format!("refs/jobs/{id}")),
            kept,
            "job ref of {id}:\n{refs}"
        );
        assert_eq!(
            refs.contains(&format!("refs/heads/job/{id}")),
            kept,
            "job branch of {id}:\n{refs}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// #5404: a job that replaced its worktree's `.git` loses its own entry only. A worktree whose folder
/// is elsewhere for now keeps its git data.
#[test]
#[ignore = "bug #5404"]
fn removing_a_jobs_tree_keeps_the_git_data_of_a_moved_worktree() {
    let root = temp("moved-tree");
    let repo = root.join("app.git");
    let git = |at: &std::path::Path, args: &[&str]| {
        let mut cmd = Command::new("git");
        without_callers_git(&mut cmd, &root);
        let out = cmd
            .arg("-C")
            .arg(at)
            .args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "--bare", "--quiet"]);
    let empty = git(&repo, &["mktree"]);
    let base = git(&repo, &["commit-tree", &empty, "-m", "base"]);
    let (tree, own, away) = (root.join("tree"), root.join("own"), root.join("away"));
    for path in [&tree, &own] {
        git(
            &repo,
            &["worktree", "add", "-q", "--detach", path.to_str().unwrap(), &base],
        );
    }
    git(&own, &["commit", "-q", "--allow-empty", "-m", "only here"]);
    let commit = git(&own, &["rev-parse", "HEAD"]);
    std::fs::rename(&own, &away).unwrap();
    std::fs::write(tree.join(".git"), "replaced by the job").unwrap();

    ragon_supervisor::job_exec::remove_tree(&repo, &tree);

    assert!(!tree.exists());
    assert_eq!(
        std::fs::read_dir(repo.join("worktrees")).map_or(0, |entries| entries.count()),
        1,
        "the job's entry goes and the moved worktree's stays"
    );
    std::fs::rename(&away, &own).unwrap();
    assert_eq!(git(&own, &["rev-parse", "HEAD"]), commit);
    let _ = std::fs::remove_dir_all(&root);
}
