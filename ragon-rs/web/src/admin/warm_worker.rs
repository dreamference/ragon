//! Supervised single warm read-only `ragon-admin` worker per node (ADMIN_REST_API §Target
//! processes and platform qualification).
//!
//! Only side-effect-free reads resolved against the catalogue use this worker. Every change and
//! every job launch still spawns its own fresh process. When the warm worker crashes during a
//! confirmed read, the old child is killed and waited on until it exits before a replacement
//! worker is started for a single retry.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, Semaphore};

use super::seams::RunRequest;
use crate::policy::AdminCatalogue;

const GREETING_CAP: u64 = 4096;
const DEFAULT_QUEUE_LIMIT: usize = 32;
/// ETXTBSY retries when spawning the worker (see `spawn_retrying_busy`): up to ~5 s in total.
const SPAWN_BUSY_RETRIES: u32 = 100;
const SPAWN_BUSY_BACKOFF: Duration = Duration::from_millis(50);
#[cfg(not(test))]
const INITIAL_PROBE_TIMEOUT: Duration = Duration::from_millis(3000);
/// This crate's unit tests wait longer: a busy host can take over 3 s to start a new fixture script.
#[cfg(test)]
const INITIAL_PROBE_TIMEOUT: Duration = DEFAULT_STARTUP_TIMEOUT;
const MAX_INITIAL_PROBE_TIMEOUTS: u8 = 3;
const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const REQ_ID_FIELD: &str = "_rid";

/// Actions whose base risk is `read` in the catalogue yet enqueue work, fan out, or inspect with
/// side effects; they never use the warm read-only worker.
const NON_WARM_READ_ACTIONS: &[&str] = &[
    "diag.bundle",
    "audit.egress",
    "node.fetch",
    "fleet.run",
    "main-model.inspect",
];

/// Pure status/manual-instruction reads whose catalogue `root` is non-`"none"` yet perform no
/// privileged mutation.
const PURE_INSTRUCTION_READS: &[&str] = &[
    "host.root-helper.status",
    "host.root-helper.install",
    "host.root-helper.remove",
];

/// Whether `request` is a bounded side-effect-free read eligible for the warm read-only worker.
fn is_text_file_busy(err: &std::io::Error) -> bool {
    // ETXTBSY is 26 on Linux and macOS; Windows has no such error.
    cfg!(unix) && err.raw_os_error() == Some(26)
}

/// Runs `spawn`, again while it reports ETXTBSY (see `spawn_retrying_busy`).
pub(crate) async fn retry_text_file_busy(mut spawn: impl FnMut() -> std::io::Result<Child>) -> std::io::Result<Child> {
    let mut attempts = 0u32;
    loop {
        match spawn() {
            Err(err) if is_text_file_busy(&err) && attempts < SPAWN_BUSY_RETRIES => {
                attempts += 1;
                tokio::time::sleep(SPAWN_BUSY_BACKOFF).await;
            }
            other => return other,
        }
    }
}

pub fn is_warm_read(catalogue: &AdminCatalogue, request: &RunRequest) -> bool {
    if request.job
        || request.step_up
        || NON_WARM_READ_ACTIONS.contains(&request.action.as_str())
    {
        return false;
    }
    if !catalogue.actions().contains_key(&request.action) {
        return false;
    }
    let effective = catalogue.effective(&request.action, &request.inputs);
    let root_ok = effective.root == "none"
        || PURE_INSTRUCTION_READS.contains(&request.action.as_str());
    effective.risk == "read" && !effective.long && !effective.cuts && root_ok
}

#[derive(Debug, PartialEq, Eq)]
pub enum WarmError {
    /// Executable does not implement `--read-worker` (e.g. a legacy one-shot test stub).
    LegacyOneshot,
    /// Read queue is full or the executable could not be spawned.
    Unavailable,
    /// Worker crashed or timed out and its single retry did not succeed.
    Failed,
}

struct WorkerProc {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

/// Cancellation-safe lease over an in-flight worker exchange. If the caller's future is dropped
/// mid-read, `Drop` closes pipes immediately, signals `start_kill`, and hands the `Child` to the
/// `abandoned` slot so the next caller waits for process exit before spawning a replacement.
struct InFlightProc {
    proc: Option<WorkerProc>,
    abandoned: Arc<std::sync::Mutex<Option<Child>>>,
}

impl InFlightProc {
    fn new(proc: WorkerProc, abandoned: Arc<std::sync::Mutex<Option<Child>>>) -> Self {
        Self {
            proc: Some(proc),
            abandoned,
        }
    }

    fn as_mut(&mut self) -> &mut WorkerProc {
        self.proc.as_mut().expect("in-flight worker present")
    }

    fn into_inner(mut self) -> WorkerProc {
        self.proc.take().expect("in-flight worker present")
    }
}

impl Drop for InFlightProc {
    fn drop(&mut self) {
        if let Some(mut proc) = self.proc.take() {
            drop(proc.stdin);
            drop(proc.stdout);
            let _ = proc.child.start_kill();
            if let Ok(mut slot) = self.abandoned.lock() {
                *slot = Some(proc.child);
            }
        }
    }
}

enum SpawnFailure {
    LegacyConfirmed,
    ProbeTimedOut,
    Unavailable,
    Failed,
}

#[derive(Default)]
struct WorkerState {
    proc: Option<WorkerProc>,
    ever_ready: bool,
    legacy_oneshot: bool,
    probe_timeouts: u8,
}

pub type ExecutableResolver = Arc<dyn Fn() -> std::io::Result<PathBuf> + Send + Sync>;

pub struct WarmReadWorker {
    home: PathBuf,
    resolver: ExecutableResolver,
    queue: Arc<Semaphore>,
    startup_timeout: Duration,
    read_timeout: Duration,
    state: Mutex<WorkerState>,
    abandoned: Arc<std::sync::Mutex<Option<Child>>>,
    next_req_id: AtomicU64,
}

impl WarmReadWorker {
    pub fn new(home: PathBuf, executable: PathBuf, read_timeout: Duration) -> Self {
        Self::with_limits(
            home,
            executable,
            DEFAULT_QUEUE_LIMIT,
            DEFAULT_STARTUP_TIMEOUT,
            read_timeout,
        )
    }

    pub fn with_resolver(
        home: PathBuf,
        resolver: ExecutableResolver,
        read_timeout: Duration,
    ) -> Self {
        Self::with_resolver_and_limits(
            home,
            resolver,
            DEFAULT_QUEUE_LIMIT,
            DEFAULT_STARTUP_TIMEOUT,
            read_timeout,
        )
    }

    pub fn with_limits(
        home: PathBuf,
        executable: PathBuf,
        queue_limit: usize,
        startup_timeout: Duration,
        read_timeout: Duration,
    ) -> Self {
        Self::with_resolver_and_limits(
            home,
            Arc::new(move || Ok(executable.clone())),
            queue_limit,
            startup_timeout,
            read_timeout,
        )
    }

    pub fn with_resolver_and_limits(
        home: PathBuf,
        resolver: ExecutableResolver,
        queue_limit: usize,
        startup_timeout: Duration,
        read_timeout: Duration,
    ) -> Self {
        Self {
            home,
            resolver,
            queue: Arc::new(Semaphore::new(queue_limit.max(1))),
            startup_timeout,
            read_timeout,
            state: Mutex::new(WorkerState::default()),
            abandoned: Arc::new(std::sync::Mutex::new(None)),
            next_req_id: AtomicU64::new(0),
        }
    }

    /// Executes one confirmed side-effect-free read on the warm read-only worker, retrying at most
    /// once after waiting for a crashed worker to exit.
    pub async fn query(&self, payload: &Value, cap: u64) -> Result<Value, WarmError> {
        let Ok(_permit) = self.queue.try_acquire() else {
            return Err(WarmError::Unavailable);
        };
        let rid = self.next_req_id.fetch_add(1, Ordering::Relaxed) + 1;
        let mut tagged = payload.clone();
        if let Some(obj) = tagged.as_object_mut() {
            obj.insert(REQ_ID_FIELD.into(), Value::from(rid));
        }
        let encoded = serde_json::to_string(&tagged).map_err(|_| WarmError::Failed)?;
        let mut guard = self.state.lock().await;

        let stale = self.abandoned.lock().ok().and_then(|mut slot| slot.take());
        if let Some(mut dead) = stale {
            let _ = dead.kill().await;
            let _ = dead.wait().await;
        }

        if guard.legacy_oneshot {
            return Err(WarmError::LegacyOneshot);
        }

        if guard.proc.is_none() {
            match self.spawn_ready(guard.ever_ready).await {
                Ok(proc) => {
                    guard.ever_ready = true;
                    guard.probe_timeouts = 0;
                    guard.proc = Some(proc);
                }
                Err(SpawnFailure::LegacyConfirmed) => {
                    guard.legacy_oneshot = true;
                    return Err(WarmError::LegacyOneshot);
                }
                Err(SpawnFailure::ProbeTimedOut) => {
                    guard.probe_timeouts = guard.probe_timeouts.saturating_add(1);
                    if guard.probe_timeouts >= MAX_INITIAL_PROBE_TIMEOUTS {
                        guard.legacy_oneshot = true;
                    }
                    return Err(WarmError::LegacyOneshot);
                }
                Err(SpawnFailure::Unavailable) => return Err(WarmError::Unavailable),
                Err(SpawnFailure::Failed) => return Err(WarmError::Failed),
            }
        }

        let active = guard.proc.take().expect("worker present");
        let mut inflight = InFlightProc::new(active, self.abandoned.clone());
        if let Ok(reply) =
            Self::exchange(inflight.as_mut(), &encoded, rid, cap, self.read_timeout).await
        {
            guard.proc = Some(inflight.into_inner());
            return Ok(reply);
        }

        // Crash, timeout or protocol desync: kill and wait for the old worker BEFORE replacement.
        Self::reap(inflight.into_inner()).await;

        let replacement = self.spawn_ready(true).await.map_err(|err| match err {
            SpawnFailure::Unavailable => WarmError::Unavailable,
            _ => WarmError::Failed,
        })?;
        guard.ever_ready = true;
        let mut retry_inflight = InFlightProc::new(replacement, self.abandoned.clone());
        match Self::exchange(
            retry_inflight.as_mut(),
            &encoded,
            rid,
            cap,
            self.read_timeout,
        )
        .await
        {
            Ok(reply) => {
                guard.proc = Some(retry_inflight.into_inner());
                Ok(reply)
            }
            Err(()) => {
                Self::reap(retry_inflight.into_inner()).await;
                Err(WarmError::Failed)
            }
        }
    }

    fn build_command(home: &Path, executable: &Path) -> std::io::Result<Command> {
        let mut command = Command::from(ragon_safegit::programs::given(executable)?.into_program()?);
        command
            .args(["admin-exec", "--read-worker"])
            .current_dir(home)
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Ok(command)
    }

    /// Spawns the worker, retrying while exec reports ETXTBSY ("text file busy").
    ///
    /// Linux refuses to exec a file that any process still holds open for writing. In a
    /// multithreaded process another thread's fork can briefly inherit the write descriptor of a
    /// freshly written executable (an installer just replaced it, or a test just wrote it), so the
    /// exec fails until that child reaches its own exec and the descriptor closes (close-on-exec).
    /// The condition clears by itself within microseconds to milliseconds; every other error is
    /// final and returned at once.
    async fn spawn_retrying_busy(home: &Path, executable: &Path) -> std::io::Result<Child> {
        retry_text_file_busy(|| Self::build_command(home, executable)?.spawn()).await
    }

    async fn spawn_ready(&self, ever_ready: bool) -> Result<WorkerProc, SpawnFailure> {
        let executable = (self.resolver)().map_err(|_| SpawnFailure::Unavailable)?;
        let mut child = Self::spawn_retrying_busy(&self.home, &executable)
            .await
            .map_err(|_| SpawnFailure::Unavailable)?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(SpawnFailure::Unavailable);
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(SpawnFailure::Unavailable);
        };
        let mut proc = WorkerProc {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        };
        let wait_limit = if ever_ready {
            self.startup_timeout
        } else {
            self.startup_timeout.min(INITIAL_PROBE_TIMEOUT)
        };
        let greeting = tokio::time::timeout(
            wait_limit,
            read_bounded_line(&mut proc.stdout, GREETING_CAP),
        )
        .await;
        match greeting {
            Ok(Ok(Some(line))) => {
                let parsed: Result<Value, _> = serde_json::from_str(&line);
                if let Ok(val) = parsed
                    && val.get("ready").and_then(Value::as_bool) == Some(true)
                    && val.get("mode").and_then(Value::as_str) == Some("read-only")
                {
                    return Ok(proc);
                }
                Self::reap(proc).await;
                if !ever_ready {
                    Err(SpawnFailure::LegacyConfirmed)
                } else {
                    Err(SpawnFailure::Failed)
                }
            }
            Ok(_) if !ever_ready => {
                Self::reap(proc).await;
                Err(SpawnFailure::LegacyConfirmed)
            }
            Err(_) if !ever_ready => {
                Self::reap(proc).await;
                Err(SpawnFailure::ProbeTimedOut)
            }
            _ => {
                Self::reap(proc).await;
                Err(SpawnFailure::Failed)
            }
        }
    }

    async fn exchange(
        proc: &mut WorkerProc,
        encoded_line: &str,
        expected_rid: u64,
        cap: u64,
        timeout: Duration,
    ) -> Result<Value, ()> {
        tokio::time::timeout(timeout, async {
            proc.stdin
                .write_all(encoded_line.as_bytes())
                .await
                .map_err(|_| ())?;
            proc.stdin.write_all(b"\n").await.map_err(|_| ())?;
            proc.stdin.flush().await.map_err(|_| ())?;
            let line = read_bounded_line(&mut proc.stdout, cap)
                .await?
                .ok_or(())?;
            let mut value: Value = serde_json::from_str(&line).map_err(|_| ())?;
            if let Some(obj) = value.as_object_mut()
                && let Some(echoed) = obj.remove(REQ_ID_FIELD)
                && echoed.as_u64() != Some(expected_rid)
            {
                return Err(());
            }
            value.get("ok").and_then(Value::as_bool).ok_or(())?;
            Ok(value)
        })
        .await
        .map_err(|_| ())?
    }

    async fn reap(mut proc: WorkerProc) {
        drop(proc.stdin);
        let _ = proc.child.kill().await;
        let _ = proc.child.wait().await;
    }
}

async fn read_bounded_line(
    reader: &mut BufReader<ChildStdout>,
    cap: u64,
) -> Result<Option<String>, ()> {
    let limit = usize::try_from(cap).unwrap_or(usize::MAX);
    let mut out: Vec<u8> = Vec::new();
    loop {
        let buf = reader.fill_buf().await.map_err(|_| ())?;
        if buf.is_empty() {
            return if out.is_empty() { Ok(None) } else { Err(()) };
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            if out.len().saturating_add(pos) > limit {
                reader.consume(pos + 1);
                return Err(());
            }
            out.extend_from_slice(&buf[..pos]);
            reader.consume(pos + 1);
            if out.last() == Some(&b'\r') {
                out.pop();
            }
            return String::from_utf8(out).map(Some).map_err(|_| ());
        }
        let chunk_len = buf.len();
        if out.len().saturating_add(chunk_len) > limit {
            reader.consume(chunk_len);
            return Err(());
        }
        out.extend_from_slice(buf);
        reader.consume(chunk_len);
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use serde_json::json;

    use super::*;
    use crate::server::{Config, Server};

    fn test_catalogue(home: &Path) -> AdminCatalogue {
        let server = Server::new(Config::for_test(home, home.join("ragon"), 3199)).unwrap();
        server.policy.admin_actions.clone()
    }

    fn req(action: &str, risk: &str, job: bool) -> RunRequest {
        RunRequest {
            node: "11111111-1111-4111-8111-111111111111".into(),
            action: action.into(),
            inputs: json!({}),
            risk: risk.into(),
            job,
            step_up: false,
            request_key: String::new(),
            admin_id: "sample".into(),
            admin_name: "sample".into(),
        }
    }

    #[test]
    fn eligibility_admits_only_side_effect_free_reads() {
        let home = std::env::temp_dir().join(format!("ragon-warm-elig-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&home).unwrap();
        let cat = test_catalogue(&home);

        assert!(is_warm_read(&cat, &req("status", "read", false)));
        assert!(is_warm_read(&cat, &req("labs.list", "read", false)));
        assert!(is_warm_read(&cat, &req("dashboard.summary", "read", false)));
        assert!(is_warm_read(&cat, &req("host.root-helper.install", "read", false)));

        assert!(!is_warm_read(&cat, &req("diag.bundle", "read", false)));
        assert!(!is_warm_read(&cat, &req("audit.egress", "read", false)));
        assert!(!is_warm_read(&cat, &req("node.fetch", "read", false)));
        assert!(!is_warm_read(&cat, &req("fleet.run", "read", false)));
        assert!(!is_warm_read(&cat, &req("main-model.inspect", "read", false)));
        assert!(!is_warm_read(&cat, &req("labs.set", "change", false)));
        assert!(!is_warm_read(&cat, &req("status", "read", true)));

        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn repeated_reads_reuse_one_worker_and_crash_replaces_only_after_exit() {
        let home = std::env::temp_dir().join(format!("ragon-warm-crash-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&home).unwrap();
        let bin = home.join("ragon-admin");
        std::fs::write(
            &bin,
            r#"#!/usr/bin/env python3
import json, os, pathlib, sys, time

assert sys.argv[1:] == ["admin-exec", "--read-worker"]
home = pathlib.Path(os.environ["HOME"])
live = home / "live-worker.pid"
overlap = home / "overlap-detected"
if live.exists():
    prev_pid = int(live.read_text().strip())
    try:
        os.kill(prev_pid, 0)
        overlap.write_text(f"previous worker {prev_pid} still alive or unreaped")
    except ProcessLookupError:
        pass
live.write_text(str(os.getpid()))

sys.stdout.write('{"ready":true,"mode":"read-only"}\n')
sys.stdout.flush()

count = 0
try:
    for raw in sys.stdin:
        count += 1
        req = json.loads(raw)
        if req.get("inputs", {}).get("crash") and not (home / "crashed-once").exists():
            (home / "crashed-once").write_text(str(os.getpid()))
            time.sleep(0.05)
            sys.exit(1)
        reply = {"ok": True, "fields": {"pid": os.getpid(), "seq": count}}
        sys.stdout.write(json.dumps(reply) + "\n")
        sys.stdout.flush()
finally:
    if live.exists() and live.read_text() == str(os.getpid()):
        live.unlink()
"#,
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();

        let worker = WarmReadWorker::new(home.clone(), bin, Duration::from_secs(5));
        let r1 = worker
            .query(&json!({"action": "status", "inputs": {}}), 65536)
            .await
            .unwrap();
        let r2 = worker
            .query(&json!({"action": "labs.list", "inputs": {}}), 65536)
            .await
            .unwrap();
        assert_eq!(r1["fields"]["pid"], r2["fields"]["pid"]);
        assert_eq!(r2["fields"]["seq"], 2);

        let r3 = worker
            .query(&json!({"action": "status", "inputs": {"crash": true}}), 65536)
            .await
            .unwrap();
        assert_ne!(r1["fields"]["pid"], r3["fields"]["pid"]);
        assert_eq!(r3["fields"]["seq"], 1);
        assert!(!home.join("overlap-detected").exists());

        let _ = std::fs::remove_dir_all(&home);
    }

    /// On a busy host the first start of a newly written script can take longer than the product's
    /// first probe waits; a test about warm reads must not fail on that.
    #[cfg(unix)]
    #[tokio::test]
    async fn fixture_script_that_starts_four_seconds_late_still_serves_a_warm_read() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("ragon-admin");
        std::fs::write(
            &bin,
            r#"#!/bin/sh
sleep 4
printf '%s\n' '{"ready":true,"mode":"read-only"}'
while read -r _; do printf '%s\n' '{"ok":true,"fields":{"mode":"warm"}}'; done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();

        let worker = WarmReadWorker::new(home.path().to_path_buf(), bin, Duration::from_secs(5));
        let answer = worker
            .query(&json!({"action": "status", "inputs": {}}), 65536)
            .await
            .unwrap();
        assert_eq!(answer["fields"]["mode"], "warm");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bounded_queue_rejects_excess_concurrent_reads() {
        let home = std::env::temp_dir().join(format!("ragon-warm-queue-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&home).unwrap();
        let bin = home.join("ragon-admin");
        std::fs::write(
            &bin,
            r#"#!/usr/bin/env python3
import json, os, sys, time
sys.stdout.write('{"ready":true,"mode":"read-only"}\n')
sys.stdout.flush()
for raw in sys.stdin:
    time.sleep(0.25)
    sys.stdout.write(json.dumps({"ok": True, "fields": {"pid": os.getpid()}}) + "\n")
    sys.stdout.flush()
"#,
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();

        let worker = Arc::new(WarmReadWorker::with_limits(
            home.clone(),
            bin,
            1,
            DEFAULT_STARTUP_TIMEOUT,
            Duration::from_secs(5),
        ));
        let w1 = worker.clone();
        let first = tokio::spawn(async move {
            w1.query(&json!({"action": "status", "inputs": {}}), 65536)
                .await
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let second = worker
            .query(&json!({"action": "status", "inputs": {}}), 65536)
            .await;
        assert_eq!(second, Err(WarmError::Unavailable));
        assert!(first.await.unwrap().is_ok());

        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropped_caller_future_never_leaks_unread_reply_to_next_caller() {
        let home = std::env::temp_dir().join(format!("ragon-warm-cancel-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&home).unwrap();
        let bin = home.join("ragon-admin");
        std::fs::write(
            &bin,
            r#"#!/usr/bin/env python3
import json, os, pathlib, sys, time

home = pathlib.Path(os.environ["HOME"])
live = home / "live-worker.pid"
overlap = home / "overlap-detected"
if live.exists():
    prev_pid = int(live.read_text().strip())
    try:
        os.kill(prev_pid, 0)
        overlap.write_text(f"previous worker {prev_pid} still alive or unreaped")
    except ProcessLookupError:
        pass
live.write_text(str(os.getpid()))

sys.stdout.write('{"ready":true,"mode":"read-only"}\n')
sys.stdout.flush()

try:
    for raw in sys.stdin:
        req = json.loads(raw)
        action = req.get("action", "")
        if action == "node.user.list":
            time.sleep(0.30)
        reply = {"ok": True, "fields": {"action": action, "pid": os.getpid()}}
        if "_rid" in req:
            reply["_rid"] = req["_rid"]
        sys.stdout.write(json.dumps(reply) + "\n")
        sys.stdout.flush()
finally:
    if live.exists() and live.read_text() == str(os.getpid()):
        live.unlink()
"#,
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();

        let worker = WarmReadWorker::new(home.clone(), bin, Duration::from_secs(5));
        let warm = worker
            .query(&json!({"action": "labs.list", "inputs": {}}), 65536)
            .await
            .unwrap();
        let first_pid = warm["fields"]["pid"].as_i64().unwrap();
        assert_eq!(warm["fields"]["action"], "labs.list");
        assert!(warm.get("_rid").is_none());

        // Drop the caller future at 100 ms while the worker takes 300 ms to answer.
        let cancelled = tokio::time::timeout(
            Duration::from_millis(100),
            worker.query(&json!({"action": "node.user.list", "inputs": {}}), 65536),
        )
        .await;
        assert!(cancelled.is_err());

        // Next caller must never receive `node.user.list`'s stale reply.
        let next = worker
            .query(&json!({"action": "status", "inputs": {}}), 65536)
            .await
            .unwrap();
        assert_eq!(
            next["fields"]["action"],
            "status",
            "the next caller got another request's answer"
        );
        assert_ne!(next["fields"]["pid"].as_i64().unwrap(), first_pid);
        assert!(next.get("_rid").is_none());
        assert!(!home.join("overlap-detected").exists());

        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mismatched_echoed_request_id_is_rejected_and_retried_cleanly() {
        let home = std::env::temp_dir().join(format!("ragon-warm-rid-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&home).unwrap();
        let bin = home.join("ragon-admin");
        std::fs::write(
            &bin,
            r#"#!/usr/bin/env python3
import json, os, pathlib, sys
home = pathlib.Path(os.environ["HOME"])
sys.stdout.write('{"ready":true,"mode":"read-only"}\n')
sys.stdout.flush()
for raw in sys.stdin:
    req = json.loads(raw)
    marker = home / "bad-rid-once"
    if not marker.exists():
        marker.write_text("1")
        bad_rid = int(req.get("_rid", 0)) + 999
        sys.stdout.write(json.dumps({"ok": True, "_rid": bad_rid, "fields": {"stale": True}}) + "\n")
        sys.stdout.flush()
        continue
    sys.stdout.write(json.dumps({"ok": True, "_rid": req.get("_rid"), "fields": {"pid": os.getpid()}}) + "\n")
    sys.stdout.flush()
"#,
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();

        let worker = WarmReadWorker::new(home.clone(), bin, Duration::from_secs(5));
        let ans = worker
            .query(&json!({"action": "status", "inputs": {}}), 65536)
            .await
            .unwrap();
        assert!(ans["fields"].get("stale").is_none());
        assert!(ans.get("_rid").is_none());

        let _ = std::fs::remove_dir_all(&home);
    }
}
