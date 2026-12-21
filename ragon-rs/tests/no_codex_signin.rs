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

const MARKER: &str = "FAKE-CODEX-SIGNIN-MARKER-7731";
// A syntactically valid, unsigned id token for a fake plan; not a credential.
const FAKE_ID_TOKEN: &str = "eyJhbGciOiJub25lIn0.eyJlbWFpbCI6ImZha2VAZXhhbXBsZS5pbnZhbGlkIiwiaHR0cHM6Ly9hcGkub3BlbmFpLmNvbS9hdXRoIjp7ImNoYXRncHRfcGxhbl90eXBlIjoicGx1cyIsImNoYXRncHRfYWNjb3VudF9pZCI6ImFjY3QtZmFrZSJ9fQ.c2ln";

/// Every request the fixture saw: `(method, path, body)`.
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
    let body = raw.get(head_end + 4..).unwrap_or(&[]).to_vec();
    seen.lock().unwrap().push((method, path.clone(), body));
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

fn plant_signin(dir: &Path, port: u16) {
    std::fs::create_dir_all(dir).unwrap();
    let auth = format!(
        r#"{{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{{"id_token":"{FAKE_ID_TOKEN}","access_token":"{MARKER}","refresh_token":"{MARKER}-refresh","account_id":"acct-fake"}},"last_refresh":"2099-01-01T00:00:00Z"}}"#
    );
    std::fs::write(dir.join("auth.json"), auth).unwrap();
    std::fs::write(dir.join("config.toml"), format!("chatgpt_base_url = \"http://127.0.0.1:{port}/backend-api/\"\n")).unwrap();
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
    plant_signin(&home.join(".codex"), port);
    if signed_in_ragon_home {
        plant_signin(&home.join(".ragon"), port);
    }

    let trace = home.join("strace.out");
    let mut child = Command::new("strace")
        .args(["-f", "-e", "trace=open,openat,openat2,stat,newfstatat,statx,access,faccessat,readlink,readlinkat", "-o"])
        .arg(&trace)
        .arg(&ragon)
        .args(["exec", "--skip-git-repo-check", "hello"])
        .current_dir(&work)
        .env("HOME", &home)
        .env("DREAMFERENCE_VLLM_HOST", format!("http://127.0.0.1:{port}"))
        .env_remove("CODEX_HOME")
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY")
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
    let bodies: Vec<u8> = seen.lock().unwrap().iter().flat_map(|(_, _, b)| b.clone()).collect();
    let trace_text = std::fs::read_to_string(&trace).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&home);

    // The session really ran: a completed turn against the fixture, not a startup failure.
    assert!(status.success(), "[{label}] ragon exec failed ({status}); requests {requests:?}; stderr: {}", err.chars().take(600).collect::<String>());
    assert!(requests.iter().any(|(_, p)| p == "/v1/models"), "[{label}] the model listing was never fetched: {requests:?}");
    assert!(requests.iter().any(|(m, p)| m == "POST" && p == "/v1/responses"), "[{label}] no turn reached the fixture: {requests:?}");
    assert!(!trace_text.is_empty(), "[{label}] strace recorded nothing");
    // No analytics, and nothing carrying the planted sign-in.
    let analytics: Vec<_> = requests.iter().filter(|(_, p)| p.to_ascii_lowercase().contains("analytics")).collect();
    assert!(analytics.is_empty(), "[{label}] usage analytics were sent: {analytics:?}");
    assert!(!String::from_utf8_lossy(&bodies).contains(MARKER), "[{label}] the planted sign-in reached the network");
    let touched: Vec<&str> = trace_text.lines().filter(|l| l.contains(".codex/auth.json")).collect();
    assert!(touched.is_empty(), "[{label}] ragon touched ~/.codex/auth.json: {touched:?}");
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
