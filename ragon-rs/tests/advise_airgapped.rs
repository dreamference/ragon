//! `ragon advise` at air gap `on` (tracker #3190): the launcher reads the level before it looks for
//! an advisor, and only the setup recorded on this box (the paired local node) is consulted, by a
//! question typed by hand and by a session's hook alike.
//!
//! This test executable is its own `ragon`: called with `--advise` it runs the launcher's
//! `ragon advise …` (`advise::run_cli`) in a disposable home. The advisor is a loopback listener
//! that counts the connections it is given; a setup that verifies and names it at another address
//! than the paired node's must receive none.

#[cfg(test)]
#[allow(unused_extern_crates)]
extern crate ragon_test_home_macros;

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[path = "support/own_main.rs"]
mod own_main;

const NOT_SEARCHED: &str = "airgapped is on: the local network was not searched for nodes";

/// A certificate that parses: what a consult needs before it opens an `https` connection at all.
/// It signs nothing and no key of it exists here.
const AUTHORITY: &str = "-----BEGIN CERTIFICATE-----
MIIBezCCASGgAwIBAgIULZ2zvhhFedo2Yw3TBN64tZO5P+owCgYIKoZIzj0EAwIw
EjEQMA4GA1UEAwwHZml4dHVyZTAgFw0yNjEyMjYwMzUwMDhaGA8yMTI2MTIwMjAz
NTAwOFowEjEQMA4GA1UEAwwHZml4dHVyZTBZMBMGByqGSM49AgEGCCqGSM49AwEH
A0IABDe5QxhHREhzIxg18xTj4kJqubzQkuG00vuLks/O8UAbU7YJF0mJLKUbCiAr
rr6pg5VOsUguuq6p9eJy1VqqcoqjUzBRMB0GA1UdDgQWBBR+OOVV4WJ1L+54hHA0
vyJ3A3y6XDAfBgNVHSMEGDAWgBR+OOVV4WJ1L+54hHA0vyJ3A3y6XDAPBgNVHRMB
Af8EBTADAQH/MAoGCCqGSM49BAMCA0gAMEUCIBCBiw+a/yT7PkCwplsLoWxtyt82
ObV+cvUJB8cq4GHcAiEAnRyDircXMVPHECfWRg7+qK1NFErVZV4xhJBxts+eH2U=
-----END CERTIFICATE-----
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--advise") {
        std::process::exit(ragon_launcher::advise::run_cli(&args[1..]));
    }
    let tests: &[(&str, fn())] = &[
        (
            "at air gap on ragon advise --status does not search the network for nodes",
            status_does_not_search,
        ),
        (
            "at air gap on a question with no setup on this box is refused",
            question_without_setup_is_refused,
        ),
        (
            "a question and a hook reach the advisor set up on this box",
            this_box_is_consulted,
        ),
        (
            "a setup that is not the paired node is sent nothing by a question or a hook",
            unpaired_setup_is_sent_nothing,
        ),
    ];
    own_main::run(tests);
}

/// A disposable home with its runtime and temporary folders.
struct Sandbox {
    root: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("ragon-advise-airgapped-")
            .tempdir()
            .unwrap();
        for dir in ["home", "run", "tmp"] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        Sandbox { root }
    }

    fn state(&self) -> PathBuf {
        self.root
            .path()
            .join("home/.local/share/dreamference/advisor")
    }

    fn run(&self, level: &str, args: &[&str], vars: &[(&str, &str)], input: &str) -> Output {
        let home = self.root.path().join("home");
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.env_clear().env("PATH", "/usr/bin:/bin");
        if let Some(value) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", value);
        }
        let mut child = command
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("CODEX_HOME", home.join(".ragon"))
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_RUNTIME_DIR", self.root.path().join("run"))
            .env("LOCALAPPDATA", self.root.path().join("run"))
            .env("TMPDIR", self.root.path().join("tmp"))
            .env("DREAMFERENCE_RAGON_AIRGAPPED", level)
            .envs(vars.iter().copied())
            .current_dir(self.root.path())
            .arg("--advise")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A question reads no input and may have ended already.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        child.wait_with_output().unwrap()
    }

    /// Records the advisor at `url` as `ragon-admin advisor setup` does, with a pairing binding that
    /// verifies, and gives the variables a session is handed for it.
    fn set_up(&self, url: &str, authority: Option<&str>) -> Vec<(&'static str, String)> {
        let state = self.state();
        std::fs::create_dir_all(&state).unwrap();
        let ca_file = authority.map_or_else(String::new, |pem| {
            let path = state.join("ca.crt");
            std::fs::write(&path, pem).unwrap();
            path.to_str().unwrap().to_string()
        });
        let (key, peers) = (b"fixture key".as_slice(), b"ssh-ed25519 fixture".as_slice());
        std::fs::write(state.join("link.key"), key).unwrap();
        std::fs::write(state.join("link.peers"), peers).unwrap();
        let ca_bytes = authority.map_or(&b""[..], str::as_bytes);
        let digest =
            ragon_advise::setup::binding_digest("peer", url, &ca_file, ca_bytes, key, peers);
        std::fs::write(state.join("link.bind"), &digest).unwrap();
        let text = format!(
            r#"{{"installed": true, "peer": "peer", "url": "{url}", "ca_file": "{}"}}"#,
            ca_file.replace('\\', "\\\\")
        );
        std::fs::write(state.join("state.json"), text).unwrap();
        let mut vars = vec![
            ("RAGON_ADVISOR_URL", url.to_string()),
            ("RAGON_ADVISOR_PAIR", digest),
        ];
        if !ca_file.is_empty() {
            vars.push(("RAGON_ADVISOR_CA", ca_file));
        }
        vars
    }

    /// The input Codex hands the hook after a command that has failed again and again.
    fn stuck(&self) -> String {
        let cwd = self.root.path();
        let mut lines = vec![record(
            r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"make the parser handle empty input"}]}"#,
        )];
        for n in 0..3 {
            lines.push(record(&format!(
                r#"{{"type":"function_call","name":"exec_command","call_id":"c{n}","arguments":"{{\"cmd\":\"pytest tests/test_parser.py\"}}"}}"#
            )));
            lines.push(record(&format!(
                r#"{{"type":"function_call_output","call_id":"c{n}","output":"Process exited with code 1\nOutput:\nFAILED tests/test_parser.py::test_empty"}}"#
            )));
            if n < 2 {
                lines.push(record(r#"{"type":"custom_tool_call","name":"apply_patch","call_id":"p","input":"*** Begin Patch\n*** Update File: src/parser.py\n*** End Patch"}"#));
            }
        }
        let rollout = cwd.join("rollout.jsonl");
        std::fs::write(&rollout, lines.join("\n")).unwrap();
        let path = |path: &Path| path.to_str().unwrap().replace('\\', "\\\\");
        format!(
            r#"{{"session_id":"s1","transcript_path":"{}","cwd":"{}","stop_hook_active":false,"tool_use_id":"c2"}}"#,
            path(&rollout),
            path(cwd)
        )
    }
}

fn record(payload: &str) -> String {
    format!(r#"{{"type":"response_item","payload":{payload}}}"#)
}

/// A listener that closes each connection at once and counts it.
fn advisor() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            counted.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    (port, count)
}

/// Lets the listener's thread count what was connected before the process ended.
fn received(count: &AtomicUsize) -> usize {
    std::thread::sleep(std::time::Duration::from_millis(200));
    count.load(Ordering::SeqCst)
}

fn borrowed<'a>(vars: &'a [(&'static str, String)]) -> Vec<(&'a str, &'a str)> {
    vars.iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect()
}

fn status_does_not_search() {
    let b = Sandbox::new();
    let out = b.run("on", &["--status"], &[], "");
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(said.lines().last() == Some(NOT_SEARCHED), "{said}");
    assert!(said.contains("advisor node: none"), "{said}");
}

fn question_without_setup_is_refused() {
    let b = Sandbox::new();
    let out = b.run("on", &["What changed?"], &[], "");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).trim().is_empty(),
        "nothing was answered: {out:?}"
    );
}

/// The control: the same question and hook, with the setup on this box, do reach the listener.
fn this_box_is_consulted() {
    for level in ["off", "on"] {
        let (port, count) = advisor();
        let b = Sandbox::new();
        let vars = b.set_up(&format!("http://127.0.0.1:{port}"), None);
        let out = b.run(level, &["What changed?"], &[], "");
        let asked = received(&count);
        assert!(
            asked > 0,
            "the question at {level} reached nothing: {out:?}"
        );
        let out = b.run(
            level,
            &["--hook", "PostToolUse"],
            &borrowed(&vars),
            &b.stuck(),
        );
        assert!(
            received(&count) > asked,
            "the hook at {level} reached nothing: {out:?}"
        );
    }
}

/// The setup verifies, and its address is not this box's loopback nor a paired node that resolves
/// now: `0.0.0.0` reaches the listener on Linux and macOS without being either.
fn unpaired_setup_is_sent_nothing() {
    let (port, count) = advisor();
    if cfg!(unix) {
        drop(TcpStream::connect(("0.0.0.0", port)).expect("the address reaches the listener"));
        assert_eq!(received(&count), 1);
    }
    let before = received(&count);
    for level in ["off", "on"] {
        let b = Sandbox::new();
        let vars = b.set_up(&format!("https://0.0.0.0:{port}"), Some(AUTHORITY));
        let out = b.run(level, &["What changed?"], &[], "");
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert_eq!(
            received(&count),
            before,
            "the question at {level} was sent: {out:?}"
        );
        let out = b.run(
            level,
            &["--hook", "PostToolUse"],
            &borrowed(&vars),
            &b.stuck(),
        );
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert_eq!(
            received(&count),
            before,
            "the hook at {level} was sent: {out:?}"
        );
    }
}
