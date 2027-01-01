//! `ragon sync status` and `ragon sync disable` through `run_cli`, as the launcher calls it. Each
//! call runs in a child process (this test binary again), so what it prints can be read and `HOME`
//! and the `PATH` with the stand-in `systemctl` belong to that call alone.
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use std::sync::Arc;

use ragon_sync::config::DeviceFile;
use ragon_sync::{Environment, run_cli};
use ragon_web_server::auth;
use ragon_web_server::sync_store;
use serde_json::{Value, json};

/// The child's half: runs `ragon sync $RAGON_SYNC_CLI` and ends with its exit code.
#[tokio::test]
async fn cli_child() {
    let Ok(words) = std::env::var("RAGON_SYNC_CLI") else {
        return;
    };
    let root = PathBuf::from(std::env::var_os("RAGON_SYNC_ROOT").unwrap());
    let environment = Environment {
        codex_home: root.join("home/.ragon"),
        home: root.join("home"),
        ragon: root.join("bin/ragon"),
        is_node: std::env::var_os("RAGON_SYNC_NODE").is_some(),
        resolve_node: Arc::new(|_| Err("no node found".to_string())),
    };
    let args: Vec<String> = words.split_whitespace().map(str::to_string).collect();
    std::process::exit(run_cli(&args, environment).await);
}

/// Writes a script through a shell. Had this process the file open for writing, so might a child that a test
/// beside this one starts at that moment, and the kernel would refuse to run the script ("Text file busy").
fn write_script(path: &Path, text: &str) {
    let wrote = Command::new("/bin/sh")
        .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .arg(text)
        .status()
        .unwrap();
    assert!(wrote.success(), "{wrote}");
}

struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Root {
        let dir = std::env::temp_dir().join(format!("ragon-sync-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["home/.ragon", "bin"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let root = Root(dir);
        root.systemctl(0);
        root
    }

    /// A stand-in `systemctl` that records what it was asked and ends with `code`.
    fn systemctl(&self, code: i32) {
        let path = self.0.join("bin/systemctl");
        let log = self.0.join("systemctl.log");
        write_script(
            &path,
            &format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\nexit {code}\n",
                log.display()
            ),
        );
    }

    fn codex(&self) -> PathBuf {
        self.0.join("home/.ragon")
    }

    fn unit(&self) -> PathBuf {
        self.0.join("home/.config/systemd/user/ragon-sync.service")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.0.join("systemctl.log")).unwrap_or_default()
    }

    fn command(&self, words: &str, node: bool) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "cli_child", "--nocapture", "--test-threads=1"])
            .env("RAGON_SYNC_CLI", words)
            .env("RAGON_SYNC_ROOT", &self.0)
            .env("HOME", self.0.join("home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.0.join("bin").display()),
            );
        if node {
            command.env("RAGON_SYNC_NODE", "1");
        }
        command
    }

    fn run(&self, words: &str, node: bool) -> (Option<i32>, String) {
        let output = self.command(words, node).output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr);
        (output.status.code(), text)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The line of the child's output that is the JSON report (the test harness prints around it).
fn report(text: &str) -> Value {
    let line = text
        .lines()
        .find_map(|line| line.find('{').map(|at| &line[at..]));
    serde_json::from_str(line.unwrap_or_else(|| panic!("no JSON in:\n{text}"))).unwrap()
}

fn paired(codex_home: &Path, local: bool) {
    let device = DeviceFile {
        device: "ab12".into(),
        name: "laptop".into(),
        secret: "s".repeat(64),
        port: 3100,
        local,
    };
    device.save(codex_home).unwrap();
}

#[tokio::test]
#[ignore = "bug #6949: a second agent runs a sync cycle in the same home"]
async fn a_second_agent_on_one_home_ends() {
    let root = Root::new("one-agent");
    let codex = root.codex();
    paired(&codex, false);
    let status = ragon_sync::agent::status_path(&codex);
    let mut first = tokio::process::Command::from(root.command("agent", false))
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let deadline = Duration::from_secs(10);
    tokio::time::timeout(deadline, async {
        while !status.is_file() {
            assert!(first.try_wait().unwrap().is_none(), "the first agent exited");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the first agent did not run a cycle");

    let second = tokio::time::timeout(
        deadline,
        tokio::process::Command::from(root.command("agent --once", false))
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("the second agent did not exit")
    .unwrap();
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert_eq!(second.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("Another sync agent is already running"), "{stderr}");
    assert!(first.try_wait().unwrap().is_none(), "the first agent was interrupted");

    let (code, text) = root.run("disable", false);
    assert_eq!(code, Some(0), "{text}");
    assert!(tokio::time::timeout(deadline, first.wait()).await.unwrap().unwrap().success());
    let (code, text) = root.run("agent --once", false);
    assert_eq!(code, Some(1), "{text}");
    assert!(text.contains("no node found"), "{text}");
}

#[test]
fn status_reports_nothing_set_up_then_the_hub_the_agent_and_the_last_cycle() {
    let root = Root::new("status");
    let codex = root.codex();

    let (code, text) = root.run("status", false);
    assert_eq!(code, Some(3), "{text}");
    assert!(text.contains("Sync is off on this device."), "{text}");
    let (code, text) = root.run("status --json", false);
    assert_eq!(code, Some(0), "{text}");
    let empty = report(&text);
    assert_eq!(
        (&empty["hub"], &empty["device"], &empty["agent"]["last"]),
        (&Value::Null, &Value::Null, &Value::Null),
        "{empty}"
    );

    // A node: the hub on with one thread of 42 bytes, one paired sync agent and one paired phone.
    sync_store::set_enabled(&codex, true).unwrap();
    let rollouts = sync_store::hub_dir(&codex).join("rollouts");
    std::fs::create_dir_all(&rollouts).unwrap();
    let record = sync_store::Record {
        rollout: "r1".into(),
        thread: "t1".into(),
        length: 42,
        ..Default::default()
    };
    std::fs::write(
        rollouts.join("r1.json"),
        serde_json::to_string(&record).unwrap(),
    )
    .unwrap();
    auth::add_device_of(&auth::state_dir(&codex), "desk", auth::DeviceKind::Sync).unwrap();
    auth::add_device(&auth::state_dir(&codex), "phone").unwrap();

    let (code, text) = root.run("status", false);
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("Hub: on, 1 thread(s), 42 bytes, 1 sync agent(s) paired."),
        "{text}"
    );
    assert!(!text.contains("Agent:"), "{text}");

    paired(&codex, false);
    let cycle = json!({ "at": 1, "published": 7, "pending": 2, "hub": "http://127.0.0.1:3100", "errors": ["one rollout was refused"] });
    std::fs::write(ragon_sync::agent::status_path(&codex), cycle.to_string()).unwrap();

    let (code, text) = root.run("status", false);
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("Agent: this device is laptop (ab12), running."),
        "{text}"
    );
    assert!(
        text.contains(": 7 thread(s) published, 2 rollout(s) waiting, hub http://127.0.0.1:3100."),
        "{text}"
    );
    assert!(text.contains("  one rollout was refused"), "{text}");
    assert!(
        root.log()
            .contains("--user is-active --quiet ragon-sync.service"),
        "{}",
        root.log()
    );

    root.systemctl(3);
    let (_, text) = root.run("status", false);
    assert!(
        text.contains("Agent: this device is laptop (ab12), not running."),
        "{text}"
    );
    let (code, text) = root.run("status --json", false);
    assert_eq!(code, Some(0), "{text}");
    let full = report(&text);
    assert_eq!(
        full["hub"],
        json!({ "enabled": true, "threads": 1, "bytes": 42, "devices": 1 }),
        "{full}"
    );
    assert_eq!(
        full["device"],
        json!({ "device": "ab12", "name": "laptop", "local": false, "port": 3100 }),
        "{full}"
    );
    assert_eq!(
        full["agent"],
        json!({ "running": false, "last": cycle }),
        "{full}"
    );
    assert!(
        !text.contains(&"s".repeat(64)),
        "status printed the pairing secret"
    );

    sync_store::set_enabled(&codex, false).unwrap();
    let (_, text) = root.run("status", false);
    assert!(text.contains("Hub: off (its store is kept;"), "{text}");
}

#[test]
fn disable_stops_the_agent_and_turns_the_hub_off_and_keeps_the_store_and_the_pairing() {
    let root = Root::new("disable");
    let codex = root.codex();

    let (code, text) = root.run("enable", true);
    assert_eq!(code, Some(0), "{text}");
    assert!(
        root.unit().is_file() && sync_store::enabled(&codex),
        "{text}"
    );
    let kept = sync_store::hub_dir(&codex).join("kept.jsonl");
    std::fs::write(&kept, "a thread").unwrap();
    std::fs::remove_file(root.0.join("systemctl.log")).unwrap();

    let (code, text) = root.run("disable", true);
    assert_eq!(code, Some(0), "{text}");
    assert_eq!(
        root.log(),
        "--user disable --now ragon-sync.service\n--user daemon-reload\n"
    );
    assert!(!root.unit().exists(), "the unit file is still there");
    assert!(!sync_store::enabled(&codex), "the hub is still on");
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "a thread");
    assert!(
        DeviceFile::load(&codex).is_some(),
        "disable dropped the pairing"
    );
    assert!(
        text.contains("The sync hub is off; its store is kept"),
        "{text}"
    );
    assert!(
        text.contains("this device's pairing and files are kept"),
        "{text}"
    );

    // Without a unit: nothing to ask of systemd, and the hub still goes off.
    std::fs::remove_file(root.0.join("systemctl.log")).unwrap();
    let (code, text) = root.run("enable --no-unit", true);
    assert_eq!(code, Some(0), "{text}");
    assert!(
        sync_store::enabled(&codex) && !root.unit().exists(),
        "{text}"
    );
    let (code, text) = root.run("disable", true);
    assert_eq!(code, Some(0), "{text}");
    assert_eq!(root.log(), "", "no unit, yet systemctl was called");
    assert!(!sync_store::enabled(&codex), "the hub is still on");
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "a thread");
    assert!(
        DeviceFile::load(&codex).is_some(),
        "disable dropped the pairing"
    );
}
