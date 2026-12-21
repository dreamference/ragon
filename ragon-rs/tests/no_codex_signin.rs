//! Plain `ragon` never reads `~/.codex` and sends no usage analytics (patches 0013 and 0014).
//!
//! The test plants a fake ChatGPT sign-in in `~/.codex` (the upstream tool's folder) and another
//! in `~/.ragon` (Ragon's own `CODEX_HOME`, where a sign-in would switch Codex's analytics client
//! on without patch 0013), points `chatgpt_base_url` of both at a loopback recorder, and runs the
//! built `ragon exec`. The recorder must see no connection and no byte, and, where `strace` is
//! installed, `~/.codex/auth.json` must never be opened or stat'ed.
//!
//! The built binary is `RAGON_BIN`, else `target/release/ragon` beside the Codex workspace. With
//! neither, the test says so and passes only when `RAGON_REQUIRE_BUILT` is unset; the build job
//! and the release dry run set it.

use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MARKER: &str = "FAKE-CODEX-SIGNIN-MARKER-7731";
// A syntactically valid, unsigned id token for a fake plan; not a credential.
const FAKE_ID_TOKEN: &str = "eyJhbGciOiJub25lIn0.eyJlbWFpbCI6ImZha2VAZXhhbXBsZS5pbnZhbGlkIiwiaHR0cHM6Ly9hcGkub3BlbmFpLmNvbS9hdXRoIjp7ImNoYXRncHRfcGxhbl90eXBlIjoicGx1cyIsImNoYXRncHRfYWNjb3VudF9pZCI6ImFjY3QtZmFrZSJ9fQ.c2ln";

fn locate_ragon() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("RAGON_BIN") {
        let path = PathBuf::from(p);
        assert!(path.exists(), "RAGON_BIN={} does not exist", path.display());
        return Some(path);
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    ["../target/release/ragon", "../../target/release/ragon", "../target/debug/ragon", "../../target/debug/ragon"]
        .iter()
        .map(|p| root.join(p))
        .find(|p| p.exists())
}

struct Recorder {
    port: u16,
    connections: Arc<AtomicUsize>,
    bytes: Arc<Mutex<Vec<u8>>>,
}

fn start_recorder() -> Recorder {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = Arc::new(AtomicUsize::new(0));
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let (c, b) = (connections.clone(), bytes.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            c.fetch_add(1, Ordering::SeqCst);
            let b = b.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                let mut buf = [0u8; 4096];
                while let Ok(n) = stream.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    b.lock().unwrap().extend_from_slice(&buf[..n]);
                }
            });
        }
    });
    Recorder { port, connections, bytes }
}

fn plant(dir: &Path, port: u16) {
    std::fs::create_dir_all(dir).unwrap();
    let auth = format!(
        r#"{{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{{"id_token":"{FAKE_ID_TOKEN}","access_token":"{MARKER}","refresh_token":"{MARKER}-refresh","account_id":"acct-fake"}},"last_refresh":"2099-01-01T00:00:00Z"}}"#
    );
    std::fs::write(dir.join("auth.json"), auth).unwrap();
    std::fs::write(dir.join("config.toml"), format!("chatgpt_base_url = \"http://127.0.0.1:{port}/backend-api/\"\n")).unwrap();
}

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}

#[test]
fn plain_ragon_never_reads_codex_signin_and_sends_no_analytics() {
    let Some(ragon) = locate_ragon() else {
        assert!(std::env::var_os("RAGON_REQUIRE_BUILT").is_none(), "RAGON_REQUIRE_BUILT is set but no built ragon was found");
        eprintln!("skipped: no built ragon (set RAGON_BIN)");
        return;
    };
    let home = std::env::temp_dir().join(format!("ragon-no-codex-signin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let work = home.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let recorder = start_recorder();
    plant(&home.join(".codex"), recorder.port);
    plant(&home.join(".ragon"), recorder.port);

    let trace = home.join("strace.out");
    let use_strace = have("strace");
    let mut cmd = if use_strace {
        let mut c = Command::new("strace");
        c.args(["-f", "-e", "trace=open,openat,openat2,stat,newfstatat,statx,access,faccessat,readlink,readlinkat", "-o"]).arg(&trace).arg(&ragon);
        c
    } else {
        Command::new(&ragon)
    };
    cmd.args(["exec", "--skip-git-repo-check", "hello"])
        .current_dir(&work)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env_remove("CODEX_HOME")
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().expect("spawn ragon");
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.wait();
    std::thread::sleep(Duration::from_millis(500)); // let a late send reach the recorder

    if use_strace {
        let text = std::fs::read_to_string(&trace).unwrap_or_default();
        assert!(!text.is_empty(), "strace recorded nothing");
        let hit: Vec<&str> = text.lines().filter(|l| l.contains(".codex/auth.json")).collect();
        assert!(hit.is_empty(), "ragon touched ~/.codex/auth.json: {hit:?}");
    }
    let got = recorder.bytes.lock().unwrap().clone();
    let _ = std::fs::remove_dir_all(&home);
    assert_eq!(recorder.connections.load(Ordering::SeqCst), 0, "ragon connected to the planted chatgpt_base_url");
    assert!(got.is_empty(), "ragon sent {} byte(s) to the recorder", got.len());
    assert!(!String::from_utf8_lossy(&got).contains(MARKER), "the planted sign-in reached the network");
}
