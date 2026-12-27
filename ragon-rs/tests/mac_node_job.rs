//! A Mac node's job and the level that Admin set (tracker #3701): Admin's own command writes the
//! level, `ragon server job` takes the job and starts it, each through the launcher's entry
//! (`prepare_args`) in a process with the environment of the node's daemon, and the job runs under
//! its Seatbelt profile. What is asked is whether its connection arrived.
#![cfg(target_os = "macos")]

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::ffi::OsString;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

const WORDS: &str = "RAGON_MAC_JOB_WORDS";

/// The child's half: `ragon <words>`. Without the variable this is no test.
#[core::prelude::v1::test]
fn ragon_child() {
    let Ok(words) = std::env::var(WORDS) else {
        return;
    };
    let words: Vec<String> = serde_json::from_str(&words).unwrap();
    let command = clap::Command::new("ragon").arg(clap::Arg::new("prompt"));
    let args = std::iter::once("ragon".to_string())
        .chain(words)
        .map(OsString::from)
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // Both commands end the process.
    let _ = runtime.block_on(ragon_launcher::prepare_args(&command, args));
    std::process::exit(97);
}

struct Node(PathBuf);

impl Drop for Node {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Node {
    /// As launchd starts the daemon: `HOME` is the node's folder, and no variable of ours is set.
    fn ragon(&self, words: &[&str], input: &str) -> Output {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ragon_child", "--nocapture", "--test-threads=1"])
            .current_dir(&self.0)
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("HOME", self.0.join("home"))
            .env(WORDS, serde_json::to_string(words).unwrap())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn admin_sets(&self, level: &str) {
        let asked = format!(r#"{{"action": "airgap.set", "inputs": {{"level": "{level}"}}}}"#);
        self.ragon(&["admin-exec"], &asked);
        let file = self.0.join("home/.config/dreamference/config.toml");
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(
            text.contains(&format!("ragon_airgapped = \"{level}\"")),
            "Admin wrote {text:?}"
        );
    }

    /// Sends a job that connects to `port`, asks for `level`, and is started after `before`.
    fn job(&self, id: &str, commit: &str, port: u16, before: impl FnOnce()) -> serde_json::Value {
        let loopback = std::net::Ipv4Addr::LOCALHOST;
        let connect = format!("exec 3<>/dev/tcp/{loopback}/{port} && echo reached");
        self.run_job(id, commit, "seatbelt", &["/bin/bash", "-c", &connect], before)
    }

    fn run_job(
        &self,
        id: &str,
        commit: &str,
        sandbox: &str,
        command: &[&str],
        before: impl FnOnce(),
    ) -> serde_json::Value {
        let jobs = self.0.join("jobs");
        let jobs = jobs.to_str().unwrap();
        let request = serde_json::json!({
            "id": id, "repo": "demo", "commit": commit, "memory": "256M", "time": "60", "airgapped": "off",
            "command": command,
        });
        let sent = self.ragon(
            &["server", "job", "submit", "--jobs-dir", jobs],
            &request.to_string(),
        );
        assert_eq!(sent.status.code(), Some(0), "{sent:?}");
        before();
        // What the daemon's runner starts for it.
        let ran = self.ragon(
            &[
                "server",
                "job",
                "exec",
                "--jobs-dir",
                jobs,
                "--sandbox",
                sandbox,
                id,
            ],
            "",
        );
        assert_ne!(ran.status.code(), Some(97), "{ran:?}");
        let record = std::fs::read_to_string(Path::new(jobs).join(id).join("record.json")).unwrap();
        serde_json::from_str(&record).unwrap()
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=Drill", "-c", "user.email=drill@localhost"];
    let out = Command::new("git")
        .args(who)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn a_waiting_job_starts_at_the_level_admin_set_meanwhile() {
    // Outside every home: the Seatbelt profile hides them.
    let node = Node(PathBuf::from("/private/tmp").join(format!("rmj-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&node.0);
    for folder in ["home", "work", "jobs/repos"] {
        std::fs::create_dir_all(node.0.join(folder)).unwrap();
    }
    let work = node.0.join("work");
    git(&work, &["init", "-q"]);
    git(&work, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let commit = git(&work, &["rev-parse", "HEAD"]);
    git(
        &node.0,
        &["clone", "-q", "--bare", "work", "jobs/repos/demo.git"],
    );

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let arrived = || {
        std::thread::sleep(Duration::from_millis(200));
        listener.accept().is_ok()
    };

    // An ordinary node: the job has the network.
    node.admin_sets("off");
    let record = node.job("20261226-0100-001", &commit, port, || {});
    assert_eq!(
        (&record["status"], &record["airgapped"]),
        (&"done".into(), &"off".into()),
        "{record}"
    );
    assert_eq!(record["sandbox"], "seatbelt", "{record}");
    assert!(arrived(), "the job of an ordinary node connects");

    // Sent at off, and Admin sets on before it starts.
    let record = node.job("20261226-0100-002", &commit, port, || node.admin_sets("on"));
    assert_eq!(
        (&record["status"], &record["airgapped"]),
        (&"failed".into(), &"on".into()),
        "{record}"
    );
    assert!(!arrived(), "it was sent at off and started at on");

    // Sent and started at on, and at off again.
    let record = node.job("20261226-0100-003", &commit, port, || {});
    assert_eq!(record["airgapped"], "on", "{record}");
    assert!(!arrived());
    node.admin_sets("off");
    let record = node.job("20261226-0100-004", &commit, port, || {});
    assert_eq!(record["status"], "done", "{record}");
    assert!(arrived());

    // Exercise mode selection through the same launcher and Admin policy with an inert command.
    let ordinary = node.run_job("20261226-0100-005", &commit, "none", &["/usr/bin/true"], || {});
    assert_eq!(ordinary["status"], "done", "{ordinary}");
    assert_eq!(ordinary["sandbox"], "none", "{ordinary}");
    let restricted = node.run_job("20261226-0100-006", &commit, "none", &["/usr/bin/true"], || {
        node.admin_sets("on");
    });
    assert_eq!(restricted["status"], "refused", "{restricted}");
    assert_eq!(restricted["airgapped"], "on", "{restricted}");
}
