//! The launcher's start by a node's own two addresses once accounts are on (the sign-in area).
//!
//! 0.9.9's readiness wait asked the node's secure address with a client that trusted no node CA, so
//! a node's own certificate left `ragon` waiting; the pin was read afterwards. These tests serve a
//! plain local address and a secure one with a self-made certificate, both on ports the test picks,
//! from the test's own temp folder. The secure server is the system's `openssl s_server`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use super::auth::pin;
use super::wait_for_model_within;

const MODELS: &str = r#"{"object":"list","data":[{"id":"t-model","object":"model","owned_by":"t-owner","max_model_len":4096}]}"#;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-signin-area-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A port for a server the test starts, one that no test beside this one can get: it stays taken,
/// until the test's thread ends, by one end of a connection whose listener is closed. The server
/// can still listen there.
fn free_port() -> u16 {
    thread_local! {
        static HELD: std::cell::RefCell<Vec<(TcpStream, TcpStream)>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // Windows lets nobody listen on a port that is still in use: there it is only given back.
    if cfg!(windows) {
        return port;
    }
    let near = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let far = listener.accept().unwrap().0;
    HELD.with_borrow_mut(|held| held.push((near, far)));
    port
}

/// A plain http model list on a local port; returns its address.
fn plain_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{MODELS}", MODELS.len());
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    format!("http://localhost:{port}")
}

/// Runs `name` again in a child process with `HOME` at a fresh folder for `tag` and an empty
/// system trust store. In the child it returns that folder; in the parent it waits for the child
/// and returns `None`. The node CA a process trusts (`proxy::trust_node_ca`) is set once per
/// process, so each test that sets it runs alone.
fn in_child(name: &str, tag: &str) -> Option<PathBuf> {
    if std::env::var_os("RAGON_SIGNIN_AREA_CHILD").is_some() {
        return Some(PathBuf::from(std::env::var_os("HOME").unwrap()));
    }
    let home = scratch(tag);
    let store = home.join("empty-store");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join("none.pem"), "").unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("signin_area_tests::{name}"), "--nocapture", "--test-threads=1"])
        .env("RAGON_SIGNIN_AREA_CHILD", "1")
        .env("HOME", &home)
        // Windows reads the home from USERPROFILE and keeps the node marker under ProgramData.
        .env("USERPROFILE", &home)
        .env("ProgramData", home.join("ProgramData"))
        .env("SSL_CERT_FILE", store.join("none.pem"))
        .env("SSL_CERT_DIR", &store)
        .env_remove("CODEX_CA_CERTIFICATE")
        .status()
        .unwrap();
    assert!(status.success(), "{name} failed in its child process");
    None
}

/// The secure server's process, ended with the test, also with one that fails.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn openssl(dir: &Path, args: &[&str]) -> bool {
    Command::new("openssl").args(args).current_dir(dir).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|done| done.success())
}

/// A node's gate on `https://localhost:<port>` as the node makes it: its own CA and a server
/// certificate for `localhost` signed by it, with the `serverAuth` usage the node's gate sets
/// (model_gate_tls.py): macOS's verifier refuses a TLS server certificate without it. It serves the model list, the node's info (id
/// `node_id`) and its CA. A second call with the same `dir` is the node after its authority renewed
/// its certificate. Returns the server, the address and the CA's path; `None` without openssl.
fn secure_server(dir: &Path, node_id: &str) -> Option<(Server, String, PathBuf)> {
    secure_server_named(dir, node_id, "DNS:localhost")
}

/// [`secure_server`] with the server certificate's names `san` (`DNS:localhost,DNS:<overlay name>`).
fn secure_server_named(dir: &Path, node_id: &str, san: &str) -> Option<(Server, String, PathBuf)> {
    // The CA's extensions come from a config of its own: `-addext` puts a second basicConstraints
    // beside the one of the system's openssl.cnf on OpenSSL 1.1.1 (GitHub's macOS 15), and every
    // verifier refuses such a CA. SHA-256 is named because the LibreSSL of older Macs signs with
    // SHA-1 by itself, which macOS refuses.
    std::fs::write(dir.join("ca.cnf"), "[req]\ndistinguished_name=name\nx509_extensions=ca\n[name]\n[ca]\nbasicConstraints=critical,CA:TRUE\nsubjectKeyIdentifier=hash\n").ok()?;
    let made = (dir.join("ca.key").exists() || openssl(dir, &["req", "-x509", "-sha256", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=Test node CA", "-keyout", "ca.key", "-out", "ca.pem", "-config", "ca.cnf"]))
        && openssl(dir, &["req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=localhost", "-keyout", "key.pem", "-out", "gate.csr"])
        && std::fs::write(dir.join("extensions"), format!("subjectAltName={san}\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n")).is_ok()
        && openssl(dir, &["x509", "-req", "-sha256", "-in", "gate.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "2", "-extfile", "extensions", "-out", "cert.pem"]);
    if !made {
        return None;
    }
    let root = dir.join("www");
    std::fs::create_dir_all(root.join("v1")).ok()?;
    std::fs::create_dir_all(root.join("ragon").join("v1")).ok()?;
    std::fs::write(root.join("v1").join("models"), MODELS).ok()?;
    std::fs::write(root.join("ragon").join("v1").join("info"), format!(r#"{{"node_id":"{node_id}","accounts":true}}"#)).ok()?;
    std::fs::copy(dir.join("ca.pem"), root.join("ragon").join("v1").join("ca.pem")).ok()?;
    let port = free_port();
    let child = Command::new("openssl")
        .args(["s_server", "-WWW", "-quiet", "-accept"])
        .arg(port.to_string())
        .arg("-cert")
        .arg(dir.join("cert.pem"))
        .arg("-key")
        .arg(dir.join("key.pem"))
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(Server)
        .ok()?;
    for _ in 0..50 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Some((child, format!("https://localhost:{port}"), dir.join("ca.pem")));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

/// #2034: with accounts off the gate has no setup page, so the primary's own info says whether
/// it is this machine: the desktop's welcome page then says "Everything runs on this machine".
#[test]
async fn a_machine_without_accounts_that_is_its_own_primary_says_local() {
    use super::auth::commands::status_json;
    use super::auth::strings::Lang;
    let Some(dir) = in_child("a_machine_without_accounts_that_is_its_own_primary_says_local", "own-primary") else {
        return;
    };
    let codex_home = dir.join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    let Some((_server, host, _)) = secure_server(&dir, "t-node") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let info = dir.join("www").join("ragon").join("v1").join("info");
    std::fs::write(&info, r#"{"node_id":"t-node","accounts":false}"#).unwrap();
    let marker = ragon_node_locator::node_id_file().unwrap();
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    // A client has no id of its own.
    let doc = status_json(&host, &codex_home, Lang::En).await;
    assert!(doc["reachable"] == true && doc["local"] == false, "{doc}");
    // Another node's primary.
    std::fs::write(&marker, "t-other\n").unwrap();
    assert_eq!(status_json(&host, &codex_home, Lang::En).await["local"], false);
    // This machine's own.
    std::fs::write(&marker, "t-node\n").unwrap();
    let doc = status_json(&host, &codex_home, Lang::En).await;
    assert!(doc["accounts"] == false && doc["local"] == true, "{doc}");
    // Its own gate, but it follows another primary: the model is not said to run here.
    std::fs::write(&info, r#"{"node_id":"t-node","accounts":false,"follows":"t-primary"}"#).unwrap();
    assert_eq!(status_json(&host, &codex_home, Lang::En).await["local"], false);
}

#[test]
async fn the_wait_ends_at_once_on_the_plain_local_address() {
    let host = plain_server();
    let (model, _) = wait_for_model_within(&host, Duration::from_secs(5), Duration::from_millis(100), &|| false).await.unwrap();
    assert_eq!(model.id, "t-model");
}

#[test]
async fn the_wait_by_the_secure_name_needs_the_nodes_ca_and_gives_up_in_time_without_it() {
    let Some(dir) = in_child("the_wait_by_the_secure_name_needs_the_nodes_ca_and_gives_up_in_time_without_it", "secure") else {
        return;
    };
    let Some((_server, host, ca)) = secure_server(&dir, "t-node") else {
        eprintln!("no openssl on this machine: the secure half is not run");
        return;
    };
    // The node's own certificate is not trusted until the launcher has pinned it: the wait must
    // end by its limit, never hang, and say so.
    let started = std::time::Instant::now();
    let refused = wait_for_model_within(&host, Duration::from_secs(2), Duration::from_millis(200), &|| false).await;
    assert!(refused.is_err());
    assert!(started.elapsed() < Duration::from_secs(10), "the wait outlived its limit");
    // The pinned CA, trusted by the process's direct clients, makes the same address answer.
    crate::proxy::trust_node_ca(&std::fs::read(&ca).unwrap(), None, &host);
    let (model, _) = wait_for_model_within(&host, Duration::from_secs(5), Duration::from_millis(100), &|| false).await.unwrap();
    assert_eq!(model.id, "t-model");
}

/// The launcher's start on an HTTPS host (prepare_args): `auth::trust_pinned_ca`, then the wait.
/// A gate met for the first time is pinned there, silently (FRONTDOOR R13), so the wait at a typed
/// `https://` name ends; the next start trusts the pin from the first request and hands it to
/// Codex. In 0.9.9 the pin was read only after the wait (`auth::start`).
#[test]
async fn the_start_trusts_the_pinned_ca_before_the_readiness_wait() {
    let Some(dir) = in_child("the_start_trusts_the_pinned_ca_before_the_readiness_wait", "pinned") else {
        return;
    };
    let Some((_server, host, ca)) = secure_server(&dir, "t-node") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let codex_home = dir.join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    assert!(std::env::var_os(super::auth::CA_ENV).is_none());
    assert!(wait_for_model_within(&host, Duration::from_secs(1), Duration::from_millis(200), &|| false).await.is_err());
    let pinned = pin::path(&codex_home, "t-node");
    assert_eq!(super::auth::trust_pinned_ca(&host, &codex_home).await.unwrap(), Some(pinned.clone()));
    // The pin has the lines of a PEM file; openssl on Windows ends its lines with CR LF.
    assert_eq!(std::fs::read_to_string(&pinned).unwrap(), std::fs::read_to_string(&ca).unwrap().replace("\r\n", "\n"));
    assert_eq!(super::auth::trust_pinned_ca(&host, &codex_home).await.unwrap(), Some(pinned.clone()));
    assert_eq!(std::env::var_os(super::auth::CA_ENV), Some(pinned.into_os_string()));
    let (model, _) = wait_for_model_within(&host, Duration::from_secs(5), Duration::from_millis(100), &|| false).await.unwrap();
    assert_eq!(model.id, "t-model");
}

/// `prepare_args` of `ragon exec-server --remote <remote> <extra>` as the installed command line gives it.
async fn prepare_exec_server_with(remote: &str, extra: &[&str]) -> anyhow::Result<Vec<std::ffi::OsString>> {
    let command = clap::Command::new("ragon").subcommand(
        clap::Command::new("exec-server")
            .arg(clap::Arg::new("remote").long("remote").num_args(1))
            .arg(clap::Arg::new("aws-sigv4").long("aws-sigv4").num_args(0)),
    );
    let mut line = vec!["ragon", "exec-server", "--remote", remote];
    line.extend_from_slice(extra);
    super::prepare_args(&command, line.iter().map(std::ffi::OsString::from).collect()).await
}

async fn prepare_exec_server(remote: &str) -> anyhow::Result<Vec<std::ffi::OsString>> {
    prepare_exec_server_with(remote, &[]).await
}

/// The environment of a machine that has no model node of its own: nothing configured, nothing
/// remembered, nothing listening (#2681: the first test of #2419 hid the fault by setting a host).
fn bare_machine(dir: &Path) -> PathBuf {
    let codex_home = dir.join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    // SAFETY: the test runs alone in its own child process, on a single-threaded runtime.
    unsafe {
        std::env::set_var("CODEX_HOME", &codex_home);
        for name in ["DREAMFERENCE_VLLM_HOST", "CODEX_API_KEY", "CODEX_ACCESS_TOKEN", super::auth::CA_ENV] {
            std::env::remove_var(name);
        }
    }
    codex_home
}

/// The pairing of an earlier start: the primary `id` met at the name `label`, its CA pinned.
fn pair_with(codex_home: &Path, label: &str, id: &str, ca: &Path) -> PathBuf {
    pin::meet(codex_home, label, id, &std::fs::read_to_string(ca).unwrap().replace("\r\n", "\n")).unwrap();
    pin::path(codex_home, id)
}

fn ca_env() -> Option<std::ffi::OsString> {
    std::env::var_os(super::auth::CA_ENV)
}

fn set_env(name: &str, value: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: the test runs alone in its own child process, on a single-threaded runtime.
    unsafe { std::env::set_var(name, value) }
}

/// Bug #2419 and #2681: `ragon exec-server --remote` is a command without a model; it trusts the
/// authority this computer pinned for the address given with `--remote`, needs no model node on this
/// machine and never switches the check off.
#[test]
async fn exec_server_remote_trusts_the_primarys_own_ca_like_cloud_and_apply() {
    let Some(dir) = in_child("exec_server_remote_trusts_the_primarys_own_ca_like_cloud_and_apply", "execsrv") else {
        return;
    };
    let Some((_server, host, ca)) = secure_server(&dir, "t-primary") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let codex_home = bare_machine(&dir);
    let pinned = pair_with(&codex_home, "localhost", "t-primary", &ca);
    prepare_exec_server(&host).await.unwrap();
    assert_eq!(ca_env(), Some(pinned.into_os_string()));
}

/// Bug #2681: a node found some other way (here a configured host that is another one) is never the
/// one whose authority exec-server trusts: the address given with `--remote` is.
#[test]
async fn exec_server_remote_ignores_a_model_node_found_another_way() {
    let Some(dir) = in_child("exec_server_remote_ignores_a_model_node_found_another_way", "execdecoy") else {
        return;
    };
    let Some((_server, host, ca)) = secure_server(&dir, "t-primary") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let codex_home = bare_machine(&dir);
    let pinned = pair_with(&codex_home, "localhost", "t-primary", &ca);
    set_env("DREAMFERENCE_VLLM_HOST", "http://127.0.0.1:9");
    prepare_exec_server(&host).await.unwrap();
    assert_eq!(ca_env(), Some(pinned.into_os_string()));
}

/// Bug #2681: an empty `--remote=` is an error, not a start with a discovered node.
#[test]
async fn exec_server_with_an_empty_remote_is_an_error() {
    let Some(dir) = in_child("exec_server_with_an_empty_remote_is_an_error", "execempty") else {
        return;
    };
    let _ = bare_machine(&dir);
    let error = prepare_exec_server("").await.unwrap_err().to_string();
    assert!(error.contains("--remote"), "{error}");
}

/// Bug #2681: a `CODEX_CA_CERTIFICATE` the caller set is kept.
#[test]
async fn exec_server_remote_keeps_a_ca_the_caller_set() {
    let Some(dir) = in_child("exec_server_remote_keeps_a_ca_the_caller_set", "execkeep") else {
        return;
    };
    let Some((_server, host, ca)) = secure_server(&dir, "t-primary") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let codex_home = bare_machine(&dir);
    pair_with(&codex_home, "localhost", "t-primary", &ca);
    set_env(super::auth::CA_ENV, &ca);
    prepare_exec_server(&host).await.unwrap();
    assert_eq!(ca_env(), Some(ca.into_os_string()));
}

/// Bug #2685: with the primary away, exec-server still starts (its own loop retries the
/// registration), with the CA already pinned for that address; nothing asks the primary.
#[test]
async fn exec_server_remote_with_the_primary_away_uses_the_pinned_ca() {
    let Some(dir) = in_child("exec_server_remote_with_the_primary_away_uses_the_pinned_ca", "execaway") else {
        return;
    };
    let Some((server, host, ca)) = secure_server(&dir, "t-primary") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let codex_home = bare_machine(&dir);
    let pinned = pair_with(&codex_home, "localhost", "t-primary", &ca);
    drop(server);
    prepare_exec_server(&host).await.unwrap();
    assert_eq!(ca_env(), Some(pinned.into_os_string()));
}

/// Bug #2685, with the VPN up: a powered-off primary's name has no address (`Unresolved`), and its
/// pin is still used.
#[test]
async fn exec_server_remote_with_an_unresolved_name_uses_the_pinned_ca() {
    let Some(dir) = in_child("exec_server_remote_with_an_unresolved_name_uses_the_pinned_ca", "execunres") else {
        return;
    };
    let Some((_server, _host, ca)) = secure_server(&dir, "t-primary") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let codex_home = bare_machine(&dir);
    let pinned = pair_with(&codex_home, "away.lan.invalid", "t-primary", &ca);
    super::destination::fake_vpn_nothing_resolves("vpn.invalid", std::net::Ipv4Addr::new(100, 64, 0, 1).into());
    prepare_exec_server("https://away.lan.invalid:8000").await.unwrap();
    assert_eq!(ca_env(), Some(pinned.into_os_string()));
}

/// Bug #2761: a primary met for the first time is never pinned by exec-server: with its own CA it is
/// refused where the saved sign-in would go to it, and with a key given by the caller it starts
/// with no CA and nothing written.
#[test]
async fn exec_server_remote_never_pins_a_host_at_first_use() {
    let Some(dir) = in_child("exec_server_remote_never_pins_a_host_at_first_use", "execfirst") else {
        return;
    };
    let Some((_server, host, _ca)) = secure_server(&dir, "t-primary") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let codex_home = bare_machine(&dir);
    assert!(prepare_exec_server(&host).await.is_err(), "the saved sign-in goes to no unpaired host");
    assert!(!pin::path(&codex_home, "t-primary").exists());
    assert!(ca_env().is_none());
    set_env("CODEX_API_KEY", "key");
    prepare_exec_server(&host).await.unwrap();
    assert!(!pin::path(&codex_home, "t-primary").exists(), "no pin at first use");
    assert!(ca_env().is_none());
}

/// Bug #2761, scheme: the saved sign-in is never sent over plain HTTP to a host that is not this
/// machine; a loopback address and a key or SigV4 of the caller are not the saved sign-in.
#[test]
async fn exec_server_remote_sends_the_saved_sign_in_only_over_https_or_loopback() {
    let Some(dir) = in_child("exec_server_remote_sends_the_saved_sign_in_only_over_https_or_loopback", "execscheme") else {
        return;
    };
    let _ = bare_machine(&dir);
    assert!(prepare_exec_server("http://192.0.2.7:8000").await.is_err());
    assert!(prepare_exec_server("https://registry.example:8000").await.is_err(), "no pin for the host");
    prepare_exec_server("http://127.0.0.1:8000").await.unwrap();
    prepare_exec_server_with("http://192.0.2.7:8000", &["--aws-sigv4"]).await.unwrap();
    set_env("CODEX_API_KEY", "key");
    prepare_exec_server("http://192.0.2.7:8000").await.unwrap();
}

/// Bug #2761, account: with two primaries signed in, the one whose address is given is the active
/// entry, so the other's credential is never sent to it.
#[test]
async fn exec_server_remote_uses_the_saved_sign_in_of_the_primary_it_is_given() {
    let Some(dir) = in_child("exec_server_remote_uses_the_saved_sign_in_of_the_primary_it_is_given", "execscope") else {
        return;
    };
    let Some((_server, host, ca)) = secure_server(&dir, "t-b") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let codex_home = bare_machine(&dir);
    pair_with(&codex_home, "localhost", "t-b", &ca);
    std::fs::write(codex_home.join("auth.json"), r#"{"version":2,"active":"t-a","entries":{"t-a":{},"t-b":{}}}"#).unwrap();
    prepare_exec_server(&host).await.unwrap();
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(codex_home.join("auth.json")).unwrap()).unwrap();
    assert_eq!(saved["active"], "t-b");
}

/// Bug #2762: a destination on the VPN is used only after the launcher proved the node under its
/// pin, which exec-server does not do: the saved sign-in is refused there, with the line that says so.
#[test]
async fn exec_server_remote_refuses_the_saved_sign_in_at_an_unproven_vpn_destination() {
    let Some(dir) = in_child("exec_server_remote_refuses_the_saved_sign_in_at_an_unproven_vpn_destination", "execvpn") else {
        return;
    };
    let Some((_server, _host, ca)) = secure_server(&dir, "t-primary") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let codex_home = bare_machine(&dir);
    pair_with(&codex_home, "node.vpn.invalid", "t-primary", &ca);
    super::destination::fake_vpn("vpn.invalid", std::net::Ipv4Addr::new(100, 64, 0, 1).into());
    let error = prepare_exec_server("https://node.vpn.invalid:8000").await.unwrap_err().to_string();
    assert!(error.contains(super::auth::NO_PIN_OVERLAY), "{error}");
    assert!(ca_env().is_none());
    let error = prepare_exec_server("https://ragon-0123456789ab.example.invalid:8000").await.unwrap_err().to_string();
    assert!(error.contains(super::auth::NO_PIN_OVERLAY), "{error}");
}

/// Bug #2762: a paired primary with a valid pin is reached over the VPN: the launcher proves the node
/// under its pin (the name bound to the addresses the proof used, the pin the only root), makes its
/// entry the active one and hands Codex the pin.
#[test]
async fn exec_server_remote_reaches_a_paired_primary_over_the_vpn_after_the_proof() {
    let Some(dir) = in_child("exec_server_remote_reaches_a_paired_primary_over_the_vpn_after_the_proof", "execproof") else {
        return;
    };
    const NAME: &str = "ragon-0123456789ab.netbird.selfhosted";
    let Some((_server, host, ca)) = secure_server_named(&dir, "t-primary", &format!("DNS:localhost,DNS:{NAME}")) else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let port: u16 = host.rsplit(':').next().unwrap().parse().unwrap();
    let codex_home = bare_machine(&dir);
    let pinned = pair_with(&codex_home, NAME, "t-primary", &ca);
    std::fs::write(codex_home.join("auth.json"), r#"{"version":2,"active":"t-a","entries":{"t-a":{},"t-primary":{}}}"#).unwrap();
    let remembered = ragon_node_locator::Node { node: "t-primary".into(), name: "primary".into(), remote: NAME.into(), address: NAME.into(), model_port: port, ..Default::default() };
    std::fs::write(codex_home.join(ragon_node_locator::NODE_FILE), remembered.render()).unwrap();
    let here = |_: &str, port: u16| vec![std::net::SocketAddr::from(([127, 0, 0, 1], port))];
    super::destination::fake_vpn_nothing_resolves("netbird.selfhosted", std::net::Ipv4Addr::new(100, 64, 0, 1).into());
    super::prepare_exec_server_remote(&format!("https://{NAME}:{port}"), &[], &here).await.unwrap();
    assert_eq!(ca_env(), Some(pinned.into_os_string()));
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(codex_home.join("auth.json")).unwrap()).unwrap();
    assert_eq!(saved["active"], "t-primary");
    assert!(super::proxy::overlay_binding().is_some_and(|bound| bound.covers(&format!("https://{NAME}:{port}"))));
}

/// A node's own machine before its first pin (the first account was just made through the form):
/// the start trusts the CA the node's gate made (`~/.local/share/dreamference/tls/ca.pem`) and the
/// wait by the secure address answers.
#[test]
async fn on_the_nodes_own_machine_the_start_trusts_its_own_ca_before_the_wait() {
    let Some(dir) = in_child("on_the_nodes_own_machine_the_start_trusts_its_own_ca_before_the_wait", "own") else {
        return;
    };
    let Some((_server, host, ca)) = secure_server(&dir, "t-own") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let codex_home = dir.join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    let marker = ragon_node_locator::node_id_file().unwrap();
    assert!(marker.starts_with(&dir), "HOME is the test's folder");
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, "t-own\n").unwrap();
    let own = dir.join(".local/share/dreamference/tls/ca.pem");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::copy(&ca, &own).unwrap();
    assert_eq!(super::auth::trust_pinned_ca(&host, &codex_home).await.unwrap(), Some(own.clone()));
    assert_eq!(std::env::var_os(super::auth::CA_ENV), Some(own.into_os_string()));
    let (model, _) = wait_for_model_within(&host, Duration::from_secs(5), Duration::from_millis(100), &|| false).await.unwrap();
    assert_eq!(model.id, "t-model");
}

/// FRONTDOOR R13 and OP24 in the paths every client uses: the start of the terminal and of the
/// app-server (`reach_primary`), and the desktop app's and the editor extension's `login status
/// --json` and `login --reset-pin --certificate`. Remembered silently, silent again after a
/// renewal by the same authority, one question when another primary holds the name.
#[test]
async fn a_replaced_primary_stops_every_client_with_one_question_and_a_renewed_one_does_not() {
    use super::auth::commands::{Io, Met, ask_replaced, met_replaced, parse_login, status_json};
    use super::auth::strings::Lang;
    let Some(dir) = in_child("a_replaced_primary_stops_every_client_with_one_question_and_a_renewed_one_does_not", "replaced") else {
        return;
    };
    let (first, second) = (dir.join("first"), dir.join("second"));
    let codex_home = dir.join("codex-home");
    for folder in [&first, &second, &codex_home] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let set = |host: &str| unsafe { std::env::set_var("DREAMFERENCE_VLLM_HOST", host) };
    let Some((server, host, _)) = secure_server(&first, "t-first") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    set(&host);
    // First connect, and again: silent.
    for _ in 0..2 {
        assert_eq!(super::reach_primary(false, false, &codex_home).await.unwrap(), host);
        assert!(status_json(&host, &codex_home, Lang::En).await["replaced"].is_null());
    }
    wait_for_model_within(&host, Duration::from_secs(5), Duration::from_millis(100), &|| false).await.unwrap();
    let leaf = std::fs::read(first.join("cert.pem")).unwrap();
    drop(server);

    // Renewed by the same authority: another certificate, the same trust, no question.
    let (server, host, _) = secure_server(&first, "t-first").unwrap();
    assert_ne!(std::fs::read(first.join("cert.pem")).unwrap(), leaf);
    set(&host);
    super::reach_primary(false, false, &codex_home).await.unwrap();
    wait_for_model_within(&host, Duration::from_secs(5), Duration::from_millis(100), &|| false).await.unwrap();
    assert!(status_json(&host, &codex_home, Lang::En).await["replaced"].is_null());
    drop(server);

    // A fresh primary under the old name: another id, another authority.
    let (server, host, ca) = secure_server(&second, "t-second").unwrap();
    set(&host);
    let wanted = pin::fingerprint(&std::fs::read_to_string(&ca).unwrap());
    let started = std::time::Instant::now();
    let error = super::reach_primary(false, false, &codex_home).await.unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(10), "said before the wait for the model");
    assert!(error.to_string().contains("localhost was replaced") && error.to_string().contains("ragon login --reset-pin"), "{error}");
    let replaced = error.downcast_ref::<pin::Replaced>().unwrap().clone();
    let doc = status_json(&host, &codex_home, Lang::En).await;
    assert_eq!(doc["replaced"], serde_json::json!({ "name": "localhost", "certificate": wanted }));
    assert_eq!(doc["reachable"], false);
    // One that does not show its authority is not reached either, though this system trusts it.
    let shown = second.join("www").join("ragon").join("v1").join("ca.pem");
    std::fs::remove_file(&shown).unwrap();
    let store = std::env::var_os("SSL_CERT_FILE").unwrap();
    unsafe { std::env::set_var("SSL_CERT_FILE", &ca) };
    let doc = status_json(&host, &codex_home, Lang::En).await;
    assert!(doc["reachable"] == false && doc["error"].as_str().is_some_and(|error| error.contains("not with the certificate")), "{doc}");
    // Nor when the remembered certificate cannot be read: a folder in its place.
    let held = pin::path(&codex_home, "t-first");
    let kept = std::fs::read(&held).unwrap();
    std::fs::remove_file(&held).unwrap();
    std::fs::create_dir(&held).unwrap();
    let doc = status_json(&host, &codex_home, Lang::En).await;
    assert!(doc["reachable"] == false && doc["error"].as_str().unwrap().contains("remembered certificate"), "{doc}");
    std::fs::remove_dir(&held).unwrap();
    std::fs::write(&held, kept).unwrap();
    // Nor when the record of who is trusted at this name is damaged.
    let record = codex_home.join("nodes").join(".names").join("localhost.id");
    let kept = std::fs::read(&record).unwrap();
    std::fs::write(&record, "").unwrap();
    let doc = status_json(&host, &codex_home, Lang::En).await;
    assert!(doc["reachable"] == false && doc["error"].as_str().is_some_and(|error| error.contains("localhost.id")), "{doc}");
    std::fs::write(&record, kept).unwrap();
    unsafe { std::env::set_var("SSL_CERT_FILE", store) };
    std::fs::copy(&ca, &shown).unwrap();
    assert!(super::auth::start(&host, &codex_home, false).await.is_err());

    // Neither a no, an empty answer nor an ended input changes anything; each is one question.
    for answer in ["n\n", "\n", ""] {
        let mut out = Vec::new();
        assert!(!ask_replaced(&replaced, &codex_home, &mut answer.as_bytes(), &mut out).unwrap());
        assert_eq!(String::from_utf8(out).unwrap().matches("[y/N]").count(), 1);
    }
    assert!(!pin::path(&codex_home, "t-second").exists());

    let words = |text: &str| text.split(' ').map(str::to_string).collect::<Vec<_>>();
    let mut met = |line: &str, input: &str, tty: bool| {
        let mut out = Vec::new();
        let error = anyhow::Error::from(replaced.clone());
        let met = met_replaced("login", &words(line), error, &codex_home, &mut Io { input: &mut input.as_bytes(), out: &mut out, tty });
        (met, String::from_utf8(out).unwrap())
    };
    // Without a terminal nothing is asked and nothing is read; the status stays one line of JSON.
    let (refused, said) = met("--username ann --password-stdin", "y\n", false);
    assert!(refused.is_err() && said.is_empty(), "{said}");
    let (done, said) = met("status --json", "", false);
    assert_eq!(done.unwrap(), Met::Done(0));
    assert_eq!(serde_json::from_str::<serde_json::Value>(said.trim()).unwrap()["replaced"]["certificate"], wanted.as_str());
    // The answer of a window names the certificate it was asked about: another one is not trusted.
    let (done, _) = met(&format!("--reset-pin --certificate {}", "0".repeat(64)), "", false);
    assert!(done.unwrap_err().to_string().contains("another certificate"));
    assert!(!pin::path(&codex_home, "t-second").exists());
    let (done, _) = met(&format!("--reset-pin --certificate {wanted}"), "", false);
    assert_eq!(done.unwrap(), Met::Done(0));
    assert!(parse_login(&words("--reset-pin --username ann")).is_err());

    // Trusted: silent from now on, in every path.
    // (No wait for the model here: a process trusts one node CA, and this one met the first
    // primary. desktop/electron/src/real-ragon.test.ts connects a new process to the new one.)
    super::reach_primary(false, false, &codex_home).await.unwrap();
    assert!(status_json(&host, &codex_home, Lang::En).await["replaced"].is_null());
    super::auth::start(&host, &codex_home, false).await.unwrap();
    // A yes at the terminal does the same.
    assert!(pin::reset(&codex_home, "t-second"));
    assert!(ask_replaced(&replaced, &codex_home, &mut "y\n".as_bytes(), &mut Vec::new()).unwrap());
    super::reach_primary(false, false, &codex_home).await.unwrap();
    drop(server);
}

/// A plain HTTP host trusts no CA at all.
#[test]
async fn a_plain_host_trusts_no_ca() {
    let home = scratch("plain-ca");
    assert_eq!(super::auth::trust_pinned_ca("http://localhost:1", &home).await.unwrap(), None);
}

#[test]
fn a_pin_for_an_older_certificate_is_a_change_until_it_is_reset() {
    let home = scratch("pin");
    let older = "-----BEGIN CERTIFICATE-----\nT0xERVI=\n-----END CERTIFICATE-----\n";
    let newer = "-----BEGIN CERTIFICATE-----\nTkVXRVI=\n-----END CERTIFICATE-----\n";
    assert!(matches!(pin::check_or_pin(&home, "t-node-1", older).unwrap(), pin::Outcome::Pinned(_)));
    assert!(matches!(pin::check_or_pin(&home, "t-node-1", older).unwrap(), pin::Outcome::Known(_)));
    // The node was installed again and made a new certificate.
    assert_eq!(pin::check_or_pin(&home, "t-node-1", newer).unwrap(), pin::Outcome::Changed);
    assert!(pin::reset(&home, "t-node-1"));
    assert!(matches!(pin::check_or_pin(&home, "t-node-1", newer).unwrap(), pin::Outcome::Pinned(_)));
    // Another node's pin is its own.
    assert!(matches!(pin::check_or_pin(&home, "t-node-2", older).unwrap(), pin::Outcome::Pinned(_)));
}

#[test]
fn the_nodes_own_machine_is_the_local_address_and_its_secure_name_is_asked_over_https() {
    for local in ["http://localhost:8000", "http://127.0.0.1:8000", "http://[::1]:8000", "https://localhost:8000"] {
        assert!(super::host_is_local(local), "{local}");
        assert_eq!(super::auth::wants_pin(local), local.starts_with("https://"));
    }
    assert!(!super::host_is_local("https://t-node.local:8000"));
    assert!(super::auth::wants_pin("https://t-node.local:8000"));
    assert!(!super::auth::wants_pin("http://localhost:8000"));
}
