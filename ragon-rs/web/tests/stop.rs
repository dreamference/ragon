//! A stop request from the node's supervisor ends `ragon web serve` cleanly within web.json's
//! `stop_grace_s`: a real server process, a client connection open, then the platform's stop
//! event (SIGTERM on Unix; on Windows Ctrl-Break, which the supervisor's `ask_to_end` sends). The
//! server must exit 0 by its own handler (the default one would end it at once with another
//! status), remove its server record and say it stopped.
//!
//! The test binary re-runs itself as the server: `server_child` serves when the variables below
//! are set and does nothing otherwise.

use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

use ragon_web_server::auth;
use ragon_web_server::cli;

const CHILD_HOME: &str = "RAGON_WEB_STOP_TEST_HOME";
const CHILD_PORT: &str = "RAGON_WEB_STOP_TEST_PORT";

#[test]
fn server_child() {
    let (Some(home), Some(port)) = (std::env::var_os(CHILD_HOME), std::env::var(CHILD_PORT).ok()) else {
        return;
    };
    let home = PathBuf::from(home);
    let environment = cli::Environment {
        codex_home: home.join(".ragon"),
        home: home.clone(),
        ragon: home.join("no-ragon"),
        child_env: Vec::new(),
    };
    let args = ["serve".to_string(), "--port".to_string(), port];
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let code = runtime.block_on(cli::run_cli(&args, environment));
    assert_eq!(code, 0, "the server's exit code");
}

/// The descriptor's grace: the supervisor kills the sidecar when it is over.
fn stop_grace() -> Duration {
    let descriptor: serde_json::Value = serde_json::from_str(include_str!("../../supervisor/sidecars/web.json")).unwrap();
    Duration::from_secs(descriptor["stop_grace_s"].as_u64().unwrap())
}

#[cfg(unix)]
fn ask_to_stop(pid: u32) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGTERM: i32 = 15;
    // SAFETY: a plain system call.
    assert_eq!(unsafe { kill(pid as i32, SIGTERM) }, 0);
}

/// Ctrl-Break to the server's process group (it was started in a new one, so this test does not
/// get the event): the console event the supervisor sends.
#[cfg(windows)]
fn ask_to_stop(pid: u32) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
    }
    const CTRL_BREAK_EVENT: u32 = 1;
    // SAFETY: a plain Win32 call.
    assert_ne!(unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) }, 0, "{}", std::io::Error::last_os_error());
}

#[cfg(windows)]
fn new_process_group(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AllocConsole() -> i32;
    }
    // Console events need a console: a test run without one (a service, a runner) makes one,
    // which the server shares, as a supervised sidecar has its own.
    // SAFETY: a plain Win32 call; it fails harmlessly when there is a console already.
    unsafe {
        AllocConsole();
    }
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    command.creation_flags(CREATE_NEW_PROCESS_GROUP);
}

#[cfg(unix)]
fn new_process_group(_command: &mut Command) {}

/// The `server_child` of a `ragon web serve` in `dir`, with `dir/home` as its home, `dir/node-dir` as
/// its supervisor's folder and nothing of this machine's: the state folder is named too, or the
/// server would take its role from the installed node (a Mac or Windows node that follows a primary
/// answers 403 here, dreamference/ragon-tracker#3978).
fn server_child_command(dir: &Path, port: u16) -> Command {
    let home = dir.join("home");
    let node_dir = dir.join("node-dir");
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["server_child", "--exact", "--nocapture", "--test-threads", "1"])
        .current_dir(dir)
        .env(CHILD_HOME, &home)
        .env(CHILD_PORT, port.to_string())
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("RAGON_NODE_DIR", &node_dir)
        .env("RAGON_NODE_STATE_DIR", node_dir.join("node"))
        .env_remove("RAGON_SIDECAR_ID")
        .env_remove("RAGON_ACCOUNTS_URL")
        .env_remove("DREAMFERENCE_CONFIG_PATH")
        .env_remove("DREAMFERENCE_RAGON_AIRGAPPED")
        .stdin(Stdio::null());
    command
}

#[test]
fn a_server_child_reads_neither_the_installed_node_nor_this_machines_settings() {
    let dir = Path::new("scratch");
    let command = server_child_command(dir, 1);
    let given: std::collections::HashMap<_, _> = command.get_envs().collect();
    let set = |name: &str| given.get(std::ffi::OsStr::new(name)).copied().flatten().map(PathBuf::from);
    assert_eq!(set("RAGON_NODE_DIR"), Some(dir.join("node-dir")));
    assert_eq!(set("RAGON_NODE_STATE_DIR"), Some(dir.join("node-dir").join("node")));
    assert_eq!(set("HOME"), Some(dir.join("home")));
    assert_eq!(set("USERPROFILE"), Some(dir.join("home")));
    for name in ["RAGON_ACCOUNTS_URL", "DREAMFERENCE_CONFIG_PATH", "DREAMFERENCE_RAGON_AIRGAPPED"] {
        assert_eq!(given.get(std::ffi::OsStr::new(name)), Some(&None), "{name} is not inherited");
    }
    assert_eq!(command.get_current_dir(), Some(dir), "no ./dreamference.toml of the checkout");
}

#[test]
fn a_stop_request_from_the_supervisor_ends_the_server_cleanly_within_its_grace() {
    if std::env::var_os(CHILD_HOME).is_some() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("ragon-web-stop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("home");
    let node_dir = dir.join("node-dir");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(node_dir.join("node")).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let log_path = dir.join("server.log");
    let log = std::fs::File::create(&log_path).unwrap();

    let mut command = server_child_command(&dir, port);
    command
        // A sidecar of the supervisor, as web.json starts it.
        .env("RAGON_SIDECAR_ID", "web")
        .stdout(log.try_clone().unwrap())
        .stderr(log);
    new_process_group(&mut command);
    let mut child = command.spawn().unwrap();
    let server_file = auth::state_dir(&home.join(".ragon")).join("server.json");
    let fail = |child: &mut std::process::Child, why: String| -> ! {
        let _ = child.kill();
        let _ = child.wait();
        panic!("{why}\n{}", std::fs::read_to_string(&log_path).unwrap_or_default());
    };

    let started = Instant::now();
    while !server_file.exists() {
        if let Ok(Some(status)) = child.try_wait() {
            fail(&mut child, format!("the server ended at start: {status}"));
        }
        if started.elapsed() > Duration::from_secs(60) {
            fail(&mut child, "no server record after 60 s".to_string());
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    // A client with a connection open, as a browser keeps one.
    let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    client.write_all(format!("GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes()).unwrap();
    let mut answer = [0u8; 12];
    client.read_exact(&mut answer).unwrap();
    assert!(answer.starts_with(b"HTTP/1.1 "), "{}", String::from_utf8_lossy(&answer));

    let asked = Instant::now();
    ask_to_stop(child.id());
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if asked.elapsed() > stop_grace() {
            fail(&mut child, format!("still running {:?} after the stop request (grace {:?})", asked.elapsed(), stop_grace()));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let output = std::fs::read_to_string(&log_path).unwrap_or_default();
    assert!(status.success(), "ended by its own handler with 0, not the default one: {status}\n{output}");
    assert!(!server_file.exists(), "the server record is removed\n{output}");
    assert!(output.contains("Ragon web server stopped."), "{output}");
    drop(client);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `GET /ragon/v1/ca.pem` of a real `ragon web serve` that holds a certificate of its own answers
/// the node authority's certificate, to anybody: a client pins it at its first contact. The line
/// `x-ragon-authority` beside it names the authority a sign-in is bound to: the machine's own.
#[test]
fn a_served_node_hands_out_its_certificate_authority_to_a_client_with_no_sign_in() {
    if std::env::var_os(CHILD_HOME).is_some() {
        return;
    }
    let (head, body, authority) = served_authority(|_| {});
    assert!(head.to_ascii_lowercase().contains("content-type: application/x-pem-file"), "{head}");
    assert_eq!(body, authority);
    assert!(!body.contains("PRIVATE KEY"), "{body}");
    assert_eq!(named_authority(&head), Some(sha256_of(&authority)), "{head}");
}

/// In a cluster the line names the cluster's authority, the first certificate of what its machines
/// trust; the certificate in the answer stays the machine's. A cluster authority that cannot be read
/// leaves the line out: the machine's never stands in for it.
#[test]
fn a_served_node_of_a_cluster_names_the_authority_of_the_cluster() {
    if std::env::var_os(CHILD_HOME).is_some() {
        return;
    }
    let trust = |home: &Path| {
        let dir = home.join(".local/share/dreamference/cluster-tls");
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("trust.pem")
    };
    let cluster = tempfile::tempdir().unwrap();
    let certificate = |name: &str| {
        let dir = cluster.path().join(name);
        ragon_web_server::node_tls::ensure(&dir, name, &ragon_web_server::node_tls::names(name, None)).unwrap();
        std::fs::read_to_string(dir.join(ragon_web_server::node_tls::CA_CERT)).unwrap()
    };
    let (first, former) = (certificate("cluster"), certificate("former"));
    let (head, body, authority) = served_authority(|home| std::fs::write(trust(home), format!("{first}{former}")).unwrap());
    assert_eq!(body, authority);
    assert_ne!(first, authority);
    assert_eq!(named_authority(&head), Some(sha256_of(&first)), "{head}");
    let (head, body, authority) = served_authority(|home| std::fs::write(trust(home), "cut short").unwrap());
    assert_eq!(body, authority);
    assert_eq!(named_authority(&head), None, "{head}");
}

/// The SHA-256 of the certificate in `pem`, in lowercase hex.
fn sha256_of(pem: &str) -> String {
    use rustls::pki_types::pem::PemObject;
    let der = rustls::pki_types::CertificateDer::from_pem_slice(pem.as_bytes()).unwrap();
    <sha2::Sha256 as sha2::Digest>::digest(&der).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn named_authority(head: &str) -> Option<String> {
    head.lines().filter_map(|line| line.split_once(": ")).find(|(name, _)| name.eq_ignore_ascii_case("x-ragon-authority")).map(|(_, value)| value.trim().to_string())
}

/// What `GET /ragon/v1/ca.pem` answers on a node whose home `prepare` completed: its head and body,
/// and the certificate of the node's own authority.
fn served_authority(prepare: impl FnOnce(&Path)) -> (String, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let tls_dir = home.join(ragon_web_server::tls::TLS_DIR);
    ragon_web_server::node_tls::ensure(&tls_dir, "node-ca", &ragon_web_server::node_tls::names("node-ca", None)).unwrap();
    let authority = std::fs::read_to_string(tls_dir.join(ragon_web_server::node_tls::CA_CERT)).unwrap();
    prepare(&home);
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let log_path = dir.path().join("server.log");
    let log = std::fs::File::create(&log_path).unwrap();
    let mut command = server_child_command(dir.path(), port);
    command
        .stdout(log.try_clone().unwrap())
        .stderr(log);
    let mut child = command.spawn().unwrap();
    let server_file = auth::state_dir(&home.join(".ragon")).join("server.json");
    let started = Instant::now();
    while !server_file.exists() && child.try_wait().unwrap().is_none() && started.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(50));
    }
    // Read the answer before judging it, so that the server is ended whatever it says.
    let answer = std::net::TcpStream::connect(("127.0.0.1", port)).and_then(|mut client| {
        client.set_read_timeout(Some(Duration::from_secs(10)))?;
        client.write_all(format!("GET /ragon/v1/ca.pem HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").as_bytes())?;
        let mut answer = String::new();
        client.read_to_string(&mut answer)?;
        Ok(answer)
    });
    let _ = child.kill();
    let _ = child.wait();
    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    let answer = answer.unwrap_or_else(|why| panic!("no answer: {why}\n{log}"));
    let (head, body) = answer.split_once("\r\n\r\n").unwrap_or_else(|| panic!("no answer: {answer}\n{log}"));
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}\n{body}\n{log}");
    (head.to_string(), body.to_string(), authority)
}

const STOP_HOME: &str = "RAGON_WEB_STOP_COMMAND_TEST_HOME";

#[cfg(target_os = "linux")]
#[test]
fn stop_command_child() {
    let Some(home) = std::env::var_os(STOP_HOME).map(PathBuf::from) else {
        return;
    };
    let environment = cli::Environment {
        codex_home: home.join(".ragon"),
        ragon: home.join("no-ragon"),
        home,
        child_env: Vec::new(),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    assert_eq!(
        runtime.block_on(cli::run_cli(&["stop".to_string()], environment)),
        0
    );
}

/// systemd keeps a failed unit "failed" when it is stopped, and the node monitor restarts a failed
/// one (tracker #190): `ragon web stop` clears that. `systemctl` is a stand-in that writes down its
/// arguments.
#[cfg(target_os = "linux")]
#[test]
fn the_stop_command_also_clears_a_failed_unit() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let program = home.path().join("systemctl");
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}/log'\n",
            home.path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        home.path().display(),
        std::env::var("PATH").unwrap()
    );
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "stop_command_child"])
        .env(STOP_HOME, home.path())
        .env("PATH", path)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        std::fs::read_to_string(home.path().join("log")).unwrap(),
        "--user stop ragon-web.service\n--user reset-failed ragon-web.service\n"
    );
}
