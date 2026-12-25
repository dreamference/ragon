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
//! 2. **Managed proxy route (`features.network_proxy = true`, patch `0058`):**
//!    - At `off`, a managed-network profile (`allow_local_binding = false`, no allowlisted domains)
//!      runs in `ProxyRouted` seccomp mode, which permits `AF_INET` `connect()` and relies on
//!      `--unshare-net` alone: `connect()` returns `ECONNREFUSED`, `hits == 0`, distinct `net:[...]`
//!      inode. Dropping `--unshare-net` lets it reach the host loopback listener (`hits == 1`).
//!    - At `on` there is no managed route: the command runs in `Restricted` mode like any other, so
//!      IP sockets fail with `EPERM`. That errno alone would hide a dropped `--unshare-net`, so the
//!      isolation check also compares the network namespace inode with the host's.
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

fn header_is_chunked(head: &str) -> bool {
    head.lines().skip(1).any(|line| {
        let Some((name, value)) = line.split_once(':') else {
            return false;
        };
        name.trim().eq_ignore_ascii_case("transfer-encoding")
            && value
                .split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("chunked"))
    })
}

fn header_content_length(head: &str) -> Option<usize> {
    head.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("content-length") {
            value.trim().parse::<usize>().ok()
        } else {
            None
        }
    })
}

fn header_expects_continue(head: &str) -> bool {
    head.lines().skip(1).any(|line| {
        let Some((name, value)) = line.split_once(':') else {
            return false;
        };
        name.trim().eq_ignore_ascii_case("expect")
            && value
                .split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("100-continue"))
    })
}

/// Attempts to decode an HTTP/1.1 chunked request body from `input`.
/// Returns `Ok(Some((decoded_bytes, consumed_len)))` once the terminating `0` chunk and trailer
/// CRLF have arrived, `Ok(None)` when more bytes are still needed, or `Err` on framing errors.
fn try_decode_chunked(input: &[u8]) -> Result<Option<(Vec<u8>, usize)>, &'static str> {
    let mut decoded = Vec::new();
    let mut pos = 0;
    loop {
        let Some(line_end) = input[pos..].windows(2).position(|w| w == b"\r\n") else {
            return Ok(None);
        };
        let size_line = &input[pos..pos + line_end];
        let size_field = match size_line.iter().position(|&b| b == b';') {
            Some(semi) => &size_line[..semi],
            None => size_line,
        };
        let size_str = std::str::from_utf8(size_field)
            .map_err(|_| "non-utf8 chunk size")?
            .trim_matches(|c: char| c == ' ' || c == '\t');
        if size_str.is_empty() {
            return Err("empty chunk size");
        }
        let chunk_size =
            usize::from_str_radix(size_str, 16).map_err(|_| "invalid hex chunk size")?;
        pos += line_end + 2;

        if chunk_size == 0 {
            let trailer_scan = pos - 2;
            let Some(end_rel) = input[trailer_scan..]
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
            else {
                return Ok(None);
            };
            return Ok(Some((decoded, trailer_scan + end_rel + 4)));
        }

        let data_end = pos.checked_add(chunk_size).ok_or("chunk size overflow")?;
        let frame_end = data_end.checked_add(2).ok_or("chunk frame overflow")?;
        if input.len() < frame_end {
            return Ok(None);
        }
        if &input[data_end..frame_end] != b"\r\n" {
            return Err("missing CRLF after chunk data");
        }
        decoded.extend_from_slice(&input[pos..data_end]);
        pos = frame_end;
    }
}

fn handle_model_conn(
    mut stream: TcpStream,
    seen: SeenRequests,
    post_turns: Arc<AtomicUsize>,
    cmd_str: String,
    final_reply: String,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    let mut sent_continue = false;
    let mut decoded_chunked: Option<Vec<u8>> = None;
    loop {
        let n = match stream.read(&mut buf) {
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => 0,
        };
        raw.extend_from_slice(&buf[..n]);
        let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
            if n == 0 {
                return;
            }
            continue;
        };
        let head_ref = String::from_utf8_lossy(&raw[..end]);
        let is_chunked = header_is_chunked(&head_ref);
        let content_len = header_content_length(&head_ref).unwrap_or(0);
        let body_raw = &raw[end + 4..];

        if is_chunked {
            match try_decode_chunked(body_raw) {
                Ok(Some((decoded, _consumed))) => {
                    decoded_chunked = Some(decoded);
                    break;
                }
                Ok(None) => {
                    if n == 0 {
                        break;
                    }
                }
                Err(_) => break,
            }
        } else if n == 0 || body_raw.len() >= content_len {
            break;
        }

        if !sent_continue && header_expects_continue(&head_ref) {
            let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
            let _ = stream.flush();
            sent_continue = true;
        }
    }
    let head_end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(raw.len());
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let body_bytes: &[u8] = if let Some(ref decoded) = decoded_chunked {
        decoded.as_slice()
    } else if header_is_chunked(&head) {
        &[]
    } else {
        let body_start = (head_end + 4).min(raw.len());
        let body_end = match header_content_length(&head) {
            Some(len) => body_start.saturating_add(len).min(raw.len()),
            None => raw.len(),
        };
        &raw[body_start..body_end]
    };
    let body_str = String::from_utf8_lossy(body_bytes).into_owned();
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
            format!(
                "{{\"type\":\"message\",\"role\":\"assistant\",\"id\":\"msg_2\",\"content\":[{{\"type\":\"output_text\",\"text\":\"{}\"}}]}}",
                json_escape(&final_reply)
            )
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
    start_standin_model_with_reply(cmd_str, "done".to_string())
}

fn start_standin_model_with_reply(cmd_str: String, final_reply: String) -> (u16, SeenRequests) {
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
            let r = final_reply.clone();
            std::thread::spawn(move || handle_model_conn(stream, s, t, c, r));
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

struct ChildOutput {
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
}

fn spawn_and_wait_draining_pipes(
    cmd: &mut Command,
    label: &str,
    timeout: Duration,
) -> Result<ChildOutput, String> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn child process");
    let stdout_pipe = child.stdout.take().expect("take child stdout");
    let stderr_pipe = child.stderr.take().expect("take child stderr");
    let stdout_reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut pipe = stdout_pipe;
        let _ = pipe.read_to_end(&mut out);
        out
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut err = Vec::new();
        let mut pipe = stderr_pipe;
        let _ = pipe.read_to_end(&mut err);
        err
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(st) = child.try_wait().expect("poll child status") {
            break st;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "[{label}] ragon exec timed out after {} s",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    };

    let stdout_bytes = stdout_reader.join().unwrap_or_default();
    let stderr_bytes = stderr_reader.join().unwrap_or_default();
    Ok(ChildOutput {
        status,
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
    })
}

fn run_exec_trial(
    ragon: &Path,
    probe_bin: &Path,
    root: &Path,
    outside_port: u16,
    outside_hits: &AtomicUsize,
    spec: TrialSpec<'_>,
) -> (ProbeReport, usize) {
    run_exec_trial_with_reply(ragon, probe_bin, root, outside_port, outside_hits, spec, "done")
}

fn run_exec_trial_with_reply(
    ragon: &Path,
    probe_bin: &Path,
    root: &Path,
    outside_port: u16,
    outside_hits: &AtomicUsize,
    spec: TrialSpec<'_>,
    final_reply: &str,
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
    let (vllm_port, seen) = start_standin_model_with_reply(cmd_str, final_reply.to_string());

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
        // Set by `ragon-admin codex test`; the launcher would then leave the model options out.
        .env_remove("RAGON_UPSTREAM_TESTS")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let ChildOutput {
        status,
        stdout,
        stderr,
    } = spawn_and_wait_draining_pipes(&mut cmd, spec.label, Duration::from_secs(90))
        .unwrap_or_else(|msg| panic!("{msg}"));
    let diag = if stderr.is_empty() { &stdout } else { &stderr };

    let requests = seen.lock().unwrap().clone();
    assert!(
        status.success(),
        "[{}] ragon exec failed ({status}); stderr:\n{}",
        spec.label,
        diag.chars().take(800).collect::<String>()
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
        diag.chars().take(800).collect::<String>()
    );

    let report_text = if spec.write_probe_file {
        std::fs::read_to_string(&out_file).unwrap_or_else(|e| {
            panic!(
                "[{}] sandboxed probe did not write {}: {e}\nstderr:\n{}",
                spec.label,
                out_file.display(),
                diag.chars().take(800).collect::<String>()
            )
        })
    } else {
        extract_probe_from_requests(&requests).unwrap_or_else(|| {
            panic!(
                "[{}] probe output not found in second /v1/responses turn;\nstderr:\n{}",
                spec.label,
                diag.chars().take(800).collect::<String>()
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
        "[{label}] sandboxed command connected to outside loopback listener: {report:?}"
    );
    assert_eq!(
        hits, 0,
        "[{label}] outside loopback listener accepted {hits} connection(s)"
    );
    assert!(
        report.netns.starts_with("net:["),
        "[{label}] expected /proc/self/ns/net symlink target, got {:?}",
        report.netns
    );
    assert_ne!(
        report.netns, host_netns,
        "[{label}] sandboxed command stayed in the host network namespace ({host_netns})"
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

    let shim_bin_dir = write_unshare_net_dropping_bwrap(&root, &real_bwrap);
    let proxy_trial = |label: &'static str, airgapped: &'static str, prepend_path: Option<&Path>| {
        run_exec_trial(
            &ragon,
            &probe_bin,
            &root,
            outside_port,
            &outside_hits,
            TrialSpec {
                label,
                airgapped,
                sandbox_mode: Some("workspace-write"),
                config_toml: proxy_routed_cfg,
                prepend_path,
                write_probe_file: true,
            },
        )
    };
    let not_isolated = |label: &str, report: &ProbeReport, hits: usize| {
        std::panic::catch_unwind(|| {
            assert_isolated_from_outside_listener(label, &host_netns, report, hits)
        })
        .is_err()
    };

    // `off`: seccomp allows the connect, so only the unshared namespace refuses it.
    let (off, off_hits) = proxy_trial("proxy-routed-off", "off", None);
    assert_isolated_from_outside_listener("proxy-routed-off", &host_netns, &off, off_hits);
    assert_eq!(
        off.os_errno, 111,
        "[proxy-routed-off] expected ECONNREFUSED (111) from the isolated loopback: {off:?}"
    );

    // Negative control: without `--unshare-net` the same command reaches the outside listener.
    let (off_dropped, off_dropped_hits) =
        proxy_trial("proxy-routed-off-dropped-unshare-net", "off", Some(&shim_bin_dir));
    assert!(
        off_dropped.connected
            && off_dropped.reply == OUTSIDE_BANNER
            && off_dropped_hits == 1
            && off_dropped.netns == host_netns,
        "negative control failed: dropping --unshare-net should expose the outside loopback listener \
         and share host netns ({host_netns}), got hits={off_dropped_hits}, report={off_dropped:?}"
    );
    assert!(
        not_isolated("proxy-routed-off-dropped-unshare-net", &off_dropped, off_dropped_hits),
        "the isolation check missed a dropped --unshare-net at off"
    );

    // `on`: the managed route is gone, so the socket itself is refused as in a standard session.
    let (on, on_hits) = proxy_trial("proxy-routed-on", "on", None);
    assert_isolated_from_outside_listener("proxy-routed-on", &host_netns, &on, on_hits);
    assert_eq!(
        on.os_errno, 1,
        "[proxy-routed-on] expected EPERM (1): the managed proxy route must be closed: {on:?}"
    );

    // Without `--unshare-net` seccomp still refuses the socket, but the shared namespace is caught.
    let (on_dropped, on_dropped_hits) =
        proxy_trial("proxy-routed-on-dropped-unshare-net", "on", Some(&shim_bin_dir));
    assert_eq!(
        (on_dropped.os_errno, on_dropped_hits, on_dropped.netns.as_str()),
        (1, 0, host_netns.as_str()),
        "[proxy-routed-on-dropped-unshare-net] expected EPERM in the host namespace: {on_dropped:?}"
    );
    assert!(
        not_isolated("proxy-routed-on-dropped-unshare-net", &on_dropped, on_dropped_hits),
        "the isolation check missed a dropped --unshare-net at on"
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

#[test]
fn child_output_larger_than_pipe_buffer_drains_without_timing_out() {
    let root = scratch_root("pipe-drain");
    let src = root.join("flood_pipes.rs");
    let bin = root.join("flood_pipes");
    let code = r#"
use std::io::Write;

fn main() {
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let line = [b'x'; 4096];
    for i in 0..128 {
        out.write_all(&line).expect("write stdout chunk");
        out.write_all(b"\n").expect("write stdout newline");
        err.write_all(&line).expect("write stderr chunk");
        err.write_all(b"\n").expect("write stderr newline");
        if i % 16 == 0 {
            let _ = out.flush();
            let _ = err.flush();
        }
    }
    out.write_all(b"STDOUT_COMPLETE\n").expect("write stdout marker");
    err.write_all(b"STDERR_COMPLETE\n").expect("write stderr marker");
    out.flush().expect("flush stdout");
    err.flush().expect("flush stderr");
}
"#;
    std::fs::write(&src, code).expect("write flood_pipes.rs");
    let rustc = std::env::var_os("RUSTC")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("rustc"));
    let compile = Command::new(rustc)
        .args(["--edition", "2021", "-O"])
        .arg(&src)
        .arg("-o")
        .arg(&bin)
        .status()
        .expect("compile flood_pipes");
    assert!(compile.success(), "rustc failed to compile flood_pipes ({compile})");

    let mut cmd = Command::new(&bin);
    cmd.stdin(Stdio::null());
    let output = spawn_and_wait_draining_pipes(&mut cmd, "flood-pipes", Duration::from_secs(5))
        .expect("child emitting >512 KiB per pipe must not time out");
    assert!(output.status.success(), "flood_pipes exited with {}", output.status);
    assert!(
        output.stdout.len() > 512 * 1024 && output.stdout.ends_with("STDOUT_COMPLETE\n"),
        "expected >512 KiB complete stdout, got {} bytes",
        output.stdout.len()
    );
    assert!(
        output.stderr.len() > 512 * 1024 && output.stderr.ends_with("STDERR_COMPLETE\n"),
        "expected >512 KiB complete stderr, got {} bytes",
        output.stderr.len()
    );

    if let Some((ragon, _bwrap)) = resolve_prereqs() {
        let host_netns = std::fs::read_link("/proc/self/ns/net")
            .expect("read host /proc/self/ns/net")
            .to_string_lossy()
            .into_owned();
        let probe_bin = compile_tcp_probe(&root);
        let (outside_port, outside_hits) = start_outside_listener();
        let large_reply = "transcript-line-0123456789abcdef\n".repeat(10_000);
        let (ro_on, ro_on_hits) = run_exec_trial_with_reply(
            &ragon,
            &probe_bin,
            &root,
            outside_port,
            &outside_hits,
            TrialSpec {
                label: "ro-on-large-transcript",
                airgapped: "on",
                sandbox_mode: Some("read-only"),
                config_toml: "",
                prepend_path: None,
                write_probe_file: false,
            },
            &large_reply,
        );
        assert_isolated_from_outside_listener(
            "ro-on-large-transcript",
            &host_netns,
            &ro_on,
            ro_on_hits,
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn standin_model_reads_split_chunked_request_bodies_before_extracting_probe() {
    let (port, seen) = start_standin_model("echo probe".to_string());
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));

    // Turn 1: standard Content-Length request triggers the tool-call turn.
    {
        let body = r#"{"model":"fixture-airgap-106","input":"run probe"}"#;
        let mut s = TcpStream::connect(addr).expect("connect turn 1");
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            s,
            "POST /v1/responses HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .expect("write turn 1");
        let mut resp = String::new();
        s.read_to_string(&mut resp).expect("read turn 1 response");
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "unexpected turn 1 response: {resp}");
    }

    // Turn 2: split `Transfer-Encoding: chunked` request without `Content-Length`, with sleeps
    // between writes and a chunk boundary splitting the probe block itself.
    {
        let pad = "a".repeat(20_000);
        let chunk1 = format!(
            "{{\"model\":\"fixture-airgap-106\",\"pad\":\"{pad}\",\"output\":\"PROBE_BEGIN\\nnetns=net:[4026539876]\\ncon"
        );
        let chunk2 = "nected=false\\nreply=\\nstage=PermissionDenied\\nerrno=1\\nPROBE_END\\n\"}";

        let mut s = TcpStream::connect(addr).expect("connect turn 2 chunked");
        s.set_nodelay(true).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        write!(
            s,
            "POST /v1/responses HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n"
        )
        .expect("write chunked headers");
        s.flush().unwrap();
        std::thread::sleep(Duration::from_millis(40));

        write!(s, "{:x}\r\n{}", chunk1.len(), &chunk1[..1024]).expect("write chunk 1 part a");
        s.flush().unwrap();
        std::thread::sleep(Duration::from_millis(40));

        write!(s, "{}\r\n", &chunk1[1024..]).expect("write chunk 1 part b");
        s.flush().unwrap();
        std::thread::sleep(Duration::from_millis(40));

        write!(s, "{:X};ext=probe\r\n{}\r\n", chunk2.len(), chunk2).expect("write chunk 2");
        s.flush().unwrap();
        std::thread::sleep(Duration::from_millis(40));

        s.write_all(b"0\r\nX-Fixture-Trailer: complete\r\n\r\n")
            .expect("write terminating chunk with trailer");
        s.flush().unwrap();

        let mut resp = String::new();
        s.read_to_string(&mut resp).expect("read turn 2 response");
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "unexpected turn 2 response: {resp}");
    }

    let requests = seen.lock().unwrap().clone();
    let extracted = extract_probe_from_requests(&requests)
        .expect("probe output must be extracted from reassembled split chunked request");
    let report = ProbeReport::parse(&extracted);
    assert_eq!(report.netns, "net:[4026539876]");
    assert!(!report.connected);
    assert_eq!(report.os_errno, 1);

    // Trailerless chunked body whose terminating `0\r\n\r\n` is itself split across writes.
    let (port_plain, seen_plain) = start_standin_model("echo probe".to_string());
    {
        let payload = "{\"output\":\"PROBE_BEGIN\\nnetns=net:[4026539999]\\nconnected=false\\nreply=\\nerrno=111\\nPROBE_END\\n\"}";
        let mut s = TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, port_plain)))
            .expect("connect trailerless chunked");
        s.set_nodelay(true).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            s,
            "POST /v1/responses HTTP/1.1\r\nHost: 127.0.0.1:{port_plain}\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n",
            payload.len(),
            payload
        )
        .expect("write chunk and partial zero terminator");
        s.flush().unwrap();
        std::thread::sleep(Duration::from_millis(30));
        s.write_all(b"\r\n").expect("write final CRLF");
        s.flush().unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).expect("read trailerless response");
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "unexpected trailerless response: {resp}");
    }
    let plain_requests = seen_plain.lock().unwrap().clone();
    let plain_report = ProbeReport::parse(
        &extract_probe_from_requests(&plain_requests)
            .expect("probe output must be extracted from trailerless chunked body"),
    );
    assert_eq!(plain_report.netns, "net:[4026539999]");
    assert_eq!(plain_report.os_errno, 111);

    // An incomplete chunked body (connection dropped before the terminating `0` chunk) must not
    // be recorded as a complete probe body.
    let (port_trunc, seen_trunc) = start_standin_model("echo probe".to_string());
    {
        let payload = "{\"output\":\"PROBE_BEGIN\\nnetns=net:[1]\\nconnected=false\\nreply=\\nerrno=1\\nPROBE_END\\n\"}";
        let mut s = TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, port_trunc)))
            .expect("connect truncated chunked");
        write!(
            s,
            "POST /v1/responses HTTP/1.1\r\nHost: 127.0.0.1:{port_trunc}\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n",
            payload.len(),
            payload
        )
        .expect("write unterminated chunk");
        s.flush().unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while seen_trunc.lock().unwrap().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let trunc_requests = seen_trunc.lock().unwrap().clone();
    assert_eq!(trunc_requests.len(), 1, "expected truncated connection to finish handling");
    assert!(
        extract_probe_from_requests(&trunc_requests).is_none(),
        "unterminated chunked body must not be accepted as complete"
    );
}
