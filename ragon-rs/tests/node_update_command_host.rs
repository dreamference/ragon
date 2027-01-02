//! `ragon update` on a node drives the service through `CommandHost` (src/node_update.rs): it lists
//! the jobs in flight, stops the service, starts it and waits for a healthy engine, and runs the new
//! tree's sidecar commands. The unit tests of `swap()` use a recording host; this one runs the real
//! `CommandHost` against a compiled fake `ragon` on Linux, macOS and Windows alike.
//!
//! The fake `ragon` is this very test executable, linked in as `current\bin\ragon.exe`: called as
//! `ragon server ...` it behaves as the node's `ragon server` (logging its arguments, keeping a
//! "running" marker in the state folder, and answering `server status` only when a loopback
//! `/v1/models` and a canary completion both answer); called any other way it runs the tests.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ragon_launcher::node_update::{CommandHost, NodeHost, NodeInstall};

#[path = "support/own_main.rs"]
mod own_main;

const LOG: &str = "RAGON_FAKE_LOG";
const JOBS: &str = "RAGON_FAKE_JOBS";
const REFUSE: &str = "RAGON_FAKE_REFUSE";
/// The fake ends with this status before it says anything, as a program the system stopped.
const SILENT: &str = "RAGON_FAKE_SILENT";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("server") {
        std::process::exit(fake_ragon(&args[1..]));
    }
    let tests: &[(&str, fn())] = &[
        ("jobs_in_flight counts running and queued jobs and passes the jobs folder", jobs_in_flight),
        ("jobs_in_flight explains a service without node jobs and a failing listing", jobs_in_flight_errors),
        ("stop runs `server stop` for the service and a refusal is an error", stop),
        ("start_healthy starts the service and is healthy only when the engine and the canary answer", start_healthy),
        ("sidecar_prepare and sidecar_restore run the supervisor's commands", sidecars),
        #[cfg(not(windows))]
        (settling::RECOVERED, settling::recovered_without_the_failed_launcher),
        #[cfg(not(windows))]
        (settling::ROLLED_BACK, settling::rolled_back_without_the_failed_launcher),
    ];
    own_main::run(tests);
}

// ---- the fake `ragon server` -------------------------------------------------------------------

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn fake_ragon(args: &[String]) -> i32 {
    if let Ok(status) = std::env::var(SILENT) {
        return status.parse().unwrap();
    }
    if let Some(log) = std::env::var_os(LOG) {
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
        writeln!(file, "server {}", args.join(" ")).unwrap();
    }
    let sub: Vec<&str> = args.iter().take(2).map(String::as_str).collect();
    if std::env::var_os(REFUSE).is_some_and(|only| only.to_string_lossy() == sub[0] || only.to_string_lossy() == args[..2.min(args.len())].join(" ")) {
        eprintln!("{}: the service refused", sub.join(" "));
        return 1;
    }
    let state = flag(args, "--state-dir").map(PathBuf::from);
    let marker = state.as_ref().map(|dir| dir.join("fake-running"));
    match sub.as_slice() {
        ["job", "list"] => match std::env::var(JOBS) {
            Ok(text) => {
                print!("{text}");
                0
            }
            Err(_) => {
                eprintln!("unknown server command: job");
                2
            }
        },
        ["stop", ..] if flag(args, "--name").as_deref() == Some("ragon-node") => {
            let _ = std::fs::remove_file(marker.unwrap());
            0
        }
        ["start", ..] if flag(args, "--name").as_deref() == Some("ragon-node") => {
            std::fs::write(marker.unwrap(), "up").unwrap();
            0
        }
        ["status", ..] if flag(args, "--name").as_deref() == Some("ragon-node") => {
            let port: u16 = flag(args, "--port").unwrap().parse().unwrap();
            let running = marker.is_some_and(|m| m.is_file());
            if running && engine_answers(port) && canary_answers(port) {
                println!("running");
                0
            } else {
                println!("not healthy");
                1
            }
        }
        ["sidecar", "prepare"] | ["sidecar", "firewall"] => {
            if let Some(dir) = flag(args, "--sidecars-dir") {
                let mut names: Vec<String> =
                    std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
                names.sort();
                println!("{}", names.join(","));
            }
            0
        }
        _ => {
            eprintln!("unknown server command: {}", args.join(" "));
            2
        }
    }
}

fn http(port: u16, request: &str) -> Option<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).ok()?;
    stream.write_all(request.as_bytes()).ok()?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply).ok()?;
    Some(reply)
}

fn engine_answers(port: u16) -> bool {
    http(port, "GET /v1/models HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .is_some_and(|reply| reply.starts_with("HTTP/1.1 200") && reply.contains("\"data\""))
}

fn canary_answers(port: u16) -> bool {
    let body = r#"{"model":"canary","messages":[{"role":"user","content":"ping"}],"max_tokens":1}"#;
    let request = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    http(port, &request).is_some_and(|reply| reply.starts_with("HTTP/1.1 200") && reply.contains("\"choices\""))
}

// ---- the loopback engine -----------------------------------------------------------------------

struct Engine {
    port: u16,
    canary_ok: Arc<AtomicBool>,
}

fn engine() -> Engine {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let canary_ok = Arc::new(AtomicBool::new(true));
    let flag = canary_ok.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).into_owned();
            let (status, body) = if request.starts_with("GET /v1/models") {
                ("200 OK", r#"{"data":[{"id":"canary"}]}"#)
            } else if request.starts_with("POST /v1/chat/completions") && flag.load(Ordering::SeqCst) {
                ("200 OK", r#"{"choices":[{"message":{"content":"pong"}}]}"#)
            } else {
                ("503 Service Unavailable", "{}")
            };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    Engine { port, canary_ok }
}

// ---- a node whose `ragon.exe` is the fake ------------------------------------------------------

fn fake_into(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(path);
    let me = std::env::current_exe().unwrap();
    if std::fs::hard_link(&me, path).is_err() {
        std::fs::copy(&me, path).unwrap();
    }
}

fn node(name: &str, port: u16, jobs: bool) -> NodeInstall {
    let root = std::env::temp_dir().join(format!("ragon-node-command-host-{name}-{}", std::process::id())).join("Ragon");
    let _ = std::fs::remove_dir_all(&root);
    let install = NodeInstall {
        root: root.clone(),
        tag: "v0.9.10".into(),
        service: "ragon-node".into(),
        port,
        state_dir: root.join("state"),
        jobs_dir: jobs.then(|| root.join("jobs")),
    };
    std::fs::create_dir_all(&install.state_dir).unwrap();
    fake_into(&install.ragon());
    install
}

fn log_of(install: &NodeInstall) -> PathBuf {
    install.root.join("calls.log")
}

fn calls(install: &NodeInstall) -> Vec<String> {
    std::fs::read_to_string(log_of(install)).unwrap_or_default().lines().map(str::to_string).collect()
}

fn clean() {
    for key in [JOBS, REFUSE, SILENT] {
        unsafe { std::env::remove_var(key) };
    }
}

// ---- the tests ---------------------------------------------------------------------------------

fn jobs_in_flight() {
    clean();
    let install = node("jobs", 1, true);
    unsafe { std::env::set_var(LOG, log_of(&install)) };
    unsafe {
        std::env::set_var(
            JOBS,
            r#"[{"id":"a","status":"running"},{"id":"b","status":"queued"},{"id":"c","status":"done"},{"id":"d","status":"failed"}]"#,
        )
    };
    let host = CommandHost { install: &install, wait_s: 1 };
    assert_eq!(host.jobs_in_flight().unwrap(), 2);
    assert_eq!(calls(&install), vec![format!("server job list --jobs-dir {}", install.jobs_dir.as_ref().unwrap().display())]);
    unsafe { std::env::set_var(JOBS, "[]") };
    assert_eq!(host.jobs_in_flight().unwrap(), 0);

    // A node installed without a jobs folder passes none.
    let bare = node("jobs-bare", 1, false);
    unsafe { std::env::set_var(LOG, log_of(&bare)) };
    assert_eq!(CommandHost { install: &bare, wait_s: 1 }.jobs_in_flight().unwrap(), 0);
    assert_eq!(calls(&bare), vec!["server job list".to_string()]);
}

fn jobs_in_flight_errors() {
    clean();
    let install = node("jobs-errors", 1, false);
    unsafe { std::env::set_var(LOG, log_of(&install)) };
    let host = CommandHost { install: &install, wait_s: 1 };
    // `JOBS` unset: the fake answers as a release without node jobs does.
    let error = format!("{:#}", host.jobs_in_flight().unwrap_err());
    assert!(error.contains("without node jobs") && error.contains("install.ps1 -Role node -Uninstall"), "{error}");
    unsafe { std::env::set_var(REFUSE, "job") };
    let error = format!("{:#}", host.jobs_in_flight().unwrap_err());
    assert!(error.contains("ragon server job list failed") && error.contains("refused"), "{error}");
    clean();
    // One that says nothing: how it ended is all there is to tell (tracker #2634).
    unsafe { std::env::set_var(SILENT, "43") };
    let error = format!("{:#}", host.jobs_in_flight().unwrap_err());
    assert!(error.contains("ragon server job list failed") && error.contains("43"), "{error}");
    clean();
    unsafe { std::env::set_var(JOBS, "not json") };
    assert!(host.jobs_in_flight().is_err(), "an unreadable listing is an error, not zero jobs");
    clean();
}

fn stop() {
    clean();
    let install = node("stop", 1, false);
    unsafe { std::env::set_var(LOG, log_of(&install)) };
    let marker = install.state_dir.join("fake-running");
    std::fs::write(&marker, "up").unwrap();
    let host = CommandHost { install: &install, wait_s: 1 };
    host.stop().unwrap();
    assert!(!marker.exists(), "the service's stop ran for the node's service name");
    assert_eq!(calls(&install), vec![format!("server stop --name ragon-node --state-dir {}", install.state_dir.display())]);
    unsafe { std::env::set_var(REFUSE, "stop") };
    let error = format!("{:#}", host.stop().unwrap_err());
    assert!(error.contains("ragon server stop") && error.contains("refused"), "{error}");
    clean();
    unsafe { std::env::set_var(SILENT, "43") };
    let error = format!("{:#}", host.stop().unwrap_err());
    assert!(error.contains("ragon server stop") && error.contains("43"), "{error}");
    clean();
}

fn start_healthy() {
    clean();
    let engine = engine();
    let install = node("start", engine.port, false);
    unsafe { std::env::set_var(LOG, log_of(&install)) };
    let host = CommandHost { install: &install, wait_s: 7 };
    host.start_healthy().unwrap();
    let state = install.state_dir.display();
    assert_eq!(
        calls(&install),
        vec![
            format!("server start --wait 7 --name ragon-node --state-dir {state} --port {}", engine.port),
            format!("server status --name ragon-node --state-dir {state} --port {}", engine.port),
        ]
    );

    // The engine answers but the canary completion does not: not healthy.
    engine.canary_ok.store(false, Ordering::SeqCst);
    let error = format!("{:#}", host.start_healthy().unwrap_err());
    assert!(error.contains("not healthy after 7 s"), "{error}");
    engine.canary_ok.store(true, Ordering::SeqCst);

    // A service that was stopped and never started is not healthy, however the engine answers.
    host.stop().unwrap();
    let marker = install.state_dir.join("fake-running");
    assert!(!marker.exists());
    let status = ["status", "--name", "ragon-node", "--state-dir", &state.to_string(), "--port", &engine.port.to_string()];
    let output = std::process::Command::new(install.ragon()).arg("server").args(status).output().unwrap();
    assert!(!output.status.success());
    host.start_healthy().unwrap();
    assert!(marker.is_file(), "start_healthy asked the service to start");

    // No engine on the port: not healthy.
    let dead = node("start-dead", 9, false);
    let error = format!("{:#}", CommandHost { install: &dead, wait_s: 1 }.start_healthy().unwrap_err());
    assert!(error.contains("not healthy"), "{error}");
}

fn sidecars() {
    clean();
    let install = node("sidecars", 1, false);
    unsafe { std::env::set_var(LOG, log_of(&install)) };
    let host = CommandHost { install: &install, wait_s: 1 };
    let state = install.state_dir.display().to_string();

    // A tree from before the sidecars: nothing to prepare, nothing runs.
    host.sidecar_prepare().unwrap();
    assert!(calls(&install).is_empty());

    // The new tree describes a sidecar: its own ragon prepares it; a refusal names the retry.
    let described = install.current().join("bin/sidecars");
    std::fs::create_dir_all(&described).unwrap();
    std::fs::write(described.join("policy.json"), "{}").unwrap();
    std::fs::write(described.join("voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
    host.sidecar_prepare().unwrap();
    assert_eq!(calls(&install), vec![format!("server sidecar prepare --name ragon-node --state-dir {state}")]);
    unsafe { std::env::set_var(REFUSE, "sidecar prepare") };
    let error = format!("{:#}", host.sidecar_prepare().unwrap_err());
    assert!(error.contains("refused") && error.contains(&format!("server sidecar prepare --name ragon-node --state-dir {state} (from an elevated shell)")), "{error}");
    clean();

    // Restore of a tree that describes sidecars: its own ragon makes the rules again.
    std::fs::remove_file(log_of(&install)).unwrap();
    host.sidecar_restore().unwrap();
    assert_eq!(calls(&install), vec![format!("server sidecar firewall --name ragon-node --state-dir {state}")]);

    // Restore of a tree from before the sidecars: the failed tree's ragon removes its rules, given
    // a folder of its policy alone, and the folder is removed again.
    std::fs::remove_dir_all(&described).unwrap();
    std::fs::remove_file(log_of(&install)).unwrap();
    let failed = install.root.join("failed/bin");
    fake_into(&failed.join("ragon.exe"));
    std::fs::create_dir_all(failed.join("sidecars")).unwrap();
    std::fs::write(failed.join("sidecars/policy.json"), "{}").unwrap();
    std::fs::write(failed.join("sidecars/voice.json"), "{}").unwrap();
    host.sidecar_restore().unwrap();
    let none = install.root.join("sidecars-none");
    assert_eq!(calls(&install), vec![format!("server sidecar firewall --name ragon-node --state-dir {state} --sidecars-dir {}", none.display())]);
    assert!(!none.exists());

    // The failed tree's ragon refuses: the error names the command, the policy-only folder stays.
    unsafe { std::env::set_var(REFUSE, "sidecar firewall") };
    let error = format!("{:#}", host.sidecar_restore().unwrap_err());
    assert!(error.contains("refused") && error.contains("(from an elevated shell) removes them"), "{error}");
    assert!(none.join("policy.json").is_file());
    clean();
}

/// Whole updates. Not on Windows: there `CommandHost` also ends the web page and the Advisor's service of
/// the machine, and the folder that moves holds a link to this running program.
#[cfg(not(windows))]
mod settling {
    use ragon_launcher::node_update::{Outcome, RECORD, recover_swap, refuse_busy_node, swap};

    use super::*;

    pub const RECOVERED: &str = "an_interrupted_update_is_recovered_when_the_failed_launcher_cannot_remove_its_sidecar_rules";
    pub const ROLLED_BACK: &str = "an_update_is_rolled_back_when_the_failed_launcher_cannot_remove_its_sidecar_rules";

    /// A new version with a sidecar, whose launcher is no program.
    fn broken_tree(tree: &Path) {
        std::fs::create_dir_all(tree.join("bin/sidecars")).unwrap();
        std::fs::create_dir_all(tree.join("engine")).unwrap();
        std::fs::write(tree.join("bin/ragon.exe"), "new").unwrap();
        std::fs::write(tree.join("engine/ragon-serve.exe"), "new").unwrap();
        std::fs::write(tree.join("bin/sidecars/policy.json"), "{}").unwrap();
        std::fs::write(tree.join("bin/sidecars/voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
    }

    /// A node from before the sidecars, its record written and its log and job list set.
    fn node_without_sidecars(name: &str, port: u16) -> NodeInstall {
        clean();
        let install = node(name, port, false);
        std::fs::write(install.root.join(RECORD), "tag=v0.9.10\r\nservice=ragon-node\r\n").unwrap();
        unsafe { std::env::set_var(LOG, log_of(&install)) };
        unsafe { std::env::set_var(JOBS, "[]") };
        install
    }

    /// The rules are removed by this program, the updater, before the old version starts; nothing of the update is left.
    fn assert_settled(install: &NodeInstall) {
        let calls = calls(install);
        let removal = format!(
            "server sidecar firewall --name ragon-node --state-dir {} --sidecars-dir {}",
            install.state_dir.display(),
            install.root.join("sidecars-none").display()
        );
        let removed = calls.iter().rposition(|call| *call == removal).unwrap_or_else(|| panic!("no rule was removed: {calls:?}"));
        let started = calls.iter().position(|call| call.starts_with("server start ")).unwrap_or_else(|| panic!("not started: {calls:?}"));
        assert!(removed < started, "{calls:?}");
        assert!(install.state_dir.join("fake-running").is_file(), "the old version runs");
        assert!(!install.current().join("bin/sidecars").exists(), "the old version is back");
        for gone in ["previous", "failed", "sidecars-none", ".node-swap"] {
            assert!(!install.root.join(gone).exists(), "{gone} is left");
        }
    }

    /// Tracker #6610: an update was cut off with its new tree in `current`.
    pub fn recovered_without_the_failed_launcher() {
        let engine = engine();
        let install = node_without_sidecars("recover-sidecars", engine.port);
        std::fs::rename(install.current(), install.previous()).unwrap();
        broken_tree(&install.current());
        std::fs::write(install.root.join(".node-swap"), format!("{:032x}\nfalse\n", 1)).unwrap();

        refuse_busy_node(&install).unwrap();
        assert!(calls(&install).is_empty(), "preflight ran a node command");
        assert!(install.root.join(".node-swap").is_file(), "preflight settled the swap");

        // Nobody can remove the rules: the old version is not started, and all that a retry needs stays.
        let host = CommandHost { install: &install, wait_s: 1 };
        unsafe { std::env::set_var(REFUSE, "sidecar firewall") };
        let error = format!("{:#}", recover_swap(&install, &host).unwrap_err());
        assert!(error.contains("could not run") && error.contains("the service refused"), "both causes: {error}");
        assert!(!calls(&install).iter().any(|call| call.starts_with("server start ")), "{:?}", calls(&install));
        for kept in ["failed/bin/ragon.exe", "sidecars-none/policy.json", ".node-swap"] {
            assert!(install.root.join(kept).is_file(), "{kept} is gone");
        }

        // The next update finishes it from there.
        unsafe { std::env::remove_var(REFUSE) };
        recover_swap(&install, &host).unwrap();
        assert_settled(&install);
        clean();
    }

    /// Tracker #6610: the same launcher in an update that goes back at once.
    pub fn rolled_back_without_the_failed_launcher() {
        let engine = engine();
        let install = node_without_sidecars("rollback-sidecars", engine.port);
        broken_tree(&install.staging());
        // It still answers while the node runs (#6609), and is no program from then on.
        let launcher = install.staging().join("bin/ragon.exe");
        std::fs::write(&launcher, "#!/bin/sh\nprintf new >\"$0\"; chmod 600 \"$0\"; exit 0\n").unwrap();
        std::fs::set_permissions(&launcher, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let outcome = swap(&install, &CommandHost { install: &install, wait_s: 1 }, "v0.9.11").unwrap();
        assert!(matches!(outcome, Outcome::RolledBack { restarted: true, .. }), "{outcome:?}");
        assert_settled(&install);
        clean();
    }
}
