//! A session start runs `ragon-code session` and puts the index block into the instructions
//! (specs/DREAMFERENCE_RAGON_CODE_INDEX.md §4.2): `ragon exec` of the built binary, a stand-in
//! `ragon-code` that records what it was asked, and a loopback model server that records the turn.
//! Needs `RAGON_BIN`, as `no_codex_signin.rs` does.

#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The bodies of the turns the model server received.
type Turns = Arc<Mutex<Vec<Vec<u8>>>>;

fn serve(mut stream: std::net::TcpStream, turns: Turns) {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    let body_at = loop {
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
            break end + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..body_at]).into_owned();
    let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
    let (status, kind, body) = if path == "/v1/responses" {
        turns.lock().unwrap().push(raw[body_at..].to_vec());
        let item = r#"{"type":"message","role":"assistant","id":"msg_1","content":[{"type":"output_text","text":"hi"}]}"#;
        let events = format!(
            "event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"id\":\"resp_1\"}}}}\n\n\
             event: response.output_item.done\ndata: {{\"type\":\"response.output_item.done\",\"item\":{item}}}\n\n\
             event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"output\":[]}}}}\n\n"
        );
        ("200 OK", "text/event-stream", events)
    } else if path == "/v1/models" {
        ("200 OK", "application/json", r#"{"object":"list","data":[{"id":"fixture-model","object":"model","owned_by":"ragon","max_model_len":32768}]}"#.to_string())
    } else {
        ("404 Not Found", "application/json", "{}".to_string())
    };
    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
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

#[test]
fn a_session_start_runs_the_index_session_and_sends_its_block() {
    let Some(ragon) = built_ragon() else { return };
    // The test's own folder, removed when it is dropped.
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    let (home, work) = (dir.join("home"), dir.join("work"));
    let (runtime, config) = (dir.join("runtime"), dir.join("config"));
    let (state, cache, tmp) = (dir.join("state"), dir.join("cache"), dir.join("tmp"));
    for folder in [&home, &work, &runtime, &config, &state, &cache, &tmp] {
        std::fs::create_dir_all(folder).unwrap();
    }
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    // Stands in for the docs helper, so that no real one or its socket is touched.
    let docs_stub = dir.join("ragon-docs");
    std::fs::write(&docs_stub, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&docs_stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Records `session`'s arguments and directory, and answers `prompt-block`.
    let stub = dir.join("ragon-code");
    let started = dir.join("session-started");
    std::fs::write(
        &stub,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n  session) printf '%s\\n' \"$*\" \"$(pwd -P)\" > '{0}.part' && mv '{0}.part' '{0}' ;;\n  prompt-block) printf '# Code navigation\\n\\nSTUB-INDEX-BLOCK for %s: use the `code_*` tools.\\n' \"$(pwd -P)\" ;;\nesac\n",
            started.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();

    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
    let port = listener.local_addr().unwrap().port();
    let turns: Turns = Arc::default();
    let shared = turns.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let turns = shared.clone();
            std::thread::spawn(move || serve(stream, turns));
        }
    });

    let mut child = Command::new(&ragon)
        .args(["exec", "--skip-git-repo-check", "-C"])
        .arg(&work)
        .arg("hello")
        .current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("XDG_CONFIG_HOME", &config)
        .env("XDG_STATE_HOME", &state)
        .env("XDG_CACHE_HOME", &cache)
        .env("TMPDIR", &tmp)
        .env("DREAMFERENCE_VLLM_HOST", format!("http://127.0.0.1:{port}"))
        .env("RAGON_CODE_BIN", &stub)
        .env("RAGON_DOCS_BIN", &docs_stub)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(dir.join("stderr")).unwrap())
        .spawn()
        .expect("spawn ragon");
    let pid = child.id();
    let deadline = Instant::now() + Duration::from_secs(120);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("ragon exec did not finish in 120 s");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let err = std::fs::read_to_string(dir.join("stderr")).unwrap_or_default();
    assert!(status.success(), "ragon exec failed ({status}): {}", err.chars().take(600).collect::<String>());
    // The session process is detached: give a slow machine time to write its record.
    while !started.is_file() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let record = std::fs::read_to_string(&started).expect("`ragon-code session` was never started");
    let work = work.canonicalize().unwrap().display().to_string();
    assert_eq!(record, format!("session --parent-pid {pid}\n{work}\n"));
    let turns = turns.lock().unwrap();
    let turn: serde_json::Value = serde_json::from_slice(turns.first().expect("no turn reached the model")).unwrap();
    let instructions = turn["instructions"].as_str().unwrap_or("");
    assert!(
        instructions.contains(&format!("STUB-INDEX-BLOCK for {work}: use the `code_*` tools.")),
        "the index block is not in the instructions"
    );
}
