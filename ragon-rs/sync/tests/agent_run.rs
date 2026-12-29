//! `ragon sync agent` as the launcher runs it: refusing to start, reporting a hub it cannot find,
//! and stopping on SIGTERM (the stop request a service manager sends) as it does on Ctrl-C. A file
//! of its own, so the signal reaches only this process and `HOME` is set once for all of it.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ragon_sync::config::DeviceFile;
use ragon_sync::{Environment, run_cli};

fn environment(codex_home: &Path, home: &Path) -> Environment {
    Environment {
        codex_home: codex_home.to_path_buf(),
        home: home.to_path_buf(),
        ragon: PathBuf::from("/nonexistent/ragon"),
        is_node: false,
        resolve_node: Arc::new(|_| Err("no node found".to_string())),
    }
}

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

fn pair(codex_home: &Path) {
    let device = DeviceFile { device: "ab12".into(), name: "laptop".into(), secret: "s".repeat(64), port: 3100, local: false };
    device.save(codex_home).unwrap();
}

fn status_file(codex_home: &Path) -> PathBuf {
    ragon_sync::agent::status_path(codex_home)
}

#[tokio::test]
async fn the_agent_refuses_to_start_unpaired_or_misconfigured_reports_no_hub_and_stops_on_sigterm() {
    let root = std::env::temp_dir().join(format!("ragon-sync-agent-run-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (home, codex_home) = (root.join("home"), root.join("codex"));
    std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
    std::fs::create_dir_all(&codex_home).unwrap();
    // SAFETY: this file holds one test, so nothing else reads the environment while it changes.
    unsafe { std::env::set_var("HOME", &home) };
    let env = environment(&codex_home, &home);

    // Not enabled on this device: exit 3, nothing written.
    assert_eq!(run_cli(&args(&["agent", "--once"]), env.clone()).await, 3);
    assert!(!status_file(&codex_home).exists());

    // A configuration that does not parse is never taken for "nothing excluded": exit 1 before any cycle.
    pair(&codex_home);
    let config = home.join(".config/dreamference/config.toml");
    std::fs::write(&config, "[sync\nexclude = ").unwrap();
    assert_eq!(run_cli(&args(&["agent", "--once"]), env.clone()).await, 1);
    assert!(!status_file(&codex_home).exists(), "a broken configuration runs no cycle and writes no status");
    std::fs::write(&config, "[sync]\nexec = false\n").unwrap();

    // A hub that cannot be found: one pass says so on the status file and exits 1.
    assert_eq!(run_cli(&args(&["agent", "--once"]), env.clone()).await, 1);
    let status: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(status_file(&codex_home)).unwrap()).unwrap();
    assert_eq!(status["hub"], "");
    assert_eq!(status["device"], "ab12");
    assert!(status["errors"][0].as_str().unwrap().contains("no node found"), "{status}");
    std::fs::remove_file(status_file(&codex_home)).unwrap();

    // The running agent: it keeps looking for the hub and ends with 0 on SIGTERM.
    let running = tokio::spawn(async move { run_cli(&args(&["agent"]), env).await });
    let begun = Instant::now();
    while !status_file(&codex_home).exists() {
        assert!(begun.elapsed() < Duration::from_secs(20), "the agent never wrote its status");
        assert!(!running.is_finished(), "the agent ended before it was asked to");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The handler is installed before the first status is written.
    let sent = std::process::Command::new("kill").args(["-TERM", &std::process::id().to_string()]).status().unwrap();
    assert!(sent.success());
    let code = tokio::time::timeout(Duration::from_secs(10), running).await.expect("SIGTERM did not stop the agent").unwrap();
    assert_eq!(code, 0);
    let _ = std::fs::remove_dir_all(&root);
}
