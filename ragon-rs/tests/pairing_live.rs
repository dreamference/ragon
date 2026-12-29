//! `ragon login`, `ragon pair <kind>` and `ragon sessions` against the real Python accounts
//! service on loopback (not a stub), with the bridge redeeming through `ragon_chat::bindings`.
//! A drift of a JSON key, a status code or a `chat_kind` name between the launcher, the chat
//! crate and `AccountsOauth` fails here.
//!
//! The service's Python package comes from `RAGON_SOURCE_CHECKOUT` (the directory holding
//! `dreamference/`) when set, else from the Python's own site-packages (`pip install -e .`).
//! The Python is `RAGON_TEST_PYTHON` or `python3`; it needs the package's dependencies.
//! The Python service speaks plain HTTP only, so TLS stands in front of it, as the gate does on a node.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

#[cfg(test)]
#[path = "support/tls_gate.rs"]
#[allow(dead_code)]
mod tls_gate;

use std::io::BufRead;
use std::io::BufReader;
use std::io::Cursor;
use std::net::Ipv4Addr;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;

use ragon_chat::bindings::Bindings;
use ragon_chat::bindings::KINDS;
use ragon_chat::bindings::Refused;
use ragon_chat::store::WechatConfig;
use ragon_chat::store::WecomConfig;
use ragon_launcher::auth::commands;
use ragon_launcher::auth::commands::Io;
use serde_json::Value;

struct Host {
    child: Child,
    gate: String,
    ca_pem: String,
    service_key: String,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The interpreter that runs the accounts host: `RAGON_TEST_PYTHON`, else the one of an activated
/// virtual environment (a Windows venv has `Scripts\python.exe` and no `python3`), else `python3`
/// (`python` on Windows, where the Store's `python3` stub is no interpreter).
fn interpreter(named: Option<String>, venv: Option<PathBuf>, windows: bool) -> String {
    if let Some(named) = named.filter(|name| !name.is_empty()) {
        return named;
    }
    if let Some(venv) = venv {
        let own = if windows { venv.join("Scripts").join("python.exe") } else { venv.join("bin").join("python3") };
        if own.is_file() {
            return own.to_string_lossy().into_owned();
        }
    }
    if windows { "python" } else { "python3" }.into()
}

#[test]
fn the_accounts_host_finds_its_python_without_a_name_given() {
    let venv = std::env::temp_dir().join(format!("pairing-live-venv-{}", std::process::id()));
    std::fs::create_dir_all(venv.join("Scripts")).unwrap();
    std::fs::create_dir_all(venv.join("bin")).unwrap();
    std::fs::write(venv.join("Scripts").join("python.exe"), "").unwrap();
    std::fs::write(venv.join("bin").join("python3"), "").unwrap();
    let on = |named: Option<&str>, venv: Option<&Path>, windows| interpreter(named.map(String::from), venv.map(Path::to_path_buf), windows);
    assert_eq!(on(Some("mine"), Some(&venv), true), "mine");
    assert_eq!(on(None, Some(&venv), true), venv.join("Scripts").join("python.exe").to_string_lossy());
    assert_eq!(on(None, Some(&venv), false), venv.join("bin").join("python3").to_string_lossy());
    assert_eq!(on(None, None, true), "python");
    assert_eq!(on(Some(""), None, false), "python3");
    assert_eq!(on(None, Some(&venv.join("nothing")), true), "python");
    let _ = std::fs::remove_dir_all(&venv);
}

fn start(state: &Path) -> Host {
    let python = interpreter(
        std::env::var("RAGON_TEST_PYTHON").ok(),
        std::env::var_os("VIRTUAL_ENV").map(PathBuf::from),
        cfg!(windows),
    );
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/accounts_host.py");
    let mut command = Command::new(&python);
    command.arg(fixture).arg(state).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(dir) = std::env::var_os("RAGON_SOURCE_CHECKOUT") {
        command.env("PYTHONPATH", dir);
    }
    let mut child = command.spawn().unwrap_or_else(|e| panic!("cannot run {python}: {e}"));
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    if line.trim().is_empty() {
        let _ = child.kill();
        let output = child.wait_with_output().unwrap();
        panic!(
            "the accounts host did not start with {python} (set RAGON_TEST_PYTHON to a Python with the dreamference package and its dependencies, and RAGON_SOURCE_CHECKOUT if it is not installed): {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let hello: Value = serde_json::from_str(line.trim()).unwrap_or_else(|_| panic!("accounts host said {line:?}"));
    let info = serde_json::json!({"node_id": "node-1", "primary_id": "node-1", "name": "box", "accounts": true, "follows": null});
    let front = tls_gate::TlsGate::with_info(&format!("http://{}:{}", Ipv4Addr::LOCALHOST, hello["port"]), Some(info.to_string()));
    Host {
        child,
        gate: front.gate,
        ca_pem: front.ca_pem,
        service_key: hello["service_key"].as_str().unwrap().into(),
    }
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn run(which: &str, args: &[&str], host: &Host, home: &Path, stdin: &str) -> (i32, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let mut input = Cursor::new(stdin.as_bytes().to_vec());
    let mut out = Vec::new();
    let outcome = {
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        commands::run(which, &args, &host.gate, home, &mut io).await.unwrap()
    };
    (outcome.code, String::from_utf8(out).unwrap())
}

async fn pair_code(kind: &str, host: &Host, home: &Path, profile: &Path) -> String {
    let args = vec![kind.to_string()];
    let mut input = Cursor::new(Vec::new());
    let mut out = Vec::new();
    let outcome = {
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        commands::run_pair_for_platform(&args, &host.gate, home, Some(profile), &mut io, true).await.unwrap()
    };
    let out = String::from_utf8(out).unwrap();
    assert_eq!(outcome.code, 0, "{kind}: {out}");
    let prefix = format!("Pairing code for {kind}: ");
    let rest = out.split(&prefix).nth(1).unwrap_or_else(|| panic!("{kind}: no code line in {out}"));
    rest.split_whitespace().next().unwrap().to_string()
}

fn session_ids(out: &str) -> Vec<(u64, bool)> {
    out.lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("session ")?;
            let id = rest.split_whitespace().next()?.parse().ok()?;
            Some((id, line.contains("(this session)")))
        })
        .collect()
}

#[test]
async fn login_pair_every_kind_and_sessions_work_against_the_real_accounts_service() {
    // The environment's key would override the service-key file the bridge reads.
    // SAFETY: this binary has one test, so nothing else reads the environment meanwhile.
    unsafe { std::env::remove_var("RAGON_API_KEY") };
    let tmp = std::env::temp_dir().join(format!("ragon-pairing-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let _cleanup = TempDir(tmp.clone());
    let host = start(&tmp.join("state"));
    // SAFETY: as above.
    unsafe { std::env::set_var("RAGON_CLUSTER_FINGERPRINT", ragon_launcher::auth::pin::fingerprint(&host.ca_pem)) };
    let (home, other, profile) = (tmp.join("apps/codex"), tmp.join("apps/other"), tmp.join("profile"));
    for dir in [&home, &other, &profile.join(".config/dreamference")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(profile.join(".config/dreamference/service-key"), format!("{}\n", host.service_key)).unwrap();

    let (code, out) = run("login", &["--username", "alice", "--password-stdin"], &host, &home, "pw-alice-1\n").await;
    assert_eq!(code, 0, "{out}");

    let chat_dir = home.join("chat");
    // WeCom is behind `messenger_groups` (read by the launcher from the profile and by the accounts
    // service from its HOME), and WeCom and WeChat bridges redeem only while their setup is current.
    let service_home = PathBuf::from(std::env::var_os("HOME").unwrap());
    for dir in [&service_home, &profile] {
        std::fs::create_dir_all(dir.join(".config/dreamference")).unwrap();
        std::fs::write(dir.join(".config/dreamference/config.toml"), "[features]\nmessenger_groups = true\n").unwrap();
    }
    std::fs::create_dir_all(&chat_dir).unwrap();
    let wecom = WecomConfig { bot_id: "fixture-bot".into(), secret: "fixture-secret".into(), consented: 1, ..WecomConfig::default() };
    wecom.save(&chat_dir).unwrap();
    let wechat = WechatConfig {
        bot_token: "fixture-token".into(),
        ilink_bot_id: "fixture-bot".into(),
        baseurl: "https://ilinkai.weixin.qq.com".into(),
        binder: "id-wechat".into(),
        consented: 1,
        users: Vec::new(),
    };
    wechat.save(&chat_dir).unwrap();
    for kind in KINDS {
        let code = pair_code(kind, &host, &home, &profile).await;
        assert_eq!(code.len(), 6, "{kind}: {code}");
        if kind == "kakao" {
            // A Kakao bridge redeems with its own setup file, which this node does not have.
            continue;
        }
        let identity = format!("id-{kind}");
        let chat = format!("{kind}:{identity}");
        let (redeemed, line) =
            ragon_chat::bindings::pair(&chat_dir, &profile, kind, &code, &identity, &chat).await.unwrap_or_else(|e| panic!("{kind}: {e:?}"));
        assert_eq!(redeemed.username, "alice", "{kind}");
        assert!(line.starts_with("Paired to alice on "), "{kind}: {line}");
        let bound = Bindings::load(&chat_dir).for_chat(&chat).unwrap().key.clone();
        let me: Value = reqwest::Client::builder()
            .add_root_certificate(reqwest::Certificate::from_pem(host.ca_pem.as_bytes()).unwrap())
            .build()
            .unwrap()
            .get(format!("{}/ragon/v1/users/me", host.gate))
            .bearer_auth(&bound)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(me["username"], "alice", "{kind}: {me}");
        // A spent code, and a code minted for another kind, are refused.
        let again = ragon_chat::bindings::pair(&chat_dir, &profile, kind, &code, &identity, &chat).await.unwrap_err();
        assert_eq!(again, Refused::Invalid, "{kind} reuse");
    }
    let tg = pair_code("telegram", &host, &home, &profile).await;
    let wrong = ragon_chat::bindings::pair(&chat_dir, &profile, "discord", &tg, "x", "discord:x").await.unwrap_err();
    assert_eq!(wrong, Refused::Invalid);

    // Two real sessions: revoking the other one by id leaves this one and signs the other out.
    let (code, out) = run("login", &["--username", "alice", "--password-stdin"], &host, &other, "pw-alice-1\n").await;
    assert_eq!(code, 0, "{out}");
    let (code, listing) = run("sessions", &[], &host, &home, "").await;
    assert_eq!(code, 0, "{listing}");
    let ids = session_ids(&listing);
    assert!(ids.len() >= 2 && ids.iter().filter(|(_, current)| *current).count() == 1, "{listing}");
    let other_id = ids.iter().find(|(_, current)| !current).unwrap().0.to_string();
    let (code, out) = run("sessions", &["--revoke", &other_id], &host, &home, "").await;
    assert_eq!(code, 0, "{out}");
    let (_, after) = run("sessions", &[], &host, &home, "").await;
    assert!(!session_ids(&after).iter().any(|(id, _)| id.to_string() == other_id), "{after}");
    assert!(session_ids(&after).iter().any(|(_, current)| *current), "{after}");
    let (code, out) = run("sessions", &[], &host, &other, "").await;
    assert_ne!(code, 0, "the revoked session still lists: {out}");
}
