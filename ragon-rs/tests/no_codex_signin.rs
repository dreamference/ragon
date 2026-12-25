//! Plain `ragon` never reads `~/.codex` and sends no usage analytics (patches 0013 and 0014).
//!
//! A disposable loopback fixture plays the node's gate and model server: it lists one model,
//! answers `/v1/responses` with a completed turn and records every request path. The launcher
//! points Codex's `chatgpt_base_url` at that gate, so a usage-analytics event would arrive at the
//! fixture as a `/backend-api/.../analytics-events/...` request. Two homes are used:
//!
//! * `signed_in`: a fake ChatGPT sign-in sits in `~/.ragon` (Codex's home under Ragon), the file
//!   that switches the analytics client on when patch 0013 is missing;
//! * `fresh`: no `~/.ragon` yet, a fake sign-in only in `~/.codex`, so the first-run migration
//!   (which walks `~/.codex`) runs.
//!
//! In both, `ragon exec` must finish a turn with exit status 0 (so the session really ran), the
//! fixture must have served the model listing and the turn, no request may name analytics, and
//! `strace` must show that `~/.codex/auth.json` was never opened or stat'ed.
//!
//! The binary is the built ragon named by `RAGON_BIN`. Without it the test passes with a notice
//! unless `RAGON_REQUIRE_BUILT` is set, which the required proof path sets. Linux only (strace).
#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The fake sign-in in `~/.codex`, which Ragon must never read; and the one in `~/.ragon`, which is
/// eligible on purpose (it is what turns analytics on without patch 0013). Distinct, so a hit on
/// the first can only come from `~/.codex`.
const UPSTREAM_MARKER: &str = "FAKE-UPSTREAM-CODEX-SIGNIN-7731";
const RAGON_MARKER: &str = "FAKE-RAGON-HOME-SIGNIN-5519";
// A syntactically valid, unsigned id token for a fake plan; not a credential.
const FAKE_ID_TOKEN: &str = "eyJhbGciOiJub25lIn0.eyJlbWFpbCI6ImZha2VAZXhhbXBsZS5pbnZhbGlkIiwiaHR0cHM6Ly9hcGkub3BlbmFpLmNvbS9hdXRoIjp7ImNoYXRncHRfcGxhbl90eXBlIjoicGx1cyIsImNoYXRncHRfYWNjb3VudF9pZCI6ImFjY3QtZmFrZSJ9fQ.c2ln";

/// Every request the fixture saw: `(method, path, raw request: head with headers, and body)`.
type Seen = Arc<Mutex<Vec<(String, String, Vec<u8>)>>>;

fn serve(mut stream: std::net::TcpStream, seen: Seen) {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = stream.read(&mut buf).unwrap_or(0);
        raw.extend_from_slice(&buf[..n]);
        let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
            if n == 0 {
                return;
            }
            continue;
        };
        let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
        let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
        if n == 0 || raw.len() >= end + 4 + length {
            break;
        }
    }
    let head_end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(raw.len());
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let mut parts = head.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    seen.lock().unwrap().push((method, path.clone(), raw.clone()));
    if path == "/v1/responses" {
        let item = r#"{"type":"message","role":"assistant","id":"msg_1","content":[{"type":"output_text","text":"hi"}]}"#;
        let events = format!(
            "event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"id\":\"resp_1\"}}}}\n\n\
             event: response.output_item.done\ndata: {{\"type\":\"response.output_item.done\",\"item\":{item}}}\n\n\
             event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"output\":[]}}}}\n\n"
        );
        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{events}", events.len());
        return;
    }
    let (status, body) = if path == "/v1/models" {
        ("200 OK", r#"{"object":"list","data":[{"id":"fixture-model","object":"model","owned_by":"ragon","max_model_len":32768}]}"#)
    } else {
        ("404 Not Found", "{}")
    };
    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

fn start_fixture() -> (u16, Seen) {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let shared = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let seen = shared.clone();
            std::thread::spawn(move || serve(stream, seen));
        }
    });
    (port, seen)
}

fn plant_signin(dir: &Path, port: u16, marker: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let auth = format!(
        r#"{{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{{"id_token":"{FAKE_ID_TOKEN}","access_token":"{marker}","refresh_token":"{marker}-refresh","account_id":"acct-fake"}},"last_refresh":"2099-01-01T00:00:00Z"}}"#
    );
    std::fs::write(dir.join("auth.json"), auth).unwrap();
    std::fs::write(dir.join("config.toml"), format!("chatgpt_base_url = \"http://127.0.0.1:{port}/backend-api/\"\n")).unwrap();
}

/// The lines of a `strace -f -yy` trace that open or stat `~/.codex/auth.json`: by path, or by a
/// name relative to a directory descriptor that `-yy` resolves to the `.codex` folder, or on the
/// descriptor an open of it returned.
fn auth_reads(trace: &str) -> Vec<&str> {
    trace
        .lines()
        .filter(|l| l.contains("/.codex/auth.json") || (l.contains("/.codex>") && l.contains("\"auth.json\"")))
        .collect()
}

fn strace_works() -> bool {
    Command::new("strace").arg("-V").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn built_ragon() -> Option<PathBuf> {
    match std::env::var_os("RAGON_BIN") {
        Some(p) => {
            let path = PathBuf::from(p);
            assert!(path.is_file(), "RAGON_BIN={} is not a file", path.display());
            Some(path)
        }
        None => {
            assert!(std::env::var_os("RAGON_REQUIRE_BUILT").is_none(), "RAGON_REQUIRE_BUILT is set but RAGON_BIN is not");
            eprintln!("skipped: no built ragon (set RAGON_BIN)");
            None
        }
    }
}

/// Runs `ragon exec` in a disposable home and checks the four things named in the module doc.
fn run_case(label: &str, signed_in_ragon_home: bool) {
    let Some(ragon) = built_ragon() else { return };
    assert!(strace_works(), "strace is required to observe ~/.codex/auth.json (install it)");
    let home = std::env::temp_dir().join(format!("ragon-no-codex-signin-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let work = home.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let (port, seen) = start_fixture();
    plant_signin(&home.join(".codex"), port, UPSTREAM_MARKER);
    // Something the migration carries over, so its marker certifies that it ran.
    std::fs::write(home.join(".codex/history.jsonl"), "{}\n").unwrap();
    if signed_in_ragon_home {
        plant_signin(&home.join(".ragon"), port, RAGON_MARKER);
    }

    let trace = home.join("strace.out");
    let mut child = Command::new("strace")
        .args(["-f", "-yy", "-e", "trace=open,openat,openat2,stat,newfstatat,statx,access,faccessat,readlink,readlinkat", "-o"])
        .arg(&trace)
        .arg(&ragon)
        .args(["exec", "--skip-git-repo-check", "hello"])
        .current_dir(&work)
        .env("HOME", &home)
        .env("DREAMFERENCE_VLLM_HOST", format!("http://127.0.0.1:{port}"))
        .env_remove("CODEX_HOME")
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY")
        // Set by `ragon-admin codex test`; the launcher would then leave the model options out.
        .env_remove("RAGON_UPSTREAM_TESTS")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ragon under strace");
    let deadline = Instant::now() + Duration::from_secs(120);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("[{label}] ragon exec did not finish in 120 s");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut out = String::new();
    let mut err = String::new();
    child.stdout.take().unwrap().read_to_string(&mut out).ok();
    child.stderr.take().unwrap().read_to_string(&mut err).ok();
    std::thread::sleep(Duration::from_secs(2)); // let a late send reach the fixture

    let requests: Vec<(String, String)> = seen.lock().unwrap().iter().map(|(m, p, _)| (m.clone(), p.clone())).collect();
    let raw_requests: Vec<u8> = seen.lock().unwrap().iter().flat_map(|(_, _, r)| r.clone()).collect();
    let trace_text = std::fs::read_to_string(&trace).unwrap_or_default();
    let migration = std::fs::read_to_string(home.join(".ragon").join(".migrated-from-codex"));
    let ragon_has_auth = home.join(".ragon").join("auth.json").exists();
    let _ = std::fs::remove_dir_all(&home);

    // The session really ran: a completed turn against the fixture, not a startup failure.
    assert!(status.success(), "[{label}] ragon exec failed ({status}); requests {requests:?}; stderr: {}", err.chars().take(600).collect::<String>());
    assert!(requests.iter().any(|(_, p)| p == "/v1/models"), "[{label}] the model listing was never fetched: {requests:?}");
    assert!(requests.iter().any(|(m, p)| m == "POST" && p == "/v1/responses"), "[{label}] no turn reached the fixture: {requests:?}");
    assert!(!trace_text.is_empty(), "[{label}] strace recorded nothing");
    // No analytics, and nothing of the upstream sign-in anywhere in what the fixture received
    // (request lines, headers and bodies).
    let analytics: Vec<_> = requests.iter().filter(|(_, p)| p.to_ascii_lowercase().contains("analytics")).collect();
    assert!(analytics.is_empty(), "[{label}] usage analytics were sent: {analytics:?}");
    assert!(!String::from_utf8_lossy(&raw_requests).contains(UPSTREAM_MARKER), "[{label}] the upstream sign-in reached the network");
    let touched = auth_reads(&trace_text);
    assert!(touched.is_empty(), "[{label}] ragon touched ~/.codex/auth.json: {touched:?}");
    if !signed_in_ragon_home {
        // The first-run migration walked ~/.codex, carried history and left the sign-in behind.
        let marker = migration.unwrap_or_else(|e| panic!("[{label}] no migration marker, so migration did not run: {e}"));
        assert!(marker.contains("history.jsonl"), "[{label}] migration carried nothing: {marker}");
        assert!(!marker.contains("auth.json") && !ragon_has_auth, "[{label}] the upstream sign-in was copied");
    }
    let _ = out;
}

#[test]
fn plain_ragon_with_a_cloud_signin_in_its_home_sends_no_analytics() {
    run_case("signed_in", true);
}

#[test]
fn first_launch_never_reads_the_codex_signin() {
    run_case("fresh", false);
}

/// The detector must catch a real read: by absolute path and by name relative to a directory
/// descriptor (what `find` and a directory walk do), and stay quiet on an unrelated read.
#[test]
fn the_auth_read_detector_catches_real_reads() {
    // A proof-invocation test (it needs strace, ptrace, cat and find): the ordinary
    // `cargo test -p ragon-launcher` run skips it; scripts/qa/post_build_no_codex_signin.sh sets
    // RAGON_REQUIRE_BUILT and so requires it.
    if std::env::var_os("RAGON_REQUIRE_BUILT").is_none() {
        eprintln!("skipped: detector control runs under RAGON_REQUIRE_BUILT (scripts/qa/post_build_no_codex_signin.sh)");
        return;
    }
    assert!(strace_works(), "strace is required (install it)");
    let dir = std::env::temp_dir().join(format!("ragon-no-codex-signin-control-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let codex = dir.join(".codex");
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::write(codex.join("auth.json"), "{}").unwrap();
    std::fs::write(codex.join("other.json"), "{}").unwrap();
    let trace_of = |args: &[&str]| {
        let out = dir.join("t.out");
        let _ = std::fs::remove_file(&out);
        let ok = Command::new("strace")
            .args(["-f", "-yy", "-e", "trace=open,openat,openat2,stat,newfstatat,statx,access,faccessat,readlink,readlinkat", "-o"])
            .arg(&out)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "control command failed: {args:?}");
        std::fs::read_to_string(&out).unwrap()
    };
    let auth = codex.join("auth.json");
    let by_path = trace_of(&["cat", auth.to_str().unwrap()]);
    assert!(!auth_reads(&by_path).is_empty(), "an open by absolute path was missed:\n{by_path}");
    // `find` stats the name through the directory descriptor of `.codex`.
    let relative = trace_of(&["find", codex.to_str().unwrap(), "-name", "auth.json", "-size", "+0c"]);
    assert!(!auth_reads(&relative).is_empty(), "a directory-relative lookup was missed:\n{relative}");
    let other = trace_of(&["cat", codex.join("other.json").to_str().unwrap()]);
    assert!(auth_reads(&other).is_empty(), "an unrelated read was flagged: {:?}", auth_reads(&other));
    let _ = std::fs::remove_dir_all(&dir);
}
