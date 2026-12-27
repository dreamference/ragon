//! Cancelling a job, with real processes: this test program runs again as the job or as a bystander.

use std::process::Child;
use std::time::Instant;

use super::*;

const ROLE: &str = "RAGON_TEST_CANCEL_ROLE";
const JOB: &str = "0123456789abcdef";
const NODE: &str = "11111111-1111-4111-8111-111111111111";

/// This test program as `role` (see [`a_stand_in`]).
fn stand_in(role: &str, home: &Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    let test = format!("{}::a_stand_in", module_path!().split_once("::").unwrap().1);
    command.args(["--exact", &test, "--nocapture"]).env(ROLE, role).env("HOME", home).env("USERPROFILE", home);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

/// The job's program as the runner starts it: the real one, unless the test names another role.
pub(super) fn work(home: &Path) -> Command {
    stand_in(&std::env::var("RAGON_TEST_WORK").unwrap_or("work".into()), home)
}

#[test]
fn a_stand_in() {
    let role = std::env::var(ROLE).unwrap_or_default();
    match role.as_str() {
        "sleeps" => std::thread::sleep(Duration::from_secs(60)),
        // A job that starts a program, and one more whose parent ends at once.
        "starts" | "between" => {
            let home = resolve_home_env();
            let _lives = (role == "starts").then(|| job_runner::begin(&files(&home)).unwrap());
            let started = stand_in("sleeps", &home).spawn().unwrap().id();
            atomic_write_bytes(&home.join(format!("{role}.id")), started.to_string().as_bytes()).unwrap();
            if role == "starts" {
                stand_in("between", &home).status().unwrap();
                std::thread::sleep(Duration::from_secs(60));
            }
        }
        #[cfg(unix)]
        "starting" => {
            std::fs::write(resolve_home_env().join("starting"), b"").unwrap();
            std::thread::sleep(Duration::from_secs(60));
        }
        #[cfg(unix)]
        "session" => {
            let home = resolve_home_env();
            let _lives = job_runner::begin(&files(&home)).unwrap();
            // SAFETY: ask only about this child process.
            let (pid, group, session) = unsafe { (libc::getpid(), libc::getpgrp(), libc::getsid(0)) };
            atomic_write_json(&home.join("session"), &json!([pid, group, session])).unwrap();
        }
        "job" => std::process::exit(run_cli(&["--job".into(), JOB.into()])),
        "work" => std::process::exit(run_cli(&["--work".into(), JOB.into()])),
        _ => {}
    }
}

fn files(home: &Path) -> Files {
    Files::new(jobs_dir(home), JOB)
}

/// A process of the test; it ends with it.
struct Running(Child);

impl Running {
    /// Whether it still runs when it was given time to end.
    fn stays(&mut self) -> bool {
        std::thread::sleep(Duration::from_millis(500));
        self.0.try_wait().unwrap().is_none()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(unix)]
#[test]
fn cancel_can_stop_the_worker_during_startup() {
    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    let mut runner = Running(stand_in("job", home.path()).env("RAGON_TEST_WORK", "starting").spawn().unwrap());
    until("the worker did not start", || home.path().join("starting").exists());
    assert_stopped(&cancel(home.path()));
    until("the runner did not exit", || runner.0.try_wait().unwrap().is_some());
}

#[cfg(unix)]
#[test]
fn the_worker_owns_a_new_session_before_the_job_runs() {
    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    let status = stand_in("job", home.path()).env("RAGON_TEST_WORK", "session").status().unwrap();
    assert!(status.success());
    let ids = read_json_file(&home.path().join("session")).unwrap();
    assert_eq!(ids, json!([ids[0], ids[0], ids[0]]));
}

#[test]
fn an_unreadable_cancel_reply_leaves_the_job_open() {
    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    let dir = jobs_dir(home.path());
    let run = std::fs::File::create(dir.join(format!("{JOB}.run"))).unwrap();
    let work = std::fs::File::create(dir.join(format!("{JOB}.work"))).unwrap();
    run.lock().unwrap();
    work.lock().unwrap();
    std::fs::write(dir.join(format!("{JOB}.stopped")), b"{").unwrap();
    let answer = cancel(home.path());
    assert_eq!(answer["refused"], "cancel", "{answer}");
    assert!(answer["summary"].as_str().unwrap().contains("may still run"));
    assert_eq!(state(home.path()), "running");
}

/// Keep the runner lock held throughout the check, including until the child has exited.
#[cfg(unix)]
#[test]
fn a_worker_without_its_runners_launch_is_refused() {
    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    let path = jobs_dir(home.path()).join(format!("{JOB}.run"));
    let held = std::fs::File::create(&path).unwrap();
    held.lock().unwrap();
    let mut command = stand_in("work", home.path());
    // An independent open of the right job's file does not hold its runner's lock.
    let status = command.stdin(std::fs::File::open(path).unwrap()).status().unwrap();
    assert_eq!(status.code(), Some(1));
    assert_eq!(read_json_file(&jobs_dir(home.path()).join(format!("{JOB}.json"))).unwrap()["state"], "running");
}

/// A home with a job that is said to be running.
fn home_with_job(action: &str, inputs: Value) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(config_dir(dir.path())).unwrap();
    std::fs::write(config_dir(dir.path()).join("node-id"), NODE).unwrap();
    std::fs::create_dir_all(jobs_dir(dir.path())).unwrap();
    let record = json!({ "id": JOB, "node": NODE, "action": action, "inputs": inputs, "admin": { "id": "u1", "username": "ana" },
        "started": now_iso_utc(), "ended": Value::Null, "state": "running" });
    std::fs::write(jobs_dir(dir.path()).join(format!("{JOB}.json")), record.to_string()).unwrap();
    dir
}

fn proof(home: &Path) -> PathBuf {
    jobs_dir(home).join(format!("{JOB}.pid"))
}

/// The job's `.pid` file as `spawn_detached_job` writes it, for a process that has ended since: what a
/// cancel finds of a runner that has not begun, or of a job of a version before.
fn proof_of_an_ended_process(home: &Path) {
    let ended = Running(stand_in("sleeps", home).spawn().unwrap());
    let record = job_process::record_of(ended.0.id());
    drop(ended);
    assert_eq!(record.split(' ').count(), 2, "{record}");
    std::fs::write(proof(home), record).unwrap();
}

/// A cancel that is refused because the job's process is not held: the job is still shown as running.
fn assert_refused_as_not_stopped(home: &Path, answer: &Value) {
    assert_eq!((&answer["ok"], &answer["refused"]), (&json!(false), &json!("not_stopped")), "{answer}");
    assert!(answer["summary"].as_str().unwrap_or_default().contains("was not cancelled"), "{answer}");
    assert_eq!(state(home), "running");
}

fn cancel(home: &Path) -> Value {
    run_one(home, &json!({ "op": "job.cancel", "job": JOB, "admin": { "id": "u1", "username": "ana" } }))
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The record as the Jobs page reads it: cancelled, and its result says that nothing was stopped.
fn assert_cancelled_and_told(home: &Path, answer: &Value) {
    assert_eq!((&answer["ok"], &answer["record"]["state"]), (&json!(true), &json!("cancelled")), "{answer}");
    let status = run_one(home, &json!({ "op": "job.status", "job": JOB }));
    let summary = status["record"]["result"]["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("nothing was stopped"), "{status}");
}

#[test]
fn a_cancel_leaves_a_program_that_has_the_number_of_the_job_alone() {
    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    let mut other = Running(stand_in("sleeps", home.path()).spawn().unwrap());
    let pid = other.0.id();
    // As the versions before wrote it, and with the time at which another process started: nothing
    // says that the process is the job's, so the cancel is refused (job_process.rs).
    for record in [pid.to_string(), json!({ "pid": pid, "started": "1" }).to_string()] {
        let home = home_with_job("diag.bundle", json!({ "node": NODE }));
        std::fs::write(proof(home.path()), &record).unwrap();
        let answer = cancel(home.path());
        assert!(other.stays(), "the cancel ended a program that is not the job's ({record})");
        assert_refused_as_not_stopped(home.path(), &answer);
    }
    // The number with another start time: the job's own process has ended.
    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    std::fs::write(proof(home.path()), format!("{pid} 1")).unwrap();
    let answer = cancel(home.path());
    assert!(other.stays(), "the cancel ended a program that is not the job's");
    assert_cancelled_and_told(home.path(), &answer);
}

#[test]
fn a_cancel_of_a_job_without_a_number_ends_nothing_and_says_so() {
    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    let answer = cancel(home.path());
    assert_refused_as_not_stopped(home.path(), &answer);
}

/// A list of jobs that cannot be written: a folder has its name.
#[test]
fn a_cancel_that_cannot_update_the_list_of_jobs_says_so_and_can_be_repeated() {
    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    proof_of_an_ended_process(home.path());
    std::fs::create_dir(index_path(home.path())).unwrap();
    let answer = cancel(home.path());
    assert_eq!((&answer["ok"], &answer["refused"]), (&json!(false), &json!("cancel")), "{answer}");
    let summary = answer["summary"].as_str().unwrap();
    assert!(summary.contains("nothing was stopped") && summary.contains("list of jobs"), "{answer}");
    std::fs::remove_dir(index_path(home.path())).unwrap();
    assert_eq!(cancel(home.path())["ok"], true);
    let listed = run_one(home.path(), &json!({ "op": "job.list" }));
    assert_eq!(listed["jobs"][0]["state"], "cancelled", "{listed}");
}

/// Whether the process still runs; one that nobody has waited for yet does not.
#[cfg(unix)]
fn runs(pid: &str) -> bool {
    let state = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
    let state = String::from_utf8_lossy(&state.stdout).trim().to_string();
    !state.is_empty() && !state.starts_with('Z')
}

/// The real job `docker image prune` with this shell script as `docker`, which writes the numbers of
/// `count` programs, one on a line, to the file `$PIDS`: the job, its home and those numbers.
#[cfg(unix)]
fn real_job(script: &str, count: usize) -> (Running, tempfile::TempDir, Vec<String>) {
    use std::os::unix::fs::PermissionsExt;

    let home = home_with_job("storage.clean", json!({ "node": NODE, "kind": "unusedImages" }));
    let (docker, pids) = (home.path().join("docker"), home.path().join("pids"));
    std::fs::write(&docker, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(std::iter::once(home.path().to_owned()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    let job = Running(stand_in("job", home.path()).env("PATH", path).env("PIDS", &pids).spawn().unwrap());
    let read = || std::fs::read_to_string(&pids).unwrap_or_default().lines().map(str::to_string).collect::<Vec<_>>();
    until("the job did not start its programs", || read().len() == count);
    let started = read();
    (job, home, started)
}

/// What the page says of a cancel that ended all that this system can find.
#[cfg(unix)]
fn assert_stopped(answer: &Value) {
    assert_eq!((&answer["ok"], &answer["record"]["state"]), (&json!(true), &json!("cancelled")), "{answer}");
    let said = &answer["record"]["result"];
    if cfg!(target_os = "linux") {
        assert!(said.is_null(), "{answer}");
    } else {
        assert!(said["summary"].as_str().unwrap().contains("cannot be found on this system"), "{answer}");
    }
}

#[cfg(unix)]
#[test]
fn a_cancel_ends_what_the_job_started_when_the_program_between_them_has_ended() {
    let (_job, home, pids) = real_job("echo $$ >> $PIDS; sh -c 'sleep 61 & echo $! >> $PIDS'; wait; sleep 62", 2);
    assert_stopped(&cancel(home.path()));
    assert!(pids.iter().all(|pid| !runs(pid)), "{pids:?}");
}

/// One that began a session of its own, and whose parent has ended.
#[cfg(target_os = "linux")]
#[test]
fn a_cancel_ends_a_program_that_left_the_group_of_the_job() {
    let (_job, home, pids) = real_job("sh -c 'setsid sleep 61 & echo $! >> $PIDS'; sleep 62", 1);
    let answer = cancel(home.path());
    let left = runs(&pids[0]);
    let _ = Command::new("kill").arg(&pids[0]).status();
    assert!(!left, "it still runs, and the answer is {answer}");
    assert_stopped(&answer);
}

/// The real job, its `docker` and what that started.
#[cfg(unix)]
#[test]
fn a_cancel_ends_the_job_and_everything_it_started() {
    let (mut job, home, pids) = real_job("sleep 61 & echo $$ >> $PIDS; echo $! >> $PIDS; wait", 2);
    assert_stopped(&cancel(home.path()));
    until("the job still runs", || job.0.try_wait().unwrap().is_some());
    assert!(pids.iter().all(|pid| !runs(pid)), "{pids:?}");
    let status = run_one(home.path(), &json!({ "op": "job.status", "job": JOB }));
    assert_eq!(status["record"]["state"], "cancelled", "{status}");
}

/// Two programs that do not end when they are asked to.
#[cfg(unix)]
#[test]
fn a_cancel_ends_what_does_not_end_by_itself() {
    let (_job, home, pids) = real_job("trap '' TERM; sh -c 'trap \"\" TERM; echo $$ >> $PIDS; sleep 61; sleep 62'; sleep 63", 1);
    assert_stopped(&cancel(home.path()));
    assert!(!runs(&pids[0]));
}

/// The runner is killed: what it held ends, and a cancel after that has nothing to stop.
#[cfg(unix)]
#[test]
fn a_job_whose_runner_is_gone_ends_and_a_cancel_says_that_it_no_longer_ran() {
    let (mut job, home, pids) = real_job("sleep 61 & echo $$ >> $PIDS; echo $! >> $PIDS; wait", 2);
    job.0.kill().unwrap();
    job.0.wait().unwrap();
    let answer = cancel(home.path());
    assert_cancelled_and_told(home.path(), &answer);
    assert!(answer["record"]["result"]["summary"].as_str().unwrap().contains("no longer ran"), "{answer}");
    until("what the runner held still runs", || pids.iter().all(|pid| !runs(pid)));
}

#[test]
fn a_job_that_was_cancelled_before_it_began_does_not_run() {
    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    proof_of_an_ended_process(home.path());
    assert_cancelled_and_told(home.path(), &cancel(home.path()));
    assert!(stand_in("job", home.path()).status().unwrap().success());
    assert!(!jobs_dir(home.path()).join(JOB).exists(), "it collected its bundle");
    // The program is not even started.
    let mut job = Running(stand_in("job", home.path()).env("RAGON_TEST_WORK", "starts").spawn().unwrap());
    until("the runner still runs", || job.0.try_wait().unwrap().is_some());
    assert!(!home.path().join("starts.id").exists());
    let status = run_one(home.path(), &json!({ "op": "job.status", "job": JOB }));
    assert_eq!(status["record"]["state"], "cancelled", "{status}");
}

/// The whole job as the page starts it, without a cancel; and one whose program leaves no result.
#[test]
fn a_job_runs_to_its_end_below_its_runner() {
    for (work, state) in [("work", "done"), ("none", "failed")] {
        let home = home_with_job("diag.bundle", json!({ "node": NODE }));
        let _ = stand_in("job", home.path()).env("RAGON_TEST_WORK", work).status().unwrap();
        let answer = cancel(home.path());
        assert_eq!((&answer["ok"], &answer["record"]["state"]), (&json!(true), &json!(state)), "{answer}");
        let listed = run_one(home.path(), &json!({ "op": "job.list" }));
        assert_eq!(listed["jobs"][0]["state"], state, "{listed}");
    }
}

fn state(home: &Path) -> Value {
    run_one(home, &json!({ "op": "job.status", "job": JOB }))["record"]["state"].clone()
}

#[test]
fn a_job_that_could_not_be_stopped_goes_on_being_shown_as_running() {
    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    let answer = cancel_job(home.path(), JOB, || Err("The job still runs.".into()), job_process::Held::end, atomic_write_json);
    assert_eq!((&answer["ok"], &answer["summary"]), (&json!(false), &json!("The job still runs.")));
    assert_eq!(state(home.path()), "running");
}

/// The runner stopped the job, and the mark cannot be written: the answer says both, and the next
/// cancel still knows what the runner did.
#[test]
fn a_cancel_that_cannot_be_written_down_says_what_was_stopped() {
    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    let file = |kind: &str| jobs_dir(home.path()).join(format!("{JOB}.{kind}"));
    std::fs::write(file("run"), "1").unwrap();
    let left = job_runner::Outcome::Left("process 12".into());
    std::fs::write(file("stopped"), serde_json::to_vec(&Ok::<_, String>(left)).unwrap()).unwrap();
    let full = |_: &Path, _: &Value| Err(std::io::Error::other("the disk is full"));
    let answer = cancel_job(home.path(), JOB, || job_runner::end(files(home.path())), job_process::Held::end, full);
    let summary = answer["summary"].as_str().unwrap();
    assert!(answer["ok"] == false && summary.contains("process 12") && summary.contains("the disk is full"), "{answer}");
    assert_eq!(state(home.path()), "running");
    let answer = cancel(home.path());
    assert!(answer["record"]["result"]["summary"].as_str().unwrap().contains("process 12"), "{answer}");
    assert_eq!(state(home.path()), "cancelled");
}

#[test]
fn a_cancel_whose_record_is_gone_says_what_was_stopped() {
    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    let end = || {
        std::fs::remove_file(jobs_dir(home.path()).join(format!("{JOB}.json"))).unwrap();
        Ok(Ending::of(job_runner::Outcome::Ended))
    };
    let answer = cancel_job(home.path(), JOB, end, job_process::Held::end, atomic_write_json);
    let summary = answer["summary"].as_str().unwrap();
    assert!(answer["ok"] == false && summary.contains("Its program was stopped") && summary.contains("could not be read again"), "{answer}");
}

/// The job's program starts this test program, and another through one that ends at once.
#[cfg(windows)]
#[test]
fn a_cancel_ends_the_job_and_everything_it_started() {
    use crate::page_process::{Machine, windows::Windows};

    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    let mut job = Running(stand_in("job", home.path()).env("RAGON_TEST_WORK", "starts").spawn().unwrap());
    let ids = ["starts.id", "between.id"].map(|name| home.path().join(name));
    until("the job did not start its programs", || ids.iter().all(|id| id.is_file()));
    let held = ids.map(|id| Windows.hold(std::fs::read_to_string(id).unwrap().parse().unwrap()).unwrap().expect("it runs"));
    let answer = cancel(home.path());
    assert_eq!(answer["record"]["state"], "cancelled", "{answer}");
    assert!(answer["record"]["result"].is_null(), "{answer}");
    assert!(held.iter().all(|one| one.gone()), "what the job started still runs");
    until("the job still runs", || job.0.try_wait().unwrap().is_some());
}

/// Windows ends what the runner held when the runner is killed.
#[cfg(windows)]
#[test]
fn a_job_whose_runner_is_gone_ends_and_a_cancel_says_that_it_no_longer_ran() {
    use crate::page_process::{Machine, windows::Windows};

    let home = home_with_job("diag.bundle", json!({ "node": NODE }));
    let mut job = Running(stand_in("job", home.path()).env("RAGON_TEST_WORK", "starts").spawn().unwrap());
    let ids = ["starts.id", "between.id"].map(|name| home.path().join(name));
    until("the job did not start its programs", || ids.iter().all(|id| id.is_file()));
    let held = ids.map(|id| Windows.hold(std::fs::read_to_string(id).unwrap().parse().unwrap()).unwrap().expect("it runs"));
    job.0.kill().unwrap();
    until("what the runner held still runs", || held.iter().all(|one| one.gone()));
    assert_cancelled_and_told(home.path(), &cancel(home.path()));
}
