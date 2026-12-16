//! Supervised single warm read-only `ragon-admin` worker per node (ADMIN_REST_API §Target
//! processes and platform qualification).
//!
//! Only side-effect-free reads resolved against the catalogue use this worker. Every change and
//! every job launch still spawns its own fresh process. When the warm worker crashes during a
//! confirmed read, the old child is killed and waited on until it exits before a replacement
//! worker is started for a single retry.

use std::path::{Path, PathBuf};
use std::process::Stdio;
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
const INITIAL_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(15);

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

#[derive(Default)]
struct WorkerState {
    proc: Option<WorkerProc>,
    ever_ready: bool,
    legacy_oneshot: bool,
}

pub type ExecutableResolver = Arc<dyn Fn() -> PathBuf + Send + Sync>;

pub struct WarmReadWorker {
    home: PathBuf,
    resolve_executable: ExecutableResolver,
    queue: Arc<Semaphore>,
    startup_timeout: Duration,
    read_timeout: Duration,
    state: Mutex<WorkerState>,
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
        resolve_executable: ExecutableResolver,
        read_timeout: Duration,
    ) -> Self {
        Self {
            home,
            resolve_executable,
            queue: Arc::new(Semaphore::new(DEFAULT_QUEUE_LIMIT)),
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            read_timeout,
            state: Mutex::new(WorkerState::default()),
        }
    }

    pub fn with_limits(
        home: PathBuf,
        executable: PathBuf,
        queue_limit: usize,
        startup_timeout: Duration,
        read_timeout: Duration,
    ) -> Self {
        Self {
            home,
            resolve_executable: Arc::new(move || executable.clone()),
            queue: Arc::new(Semaphore::new(queue_limit.max(1))),
            startup_timeout,
            read_timeout,
            state: Mutex::new(WorkerState::default()),
        }
    }

    /// Executes one confirmed side-effect-free read on the warm read-only worker, retrying at most
    /// once after waiting for a crashed worker to exit.
    pub async fn query(&self, payload: &Value, cap: u64) -> Result<Value, WarmError> {
        let Ok(_permit) = self.queue.try_acquire() else {
            return Err(WarmError::Unavailable);
        };
        let encoded = serde_json::to_string(payload).map_err(|_| WarmError::Failed)?;
        let mut guard = self.state.lock().await;
        if guard.legacy_oneshot {
            return Err(WarmError::LegacyOneshot);
        }

        if guard.proc.is_none() {
            match self.spawn_ready(guard.ever_ready).await {
                Ok(proc) => {
                    guard.ever_ready = true;
                    guard.proc = Some(proc);
                }
                Err(WarmError::LegacyOneshot) => {
                    guard.legacy_oneshot = true;
                    return Err(WarmError::LegacyOneshot);
                }
                Err(err) => return Err(err),
            }
        }

        if let Some(proc) = guard.proc.as_mut()
            && let Ok(reply) = Self::exchange(proc, &encoded, cap, self.read_timeout).await
        {
            return Ok(reply);
        }

        // Crash or timeout: kill and wait for the old worker to exit BEFORE starting a replacement.
        if let Some(dead) = guard.proc.take() {
            Self::reap(dead).await;
        }

        let mut replacement = self.spawn_ready(true).await?;
        guard.ever_ready = true;
        match Self::exchange(&mut replacement, &encoded, cap, self.read_timeout).await {
            Ok(reply) => {
                guard.proc = Some(replacement);
                Ok(reply)
            }
            Err(()) => {
                Self::reap(replacement).await;
                Err(WarmError::Failed)
            }
        }
    }

    fn build_command(home: &Path, executable: &Path) -> Command {
        let mut command = Command::new(executable);
        command
            .args(["admin-exec", "--read-worker"])
            .current_dir(home)
            .env("HOME", home)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        command.env("USERPROFILE", home);
        command
    }

    async fn spawn_ready(&self, ever_ready: bool) -> Result<WorkerProc, WarmError> {
        let executable = (self.resolve_executable)();
        let mut child = Self::build_command(&self.home, &executable)
            .spawn()
            .map_err(|_| WarmError::Unavailable)?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(WarmError::Unavailable);
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(WarmError::Unavailable);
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
                    Err(WarmError::LegacyOneshot)
                } else {
                    Err(WarmError::Failed)
                }
            }
            _ if !ever_ready => {
                Self::reap(proc).await;
                Err(WarmError::LegacyOneshot)
            }
            _ => {
                Self::reap(proc).await;
                Err(WarmError::Failed)
            }
        }
    }

    async fn exchange(
        proc: &mut WorkerProc,
        encoded_line: &str,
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
            let value: Value = serde_json::from_str(&line).map_err(|_| ())?;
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
    overlap.write_text("started before previous worker exited")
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
            Duration::from_secs(5),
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
}
