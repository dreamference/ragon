//! The node's job runner: one thread of the supervisor (`server run --jobs-dir D`, so it lives as
//! long as the service or the detached `server start`, never as long as an SSH session) or its own
//! process (`server job runner`). It starts queued jobs one per lane, each as `server job exec <id>`
//! in a Job Object of its own (the memory cap, a process cap, kill on close), watches the time
//! limit, the memory cap and cancels ([`Watch`]: the stop file first, the kill after the grace)
//! and records what the job process could not.
//!
//! The policy is platform-neutral and tested on Linux with the Unix host (a process tree, its RSS
//! read from /proc); [`windows`] is the Job Object host.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::job_exec::{self, Sandbox};
use crate::job_service::{LEVEL_WAIT, NodeLevel, Permit};
use crate::jobs::{self, Action, JOB_STOP_FILE, Reason, STOP_GRACE, Store, TREE_DIR, Watch};
use crate::json::Value;

/// The runner's log of a job's own process (its stderr: what `exec` could not put in the record).
pub const EXEC_LOG: &str = "exec.log";

/// A started `exec` with everything it starts.
pub trait RunningJob: Send {
    fn try_wait(&mut self) -> io::Result<Option<i32>>;
    /// True once the job passed its memory cap (it stays true).
    fn memory_tripped(&mut self) -> bool;
    /// Kills every process of the job.
    fn kill(&mut self) -> io::Result<()>;
    /// The most memory the job used, in bytes, where the host knows.
    fn peak_memory(&mut self) -> Option<u64>;
}

pub trait Spawner: Send {
    fn spawn(&self, argv: &[String], memory_bytes: u64, log: &Path) -> io::Result<Box<dyn RunningJob>>;
}

/// The host of this platform: Job Objects on Windows, process trees elsewhere.
pub struct ProcessSpawner;

impl Spawner for ProcessSpawner {
    fn spawn(&self, argv: &[String], memory_bytes: u64, log: &Path) -> io::Result<Box<dyn RunningJob>> {
        #[cfg(windows)]
        {
            windows::spawn(argv, memory_bytes, log)
        }
        #[cfg(unix)]
        {
            unix::spawn(argv, memory_bytes, log)
        }
    }
}

struct Active {
    id: String,
    lane: String,
    started: Instant,
    watch: Watch,
    /// The first limit came after the job's process had recorded the job's end: it ends the process, which
    /// may hang while it removes the worktree, and changes nothing in the record.
    late: bool,
    job: Box<dyn RunningJob>,
}

pub struct Runner<S: Spawner> {
    pub store: Store,
    spawner: S,
    /// The argv up to `exec` (`[ragon, "server", "job", "exec"]`).
    exec_prefix: Vec<String>,
    sandbox: Sandbox,
    pub grace: Duration,
    /// Asked right before each start where a job cannot run without the network (Windows): at `on`
    /// the job is refused, and without an answer none starts. `None`: nothing is asked here, except on
    /// Windows, where no job starts then. Whatever is said here, `exec` asks for itself before it does
    /// anything and while the job runs ([`job_exec::execute`]).
    pub level: Option<NodeLevel>,
    pub level_wait: Duration,
    /// The Windows service whose runner this is: `exec` asks the node's service through its name.
    pub service: Option<String>,
    /// Since when [`Runner::level`] gives no answer for a queued job, by its id.
    unanswered: BTreeMap<String, Instant>,
    active: Vec<Active>,
    last_prune: Option<Instant>,
}

const PRUNE_EVERY: Duration = Duration::from_secs(3600);

impl<S: Spawner> Runner<S> {
    pub fn new(store: Store, spawner: S, exec_prefix: Vec<String>, sandbox: Sandbox) -> Self {
        Runner { store, spawner, exec_prefix, sandbox, grace: STOP_GRACE, level: None, level_wait: LEVEL_WAIT, service: None, unanswered: BTreeMap::new(), active: Vec::new(), last_prune: None }
    }

    /// Settles the jobs a previous runner left `running`; call once before the first tick.
    pub fn start(&mut self) -> Vec<String> {
        self.store.settle_orphans(&job_exec::now())
    }

    pub fn active_ids(&self) -> Vec<String> {
        self.active.iter().map(|a| a.id.clone()).collect()
    }

    /// One pass: finish what ended, apply the limits, start what may start. Returns how long
    /// until the next pass is needed (at most a second: new submissions are found by polling).
    pub fn tick(&mut self) -> Duration {
        let mut next = Duration::from_secs(1);
        let mut index = 0;
        while index < self.active.len() {
            let job = &mut self.active[index].job;
            // A job that cannot be waited for is ended: nobody would apply its limits any more.
            let ended = job.try_wait().unwrap_or_else(|_| {
                let _ = job.kill();
                Some(-1)
            });
            if let Some(code) = ended {
                let mut done = self.active.swap_remove(index);
                self.finalize(&mut done, code);
                continue;
            }
            let active = &mut self.active[index];
            let elapsed = active.started.elapsed();
            let tripped = active.job.memory_tripped();
            let cancelled = self.store.read(&active.id).is_none_or(|r| jobs::status_of(&r) == "cancelled");
            let first = active.watch.reason().is_none();
            let recorded = |r: &Value| jobs::is_final(jobs::status_of(r)) && jobs::status_of(r) != "cancelled";
            match active.watch.tick(elapsed, tripped, cancelled) {
                Action::Run => {}
                Action::SoftStop(reason) => {
                    let ask = |note: String| {
                        if let Ok(dir) = self.store.job_dir(&active.id) {
                            let _ = std::fs::write(dir.join(JOB_STOP_FILE), format!("{note}\n"));
                        }
                    };
                    // Under the record's lock, as the job's process looks for the file when it records the
                    // end: either it finds the file there, or the end is found here.
                    let mut asked = false;
                    let _ = self.store.update(&active.id, |r| {
                        active.late = recorded(r);
                        ask(reason.note(r));
                        asked = true;
                    });
                    if !asked {
                        ask(String::new());
                    }
                }
                Action::Kill(_) => {
                    if first {
                        active.late = self.store.read(&active.id).is_some_and(|r| recorded(&r));
                    }
                    let _ = active.job.kill();
                }
            }
            next = next.min(active.watch.due_in(active.started.elapsed()).max(Duration::from_millis(100)));
            index += 1;
        }
        self.start_queued();
        if self.last_prune.is_none_or(|at| at.elapsed() >= PRUNE_EVERY) {
            self.last_prune = Some(Instant::now());
            job_exec::prune(&self.store, job_exec::unix_now());
        }
        if !self.active.is_empty() {
            next = next.min(Duration::from_millis(250));
        }
        next
    }

    /// Runs until `stop` is set; then kills what runs and records it as stopped by the node.
    pub fn run(&mut self, stop: &AtomicBool) {
        self.start();
        while !stop.load(Ordering::SeqCst) {
            let due = Instant::now() + self.tick();
            while Instant::now() < due && !stop.load(Ordering::SeqCst) {
                std::thread::sleep(due.saturating_duration_since(Instant::now()).min(Duration::from_millis(100)));
            }
        }
        self.shutdown();
    }

    /// [`Runner::run`] woken early by `wake` when a submission or cancel arrives over the socket.
    #[cfg(unix)]
    pub fn run_with_wake(&mut self, stop: &AtomicBool, wake: &crate::job_socket::Wake) {
        self.start();
        while !stop.load(Ordering::SeqCst) {
            let due = Instant::now() + self.tick();
            while Instant::now() < due && !stop.load(Ordering::SeqCst) {
                if wake.wait_timeout(due.saturating_duration_since(Instant::now()).min(Duration::from_millis(100))) {
                    break;
                }
            }
        }
        self.shutdown();
    }

    /// Kills every running job and records it failed (the service is stopping).
    pub fn shutdown(&mut self) {
        for mut active in std::mem::take(&mut self.active) {
            let _ = active.job.kill();
            let code = active.job.try_wait().ok().flatten().unwrap_or(-1);
            let _ = self.store.update(&active.id, |r| {
                if jobs::status_of(r) == "running" {
                    r.set("note", Value::str("the job was stopped without a result: the node's service stopped"));
                }
            });
            self.finalize(&mut active, code);
        }
    }

    fn finalize(&mut self, done: &mut Active, code: i32) {
        let peak = done.job.peak_memory();
        let seen = done.watch.reason();
        // First heard of now, when the job's process has ended: it can have come after the recorded end.
        let unseen = seen.is_none() && done.job.memory_tripped();
        let reason = seen.or(unseen.then_some(Reason::MemoryCap)).filter(|_| !done.late);
        let wall = done.started.elapsed().as_secs();
        let now = job_exec::now();
        let dir = self.store.job_dir(&done.id);
        let mut repo_slug = None;
        let _ = self.store.update(&done.id, |r| {
            if let Some(peak) = peak {
                r.set("peak_memory_bytes", Value::num(peak as f64));
            }
            let reason = reason.filter(|_| !(unseen && jobs::status_of(r) == "done"));
            if let Some(reason) = reason {
                r.set("stopped", Value::Bool(true));
                r.set("stop_reason", Value::str(reason.as_str()));
                // A cancel's note is the cancel; a limit's note replaces what the job wrote.
                if reason != Reason::Cancelled || r.get("note").is_none_or(Value::is_null) {
                    r.set("note", Value::str(reason.note(r)));
                }
            }
            if jobs::status_of(r) == "running" {
                // The job's process did not record an end: killed, or it crashed.
                let status = if reason == Some(Reason::Cancelled) { "cancelled" } else { "failed" };
                r.set("status", Value::str(status));
                r.set("finished", Value::str(now.clone()));
                r.set("wall_s", Value::num(wall as f64));
                if r.get("note").is_none_or(Value::is_null) {
                    r.set("note", Value::str(format!("the job's process ended without a result (exit {code})")));
                }
            } else if reason.is_some() && jobs::status_of(r) == "done" {
                r.set("status", Value::str("failed"));
            }
            if jobs::status_of(r) == "cancelled" {
                r.set("result_unsaved", Value::Null);
            }
            if let Ok(dir) = &dir
                && jobs::result_unsaved(r)
            {
                jobs::note_kept_tree(r, &dir.join(TREE_DIR));
            } else {
                repo_slug = r.get("repo").and_then(Value::as_str).map(String::from);
            }
        });
        // A killed job leaves its worktree; remove it as exec would have, unless its result is only there.
        if let Ok(dir) = dir {
            let tree = dir.join(TREE_DIR);
            if let Some(slug) = repo_slug
                && tree.exists()
                && let Ok(repo) = self.store.repo_path(&slug)
            {
                job_exec::remove_tree(&repo, &tree);
            }
            let _ = std::fs::remove_file(dir.join(JOB_STOP_FILE));
        }
    }

    /// Whether the job `id` may start now. The error is why it is refused; `Ok(false)`: not yet.
    /// `silent` is why nobody answered in this pass: that is not asked again for each job, which would
    /// cost each its time, and every job has a wait of its own.
    fn admitted(&mut self, id: &str, silent: &mut Option<String>) -> Result<bool, String> {
        let answer = match (&self.level, silent.take()) {
            (_, Some(why)) => Err(why),
            (Some(level), None) => level(),
            (None, None) if cfg!(windows) => Err("nobody here reads it".to_string()),
            (None, None) => Ok(false),
        };
        match answer {
            Ok(on) => {
                self.unanswered.clear();
                if on { Err(crate::job_service::not_started()) } else { Ok(true) }
            }
            Err(why) => {
                *silent = Some(why.clone());
                let since = *self.unanswered.entry(id.to_string()).or_insert_with(Instant::now);
                if since.elapsed() < self.level_wait { Ok(false) } else { Err(crate::job_service::level_unknown(&why)) }
            }
        }
    }

    fn start_queued(&mut self) {
        let records = self.store.records();
        let busy: Vec<String> = self.active.iter().map(|a| a.lane.clone()).collect();
        let starting: Vec<Value> = jobs::next_to_start(&records, &busy).into_iter().cloned().collect();
        self.unanswered.retain(|id, _| starting.iter().any(|record| jobs::id_of(record) == id));
        let mut silent = None;
        for record in starting {
            let id = jobs::id_of(&record).to_string();
            let lane = jobs::lane_of(&record).to_string();
            // The level last, right before the claim and the start.
            match jobs::recheck(&record).and_then(|_| self.admitted(&id, &mut silent)) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(reason) => {
                    job_exec::refuse(&self.store, &id, &reason);
                    continue;
                }
            }
            let mut claimed = false;
            let now = job_exec::now();
            let _ = self.store.update(&id, |r| {
                if jobs::status_of(r) == "queued" {
                    r.set("status", Value::str("running"));
                    r.set("started", Value::str(now.clone()));
                    claimed = true;
                }
            });
            if !claimed {
                continue;
            }
            let memory = record.get("memory_bytes").and_then(Value::as_u64).unwrap_or(0);
            let limit = record.get("time_s").and_then(Value::as_u64).unwrap_or(jobs::DEFAULT_TIME_S);
            let limit = Duration::from_secs(limit);
            let Ok(dir) = self.store.job_dir(&id) else { continue };
            let _ = std::fs::remove_file(dir.join(JOB_STOP_FILE));
            let argv = self.exec_argv(&id);
            match self.spawner.spawn(&argv, memory, &dir.join(EXEC_LOG)) {
                Ok(job) => self.active.push(Active {
                    id,
                    lane,
                    started: Instant::now(),
                    watch: Watch::new(limit, self.grace),
                    late: false,
                    job,
                }),
                Err(e) => {
                    let _ = self.store.update(&id, |r| {
                        r.set("status", Value::str("failed"));
                        r.set("note", Value::str(format!("the node could not start the job: {e}")));
                        r.set("finished", Value::str(job_exec::now()));
                    });
                }
            }
        }
    }

    pub fn exec_argv(&self, id: &str) -> Vec<String> {
        let mut argv = self.exec_prefix.clone();
        argv.extend(["--jobs-dir".to_string(), self.store.root.display().to_string()]);
        argv.extend(self.sandbox.to_args());
        // On Windows the job is in a Job Object of its runner, which ends it.
        if cfg!(unix) {
            argv.extend(["--runner-pid".to_string(), std::process::id().to_string()]);
        }
        if let Some(service) = &self.service {
            argv.extend(["--service".to_string(), service.clone()]);
        }
        argv.push(id.to_string());
        argv
    }
}

/// The argv prefix that runs `server job exec` with this program (the launcher or the drill binary).
pub fn exec_prefix(exe: PathBuf) -> Vec<String> {
    vec![exe.display().to_string(), "server".into(), "job".into(), "exec".into()]
}

/// Runs `job_exec::execute` on a thread of this process instead of spawning `<exe> server job exec`
/// (for tests inside a library binary whose `current_exe()` is the test harness, not `ragon`).
pub struct InProcessSpawner {
    pub store: Store,
    pub sandbox: Sandbox,
    /// What each job asks, as `server job exec` makes it.
    pub permit: std::sync::Arc<dyn Fn() -> Permit + Send + Sync>,
}

struct ThreadJob {
    store: Store,
    id: String,
    result: std::sync::Arc<std::sync::Mutex<Option<i32>>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl RunningJob for ThreadJob {
    fn try_wait(&mut self) -> io::Result<Option<i32>> {
        let code = *self.result.lock().unwrap_or_else(|e| e.into_inner());
        if code.is_some()
            && let Some(h) = self.handle.take()
        {
            let _ = h.join();
        }
        Ok(code)
    }

    fn memory_tripped(&mut self) -> bool {
        false
    }

    fn kill(&mut self) -> io::Result<()> {
        if let Ok(dir) = self.store.job_dir(&self.id) {
            let _ = std::fs::write(dir.join(JOB_STOP_FILE), b"stopped\n");
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        Ok(())
    }

    fn peak_memory(&mut self) -> Option<u64> {
        None
    }
}

impl Spawner for InProcessSpawner {
    fn spawn(&self, argv: &[String], _memory_bytes: u64, _log: &Path) -> io::Result<Box<dyn RunningJob>> {
        let id = argv.last().cloned().ok_or_else(|| io::Error::other("missing job id"))?;
        let store = self.store.clone();
        let sandbox = self.sandbox.clone();
        let result = std::sync::Arc::new(std::sync::Mutex::new(None));
        let out = std::sync::Arc::clone(&result);
        let permit = std::sync::Arc::clone(&self.permit);
        let run_id = id.clone();
        let handle = std::thread::spawn(move || {
            let code = job_exec::execute(&store, &run_id, &sandbox, &mut permit());
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(code);
        });
        Ok(Box::new(ThreadJob { store: self.store.clone(), id, result, handle: Some(handle) }))
    }
}

#[cfg(unix)]
pub mod unix {
    //! The Unix host: `exec` leads a process group; its memory is sampled over the group and every
    //! descendant (`ri_phys_footprint` on macOS, `VmRSS` on Linux; src/footprint.rs).

    use super::*;
    use crate::footprint::{Footprint, SIGKILL, SystemFootprint, given_away, has_ended, signal_job};
    use std::os::unix::process::CommandExt;
    use ragon_safegit::programs::Started;
    use std::process::Stdio;

    pub struct UnixJob {
        child: Started,
        cap: u64,
        peak: u64,
        tripped: bool,
        exited: Option<i32>,
    }

    pub fn spawn(argv: &[String], memory_bytes: u64, log: &Path) -> io::Result<Box<dyn RunningJob>> {
        let file = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
        let child = ragon_safegit::programs::given(&argv[0])?
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(file.try_clone()?)
            .stderr(file)
            .configure(|command| {
                command.process_group(0);
            })
            .spawn()?;
        Ok(Box::new(UnixJob { child, cap: memory_bytes, peak: 0, tripped: false, exited: None }))
    }

    impl RunningJob for UnixJob {
        fn try_wait(&mut self) -> io::Result<Option<i32>> {
            if let Some(code) = self.exited {
                return Ok(Some(code));
            }
            let pid = self.child.id() as i32;
            if !has_ended(pid)? {
                return Ok(None);
            }
            // Whatever the job left behind (a daemon) goes with it, as with KILL_ON_JOB_CLOSE, before the
            // job's process is reaped: until then the group's number is not given to another one.
            signal_job(pid, &SystemFootprint.pids(pid, 0), SIGKILL);
            self.exited = Some(self.child.wait()?.code().unwrap_or(-1));
            Ok(self.exited)
        }

        fn memory_tripped(&mut self) -> bool {
            if !self.tripped && self.exited.is_none() {
                let pid = self.child.id() as i32;
                let used = SystemFootprint.total(pid, pid);
                self.peak = self.peak.max(used);
                self.tripped = self.cap > 0 && used > self.cap;
            }
            self.tripped
        }

        fn kill(&mut self) -> io::Result<()> {
            let pid = self.child.id() as i32;
            if given_away(pid) {
                return Err(io::Error::other("the job's process was reaped by another one"));
            }
            for _ in 0..3 {
                let pids = SystemFootprint.pids(pid, pid);
                signal_job(pid, &pids, SIGKILL);
                if pids.len() <= 1 {
                    break;
                }
            }
            let _ = self.child.kill();
            let status = self.child.wait()?;
            self.exited = Some(status.code().unwrap_or(-1));
            Ok(())
        }

        fn peak_memory(&mut self) -> Option<u64> {
            (self.peak > 0).then_some(self.peak)
        }
    }
}

#[cfg(windows)]
pub mod windows {
    //! The Windows host: `exec` and everything it starts run in a Job Object with the job's memory
    //! cap and a process cap, created suspended and resumed only once inside, killed whole.

    use super::*;
    use crate::windows_job::{ENGINE_CREATION_FLAGS, JobLimits, LimitedJob};
    use std::os::windows::process::CommandExt;
    use ragon_safegit::programs::Started;
    use std::process::Stdio;

    pub struct WindowsJob {
        child: Started,
        job: LimitedJob,
        exited: Option<i32>,
    }

    pub fn spawn(argv: &[String], memory_bytes: u64, log: &Path) -> io::Result<Box<dyn RunningJob>> {
        let job = LimitedJob::new(JobLimits { memory_bytes, max_processes: jobs::MAX_PROCESSES })?;
        let file = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
        let mut child = ragon_safegit::programs::given(&argv[0])?
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(file.try_clone()?)
            .stderr(file)
            .configure(|command| {
                command.creation_flags(ENGINE_CREATION_FLAGS);
            })
            .spawn()?;
        if let Err(e) = job.adopt_suspended(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        Ok(Box::new(WindowsJob { child, job, exited: None }))
    }

    impl RunningJob for WindowsJob {
        fn try_wait(&mut self) -> io::Result<Option<i32>> {
            if self.exited.is_none() {
                self.exited = self.child.try_wait()?.map(|s| s.code().unwrap_or(-1));
                if self.exited.is_some() {
                    // What the job left running goes with it.
                    let _ = self.job.terminate(1);
                }
            }
            Ok(self.exited)
        }

        fn memory_tripped(&mut self) -> bool {
            self.job.memory_tripped()
        }

        fn kill(&mut self) -> io::Result<()> {
            let killed = self.job.terminate(1).or_else(|_| self.child.kill());
            let status = self.child.wait()?;
            self.exited = Some(status.code().unwrap_or(-1));
            killed
        }

        fn peak_memory(&mut self) -> Option<u64> {
            self.job.peak_memory()
        }
    }
}

#[cfg(not(any(unix, windows)))]
compile_error!("the job runner needs a Unix or Windows host");

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A job that a test drives by hand.
    #[derive(Default)]
    struct Fake {
        exit: Option<i32>,
        tripped: bool,
        killed: bool,
        lost: bool,
    }

    struct FakeJob(Arc<Mutex<Fake>>);

    impl RunningJob for FakeJob {
        fn try_wait(&mut self) -> io::Result<Option<i32>> {
            let fake = self.0.lock().unwrap();
            if fake.lost { Err(io::Error::other("no answer")) } else { Ok(fake.exit) }
        }
        fn memory_tripped(&mut self) -> bool {
            self.0.lock().unwrap().tripped
        }
        fn kill(&mut self) -> io::Result<()> {
            let mut f = self.0.lock().unwrap();
            f.killed = true;
            f.exit = Some(1);
            Ok(())
        }
        fn peak_memory(&mut self) -> Option<u64> {
            Some(42)
        }
    }

    type Spawned = Vec<(String, Arc<Mutex<Fake>>)>;

    #[derive(Clone, Default)]
    struct FakeSpawner(Arc<Mutex<Spawned>>);

    impl Spawner for FakeSpawner {
        fn spawn(&self, argv: &[String], _: u64, _: &Path) -> io::Result<Box<dyn RunningJob>> {
            let fake = Arc::new(Mutex::new(Fake::default()));
            self.0.lock().unwrap().push((argv.last().unwrap().clone(), fake.clone()));
            Ok(Box::new(FakeJob(fake)))
        }
    }

    fn temp_store(name: &str) -> Store {
        let root = std::env::temp_dir().join(format!("ragon-runner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Store::new(root)
    }

    fn submit(store: &Store, lane: &str, submitted: &str, time: &str) -> String {
        let n = store.ids().len();
        let request = crate::json::parse(&format!(
            r#"{{"id": "20261125-1000-{n:03x}", "repo": "demo", "commit": "{}", "command": ["true"], "memory": "1G", "time": "{time}", "lane": "{lane}"}}"#,
            "a".repeat(40)
        ))
        .unwrap();
        let record = store.submit(&request, &jobs::NodePolicy::default(), submitted).unwrap();
        jobs::id_of(&record).to_string()
    }

    fn runner(store: Store, spawner: FakeSpawner) -> Runner<FakeSpawner> {
        let mut r = Runner::new(store, spawner, vec!["ragon".into(), "server".into(), "job".into(), "exec".into()], Sandbox::None);
        r.grace = Duration::from_millis(0);
        r.level = Some(Box::new(|| Ok(false)));
        r
    }

    /// What the node's service answers in a test: the level, or no answer.
    type Answer = Arc<Mutex<Result<bool, String>>>;

    fn asked_runner(store: &Store, spawner: &FakeSpawner) -> (Runner<FakeSpawner>, Answer) {
        let answer: Answer = Arc::new(Mutex::new(Ok(false)));
        let mut r = runner(Store::new(store.root.clone()), spawner.clone());
        let given = Arc::clone(&answer);
        r.level = Some(Box::new(move || given.lock().unwrap().clone()));
        (r, answer)
    }

    /// Tracker #3657: the node's service may stop the job service seconds after the level changed, or
    /// fail to. The runner that is still there starts nothing in between.
    #[test]
    fn a_job_that_would_start_after_the_node_was_set_airgapped_is_refused() {
        let store = temp_store("level");
        let spawner = FakeSpawner::default();
        let (mut r, answer) = asked_runner(&store, &spawner);
        let first = submit(&store, "a", "2026-12-26T01:00:00Z", "1h");
        r.tick();
        assert_eq!(r.active_ids(), [first], "an ordinary node starts it in the same pass");
        // Another lane, so that nothing but the level holds it back.
        let second = submit(&store, "b", "2026-12-26T01:00:01Z", "1h");
        *answer.lock().unwrap() = Ok(true);
        r.tick();
        assert_eq!(spawner.0.lock().unwrap().len(), 1, "nothing started at on");
        let record = store.read(&second).unwrap();
        assert_eq!(jobs::status_of(&record), "refused");
        assert!(record.get("note").and_then(Value::as_str).is_some_and(|note| note.contains("air-gapped")));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    #[test]
    fn without_an_answer_a_job_waits_and_is_refused_in_the_end() {
        let store = temp_store("no-level");
        let spawner = FakeSpawner::default();
        let (mut r, answer) = asked_runner(&store, &spawner);
        let id = submit(&store, "a", "2026-12-26T01:00:00Z", "1h");
        *answer.lock().unwrap() = Err("nobody answers".to_string());
        r.tick();
        assert!(spawner.0.lock().unwrap().is_empty());
        assert_eq!(jobs::status_of(&store.read(&id).unwrap()), "queued", "the service may be starting");
        // It answers in time: the job starts, and an ordinary node loses none.
        *answer.lock().unwrap() = Ok(false);
        r.tick();
        assert_eq!(r.active_ids(), [id]);
        let late = submit(&store, "b", "2026-12-26T01:00:01Z", "1h");
        *answer.lock().unwrap() = Err("nobody answers".to_string());
        r.level_wait = Duration::ZERO;
        r.tick();
        assert_eq!(spawner.0.lock().unwrap().len(), 1);
        let record = store.read(&late).unwrap();
        assert_eq!(jobs::status_of(&record), "refused");
        assert!(record.get("note").and_then(Value::as_str).is_some_and(|note| note.contains("nobody answers")));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    #[test]
    fn each_job_has_the_whole_wait_for_an_answer() {
        let store = temp_store("own-wait");
        let spawner = FakeSpawner::default();
        let (mut r, answer) = asked_runner(&store, &spawner);
        r.level_wait = Duration::from_millis(300);
        *answer.lock().unwrap() = Err("nobody answers".to_string());
        let first = submit(&store, "a", "2026-12-26T01:00:00Z", "1h");
        r.tick();
        std::thread::sleep(Duration::from_millis(350));
        let second = submit(&store, "b", "2026-12-26T01:00:01Z", "1h");
        r.tick();
        let status = |id: &str| jobs::status_of(&store.read(id).unwrap()).to_string();
        assert_eq!((status(&first).as_str(), status(&second).as_str()), ("refused", "queued"));
        *answer.lock().unwrap() = Ok(false);
        r.tick();
        assert_eq!(r.active_ids(), [second]);
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// The started process asks the node's service itself, so it is told through which service.
    #[test]
    fn the_runner_of_a_service_names_it_to_the_process_of_a_job() {
        let store = temp_store("named");
        let mut r = runner(Store::new(store.root.clone()), FakeSpawner::default());
        assert!(!r.exec_argv("x").contains(&"--service".to_string()));
        r.service = Some("ragon-node-jobs".into());
        assert_eq!(r.exec_argv("x")[r.exec_argv("x").len() - 3..], ["--service", "ragon-node-jobs", "x"]);
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A submission starts after the runner has consumed its socket wake.
    #[cfg(unix)]
    #[test]
    fn a_wake_runs_the_next_pass_at_once() {
        use crate::job_socket::Wake;
        use std::sync::mpsc;

        struct ObservedSpawner {
            inner: FakeSpawner,
            wake: Arc<Wake>,
            started: mpsc::Sender<(String, bool)>,
        }

        impl Spawner for ObservedSpawner {
            fn spawn(&self, argv: &[String], memory: u64, log: &Path) -> io::Result<Box<dyn RunningJob>> {
                let job = self.inner.spawn(argv, memory, log)?;
                let still_pending = self.wake.wait_timeout(Duration::ZERO);
                let _ = self.started.send((argv.last().unwrap().clone(), still_pending));
                Ok(job)
            }
        }

        let store = temp_store("wake");
        let wake = Arc::new(Wake::default());
        let stop = AtomicBool::new(false);
        let (started, observed) = mpsc::channel();
        let spawner = ObservedSpawner { inner: FakeSpawner::default(), wake: wake.clone(), started };
        let mut runner = Runner::new(store.clone(), spawner, vec!["x".into()], Sandbox::None);
        submit(&store, "a", "2026-11-25T10:00:00Z", "10m");
        let (submitted, expected) = mpsc::channel();
        runner.level = Some(Box::new({
            let (store, wake) = (store.clone(), wake.clone());
            let first_pass = AtomicBool::new(true);
            move || {
                if first_pass.swap(false, Ordering::SeqCst) {
                    // The first pass has already collected its jobs. Refuse its fixture job
                    // and post a wake for the new submission before that pass ends.
                    let id = submit(&store, "a", "2026-11-25T10:00:01Z", "10m");
                    submitted.send(id).unwrap();
                    wake.notify();
                    return Ok(true);
                }
                Ok(false)
            }
        }));
        let started = std::thread::scope(|scope| {
            let stop = &stop;
            let waiter = scope.spawn(move || {
                let seen = observed.recv_timeout(Duration::from_secs(5));
                stop.store(true, Ordering::SeqCst);
                seen
            });
            runner.run_with_wake(&stop, &wake);
            waiter.join().unwrap()
        });
        assert_eq!(
            started.unwrap(),
            (expected.try_recv().unwrap(), false),
            "the runner must consume the wake before starting the job",
        );
        let _ = std::fs::remove_dir_all(&store.root);
    }
    #[test]
    fn lanes_queue_one_job_each() {
        let store = temp_store("lanes");
        let a1 = submit(&store, "a", "2026-11-25T10:00:00Z", "1h");
        let a2 = submit(&store, "a", "2026-11-25T10:00:01Z", "1h");
        let b1 = submit(&store, "b", "2026-11-25T10:00:02Z", "1h");
        let spawner = FakeSpawner::default();
        let mut r = runner(Store::new(store.root.clone()), spawner.clone());
        r.tick();
        let mut started = r.active_ids();
        started.sort();
        let mut want = vec![a1.clone(), b1.clone()];
        want.sort();
        assert_eq!(started, want);
        assert_eq!(jobs::status_of(&store.read(&a2).unwrap()), "queued");
        // a1 ends: its process recorded done; a2 starts in lane a.
        store.update(&a1, |r| r.set("status", Value::str("done"))).unwrap();
        spawner.0.lock().unwrap()[0].1.lock().unwrap().exit = Some(0);
        r.tick();
        assert!(r.active_ids().contains(&a2));
        assert_eq!(jobs::status_of(&store.read(&a1).unwrap()), "done");
        let argv = r.exec_argv(&a2);
        assert_eq!(argv[..6], ["ragon", "server", "job", "exec", "--jobs-dir", &store.root.display().to_string()]);
        let _ = std::fs::remove_dir_all(&store.root);
    }

    #[test]
    fn the_memory_cap_and_a_cancel_end_a_job() {
        let store = temp_store("cap");
        let id = submit(&store, "default", "2026-11-25T10:00:00Z", "1h");
        let spawner = FakeSpawner::default();
        let mut r = runner(Store::new(store.root.clone()), spawner.clone());
        r.tick();
        spawner.0.lock().unwrap()[0].1.lock().unwrap().tripped = true;
        r.tick(); // grace 0: killed at once
        assert!(spawner.0.lock().unwrap()[0].1.lock().unwrap().killed);
        r.tick();
        let rec = store.read(&id).unwrap();
        assert_eq!(jobs::status_of(&rec), "failed");
        assert_eq!(rec.get("stop_reason").and_then(Value::as_str), Some("memory cap"));
        assert_eq!(rec.get("peak_memory_bytes").and_then(Value::as_u64), Some(42));
        assert!(rec.get("note").and_then(Value::as_str).unwrap().contains("memory cap (1G)"));

        let id2 = submit(&store, "default", "2026-11-25T10:00:05Z", "1h");
        r.tick();
        assert_eq!(r.active_ids(), vec![id2.clone()]);
        assert!(store.cancel(&id2, "2026-11-25T10:01:00Z").unwrap());
        r.tick();
        r.tick();
        let rec = store.read(&id2).unwrap();
        assert_eq!(jobs::status_of(&rec), "cancelled");
        assert_eq!(rec.get("note").and_then(Value::as_str), Some("the job was cancelled"));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    #[test]
    fn orphans_are_settled_and_a_soft_stop_writes_the_stop_file() {
        let store = temp_store("orphans");
        let id = submit(&store, "default", "2026-11-25T10:00:00Z", "1s");
        store.update(&id, |r| r.set("status", Value::str("running"))).unwrap();
        let spawner = FakeSpawner::default();
        let mut r = runner(Store::new(store.root.clone()), spawner.clone());
        assert_eq!(r.start(), vec![id.clone()]);
        assert_eq!(jobs::status_of(&store.read(&id).unwrap()), "failed");

        let id2 = submit(&store, "default", "2026-11-25T10:00:01Z", "1s");
        r.grace = Duration::from_secs(60);
        r.tick();
        std::thread::sleep(Duration::from_millis(1100));
        r.tick();
        let stop = std::fs::read_to_string(store.job_dir(&id2).unwrap().join(JOB_STOP_FILE)).unwrap();
        assert!(stop.contains("time limit (1s)"), "{stop}");
        assert!(!spawner.0.lock().unwrap()[0].1.lock().unwrap().killed);
        let _ = std::fs::remove_dir_all(&store.root);
    }

    struct FailSpawner;

    impl Spawner for FailSpawner {
        fn spawn(&self, _: &[String], _: u64, _: &Path) -> io::Result<Box<dyn RunningJob>> {
            Err(io::Error::other("no such program"))
        }
    }

    fn fake_of(spawner: &FakeSpawner, index: usize) -> Arc<Mutex<Fake>> {
        spawner.0.lock().unwrap()[index].1.clone()
    }

    #[test]
    fn a_job_the_node_cannot_start_is_failed_with_the_reason() {
        let store = temp_store("nostart");
        let id = submit(&store, "default", "2026-11-25T10:00:00Z", "1h");
        let mut r = Runner::new(Store::new(store.root.clone()), FailSpawner, vec!["ragon".into()], Sandbox::None);
        r.level = Some(Box::new(|| Ok(false)));
        r.tick();
        assert!(r.active_ids().is_empty());
        let rec = store.read(&id).unwrap();
        assert_eq!(jobs::status_of(&rec), "failed");
        let note = rec.get("note").and_then(Value::as_str).unwrap();
        assert!(note.contains("the node could not start the job") && note.contains("no such program"), "{note}");
        assert!(rec.get("finished").and_then(Value::as_str).is_some());
        let _ = std::fs::remove_dir_all(&store.root);
    }

    #[test]
    fn a_record_that_no_longer_validates_is_refused_not_started() {
        let store = temp_store("recheck");
        let id = submit(&store, "default", "2026-11-25T10:00:00Z", "1h");
        store.update(&id, |r| r.set("commit", Value::str("main"))).unwrap();
        let spawner = FakeSpawner::default();
        let mut r = runner(Store::new(store.root.clone()), spawner.clone());
        r.tick();
        assert!(spawner.0.lock().unwrap().is_empty(), "nothing is spawned for a refused record");
        assert!(r.active_ids().is_empty());
        let rec = store.read(&id).unwrap();
        assert_eq!(jobs::status_of(&rec), "refused");
        assert!(rec.get("note").and_then(Value::as_str).unwrap().contains("full hash"));
        assert!(rec.get("finished").and_then(Value::as_str).is_some());
        let _ = std::fs::remove_dir_all(&store.root);
    }

    #[test]
    fn a_process_that_ends_without_a_result_is_failed_with_its_exit_code() {
        let store = temp_store("crash");
        let id = submit(&store, "default", "2026-11-25T10:00:00Z", "1h");
        let spawner = FakeSpawner::default();
        let mut r = runner(Store::new(store.root.clone()), spawner.clone());
        r.tick();
        assert_eq!(jobs::status_of(&store.read(&id).unwrap()), "running");
        fake_of(&spawner, 0).lock().unwrap().exit = Some(139);
        r.tick();
        assert!(r.active_ids().is_empty());
        let rec = store.read(&id).unwrap();
        assert_eq!(jobs::status_of(&rec), "failed");
        assert_eq!(rec.get("note").and_then(Value::as_str), Some("the job's process ended without a result (exit 139)"));
        assert!(rec.get("wall_s").is_some() && rec.get("finished").is_some());
        assert_eq!(rec.get("peak_memory_bytes").and_then(Value::as_u64), Some(42));
        assert!(rec.get("stop_reason").is_none(), "no limit tripped: {rec:?}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    #[test]
    fn a_limit_turns_a_done_record_into_failed_and_replaces_the_jobs_note() {
        let store = temp_store("limitdone");
        let id = submit(&store, "default", "2026-11-25T10:00:00Z", "1h");
        let spawner = FakeSpawner::default();
        let mut r = runner(Store::new(store.root.clone()), spawner.clone());
        r.tick();
        fake_of(&spawner, 0).lock().unwrap().tripped = true;
        r.tick(); // killed at once (grace 0)
        assert!(fake_of(&spawner, 0).lock().unwrap().killed);
        // The job's own process managed to record "done" before it died.
        store
            .update(&id, |r| {
                r.set("status", Value::str("done"));
                r.set("note", Value::str("the job's own note"));
            })
            .unwrap();
        r.tick();
        let rec = store.read(&id).unwrap();
        assert_eq!(jobs::status_of(&rec), "failed", "a limit overrides a late done");
        assert_eq!(rec.get("stopped"), Some(&Value::Bool(true)));
        assert_eq!(rec.get("stop_reason").and_then(Value::as_str), Some("memory cap"));
        let note = rec.get("note").and_then(Value::as_str).unwrap();
        assert!(note.contains("the job passed its memory cap"), "the limit's note replaces the job's: {note}");
        assert!(!note.contains("the job's own note"), "{note}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// Tracker #6830: the limits go on while the job's process removes its worktree, but the end that it
    /// recorded before has been read by then.
    #[test]
    fn a_limit_after_the_recorded_end_changes_nothing_in_it() {
        for grace in [Duration::ZERO, Duration::from_millis(1)] {
            let store = temp_store("limitafter");
            let id = submit(&store, "default", "2026-11-25T10:00:00Z", "1h");
            let spawner = FakeSpawner::default();
            let mut r = runner(Store::new(store.root.clone()), spawner.clone());
            r.grace = grace;
            r.tick();
            store.update(&id, |r| r.set("status", Value::str("done"))).unwrap();
            fake_of(&spawner, 0).lock().unwrap().tripped = true;
            r.tick();
            std::thread::sleep(Duration::from_millis(5));
            r.tick();
            assert!(fake_of(&spawner, 0).lock().unwrap().killed, "a cleanup that hangs is still ended");
            r.tick();
            assert!(r.active_ids().is_empty());
            let rec = store.read(&id).unwrap();
            assert_eq!(jobs::status_of(&rec), "done", "{rec:?}");
            assert!(["stopped", "stop_reason"].iter().all(|key| rec.get(key).is_none_or(Value::is_null)), "{rec:?}");
            let _ = std::fs::remove_dir_all(&store.root);
        }
    }

    /// Tracker #6830: the memory cap is heard of only when the job's process has ended, so nothing says that
    /// it came before the end that is on disk. A job without a recorded end, or with a failed one, still
    /// says that the cap was passed.
    #[test]
    fn a_memory_cap_heard_of_after_the_exit_leaves_a_done_job_done() {
        for (recorded, status, reason) in
            [("done", "done", None), ("running", "failed", Some("memory cap")), ("failed", "failed", Some("memory cap"))]
        {
            let store = temp_store(&format!("capafter-{recorded}"));
            let id = submit(&store, "default", "2026-11-25T10:00:00Z", "1h");
            let spawner = FakeSpawner::default();
            let mut r = runner(Store::new(store.root.clone()), spawner.clone());
            r.tick();
            store.update(&id, |r| r.set("status", Value::str(recorded))).unwrap();
            {
                let fake = fake_of(&spawner, 0);
                let mut fake = fake.lock().unwrap();
                (fake.tripped, fake.exit) = (true, Some(0));
            }
            r.tick();
            assert!(r.active_ids().is_empty());
            let rec = store.read(&id).unwrap();
            assert_eq!(jobs::status_of(&rec), status, "{rec:?}");
            assert_eq!(rec.get("stop_reason").and_then(Value::as_str), reason, "{rec:?}");
            assert_eq!(rec.get("stopped"), reason.map(|_| &Value::Bool(true)), "{rec:?}");
            let _ = std::fs::remove_dir_all(&store.root);
        }
    }

    /// Tracker #6827: a job whose process cannot be waited for is ended, not only forgotten.
    #[test]
    fn a_job_that_cannot_be_waited_for_is_killed() {
        let store = temp_store("lost");
        let id = submit(&store, "default", "2026-11-25T10:00:00Z", "1h");
        let spawner = FakeSpawner::default();
        let mut r = runner(Store::new(store.root.clone()), spawner.clone());
        r.tick();
        fake_of(&spawner, 0).lock().unwrap().lost = true;
        r.tick();
        assert!(r.active_ids().is_empty());
        assert_eq!(jobs::status_of(&store.read(&id).unwrap()), "failed");
        assert!(fake_of(&spawner, 0).lock().unwrap().killed);
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// Tracker #6827: what a job's process left running is killed while its group's number is still held.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_ended_job_signals_no_group_whose_number_is_free_again() {
        let store = temp_store("freed");
        std::fs::create_dir_all(&store.root).unwrap();
        let argv = ["/bin/sh", "-c", "sleep 300 & exit 3"].map(String::from);
        crate::footprint::fixture::FREED.take();
        let mut job = unix::spawn(&argv, 0, &store.root.join("log")).unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        let code = loop {
            if let Some(code) = job.try_wait().unwrap() {
                break code;
            }
            assert!(Instant::now() < until, "the job did not end");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!((code, crate::footprint::fixture::FREED.take()), (3, vec![]));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    #[test]
    fn a_job_orphaned_before_its_commit_says_where_its_files_are() {
        let store = temp_store("orphan-unsaved");
        let id = submit(&store, "default", "2026-11-25T10:00:00Z", "1h");
        store
            .update(&id, |r| {
                r.set("status", Value::str("running"));
                r.set("result_unsaved", Value::Bool(true));
            })
            .unwrap();
        assert_eq!(runner(Store::new(store.root.clone()), FakeSpawner::default()).start(), vec![id.clone()]);
        let rec = store.read(&id).unwrap();
        let note = rec.get("note").and_then(Value::as_str).unwrap();
        let tree = store.job_dir(&id).unwrap().join(TREE_DIR);
        assert!(note.contains("restarted") && note.contains(&tree.display().to_string()), "{note}");
        assert!(!store.mark_fetched(&id, "2026-11-25T10:02:00Z").unwrap());
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// The Linux node lists the key for an unsaved result only; the sender and the Mac node read the same.
    #[test]
    fn only_a_finished_job_is_listed_as_unsaved() {
        for (status, unsaved, listed) in [("failed", true, true), ("failed", false, false), ("running", true, false)] {
            let rec = Value::Object(vec![
                ("status".into(), Value::str(status)),
                ("result_unsaved".into(), if unsaved { Value::Bool(true) } else { Value::Null }),
            ]);
            assert_eq!(crate::job_cli::list_entry(&rec).get("result_unsaved").is_some(), listed, "{status} {unsaved}");
        }
    }

    #[test]
    fn a_killed_job_keeps_an_unsaved_tree_unless_it_was_cancelled() {
        for cancelled in [false, true] {
            let store = temp_store(&format!("unsaved-{cancelled}"));
            let id = submit(&store, "default", "2026-11-25T10:00:00Z", "1h");
            let spawner = FakeSpawner::default();
            let mut r = runner(Store::new(store.root.clone()), spawner.clone());
            r.tick();
            let tree = store.job_dir(&id).unwrap().join(TREE_DIR);
            std::fs::create_dir_all(&tree).unwrap();
            store.update(&id, |r| r.set("result_unsaved", Value::Bool(true))).unwrap();
            if cancelled {
                store.cancel(&id, "2026-11-25T10:01:00Z").unwrap();
            } else {
                fake_of(&spawner, 0).lock().unwrap().tripped = true;
            }
            r.tick();
            r.tick();
            assert!(r.active_ids().is_empty());
            let rec = store.read(&id).unwrap();
            let note = rec.get("note").and_then(Value::as_str).unwrap();
            assert_eq!(tree.exists(), !cancelled, "{rec:?}");
            assert_eq!(note.contains(&tree.display().to_string()), !cancelled, "{note}");
            assert_eq!(note.contains("memory cap"), !cancelled, "{note}");
            assert_eq!(store.mark_fetched(&id, "2026-11-25T10:02:00Z").unwrap(), cancelled);
            let _ = std::fs::remove_dir_all(&store.root);
        }
    }

    #[test]
    fn shutdown_kills_what_runs_and_says_the_service_stopped() {
        let store = temp_store("shutdown");
        let a = submit(&store, "a", "2026-11-25T10:00:00Z", "1h");
        let b = submit(&store, "b", "2026-11-25T10:00:01Z", "1h");
        let spawner = FakeSpawner::default();
        let mut r = runner(Store::new(store.root.clone()), spawner.clone());
        r.tick();
        assert_eq!(r.active_ids().len(), 2);
        r.shutdown();
        assert!(r.active_ids().is_empty());
        for index in 0..2 {
            assert!(fake_of(&spawner, index).lock().unwrap().killed, "job {index} was killed");
        }
        for id in [a, b] {
            let rec = store.read(&id).unwrap();
            assert_eq!(jobs::status_of(&rec), "failed");
            let note = rec.get("note").and_then(Value::as_str).unwrap();
            assert!(note.contains("the node's service stopped"), "{note}");
        }
        let _ = std::fs::remove_dir_all(&store.root);
    }
}
