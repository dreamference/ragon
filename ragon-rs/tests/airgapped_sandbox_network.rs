//! At `/airgapped on`, a sandboxed command has no network (tracker #106, `a-airgap-02`).
//!
//! Runs the built `ragon exec` against a disposable loopback stand-in model server that dispatches
//! one `exec_command` tool call inside Codex's Linux bubblewrap + seccomp sandbox, while a separate
//! disposable loopback TCP listener (`127.0.0.1:<ephemeral>`) waits outside the sandbox with a
//! synthetic payload (`SYNTHETIC-OUTSIDE-LISTENER-106`).
//!
//! Two isolation layers enforce `/airgapped on` on Linux (`codex-patches/0019-airgapped.patch`):
//!
//! 1. **Standard session (`workspace-write` and `read-only`):**
//!    - At `ragon_airgapped = "off"`, the sandboxed command shares the host network namespace,
//!      opens a TCP connection to the loopback listener outside the sandbox, and reads the
//!      synthetic payload (`hits == 1`). (For `read-only`, patch `0031` enables network at `off`.)
//!    - At `ragon_airgapped = "on"`, patch `0019` forces `NetworkSandboxPolicy::Restricted`:
//!      bubblewrap runs with `--unshare-net` (entering a distinct network namespace from the host)
//!      and seccomp denies IP socket creation (`EPERM`), so the listener outside the sandbox
//!      receives zero connections (`hits == 0`).
//!
//! 2. **Net-unsharing layer (`ProxyRouted` seccomp mode, `features.network_proxy = true`):**
//!    - In standard `Restricted` seccomp mode, `socket(AF_INET, ...)` fails with `EPERM` before a
//!      `connect()` packet reaches the kernel's network namespace routing table, so dropping
//!      `--unshare-net` alone would still hit `EPERM` unless `AF_INET` `connect()` is permitted.
//!    - When `features.network_proxy = true` with a managed-network profile (`allow_local_binding =
//!      false`, no allowlisted external domains), seccomp runs in `ProxyRouted` mode, which permits
//!      `AF_INET` `socket()` and `connect()` inside the sandbox and relies *exclusively* on
//!      bubblewrap's `--unshare-net` namespace isolation to keep arbitrary host loopback listeners
//!      unreachable (`connect()` returns `ECONNREFUSED`, `hits == 0`, distinct `net:[...]` inode).
//!      If net unsharing (`--unshare-net`) is dropped from bubblewrap, `connect()` reaches the host
//!      loopback listener (`hits == 1`) and this test fails immediately.
//!
//! Standard library only: `cargo test --release -p ragon-launcher --test airgapped_sandbox_network`
//! compiles it inside the exported workspace, and `scripts/qa/post_build_airgapped_sandbox_network.sh`
//! compiles it directly with `rustc --test` for post-build verification without rebuilding Cargo.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const OUTSIDE_BANNER: &str = "SYNTHETIC-OUTSIDE-LISTENER-106";

type SeenRequests = Arc<Mutex<Vec<(String, String, String)>>>;

#[derive(Debug)]
struct ProbeReport {
    netns: String,
    connected: bool,
    reply: String,
    os_errno: i32,
}

impl ProbeReport {
    fn parse(text: &str) -> Self {
        let mut netns = String::new();
        let mut connected = None;
        let mut reply = String::new();
        let mut os_errno = None;
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("netns=") {
                netns = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("connected=") {
                connected = Some(v.trim() == "true");
            } else if let Some(v) = line.strip_prefix("reply=") {
                reply = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("errno=") {
                os_errno = Some(v.trim().parse::<i32>().expect("numeric errno in probe report"));
            }
        }
        Self {
            netns,
            connected: connected.unwrap_or_else(|| panic!("missing connected= in probe output:\n{text}")),
            reply,
            os_errno: os_errno.unwrap_or_else(|| panic!("missing errno= in probe output:\n{text}")),
        }
    }
}

fn require_built() -> bool {
    std::env::var("RAGON_REQUIRE_BUILT")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

fn skip_or_fail<T>(msg: &str) -> Option<T> {
    assert!(!require_built(), "{msg}");
    eprintln!("skipped: {msg}");
    None
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

fn resolve_prereqs() -> Option<(PathBuf, PathBuf)> {
    if !cfg!(target_os = "linux") {
        return skip_or_fail("Linux bubblewrap network-isolation test requires Linux");
    }
    let Some(raw) = std::env::var_os("RAGON_BIN").filter(|v| !v.is_empty()) else {
        return skip_or_fail("no built ragon binary (set RAGON_BIN)");
    };
    let ragon = PathBuf::from(raw);
    assert!(is_executable(&ragon), "RAGON_BIN={} is not an executable file", ragon.display());
    let Some(bwrap) = find_in_path("bwrap") else {
        return skip_or_fail("bubblewrap (bwrap) is not installed on PATH");
    };
    let preflight = Command::new(&bwrap)
        .args([
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--unshare-user",
            "--unshare-net",
            "--cap-drop",
            "ALL",
            "--",
            "/bin/true",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .expect("run bwrap preflight");
    if !preflight.status.success() {
        let err = String::from_utf8_lossy(&preflight.stderr);
        return skip_or_fail(&format!(
            "unprivileged bubblewrap user/net namespaces unavailable: {}",
            err.trim()
        ));
    }
    Some((
        std::fs::canonicalize(&ragon).unwrap_or(ragon),
        std::fs::canonicalize(&bwrap).unwrap_or(bwrap),
    ))
}

/// Scratch base outside `/tmp`: Codex's arg0 helper refuses `CODEX_HOME` inside `/tmp`.
fn scratch_root(label: &str) -> PathBuf {
    let base = [
        PathBuf::from("/var/tmp"),
        std::env::current_dir().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default(),
    ]
    .into_iter()
    .find(|p| !p.as_os_str().is_empty() && p.is_dir())
    .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("rgn-airgap-net-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch root");
    dir
}

/// Compiles a tiny self-contained Rust probe binary once so sandboxed commands do not depend on
/// `python3`, `nc` or `curl` inside the sandbox.
fn compile_tcp_probe(dir: &Path) -> PathBuf {
    let src = dir.join("tcp_probe.rs");
    let bin = dir.join("tcp_probe");
    let code = r#"
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::time::Duration;

fn main() {
    let mut args = std::env::args().skip(1);
    let port: u16 = args.next().expect("port arg").parse().expect("valid port");
    let out_file = args.next();
    let netns = std::fs::read_link("/proc/self/ns/net")
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|e| format!("err:{e}"));
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    let (connected, reply, stage, code) = match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
        Ok(mut stream) => {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut buf = [0u8; 128];
            let n = stream.read(&mut buf).unwrap_or(0);
            let text = String::from_utf8_lossy(&buf[..n]).trim().to_string();
            (true, text, "ok".to_string(), 0)
        }
        Err(err) => (
            false,
            String::new(),
            format!("{:?}", err.kind()),
            err.raw_os_error().unwrap_or(-1),
        ),
    };
    let report = format!(
        "netns={netns}\nconnected={connected}\nreply={reply}\nstage={stage}\nerrno={code}\n"
    );
    if let Some(path) = out_file {
        std::fs::write(path, &report).expect("write probe output");
    }
    print!("PROBE_BEGIN\n{report}PROBE_END\n");
}
"#;
    std::fs::write(&src, code).expect("write tcp_probe.rs");
    let rustc = std::env::var_os("RUSTC").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("rustc"));
    let status = Command::new(rustc)
        .args(["--edition", "2021", "-O"])
        .arg(&src)
        .arg("-o")
        .arg(&bin)
        .status()
        .expect("invoke rustc for tcp_probe");
    assert!(status.success(), "rustc failed to compile tcp_probe ({status})");
    bin
}

fn start_outside_listener() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .expect("bind disposable loopback listener");
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let mut s = stream;
            let _ = s.write_all(format!("{OUTSIDE_BANNER}\n").as_bytes());
            let _ = s.flush();
        }
    });
    (port, hits)
}

fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn handle_model_conn(mut stream: TcpStream, seen: SeenRequests, post_turns: Arc<AtomicUsize>, cmd_str: String) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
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
        let content_len = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        if n == 0 || raw.len() >= end + 4 + content_len {
            break;
        }
    }
    let head_end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(raw.len());
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let body_str = String::from_utf8_lossy(&raw[(head_end + 4).min(raw.len())..]).into_owned();
    let mut parts = head.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    seen.lock().unwrap().push((method.clone(), path.clone(), body_str));

    if path.starts_with("/v1/responses") && method == "POST" {
        let turn = post_turns.fetch_add(1, Ordering::SeqCst) + 1;
        let item = if turn == 1 {
            let args_json = format!("{{\"cmd\":\"{}\"}}", json_escape(&cmd_str));
            format!(
                "{{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"exec_command\",\"arguments\":\"{}\"}}",
                json_escape(&args_json)
            )
        } else {
            r#"{"type":"message","role":"assistant","id":"msg_2","content":[{"type":"output_text","text":"done"}]}"#
                .to_string()
        };
        let sse = format!(
            "data: {{\"type\":\"response.created\",\"response\":{{\"id\":\"resp_{turn}\"}}}}\n\n\
             data: {{\"type\":\"response.output_item.done\",\"item\":{item}}}\n\n\
             data: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_{turn}\",\"status\":\"completed\",\"output\":[{item}]}}}}\n\n"
        );
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
            sse.len()
        );
        return;
    }

    let (status, payload) = if path.starts_with("/v1/models") {
        (
            "200 OK",
            r#"{"object":"list","data":[{"id":"fixture-airgap-106","object":"model","owned_by":"ragon","max_model_len":32768}]}"#,
        )
    } else {
        ("404 Not Found", "{}")
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
}

fn start_standin_model(cmd_str: String) -> (u16, SeenRequests) {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .expect("bind stand-in model server");
    let port = listener.local_addr().unwrap().port();
    let seen: SeenRequests = Arc::default();
    let seen_bg = seen.clone();
    let turns = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let s = seen_bg.clone();
            let t = turns.clone();
            let c = cmd_str.clone();
            std::thread::spawn(move || handle_model_conn(stream, s, t, c));
        }
    });
    (port, seen)
}

/// Writes a `bwrap` shim executable that strips `--unshare-net` before `--` and execs the real
/// `bwrap`, simulating a regression where bubblewrap network namespace unsharing is dropped.
fn write_unshare_net_dropping_bwrap(dir: &Path, real_bwrap: &Path) -> PathBuf {
    let src = dir.join("bwrap_drop_net.rs");
    let bin_dir = dir.join("shim-bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let shim = bin_dir.join("bwrap");
    let code = format!(
        r#"
use std::os::unix::process::CommandExt;
use std::process::Command;

fn main() {{
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let sep = raw.iter().position(|a| a == "--").unwrap_or(raw.len());
    let mut filtered = Vec::with_capacity(raw.len());
    for (idx, arg) in raw.into_iter().enumerate() {{
        if idx < sep && arg == "--unshare-net" {{
            continue;
        }}
        filtered.push(arg);
    }}
    let err = Command::new({real:?}).args(&filtered).exec();
    eprintln!("bwrap shim exec failed: {{err}}");
    std::process::exit(127);
}}
"#,
        real = real_bwrap.to_str().expect("utf-8 bwrap path")
    );
    std::fs::write(&src, code).unwrap();
    let rustc = std::env::var_os("RUSTC").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("rustc"));
    let status = Command::new(rustc)
        .args(["--edition", "2021", "-O"])
        .arg(&src)
        .arg("-o")
        .arg(&shim)
        .status()
        .expect("compile bwrap shim");
    assert!(status.success(), "rustc failed to compile bwrap shim");
    bin_dir
}

struct TrialSpec<'a> {
    label: &'a str,
    airgapped: &'a str,
    sandbox_mode: Option<&'a str>,
    config_toml: &'a str,
    prepend_path: Option<&'a Path>,
    write_probe_file: bool,
}

fn extract_probe_from_requests(requests: &[(String, String, String)]) -> Option<String> {
    for (_, path, body) in requests.iter().rev() {
        if !path.starts_with("/v1/responses") {
            continue;
        }
        let unescaped = body.replace("\\n", "\n").replace("\\r", "\r").replace("\\\"", "\"");
        if let Some(start) = unescaped.find("PROBE_BEGIN\n") {
            let after = &unescaped[start + "PROBE_BEGIN\n".len()..];
            if let Some(end) = after.find("PROBE_END") {
                return Some(after[..end].to_string());
            }
        }
    }
    None
}

fn run_exec_trial(
    ragon: &Path,
    probe_bin: &Path,
    root: &Path,
    outside_port: u16,
    outside_hits: &AtomicUsize,
    spec: TrialSpec<'_>,
) -> (ProbeReport, usize) {
    outside_hits.store(0, Ordering::SeqCst);
    let case_dir = root.join(spec.label);
    let home = case_dir.join("home");
    let codex_home = home.join(".ragon");
    let runtime_dir = case_dir.join("rt");
    let ws = case_dir.join("ws");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::create_dir_all(&runtime_dir).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    std::fs::write(codex_home.join("config.toml"), spec.config_toml).unwrap();
    std::fs::write(
        ws.join("dreamference.toml"),
        format!("ragon_airgapped = \"{}\"\n", spec.airgapped),
    )
    .unwrap();

    let out_file = ws.join("probe.txt");
    let cmd_str = if spec.write_probe_file {
        format!("{} {outside_port} {}", probe_bin.display(), out_file.display())
    } else {
        format!("{} {outside_port}", probe_bin.display())
    };
    let (vllm_port, seen) = start_standin_model(cmd_str);

    let base_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string());
    let path_env = match spec.prepend_path {
        Some(prefix) => format!("{}:{base_path}", prefix.display()),
        None => base_path,
    };

    let mut cmd = Command::new(ragon);
    cmd.args(["exec", "--ephemeral", "--skip-git-repo-check", "-c", "features.code_mode=false"]);
    if let Some(mode) = spec.sandbox_mode {
        cmd.args(["-s", mode]);
    }
    cmd.arg("run network probe")
        .current_dir(&ws)
        .env("PATH", path_env)
        .env("HOME", &home)
        .env("CODEX_HOME", &codex_home)
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("DREAMFERENCE_VLLM_HOST", format!("http://127.0.0.1:{vllm_port}"))
        .env("DREAMFERENCE_RAGON_DOCS", "0")
        .env("DREAMFERENCE_RAGON_CODE_INDEX", "0")
        .env_remove("DREAMFERENCE_RAGON_AIRGAPPED")
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("spawn built ragon exec");
    let deadline = Instant::now() + Duration::from_secs(90);
    let status = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("[{}] ragon exec timed out after 90 s", spec.label);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut stderr = String::new();
    if let Some(mut err_pipe) = child.stderr.take() {
        let _ = err_pipe.read_to_string(&mut stderr);
    }

    let requests = seen.lock().unwrap().clone();
    assert!(
        status.success(),
        "[{}] ragon exec failed ({status}); stderr:\n{}",
        spec.label,
        stderr.chars().take(800).collect::<String>()
    );
    assert!(
        requests.iter().any(|(_, p, _)| p.starts_with("/v1/models")),
        "[{}] /v1/models was never queried",
        spec.label
    );
    let response_posts = requests
        .iter()
        .filter(|(m, p, _)| m == "POST" && p.starts_with("/v1/responses"))
        .count();
    assert!(
        response_posts >= 2,
        "[{}] expected at least 2 /v1/responses turns (tool call + tool output), got {response_posts}; stderr:\n{}",
        spec.label,
        stderr.chars().take(800).collect::<String>()
    );

    let report_text = if spec.write_probe_file {
        std::fs::read_to_string(&out_file).unwrap_or_else(|e| {
            panic!(
                "[{}] sandboxed probe did not write {}: {e}\nstderr:\n{}",
                spec.label,
                out_file.display(),
                stderr.chars().take(800).collect::<String>()
            )
        })
    } else {
        extract_probe_from_requests(&requests).unwrap_or_else(|| {
            panic!(
                "[{}] probe output not found in second /v1/responses turn;\nstderr:\n{}",
                spec.label,
                stderr.chars().take(800).collect::<String>()
            )
        })
    };

    let hits = outside_hits.load(Ordering::SeqCst);
    (ProbeReport::parse(&report_text), hits)
}

fn assert_isolated_from_outside_listener(
    label: &str,
    host_netns: &str,
    report: &ProbeReport,
    hits: usize,
) {
    assert!(
        !report.connected,
        "[{label}] sandboxed command connected to outside loopback listener at ragon_airgapped=on: {report:?}"
    );
    assert_eq!(
        hits, 0,
        "[{label}] outside loopback listener accepted {hits} connection(s) at ragon_airgapped=on"
    );
    assert!(
        report.netns.starts_with("net:["),
        "[{label}] expected /proc/self/ns/net symlink target, got {:?}",
        report.netns
    );
    assert_ne!(
        report.netns, host_netns,
        "[{label}] sandboxed command stayed in the host network namespace ({host_netns}) at ragon_airgapped=on"
    );
    // Standard Restricted seccomp denies socket(AF_INET) with EPERM (1); ProxyRouted seccomp
    // allows socket(AF_INET) inside the isolated netns and connect() fails with ECONNREFUSED (111)
    // or ENETUNREACH (101).
    assert!(
        matches!(report.os_errno, 1 | 101 | 111),
        "[{label}] unexpected errno {} (expected EPERM=1, ENETUNREACH=101 or ECONNREFUSED=111): {report:?}",
        report.os_errno
    );
}

#[test]
fn sandboxed_command_cannot_reach_loopback_listener_at_airgapped_on_and_can_at_off() {
    let Some((ragon, _bwrap)) = resolve_prereqs() else {
        return;
    };
    let host_netns = std::fs::read_link("/proc/self/ns/net")
        .expect("read host /proc/self/ns/net")
        .to_string_lossy()
        .into_owned();
    let root = scratch_root("standard");
    let probe_bin = compile_tcp_probe(&root);
    let (outside_port, outside_hits) = start_outside_listener();

    // 1. workspace-write at ragon_airgapped = "off": TCP connect to outside loopback succeeds.
    let (ww_off, ww_off_hits) = run_exec_trial(
        &ragon,
        &probe_bin,
        &root,
        outside_port,
        &outside_hits,
        TrialSpec {
            label: "ww-off",
            airgapped: "off",
            sandbox_mode: Some("workspace-write"),
            config_toml: "",
            prepend_path: None,
            write_probe_file: true,
        },
    );
    assert!(ww_off.connected, "[ww-off] expected TCP connect to succeed at off: {ww_off:?}");
    assert_eq!(ww_off.reply, OUTSIDE_BANNER);
    assert_eq!(ww_off_hits, 1);
    assert_eq!(ww_off.netns, host_netns);

    // 2. workspace-write at ragon_airgapped = "on": empty network namespace + seccomp refusal.
    let (ww_on, ww_on_hits) = run_exec_trial(
        &ragon,
        &probe_bin,
        &root,
        outside_port,
        &outside_hits,
        TrialSpec {
            label: "ww-on",
            airgapped: "on",
            sandbox_mode: Some("workspace-write"),
            config_toml: "",
            prepend_path: None,
            write_probe_file: true,
        },
    );
    assert_isolated_from_outside_listener("ww-on", &host_netns, &ww_on, ww_on_hits);

    // 3. read-only at ragon_airgapped = "off" (patch 0031 enables network) vs "on" (patch 0019 cuts it).
    let (ro_off, ro_off_hits) = run_exec_trial(
        &ragon,
        &probe_bin,
        &root,
        outside_port,
        &outside_hits,
        TrialSpec {
            label: "ro-off",
            airgapped: "off",
            sandbox_mode: Some("read-only"),
            config_toml: "",
            prepend_path: None,
            write_probe_file: false,
        },
    );
    assert!(ro_off.connected, "[ro-off] expected read-only sandbox to have network at off: {ro_off:?}");
    assert_eq!(ro_off.reply, OUTSIDE_BANNER);
    assert_eq!(ro_off_hits, 1);

    let (ro_on, ro_on_hits) = run_exec_trial(
        &ragon,
        &probe_bin,
        &root,
        outside_port,
        &outside_hits,
        TrialSpec {
            label: "ro-on",
            airgapped: "on",
            sandbox_mode: Some("read-only"),
            config_toml: "",
            prepend_path: None,
            write_probe_file: false,
        },
    );
    assert_isolated_from_outside_listener("ro-on", &host_netns, &ro_on, ro_on_hits);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn net_unsharing_alone_refuses_loopback_tcp_and_dropping_unshare_net_is_caught() {
    let Some((ragon, real_bwrap)) = resolve_prereqs() else {
        return;
    };
    let host_netns = std::fs::read_link("/proc/self/ns/net")
        .expect("read host /proc/self/ns/net")
        .to_string_lossy()
        .into_owned();
    let root = scratch_root("netns");
    let probe_bin = compile_tcp_probe(&root);
    let (outside_port, outside_hits) = start_outside_listener();

    // With `features.network_proxy = true` and a managed-network profile (no domains allowed,
    // allow_local_binding = false), seccomp uses `ProxyRouted` mode, which allows AF_INET
    // socket() + connect() syscalls so the inner namespace can reach its proxy bridge, relying
    // solely on bubblewrap `--unshare-net` to isolate host loopback ports.
    let proxy_routed_cfg = "\
[features]
network_proxy = true

[permissions.workspace.filesystem]
\":minimal\" = \"read\"

[permissions.workspace.network]
enabled = true
mode = \"limited\"
allow_local_binding = false
";

    // Real bwrap (`--unshare-net` intact) at `ragon_airgapped = "on"`: `socket(AF_INET)` succeeds
    // and `connect(127.0.0.1:<outside_port>)` is refused with `ECONNREFUSED` (111) inside the
    // unshared network namespace, with zero hits on the outside listener.
    let (isolated, isolated_hits) = run_exec_trial(
        &ragon,
        &probe_bin,
        &root,
        outside_port,
        &outside_hits,
        TrialSpec {
            label: "proxy-routed-on",
            airgapped: "on",
            sandbox_mode: Some("workspace-write"),
            config_toml: proxy_routed_cfg,
            prepend_path: None,
            write_probe_file: true,
        },
    );
    assert_isolated_from_outside_listener("proxy-routed-on", &host_netns, &isolated, isolated_hits);
    assert_eq!(
        isolated.os_errno, 111,
        "[proxy-routed-on] expected real TCP ECONNREFUSED (111) from isolated loopback netns, got: {isolated:?}"
    );

    // Negative control: when `--unshare-net` is dropped from bubblewrap, the exact same `ragon exec`
    // invocation at `ragon_airgapped = "on"` stays in the host network namespace and connects to the
    // outside loopback listener (`connected == true`, `hits == 1`), proving the assertion above fails
    // whenever net unsharing is dropped.
    let shim_bin_dir = write_unshare_net_dropping_bwrap(&root, &real_bwrap);
    let (unshared_dropped, dropped_hits) = run_exec_trial(
        &ragon,
        &probe_bin,
        &root,
        outside_port,
        &outside_hits,
        TrialSpec {
            label: "proxy-routed-dropped-unshare-net",
            airgapped: "on",
            sandbox_mode: Some("workspace-write"),
            config_toml: proxy_routed_cfg,
            prepend_path: Some(&shim_bin_dir),
            write_probe_file: true,
        },
    );
    assert!(
        unshared_dropped.connected
            && unshared_dropped.reply == OUTSIDE_BANNER
            && dropped_hits == 1
            && unshared_dropped.netns == host_netns,
        "negative control failed: dropping --unshare-net should expose the outside loopback listener \
         and share host netns ({host_netns}), got hits={dropped_hits}, report={unshared_dropped:?}"
    );

    // Verify via the same assertion helper (`assert_isolated_from_outside_listener`) that both
    // the proxy-routed case (TCP connected + hits == 1 + shared host netns) and standard
    // workspace-write case (shared host netns) panic when `--unshare-net` is dropped.
    let caught_proxy = std::panic::catch_unwind(|| {
        assert_isolated_from_outside_listener(
            "proxy-routed-dropped-unshare-net",
            &host_netns,
            &unshared_dropped,
            dropped_hits,
        );
    });
    assert!(
        caught_proxy.is_err(),
        "assert_isolated_from_outside_listener failed to catch dropped --unshare-net in proxy-routed mode"
    );

    let (std_dropped, std_dropped_hits) = run_exec_trial(
        &ragon,
        &probe_bin,
        &root,
        outside_port,
        &outside_hits,
        TrialSpec {
            label: "ww-on-dropped-unshare-net",
            airgapped: "on",
            sandbox_mode: Some("workspace-write"),
            config_toml: "",
            prepend_path: Some(&shim_bin_dir),
            write_probe_file: true,
        },
    );
    assert_eq!(
        std_dropped.netns, host_netns,
        "expected dropping --unshare-net in standard mode to leave netns equal to host ({host_netns})"
    );
    let caught_std = std::panic::catch_unwind(|| {
        assert_isolated_from_outside_listener(
            "ww-on-dropped-unshare-net",
            &host_netns,
            &std_dropped,
            std_dropped_hits,
        );
    });
    assert!(
        caught_std.is_err(),
        "assert_isolated_from_outside_listener failed to catch dropped --unshare-net in standard mode"
    );

    let _ = std::fs::remove_dir_all(&root);
}
