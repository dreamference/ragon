//! `ragon node serve-job` on a Mac node: the forced command's job operations
//! (specs/DREAMFERENCE_MAC_NODE.md §4.5). Linux runs the same protocol in Python
//! (`dreamference/node/node_serve.py`, `node_job.py`); the Mac has no Python for the node half
//! (MN1), so this module speaks it and hands every job to the node supervisor over its local
//! socket (`ragon_supervisor::job_socket`). The supervisor runs the job in its own process group
//! under a Seatbelt profile, with the footprint cap and the time limit, so a dropped SSH session
//! leaves the job running.
//!
//! Serves job submission, logs, listing, fetch confirmation and cancellation; job Git push and
//! fetch under `<jobs>/repos/<name>.git`; `status`, `start` and `stop`, which `ragon server` of
//! this program answers, as on Windows; and `unpair` for the connecting key. `info`,
//! `certificate-read` and `certificate-install` are answered by node_pairing.rs, as on Windows.
//! Other requests, including `job-out`, are refused with exit 2.
//!
//! The launcher uses this module on macOS and also builds its tests on Linux.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ragon_remote_node::node_account::NodeFiles;
use ragon_supervisor::job_cli;
use ragon_supervisor::job_exec;
use ragon_supervisor::job_socket;
use ragon_supervisor::jobs::{self, NodePolicy};
use ragon_supervisor::json::{self, Value};

use crate::node_pairing;

/// The refusal Linux prints (node_serve.py `REFUSAL`), word for word.
pub const REFUSAL: &str = "ragon-admin node serve-job: this key may only ask for Ragon node operations \
     (info, status, start, stop, set-model <key>, model-receive <key>, adapter-receive, \
     unpair, jobs, night tasks and the forge's).";

/// The node's jobs folder (the supervisor's root and the senders' bare repositories).
pub const DEFAULT_JOBS_DIR: &str = job_cli::MAC_JOBS_DIR;
/// The supervisor's socket inside the jobs folder.
pub const SOCKET_NAME: &str = job_socket::SOCKET_NAME;
/// For tests: the forced command's environment comes from sshd, which does not take a user's.
pub const JOBS_DIR_ENV: &str = job_cli::JOBS_DIR_ENV;
pub const SOCKET_ENV: &str = "RAGON_JOB_SOCKET";

const FOLLOW_EVERY: Duration = Duration::from_millis(200);

/// One request of the forced command, checked as node_serve.py checks it.
#[derive(Debug, PartialEq, Eq)]
pub enum Operation {
    Submit(String),
    List,
    Fetched(String),
    Cancel(String),
    Logs(String, u64),
    Unpair,
    /// `status`, `start` or `stop`: `ragon server <it>`.
    Server(String),
    /// `git-receive-pack` or `git-upload-pack` for `jobs/<name>.git`: a job's push and fetch.
    Git(String, String),
    /// Part of the Linux protocol, not served by a Mac node yet.
    NotYet(String),
    Refused,
}

/// `node_serve.COUNT`: 1 to 19 ASCII digits.
fn count(text: &str) -> Option<u64> {
    (!text.is_empty() && text.len() <= 19 && text.bytes().all(|c| c.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// Reads `SSH_ORIGINAL_COMMAND`.
pub fn parse_operation(original: &str) -> Operation {
    let words: Vec<&str> = original.split_whitespace().collect();
    let Some((op, args)) = words.split_first() else { return Operation::Refused };
    match (*op, args) {
        ("job-submit", [encoded]) => Operation::Submit((*encoded).to_string()),
        ("job-list", []) => Operation::List,
        ("unpair", []) => Operation::Unpair,
        ("status" | "start" | "stop", []) => Operation::Server((*op).to_string()),
        ("job-fetched", [id]) if jobs::is_job_id(id) => Operation::Fetched((*id).to_string()),
        ("job-cancel", [id]) if jobs::is_job_id(id) => Operation::Cancel((*id).to_string()),
        ("job-logs", [id]) if jobs::is_job_id(id) => Operation::Logs((*id).to_string(), 0),
        ("job-logs", [id, offset]) if jobs::is_job_id(id) => match count(offset) {
            Some(o) => Operation::Logs((*id).to_string(), o),
            None => Operation::Refused,
        },
        ("git-receive-pack" | "git-upload-pack", [path]) => match git_repo_name(path) {
            Some(name) => Operation::Git((*op).to_string(), name),
            None => Operation::Refused,
        },
        ("job-out", _) => Operation::NotYet((*op).to_string()),
        _ => Operation::Refused,
    }
}

/// The repository name in git's path argument, `'jobs/<name>.git'` (git quotes it; a leading `/` is
/// accepted as on Linux): letters, digits, `.`, `_`, `-`, starting alphanumeric, 81 characters at
/// most, never `..`. Any other path is not a job repository.
fn git_repo_name(argument: &str) -> Option<String> {
    let path = argument.trim_matches(|c| c == '\'' || c == '"');
    let name = path.strip_prefix('/').unwrap_or(path).strip_prefix("jobs/")?.strip_suffix(".git")?;
    let ok = !name.is_empty()
        && name.len() <= 81
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        && !name.contains("..");
    ok.then(|| name.to_string())
}

/// Runs git's own server side on a job repository under `<jobs>/repos/<name>.git` with this
/// process's standard streams. A push creates the bare repository; a fetch of a missing one is
/// refused. Returns git's exit code.
fn git_service(service: &str, name: &str, paths: &Paths, err: &mut dyn Write) -> i32 {
    let repo = paths.jobs_dir.join("repos").join(format!("{name}.git"));
    if !repo.is_dir() {
        if service != "git-receive-pack" {
            let _ = writeln!(err, "ragon-admin node serve-job: no such job repository.");
            return 2;
        }
        let created = std::fs::create_dir_all(&repo).ok().and_then(|()| {
            let mut command = ragon_safegit::programs::start("git");
            job_exec::remove_git_repo_env(&mut command);
            command.args(["init", "--quiet", "--bare"]).arg(&repo).status().ok()
        });
        if !created.is_some_and(|status| status.success()) {
            let _ = writeln!(err, "could not create the job repository.");
            return 1;
        }
    }
    match ragon_safegit::programs::given(service).and_then(|mut command| {
        job_exec::remove_git_repo_env(&mut command);
        command.arg(&repo).status()
    }) {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            let _ = writeln!(err, "{service}: {e}");
            1
        }
    }
}

/// `job-submit`'s argument: JSON in URL-safe base64 (padded or not).
pub fn decode_request(encoded: &str) -> Result<Value, String> {
    let bytes = job_cli::base64_url_decode(encoded)?;
    let text = String::from_utf8(bytes).map_err(|_| "the request is not UTF-8".to_string())?;
    json::parse(&text).map_err(|e| format!("the request is not JSON: {e}"))
}

/// Validates a request against the shared supervisor rules and the node's `/airgapped` level.
pub fn validate(request: &Value, node_airgapped_on: bool) -> Result<Value, String> {
    let policy = NodePolicy {
        airgap: if node_airgapped_on { "on".into() } else { "off".into() },
        can_airgap: true,
        xcode_select: None,
    };
    jobs::validate(request, &policy, "")
}

fn ask_raw(socket: &Path, line: &str) -> Result<Vec<u8>, String> {
    job_socket::request(socket, line).map_err(|e| format!("the node's supervisor is not answering: {e}"))
}

/// Prints the job's output from `offset` until it ends; the note goes to stderr.
pub fn follow(socket: &Path, id: &str, mut offset: u64, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    loop {
        let record = match ask_raw(socket, &format!("status {id}")).and_then(|a| job_socket::parse_json_answer(&a)) {
            Ok(r) => r,
            Err(e) => {
                let _ = writeln!(err, "❌ {e}");
                return 1;
            }
        };
        let finished = jobs::is_final(jobs::status_of(&record));
        let answer = match ask_raw(socket, &format!("logs {id} {offset}")) {
            Ok(a) => a,
            Err(e) => {
                let _ = writeln!(err, "❌ {e}");
                return 1;
            }
        };
        let chunk = job_socket::parse_logs_answer(&answer).unwrap_or_default();
        if !chunk.is_empty() {
            let _ = out.write_all(chunk);
            let _ = out.flush();
            offset += chunk.len() as u64;
            continue;
        }
        if finished {
            if let Some(note) = record.get("note").and_then(Value::as_str) {
                let _ = writeln!(err, "{note}");
            }
            return job_exec::result_code(&record);
        }
        std::thread::sleep(FOLLOW_EVERY);
    }
}

fn hostname() -> String {
    unsafe extern "C" {
        fn gethostname(name: *mut std::ffi::c_char, len: usize) -> i32;
    }
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its length; the result is NUL-terminated or truncated.
    if unsafe { gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return "this node".into();
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// The node's job paths and the account's authorized keys file.
#[derive(Clone, Debug)]
pub struct Paths {
    pub jobs_dir: PathBuf,
    pub socket: PathBuf,
    pub authorized_keys: Option<PathBuf>,
    /// The node's key, certificate and pin; None: those of the node installed here, found when asked for.
    pub node_files: Option<NodeFiles>,
    /// The program whose `server` answers; None: this one.
    pub ragon: Option<PathBuf>,
}

impl Paths {
    #[cfg(target_os = "macos")]
    pub fn from_env() -> Self {
        let jobs_dir = std::env::var_os(JOBS_DIR_ENV).map_or_else(|| PathBuf::from(DEFAULT_JOBS_DIR), PathBuf::from);
        let socket = std::env::var_os(SOCKET_ENV).map_or_else(|| jobs_dir.join(SOCKET_NAME), PathBuf::from);
        let authorized_keys = node_pairing::home().map(|home| node_pairing::authorized_keys_path(&home));
        Self { jobs_dir, socket, authorized_keys, node_files: None, ragon: None }
    }
}

/// Carries out one forced-command request; the exit code as on Linux (2 for a refused request).
pub fn serve(
    original: &str,
    forced_args: &[String],
    paths: &Paths,
    node_airgapped_on: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    match parse_operation(original) {
        Operation::Submit(encoded) => {
            if let Err(reason) = decode_request(&encoded).and_then(|r| validate(&r, node_airgapped_on)) {
                let _ = writeln!(err, "❌ The node refused the job: {reason}");
                return 2;
            }
            let airgap = if node_airgapped_on { "on" } else { "off" };
            let record = match ask_raw(&paths.socket, &format!("submit {airgap} {encoded}"))
                .and_then(|a| job_socket::parse_json_answer(&a))
            {
                Ok(r) => r,
                Err(reason) => {
                    let _ = writeln!(err, "❌ The node refused the job: {reason}");
                    return 2;
                }
            };
            let id = jobs::id_of(&record).to_string();
            let field = |k: &str| record.get(k).and_then(Value::as_str).unwrap_or("");
            let network = if field("airgapped") == "on" { "off" } else { "on" };
            let _ = writeln!(
                out,
                "🚀 Job {id} started on {} (memory {}, time {}, network {network}).",
                hostname(),
                field("memory"),
                field("time"),
            );
            let _ = out.flush();
            follow(&paths.socket, &id, 0, out, err)
        }
        Operation::List => {
            let lines = match ask_raw(&paths.socket, "list").and_then(|a| job_socket::parse_lines_answer(&a)) {
                Ok(lines) => lines,
                Err(e) => {
                    let _ = writeln!(err, "❌ {e}");
                    return 1;
                }
            };
            for line in lines {
                let _ = writeln!(out, "{line}");
            }
            0
        }
        Operation::Fetched(id) => {
            match ask_raw(&paths.socket, &format!("fetched {id}")).and_then(|a| job_socket::parse_unit_answer(&a)) {
                Ok(()) => 0,
                Err(e) if e == "no such job" => refuse(err),
                Err(_) => 1,
            }
        }
        Operation::Cancel(id) => {
            match ask_raw(&paths.socket, &format!("cancel {id}")).and_then(|a| job_socket::parse_unit_answer(&a)) {
                Ok(()) => {
                    let _ = writeln!(out, "cancelled");
                    0
                }
                Err(e) if e == "no such job" => refuse(err),
                Err(_) => {
                    let _ = writeln!(out, "the job is not running");
                    1
                }
            }
        }
        Operation::Logs(id, offset) => {
            match ask_raw(&paths.socket, &format!("status {id}")).and_then(|a| job_socket::parse_json_answer(&a)) {
                Ok(_) => follow(&paths.socket, &id, offset, out, err),
                Err(_) => refuse(err),
            }
        }
        Operation::Server(op) => {
            let Some(ragon) = paths.ragon.clone().or_else(|| std::env::current_exe().ok()) else { return 1 };
            node_pairing::run_server(&ragon, &[op])
        }
        Operation::Git(service, name) => git_service(&service, &name, paths, err),
        Operation::Unpair => {
            // The tag is supplied by sshd's forced command for this key.
            let Some(tag) = node_pairing::serve_key(forced_args) else { return refuse(err) };
            let Some(path) = paths.authorized_keys.as_deref() else {
                let _ = writeln!(err, "Could not locate authorized_keys; retry unpair.");
                return 1;
            };
            let files = || paths.node_files.clone().map_or_else(node_pairing::node_files, Ok);
            node_pairing::unpair(path, tag, files, out, err)
        }
        Operation::NotYet(op) => {
            let _ = writeln!(err, "{REFUSAL}");
            let _ = writeln!(err, "This Mac node does not serve `{op}` yet.");
            2
        }
        Operation::Refused => refuse(err),
    }
}

fn refuse(err: &mut dyn Write) -> i32 {
    let _ = writeln!(err, "{REFUSAL}");
    2
}

/// `ragon node serve-job`, the forced command of a pairing key.
#[cfg(target_os = "macos")]
pub fn run_serve_job(args: &[String]) -> i32 {
    let original = std::env::var("SSH_ORIGINAL_COMMAND").unwrap_or_default();
    if let Some(code) = crate::node_pairing::serve_probe(args, &original).or_else(|| crate::node_pairing::serve_pairing(args, &original)) {
        return code;
    }
    // The node's level; the resolver counts a file it cannot read as `on` (AIRGAPPED §6.5), as
    // node_job.py's `node_airgap_level` does.
    let node_on = crate::airgapped::resolve(None).level == crate::airgapped::Level::On;
    let mut paths = Paths::from_env();
    if !matches!(parse_operation(&original), Operation::Unpair | Operation::Server(_) | Operation::Refused | Operation::NotYet(_)) {
        match ragon_remote_node::node_account::InstalledNode::find() {
            Ok(Some(node)) => {
                paths.socket = node.state.join(SOCKET_NAME);
                if let Operation::Git(service, name) = parse_operation(&original) {
                    return match job_socket::relay_git(&paths.socket, &service, &name, std::io::stdin(), std::io::stdout().lock()) {
                        Ok(code) => code,
                        Err(e) => { eprintln!("could not access the job repository: {e}"); 1 }
                    };
                }
            }
            Err(e) => { eprintln!("{e}"); return 1; }
            Ok(None) => {}
        }
    }
    serve(&original, args, &paths, node_on, &mut std::io::stdout(), &mut std::io::stderr())
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    fn base64_url(bytes: &[u8], pad: bool) -> String {
        const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(DIGITS[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else if pad {
                    out.push('=');
                }
            }
        }
        out
    }

    fn request(extra: &[(&str, Value)]) -> Value {
        let mut r = json::parse(&format!(
            r#"{{"id": "20261125-1200-abc", "repo": "proj", "commit": "{COMMIT}", "command": ["make", "test"], "memory": "8G"}}"#
        ))
        .unwrap();
        for (k, v) in extra {
            r.set(k, v.clone());
        }
        r
    }

    #[test]
    fn operations_are_checked_as_on_linux() {
        assert_eq!(parse_operation("job-list"), Operation::List);
        assert_eq!(parse_operation("job-list x"), Operation::Refused);
        assert_eq!(parse_operation("job-cancel 20261125-1200-abc"), Operation::Cancel("20261125-1200-abc".into()));
        assert_eq!(parse_operation("job-cancel 20261125-1200-ABC"), Operation::Refused);
        assert_eq!(parse_operation("job-cancel ../x"), Operation::Refused);
        assert_eq!(parse_operation("job-logs 20261125-1200-abc 42"), Operation::Logs("20261125-1200-abc".into(), 42));
        assert_eq!(parse_operation("job-logs 20261125-1200-abc -1"), Operation::Refused);
        assert_eq!(parse_operation("job-logs 20261125-1200-abc ²"), Operation::Refused);
        assert_eq!(parse_operation("job-fetched 20261125-1200-abc"), Operation::Fetched("20261125-1200-abc".into()));
        assert_eq!(parse_operation("job-submit e30="), Operation::Submit("e30=".into()));
        assert_eq!(parse_operation("job-submit a b"), Operation::Refused);
        assert_eq!(parse_operation("job-out 20261125-1200-abc"), Operation::NotYet("job-out".into()));
        assert_eq!(parse_operation("git-upload-pack 'jobs/x.git'"), Operation::Git("git-upload-pack".into(), "x".into()));
        assert_eq!(parse_operation("git-receive-pack '/jobs/proj-1.git'"), Operation::Git("git-receive-pack".into(), "proj-1".into()));
        for bad in ["git-receive-pack 'jobs/../x.git'", "git-receive-pack 'repos/x.git'", "git-receive-pack '/etc/x.git'", "git-receive-pack 'jobs/a..b.git'", "git-receive-pack 'jobs/-x.git'", "git-receive-pack", "git-upload-pack 'jobs/x.git' extra"] {
            assert_eq!(parse_operation(bad), Operation::Refused, "{bad}");
        }
        assert_eq!(parse_operation("bash -c id"), Operation::Refused);
        assert_eq!(parse_operation(""), Operation::Refused);
    }

    #[test]
    fn unpair_removes_only_the_key_from_the_forced_command() {
        let home = tempfile::tempdir().unwrap();
        // The node in `home` follows a primary that is removing it, so its pin goes along.
        let pin = ragon_remote_node::primary_pin::path(home.path());
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::write(&pin, "Primary-Node: primary-p\nkey").unwrap();
        std::fs::write(pin.with_extension("withdrawn"), "").unwrap();
        let key_file = node_pairing::authorized_keys_path(home.path());
        let paths = Paths {
            jobs_dir: home.path().join("jobs"),
            socket: home.path().join("no-supervisor"),
            authorized_keys: Some(key_file.clone()),
            node_files: Some(NodeFiles::Own(home.path().into(), None)),
            ragon: None,
        };
        let key = "ssh-ed25519 YWJj";
        let peer = "ssh-ed25519 ZGVm";
        let personal_key = "ssh-ed25519 Z2hp personal\n";
        let forced_command = |tag: &str| format!("ragon node serve-job --key {tag}");
        let kept = node_pairing::with_authorised(personal_key, peer, &forced_command).unwrap();
        let existing = node_pairing::with_authorised(&kept, key, &forced_command).unwrap();
        node_pairing::write_private(&key_file, &existing).unwrap();
        let tag = node_pairing::key_tag(key).unwrap();
        let peer_tag = node_pairing::key_tag(peer).unwrap();
        let args = ["serve-job".into(), "--key".into(), tag];
        let (mut out, mut err) = (Vec::new(), Vec::new());

        assert_eq!(serve("unpair", &[], &paths, false, &mut out, &mut err), 2);
        let override_request = format!("unpair {peer_tag}");
        assert_eq!(serve(&override_request, &args, &paths, false, &mut out, &mut err), 2);
        assert!(out.is_empty());
        assert_eq!(std::fs::read_to_string(&key_file).unwrap(), existing);

        err.clear();
        assert_eq!(serve("unpair", &args, &paths, false, &mut out, &mut err), 0);
        assert_eq!(out.as_slice(), b"unpaired\n");
        assert!(err.is_empty());
        assert_eq!(std::fs::read_to_string(&key_file).unwrap(), kept);
        assert!(!pin.exists(), "the pin of the node in `paths`, not of one installed here (#1748)");

        // A second request finds the key gone and says so.
        out.clear();
        assert_eq!(serve("unpair", &args, &paths, false, &mut out, &mut err), 1);
        assert_eq!(out.as_slice(), b"no such key\n");
        assert!(err.is_empty());
    }

    #[test]
    fn unpair_reports_an_unreadable_key_file_as_failure() {
        let home = tempfile::tempdir().unwrap();
        let key_file = node_pairing::authorized_keys_path(home.path());
        // A directory at the file path makes reads fail even under a privileged test runner.
        std::fs::create_dir_all(&key_file).unwrap();
        let paths = Paths {
            jobs_dir: home.path().join("jobs"),
            socket: home.path().join("no-supervisor"),
            authorized_keys: Some(key_file.clone()),
            node_files: Some(NodeFiles::Own(home.path().into(), None)),
            ragon: None,
        };
        let args = ["serve-job".into(), "--key".into(), "0123456789abcdef".into()];
        let (mut out, mut err) = (Vec::new(), Vec::new());

        assert_eq!(serve("unpair", &args, &paths, false, &mut out, &mut err), 1);
        assert!(out.is_empty());
        assert!(String::from_utf8_lossy(&err).contains("Could not update authorized_keys; retry unpair."));
        assert!(key_file.is_dir());
    }

    #[test]
    fn a_request_becomes_a_validated_record() {
        let rec = validate(&request(&[("time", Value::str("90m"))]), false).unwrap();
        assert_eq!(rec.get("memory_bytes").and_then(Value::as_u64), Some(8 << 30));
        assert_eq!(rec.get("time_s").and_then(Value::as_u64), Some(5400));
        assert_eq!(rec.get("airgapped").and_then(Value::as_str), Some("off"));
    }

    #[test]
    fn the_time_limit_defaults_to_an_hour_and_the_cap_is_required() {
        let rec = validate(&request(&[]), false).unwrap();
        assert_eq!(rec.get("time_s").and_then(Value::as_u64), Some(jobs::DEFAULT_TIME_S));
        let mut r = request(&[]);
        r.set("memory", Value::Null);
        assert_eq!(validate(&r, false).unwrap_err(), "a job needs a memory cap");
    }

    #[test]
    fn the_stricter_airgap_level_wins() {
        let at = |requested: Value, node_on: bool| {
            validate(&request(&[("airgapped", requested)]), node_on)
                .unwrap()
                .get("airgapped")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap()
        };
        assert_eq!(at(Value::str("off"), false), "off");
        assert_eq!(at(Value::str("on"), false), "on");
        assert_eq!(at(Value::str("off"), true), "on");
        assert_eq!(at(Value::str("sideways"), false), "on");
        assert_eq!(at(Value::Null, false), "off");
    }

    #[test]
    fn what_a_mac_node_does_not_run_is_refused() {
        let bad = |extra: &[(&str, Value)], why: &str| {
            let e = validate(&request(extra), false).unwrap_err();
            assert!(e.contains(why), "{e}");
        };
        bad(&[("gpu", Value::num(1))], "GPU");
        bad(&[("repo", Value::str("../etc"))], "repository name");
        bad(&[("repo", Value::str("a..b"))], "repository name");
        bad(&[("commit", Value::str("abc"))], "full hash");
        bad(&[("command", Value::Array(vec![]))], "command");
        bad(&[("command", Value::Array(vec![Value::str("ok"), Value::str("")]))], "command");
        bad(&[("command", Value::str("make"))], "command");
        bad(&[("memory", Value::str("64G"))], "at most 32G");
        bad(&[("time", Value::str("9h"))], "at most 8h");
        bad(&[("out", Value::str("checkpoints"))], "--out");
        bad(&[("binds", Value::Array(vec![Value::str("/data")]))], "binding");
        bad(&[("id", Value::str("x"))], "job id");
        assert!(validate(&Value::str("x"), false).is_err());
    }

    #[test]
    fn the_request_is_url_safe_base64_json() {
        let raw = br#"{"a":"??>"}"#;
        let padded = base64_url(raw, true);
        let bare = base64_url(raw, false);
        assert_eq!(decode_request(&padded).unwrap().get("a").and_then(Value::as_str), Some("??>"));
        assert_eq!(decode_request(&bare).unwrap().get("a").and_then(Value::as_str), Some("??>"));
        assert!(decode_request("!!").is_err());
    }

    #[test]
    fn list_entries_carry_linuxs_keys() {
        let r = json::parse(
            r#"{"id": "20261125-1200-abc", "status": "failed", "command": ["a b", "-c"], "exit_code": 3, "finished": "2026-11-25T12:05:00Z"}"#,
        )
        .unwrap();
        let entry = job_cli::list_entry(&r);
        assert_eq!(entry.get("exit_code").and_then(Value::as_u64), Some(3));
        assert_eq!(entry.get("prune_after").and_then(Value::as_str), Some("2026-12-09T12:05:00Z"));
        let Value::Object(fields) = &entry else { panic!("expected object") };
        assert_eq!(fields.len(), 11);
        assert_eq!(job_exec::result_code(&r), 3);
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=job", "-c", "user.email=job@example.invalid", "-c", "init.defaultBranch=main"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn run(original: &str, paths: &Paths) -> (i32, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = serve(original, &[], paths, false, &mut out, &mut err);
        (code, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned())
    }

    fn submit_line(id: &str, commit: &str, command: &[&str]) -> String {
        let cmd = Value::Array(command.iter().map(|w| Value::str(*w)).collect());
        let mut req = Value::Object(vec![
            ("id".into(), Value::str(id)),
            ("repo".into(), Value::str("proj")),
            ("commit".into(), Value::str(commit)),
            ("command".into(), cmd),
            ("memory".into(), Value::str("256M")),
            ("time".into(), Value::str("60")),
        ]);
        let _ = &mut req;
        format!("job-submit {}", base64_url(req.to_json().as_bytes(), true))
    }

    /// The forced command against a real supervisor runner + socket: a job runs in a worktree of
    /// the sender's repository, commits changes on `job/<id>`, its output and exit code come back,
    /// and list, logs, fetched and cancel answer as on Linux. On macOS the job runs under its
    /// Seatbelt profile.
    #[test]
    fn the_forced_command_drives_the_supervisor() {
        use ragon_supervisor::job_exec::Sandbox;
        use ragon_supervisor::job_runner::{InProcessSpawner, Runner};
        use ragon_supervisor::job_service::Permit;
        use ragon_supervisor::job_socket::SocketServer;
        use ragon_supervisor::jobs::Store;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        // Outside every home: the Seatbelt profile hides them.
        let dir = PathBuf::from("/tmp").canonicalize().unwrap().join(format!("rnj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        git(&work, &["init", "-q"]);
        std::fs::write(work.join("README"), "from the repository\n").unwrap();
        git(&work, &["add", "README"]);
        git(&work, &["commit", "-qm", "one"]);
        let commit = git(&work, &["rev-parse", "HEAD"]);
        let jobs_dir = dir.join("jobs");
        std::fs::create_dir_all(jobs_dir.join("repos")).unwrap();
        git(&dir, &["clone", "-q", "--bare", "work", "jobs/repos/proj.git"]);

        let paths = Paths { socket: jobs_dir.join(SOCKET_NAME), jobs_dir: jobs_dir.clone(), authorized_keys: None, node_files: None, ragon: None };
        let store = Store::new(&jobs_dir);
        let sandbox = if cfg!(target_os = "macos") { Sandbox::Seatbelt } else { Sandbox::None };
        let server = Arc::new(SocketServer::new(store.clone()));
        let wake = Arc::clone(&server.wake);
        let stop = Arc::new(AtomicBool::new(false));
        let sock_thread = {
            let (server, socket, stop) = (Arc::clone(&server), paths.socket.clone(), Arc::clone(&stop));
            std::thread::spawn(move || server.serve(&socket, &stop))
        };
        let runner_thread = {
            let (store, sandbox, stop) = (store.clone(), sandbox.clone(), Arc::clone(&stop));
            std::thread::spawn(move || {
                let spawner = InProcessSpawner {
                    store: store.clone(),
                    sandbox: sandbox.clone(),
                    permit: Arc::new(|| Permit::new(Some(Box::new(|| Ok(false))))),
                };
                let mut runner = Runner::new(store, spawner, vec!["ragon".into(), "server".into(), "job".into(), "exec".into()], sandbox);
                runner.run_with_wake(&stop, &wake);
            })
        };
        while !paths.socket.exists() {
            std::thread::sleep(Duration::from_millis(20));
        }

        let a = "20261125-1200-a01";
        let (code, out, err) = run(&submit_line(a, &commit, &["/bin/sh", "-c", "echo hello; cat README; exit 3"]), &paths);
        assert_eq!(code, 3, "{out}{err}");
        assert!(out.starts_with(&format!("🚀 Job {a} started on ")), "{out}");
        assert!(out.contains("(memory 256M, time 60, network on)."), "{out}");
        assert!(out.contains("hello\nfrom the repository\n"), "{out}");
        let (code, out, _) = run(&format!("job-logs {a} 6"), &paths);
        assert_eq!((code, out.as_str()), (3, "from the repository\n"));
        let (code, out, _) = run("job-list", &paths);
        assert_eq!(code, 0);
        let line = json::parse(out.trim()).unwrap();
        assert_eq!(line.get("id").and_then(Value::as_str), Some(a));
        assert_eq!(line.get("status").and_then(Value::as_str), Some("failed"));
        assert_eq!(line.get("exit_code").and_then(Value::as_u64), Some(3));
        assert_eq!(run(&format!("job-fetched {a}"), &paths).0, 0);
        assert_eq!(run(&format!("job-cancel {a}"), &paths), (1, "the job is not running\n".into(), String::new()));
        assert_eq!(run("job-logs 20261125-1200-fff", &paths).0, 2);
        // A job already given is refused, not run twice.
        let (code, _, err) = run(&submit_line(a, &commit, &["/usr/bin/true"]), &paths);
        assert_eq!(code, 2);
        assert!(err.contains("The node refused the job: job 20261125-1200-a01 exists already"), "{err}");

        // A job that writes a file commits it onto `job/<id>`.
        let c = "20261125-1200-a03";
        let (code, out, err) = run(&submit_line(c, &commit, &["/bin/sh", "-c", "printf 'committed' > RESULT"]), &paths);
        assert_eq!(code, 0, "{out}{err}");
        assert_eq!(git(&jobs_dir.join("repos/proj.git"), &["show", &format!("job/{c}:RESULT")]), "committed");

        // A long job is cancelled from a second connection while the first follows it.
        let b = "20261125-1200-a02";
        let following = {
            let (line, paths) = (submit_line(b, &commit, &["/bin/sh", "-c", "echo started; sleep 60"]), paths.clone());
            std::thread::spawn(move || run(&line, &paths))
        };
        while !std::fs::read_to_string(jobs_dir.join(b).join("output.log")).unwrap_or_default().contains("started") {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(run(&format!("job-cancel {b}"), &paths), (0, "cancelled\n".into(), String::new()));
        let (code, out, _) = following.join().unwrap();
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("started"));
        assert_eq!(run(&format!("job-fetched {b}"), &paths).0, 0);

        stop.store(true, Ordering::SeqCst);
        server.wake.notify();
        sock_thread.join().unwrap().unwrap();
        runner_thread.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Tracker #5255: the refusal names the three, and the other platforms' route table has them.
    #[test]
    fn a_primarys_status_start_and_stop_are_requests_a_mac_knows() {
        for op in ["status", "start", "stop"] {
            assert_ne!(parse_operation(op), Operation::Refused, "{op}");
            for more in [format!("{op} --name other"), format!("{op} x"), format!("{op};id")] {
                assert_eq!(parse_operation(&more), Operation::Refused, "{more}");
            }
        }
        assert_eq!(parse_operation("install"), Operation::Refused);
    }

    #[test]
    fn a_primarys_status_start_and_stop_are_answered_by_ragon_server() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (ragon, asked) = (dir.path().join("ragon"), dir.path().join("asked"));
        std::fs::write(&ragon, "#!/bin/sh\necho \"$*\" >> \"${0%/*}/asked\"\n[ \"$2\" != status ] || exit 3\n").unwrap();
        std::fs::set_permissions(&ragon, std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = Paths {
            jobs_dir: "/nonexistent".into(),
            socket: "/nonexistent/s".into(),
            authorized_keys: None,
            node_files: None,
            ragon: Some(ragon),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        // The code is the server's own: 3 is a node that is not healthy.
        for (op, code) in [("status", 3), ("start", 0), ("stop", 0)] {
            assert_eq!(serve(op, &[], &paths, false, &mut out, &mut err), code, "{op}");
        }
        assert!(err.is_empty(), "{}", String::from_utf8_lossy(&err));
        assert_eq!(std::fs::read_to_string(asked).unwrap(), "server status\nserver start\nserver stop\n");
    }

    #[test]
    fn other_operations_get_linuxs_refusal() {
        let paths = Paths { jobs_dir: "/nonexistent".into(), socket: "/nonexistent/s".into(), authorized_keys: None, node_files: None, ragon: None };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(serve("rm -rf /", &[], &paths, true, &mut out, &mut err), 2);
        assert!(String::from_utf8_lossy(&err).contains(REFUSAL));
        let mut err = Vec::new();
        assert_eq!(serve("job-out 20261125-1200-abc", &[], &paths, true, &mut out, &mut err), 2);
        assert!(String::from_utf8_lossy(&err).contains("does not serve `job-out` yet"));
    }
}
