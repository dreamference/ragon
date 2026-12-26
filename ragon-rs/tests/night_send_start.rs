//! Opening ragon on a client with Night Shift tasks for a node (#3230): the launcher's own start hands
//! a queued task over and brings a finished one back, in the background. The node is the only
//! stand-in: an `ssh` on PATH that serves git from a bare repository and answers as night_node.rs does.
#![cfg(unix)]

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::ffi::OsString;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const NODE: &str = "11111111-1111-4111-8111-111111111111";
const QUEUED: &str = "20261214-0900-aaa";
const HELD: &str = "20261213-0900-bbb";

/// The model server the start waits for: it lists one model.
async fn gate() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let (status, body) = if String::from_utf8_lossy(&buf[..n]).starts_with("GET /v1/models ") {
                ("200 OK", r#"{"object":"list","data":[{"id":"m","object":"model","max_model_len":32768}]}"#)
            } else {
                ("404 Not Found", "")
            };
            let answer = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    addr
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
async fn an_interactive_start_hands_a_queued_task_to_the_node_and_brings_a_finished_one_back() {
    let user = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());

    // The client's repository, and the node's bare copy that already has the finished branch.
    let repo = user.join("project");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let base = git(&repo, &["rev-parse", "HEAD"]);
    let node = user.join("node");
    std::fs::create_dir_all(&node).unwrap();
    git(&node, &["init", "-q", "--bare", "repo.git"]);
    let finished = node.join("work");
    git(&user, &["clone", "-q", repo.to_str().unwrap(), finished.to_str().unwrap()]);
    std::fs::write(finished.join("done.txt"), "by the node\n").unwrap();
    git(&finished, &["add", "done.txt"]);
    git(&finished, &["commit", "-q", "-m", "the node's work"]);
    let branch = format!("night/{HELD}");
    let remote = node.join("repo.git");
    git(&finished, &["push", "-q", remote.to_str().unwrap(), &format!("HEAD:refs/heads/{branch}")]);

    // The pairing and the queue.
    let nodes = user.join(".config/dreamference/nodes");
    std::fs::create_dir_all(&nodes).unwrap();
    let record = json!({"node": NODE, "name": "spark", "user": "ragon", "ssh_port": 2222,
        "address": "127.0.0.1", "address_fixed": true});
    std::fs::write(nodes.join(format!("{NODE}.json")), record.to_string()).unwrap();
    // The queue `/night add` writes and the start reads.
    let tasks = ragon_launcher::night::night_dir().unwrap().join("tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    let task = |id: &str, status: &str, text: &str, extra: Value| {
        let mut task = json!({"id": id, "repo": repo, "base": base, "branch": format!("night/{id}"), "task": text,
            "test": "cargo test", "on": "spark", "status": status,
            "history": [{"at": "2026-12-14T09:00:00+00:00", "status": "queued"}], "attempts": 0, "result": null});
        for (key, value) in extra.as_object().cloned().unwrap_or_default() {
            task[key] = value;
        }
        std::fs::write(tasks.join(format!("{id}.json")), task.to_string()).unwrap();
    };
    task(QUEUED, "queued", "Fix the flaky test", json!({}));
    task(HELD, "sent", "Write done.txt", json!({"sent_to": {"node": NODE, "name": "spark", "slug": "held-slug"}}));

    // The node behind `ssh`: the answers of night_node.rs `serve`, git from the bare repository.
    let bin = user.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        r#"#!/bin/sh
for last; do :; done
printf '%s\n' "$*" >> '{node}/ssh.log'
case "$last" in
  info) echo '{{"node":"{NODE}","name":"spark"}}' ;;
  git-receive-pack*) exec git receive-pack '{node}/repo.git' ;;
  git-upload-pack*) exec git upload-pack '{node}/repo.git' ;;
  "night-submit "*) printf '%s' "${{last#night-submit }}" > '{node}/submitted'
    echo '{{"status":"queued","note":"runs tonight"}}' ;;
  "night-status {HELD}") echo '{{"status":"done","result":{{"branch":"{branch}","last_message":"wrote it"}},"attempts":1}}' ;;
  "night-status {QUEUED}") echo '{{"status":"queued","result":null,"attempts":0}}' ;;
  "night-fetched {HELD}") echo '{{"status":"done"}}' ;;
  *) echo '{{"error":"refused"}}'; exit 1 ;;
esac
"#,
        node = node.display(),
    );
    std::fs::write(bin.join("ssh"), script).unwrap();
    std::fs::set_permissions(bin.join("ssh"), std::fs::Permissions::from_mode(0o755)).unwrap();

    let gate = gate().await;
    let path = std::env::var_os("PATH").unwrap();
    let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&path))).unwrap();
    // SAFETY: this case has its own process (test_home.rs) and a single-threaded runtime.
    unsafe {
        std::env::set_var("PATH", path);
        std::env::set_var("DREAMFERENCE_VLLM_HOST", format!("http://{gate}"));
    }
    // `ragon -m m`: no subcommand, so the interactive session.
    let grammar = clap::Command::new("ragon")
        .arg(clap::Arg::new("model").short('m').long("model"))
        .arg(clap::Arg::new("config").short('c').long("config").action(clap::ArgAction::Append))
        .arg(clap::Arg::new("prompt"));
    let args = ["ragon", "-m", "m"].map(OsString::from).to_vec();
    ragon_launcher::prepare_args(&grammar, args).await.unwrap();

    // The sender runs in a thread nobody waits for: the last thing it does is `night-fetched`.
    let log = node.join("ssh.log");
    let deadline = Instant::now() + Duration::from_secs(120);
    let state = |id: &str| serde_json::from_str::<Value>(&read(&tasks.join(format!("{id}.json")))).unwrap_or_default();
    while !(state(QUEUED)["status"] == "sent" && read(&log).contains(&format!("night-fetched {HELD}"))) {
        assert!(Instant::now() < deadline, "the node was not served: {}\n{}\n{}", read(&log), state(QUEUED), state(HELD));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // What the node received for the queued task, and the commit it can work on.
    let request = base64::engine::general_purpose::URL_SAFE.decode(read(&node.join("submitted"))).unwrap();
    let request: Value = serde_json::from_slice(&request).unwrap();
    assert_eq!((&request["id"], &request["task"], &request["base"]), (&json!(QUEUED), &json!("Fix the flaky test"), &json!(base)));
    assert_eq!(git(&remote, &["rev-parse", &format!("refs/night/{QUEUED}")]), base);
    let slug = request["repo"].as_str().unwrap();
    assert!(read(&log).contains(&format!("git-receive-pack '/jobs/{slug}.git'")), "{}", read(&log));
    assert_eq!(state(QUEUED)["sent_to"]["node"], NODE);
    // The finished task is here: its record and its branch.
    assert_eq!(state(HELD)["status"], "done");
    assert_eq!(state(HELD)["result"]["last_message"], "wrote it");
    assert_eq!(git(&repo, &["show", &format!("{branch}:done.txt")]), "by the node");
}
