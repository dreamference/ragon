//! Which model server a scheduler takes that is given a saved `vllm_host`, or that finds it in the file. The
//! tests here set this process's environment, as the scheduler reads it, so they have a program of their own.
#![cfg(unix)]

mod common;

use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, UdpSocket};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ragon_automations::{AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, AutomationStore, NightRole, RunRecord, Sidecar, SidecarKind};
use ragon_automations_sched::engine::{Control, Machine, Scheduler, Settings};
use ragon_automations_sched::host::{HostMachine, ModelHost};
use ragon_supervisor::followed_primary::{FACT_FILE, Places, service_primary_in};

const OWN: &str = "http://127.0.0.1:8000";
const PRIMARY: &str = "http://192.0.2.10:8000";

/// Names the state folder of the service that [`installed_service`] finds; without it none is installed.
const SERVICE_FOLDER: &str = "TEST_NODE_SERVICE";

/// The question of `ask_the_nodes_service`, to a service of the test's own.
fn installed_service() -> Option<Option<String>> {
    let places = std::env::var_os(SERVICE_FOLDER).map(|folder| Places::only(Path::new(&folder)));
    service_primary_in(Ok(places), &Places::only(Path::new("/nonexistent")))
}

/// Held by the test that uses the environment.
static ENVIRONMENT: Mutex<()> = Mutex::new(());

/// The environment of a scheduler of the person at `home`, with `more` in it.
fn environment(home: &Path, more: &[(&str, &str)]) {
    // SAFETY: each test holds ENVIRONMENT, and nothing else in this program reads the environment now.
    unsafe {
        for name in ["RAGON_SESSION_NODE", "RAGON_SAVED_VLLM_HOST", "DREAMFERENCE_VLLM_HOST", "DREAMFERENCE_CONFIG_PATH", SERVICE_FOLDER] {
            std::env::remove_var(name);
        }
        std::env::set_var("HOME", home);
        std::env::set_var("CODEX_HOME", home.join(".ragon"));
        for (name, value) in more {
            std::env::set_var(name, value);
        }
    }
}

/// The model server that a Night Shift window is started with: the one run a paired machine still does.
fn the_window_calls(home: &Path) -> String {
    let told = home.join("told");
    let _ = std::fs::remove_file(&told);
    let admin = home.join("ragon-admin");
    common::script(&admin, 0o755, &format!("#!/bin/sh\nprintf %s \"$DREAMFERENCE_VLLM_HOST\" > '{}'\n", told.display()));
    let mut machine = HostMachine::new(home, &home.join(".ragon")).with_night_admin(vec![admin.into_os_string()]);
    let file = AutomationFile::new(
        AutomationCreate {
            id: Some("night-shift".to_string()),
            kind: AutomationKind::Cron,
            name: "Night Shift".to_string(),
            prompt: "Run the queue.".to_string(),
            status: AutomationStatus::Active,
            rrule: "FREQ=DAILY;BYHOUR=1;BYMINUTE=0".to_string(),
            cwds: Vec::new(),
            model: None,
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: Default::default(),
        },
        0,
    )
    .unwrap();
    let window = Sidecar { kind: Some(SidecarKind::Night), role: Some(NightRole::Window), ..Sidecar::default() };
    machine.start(&file, &window, &RunRecord::starting("run-1", "night-shift", 0, 0, None)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while machine.running(true) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
        machine.refresh();
    }
    std::fs::read_to_string(&told).unwrap()
}

/// Tracker #1745.
#[test]
fn a_saved_address_of_a_paired_machine_leads_to_its_primary_and_a_typed_one_stays() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let home = dir.path();
    let (config, ragon) = (home.join(".config/dreamference"), home.join(".ragon"));
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&ragon).unwrap();
    std::fs::write(config.join("node-id"), "this-node\n").unwrap();
    let given = |host: &str, saved: bool| {
        let typed = ("DREAMFERENCE_VLLM_HOST", host);
        let both = [typed, ("RAGON_SAVED_VLLM_HOST", host)];
        environment(home, if saved { &both } else { &both[..1] });
        the_window_calls(home)
    };
    assert_eq!(given(OWN, true), OWN, "a machine that follows nobody serves itself");

    let pin = config.join("primary-jwt.pub.pem");
    if cfg!(target_os = "macos") {
        std::fs::write(&pin, "damaged").unwrap();
        assert!(given(OWN, true).contains("primary-not-known.invalid"), "the pin names nobody");
        assert_eq!(given(OWN, false), OWN, "typed");
        std::fs::remove_file(&pin).unwrap();
    }

    std::fs::write(config.join("node-advertise.json"), r#"{"primary": "primary-id"}"#).unwrap();
    assert!(given(OWN, true).contains("primary-not-known.invalid"), "its address is not known here yet");
    std::fs::write(ragon.join("node.json"), r#"{"node": "primary-id", "address": "192.0.2.10", "model_port": 8000}"#).unwrap();
    for saved in [OWN, "http://localhost:8000", "http://localhost.:8000"] {
        assert_eq!(given(saved, true), PRIMARY, "{saved}");
    }
    assert_eq!(given(OWN, false), OWN, "typed");
}

/// Tracker #1821: a Mac or Windows node whose service keeps the pin, and an account whose home says nothing
/// of it. The scheduler was not started by the launcher.
#[test]
fn a_scheduler_learns_the_primary_from_the_nodes_service() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let (home, service) = (dir.path(), dir.path().join("service"));
    for folder in [home.join(".config/dreamference"), home.join(".ragon"), service.clone()] {
        std::fs::create_dir_all(folder).unwrap();
    }
    std::fs::write(home.join(".config/dreamference/node-id"), "this-node\n").unwrap();
    std::fs::write(home.join(".ragon/node.json"), r#"{"node": "primary-id", "address": "192.0.2.10", "model_port": 8000}"#).unwrap();
    ragon_node_locator::set_service_primary(installed_service);
    let folder = service.to_str().unwrap().to_string();
    let calls = |more: &[(&str, &str)]| {
        environment(home, more);
        the_window_calls(home)
    };
    let own = calls(&[]);
    assert!(own.starts_with("http://127.0.0.1:"), "a machine without a service: {own}");
    let installed = [(SERVICE_FOLDER, folder.as_str())];
    assert!(calls(&installed).contains("primary-not-known.invalid"), "a service that has not said it yet");
    std::fs::write(service.join(FACT_FILE), r#"{"primary": null}"#).unwrap();
    assert_eq!(calls(&installed), own, "a single machine, and the primary itself");
    std::fs::write(service.join(FACT_FILE), r#"{"primary": "primary-id"}"#).unwrap();
    assert_eq!(calls(&installed), PRIMARY);
    assert_eq!(calls(&[installed[0], ("DREAMFERENCE_VLLM_HOST", OWN)]), OWN, "typed");
}

/// Tracker #2004: a second login of a Mac node. The id that marks the machine as a node is in the home of the
/// service, and this account remembers another machine from before.
#[test]
fn a_scheduler_of_a_second_login_uses_the_unpaired_nodes_own_server() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let (home, service) = (dir.path().join("second"), dir.path().join("service"));
    for folder in [home.join(".ragon"), service.join(".config/dreamference")] {
        std::fs::create_dir_all(folder).unwrap();
    }
    std::fs::write(service.join(".config/dreamference/node-id"), "this-node\n").unwrap();
    std::fs::write(home.join(".ragon/node.json"), r#"{"node": "primary-id", "address": "192.0.2.10", "model_port": 8000}"#).unwrap();
    ragon_node_locator::set_service_primary(installed_service);
    let calls = |more: &[(&str, &str)]| {
        environment(&home, more);
        the_window_calls(&home)
    };
    let installed = (SERVICE_FOLDER, service.to_str().unwrap());
    let says = |text: &str| std::fs::write(service.join(FACT_FILE), text).unwrap();
    assert_eq!(calls(&[]), PRIMARY, "a client, without a service");
    assert!(calls(&[installed]).contains("primary-not-known.invalid"), "a service that has not said it yet");
    says(r#"{"primary": null}"#);
    let own = calls(&[installed]);
    assert!(own.starts_with("http://127.0.0.1:"), "it follows nobody: {own}");
    assert_eq!(calls(&[installed, ("DREAMFERENCE_VLLM_HOST", "http://192.0.2.7:9000")]), "http://192.0.2.7:9000", "typed");
    says(r#"{"primary": "primary-id"}"#);
    assert_eq!(calls(&[installed]), PRIMARY);
}

/// Tracker #1822: the scheduler of a paired machine whose person has not started `ragon` yet.
#[test]
fn a_primary_that_is_not_remembered_is_named_and_this_machine_is_not_used_instead() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let (home, ragon) = (dir.path(), dir.path().join(".ragon"));
    let config = home.join(".config/dreamference");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&ragon).unwrap();
    std::fs::write(config.join("node-id"), "this-node\n").unwrap();
    let role = |text: &str| std::fs::write(config.join("node-advertise.json"), text).unwrap();
    let calls = |more: &[(&str, &str)]| {
        environment(home, more);
        (the_window_calls(home), HostMachine::new(home, &ragon).model_down_reason())
    };
    for own in ["{}", r#"{"auth": "primary"}"#] {
        role(own);
        let (url, reason) = calls(&[]);
        assert!(url.starts_with("http://127.0.0.1:"), "{own}: {url}");
        assert_eq!(reason, "model down", "{own}");
    }
    role(r#"{"primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}"#);
    let remembered = ragon.join("node.json");
    for other in [None, Some(r#"{"node": "another", "address": "192.0.2.3", "model_port": 8000}"#)] {
        if let Some(other) = other {
            std::fs::write(&remembered, other).unwrap();
        }
        let (url, reason) = calls(&[]);
        assert!(url.contains("primary-not-known.invalid"), "{other:?}: {url}");
        assert!(reason.contains("primary node-7c1e0c7a") && reason.contains("start ragon once"), "{other:?}: {reason}");
        assert!(!HostMachine::new(home, &ragon).model_up(), "{other:?}");
        assert_eq!(calls(&[("DREAMFERENCE_VLLM_HOST", OWN)]), (OWN.to_string(), "model down".to_string()), "typed");
    }
}

/// Tracker #1805: the service of `ragon automations enable` gets no address from a launcher.
#[test]
fn a_scheduler_that_is_given_no_address_reads_the_saved_one() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let home = dir.path();
    let config = home.join(".config/dreamference");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(home.join(".ragon")).unwrap();
    let save = |text: &str| std::fs::write(config.join("config.toml"), text).unwrap();
    let calls = |more: &[(&str, &str)]| {
        environment(home, more);
        the_window_calls(home)
    };
    let own = calls(&[]);
    assert!(own.starts_with("http://127.0.0.1:"), "nothing is saved: {own}");
    save("vllm_host = \"http://192.0.2.7:9000\"\n");
    assert_eq!(calls(&[]), "http://192.0.2.7:9000");
    assert_eq!(calls(&[("DREAMFERENCE_VLLM_HOST", OWN)]), OWN, "typed");
    save("vllm_host = \"192.0.2.7\"\n");
    assert_eq!(calls(&[]), "http://192.0.2.7:8000", "an address alone, as the launcher reads it");
    for nothing in ["vllm_host = \" \"\n", "vllm_host = 7\n", "vllm_host = \n"] {
        save(nothing);
        assert_eq!(calls(&[]), own, "{nothing}");
    }
    let named = home.join("named.toml");
    std::fs::write(&named, format!("vllm_host = \"{PRIMARY}\"\n")).unwrap();
    assert_eq!(calls(&[("DREAMFERENCE_CONFIG_PATH", named.to_str().unwrap())]), PRIMARY);

    // On a paired machine a saved address of its own is its primary's.
    save("vllm_host = \"http://localhost:8000\"\n");
    std::fs::write(config.join("node-id"), "this-node\n").unwrap();
    std::fs::write(config.join("node-advertise.json"), r#"{"primary": "primary-id"}"#).unwrap();
    std::fs::write(home.join(".ragon/node.json"), r#"{"node": "primary-id", "address": "192.0.2.10", "model_port": 8000}"#).unwrap();
    assert_eq!(calls(&[]), PRIMARY);
}

/// This machine's address on its network. A loopback one would be the scheduler's own machine.
fn own_address() -> IpAddr {
    let socket = UdpSocket::bind(("0.0.0.0", 0)).unwrap();
    socket.connect(("192.0.2.1", 9)).expect("this test needs a machine with a network");
    socket.local_addr().unwrap().ip()
}

/// A server that speaks TLS alone, with a certificate nobody knows, and says `info` of itself. Returns its
/// port and the requests it got. It has the document `below` that path alone.
fn behind_tls(ip: IpAddr, below: &'static str, info: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
    let made = rcgen::generate_simple_self_signed(vec!["ragon.local".to_string()]).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key.into())
        .unwrap();
    let (config, asked) = (Arc::new(config), Arc::new(Mutex::new(Vec::new())));
    let listener = TcpListener::bind((ip, 0)).unwrap();
    let (port, seen) = (listener.local_addr().unwrap().port(), asked.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(config.clone()).unwrap(), stream);
            let (mut request, mut some) = (Vec::new(), [0; 1024]);
            while !request.ends_with(b"\r\n\r\n") {
                match tls.read(&mut some) {
                    Ok(read) if read > 0 => request.extend_from_slice(&some[..read]),
                    _ => break,
                }
            }
            if request.is_empty() {
                continue; // It did not speak TLS.
            }
            let request = String::from_utf8_lossy(&request).into_owned();
            let here = request.starts_with(&format!("GET {below}/ragon/v1/info "));
            seen.lock().unwrap().push(request);
            let (status, info) = if here { ("200 OK", info) } else { ("404 Not Found", "") };
            let length = info.len();
            let _ = write!(tls, "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{info}");
            tls.conn.send_close_notify();
            let _ = tls.flush();
        }
    });
    (port, asked)
}

/// Tracker #1806.
#[test]
fn a_saved_https_address_of_another_node_leads_to_its_primary() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let home = dir.path();
    std::fs::create_dir_all(home.join(".ragon")).unwrap();
    std::fs::write(home.join(".ragon/node.json"), r#"{"node": "primary-id", "address": "192.0.2.10", "model_port": 8000}"#).unwrap();
    let calls = |host: &str, saved: bool| {
        let both = [("DREAMFERENCE_VLLM_HOST", host), ("RAGON_SAVED_VLLM_HOST", host)];
        environment(home, if saved { &both } else { &both[..1] });
        the_window_calls(home)
    };
    let ip = own_address();
    let (port, asked) = behind_tls(ip, "", r#"{"node_id": "secondary-id", "follows": "primary-id", "more": {"nested": []}}"#);
    for saved in [format!("https://{ip}:{port}"), format!("http://{ip}:{port}")] {
        assert_eq!(calls(&saved, true), PRIMARY, "{saved}");
    }
    assert_eq!(calls(&format!("https://user:password@{ip}:{port}"), true), PRIMARY);
    let asked = std::mem::take(&mut *asked.lock().unwrap());
    assert_eq!(asked.len(), 3);
    for request in &asked {
        assert!(request.starts_with("GET /ragon/v1/info ") && !request.to_ascii_lowercase().contains("authorization"), "{request}");
    }
    let typed = format!("https://{ip}:{port}");
    assert_eq!(calls(&typed, false), typed, "typed");

    // A primary, and an answer that names nobody properly, are used as saved.
    for info in [r#"{"node_id": "primary-id", "follows": null}"#, r#"{"node_id": "secondary-id", "follows": "no/id"}"#, "no document"] {
        let saved = format!("https://{ip}:{}", behind_tls(ip, "", info).0);
        assert_eq!(calls(&saved, true), saved, "{info}");
    }
}

/// A server without TLS that has the document `info` below /team alone. Returns its port.
fn plain_below_team(ip: IpAddr, info: &'static str) -> u16 {
    let listener = TcpListener::bind((ip, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = [0; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            let here = request[..read].starts_with(b"GET /team/ragon/v1/info ");
            let (status, info) = if here { ("200 OK", info) } else { ("404 Not Found", "") };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{info}", info.len());
        }
    });
    port
}

/// Tracker #1868.
#[test]
fn a_saved_address_with_a_path_is_asked_below_it() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let home = dir.path();
    std::fs::create_dir_all(home.join(".ragon")).unwrap();
    std::fs::write(home.join(".ragon/node.json"), r#"{"node": "primary-id", "address": "192.0.2.10", "model_port": 8000}"#).unwrap();
    let calls = |host: &str| {
        environment(home, &[("DREAMFERENCE_VLLM_HOST", host), ("RAGON_SAVED_VLLM_HOST", host)]);
        the_window_calls(home)
    };
    let ip = own_address();
    let info = r#"{"node_id": "secondary-id", "follows": "primary-id"}"#;
    // A node older than `follows` names the primary of its accounts.
    let older = r#"{"node_id": "secondary-id", "primary_id": "primary-id"}"#;
    let (tls, plain) = (behind_tls(ip, "/team", info).0, plain_below_team(ip, older));
    for saved in [format!("https://{ip}:{tls}/team"), format!("http://{ip}:{tls}/team/"), format!("http://{ip}:{plain}/team")] {
        assert_eq!(calls(&saved), PRIMARY, "{saved}");
    }
    // Tracker #1873: one that says it follows nobody stays, whosever accounts it names.
    for info in [r#"{"node_id": "secondary-id", "primary_id": "primary-id", "follows": null}"#, r#"{"node_id": "secondary-id", "primary_id": "primary-id", "follows": ""}"#] {
        let saved = format!("http://{ip}:{}/team", plain_below_team(ip, info));
        assert_eq!(calls(&saved), saved, "{info}");
    }
    let elsewhere = format!("https://{ip}:{tls}/other");
    assert_eq!(calls(&elsewhere), elsewhere, "nothing says who is there");
}

/// Tracker #1898: before, such an address was asked for its health, which failed on a certificate that only
/// the pin knows, and a heartbeat was skipped as "model down".
#[test]
fn a_saved_overlay_name_is_asked_nothing_and_is_up_while_the_overlay_is() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let home = dir.path();
    std::fs::create_dir_all(home.join(".ragon")).unwrap();
    // A name that this machine resolves stands for the overlay name of the node it remembers.
    std::fs::write(home.join(".ragon/node.json"), r#"{"node": "primary-id", "address": "192.0.2.10", "model_port": 8000, "remote": "localhost"}"#).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let path = std::env::var("PATH").unwrap();
    for up in [true, false] {
        common::script(&home.join("netbird"), 0o755, &format!("#!/bin/sh\necho '{{\"management\": {{\"connected\": {up}}}}}'\n"));
        for saved in ["https://box.netbird.selfhosted:8000".to_string(), format!("http://localhost:{port}"), format!("https://localhost:{port}")] {
            environment(home, &[("DREAMFERENCE_VLLM_HOST", &saved), ("RAGON_SAVED_VLLM_HOST", &saved), ("PATH", &format!("{}:{path}", home.display()))]);
            assert_eq!(HostMachine::new(home, &home.join(".ragon")).model_up(), up, "{saved}");
            assert!(listener.accept().is_err(), "{saved} was asked");
        }
    }
    environment(home, &[("PATH", &path)]);
}

/// Tracker #1907: the launcher asks nothing at such an address either, as it knows NetBird's network.
#[test]
fn a_saved_address_inside_the_vpn_is_asked_nothing_and_is_up_while_the_overlay_is() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let home = dir.path();
    let (config, ragon) = (home.join(".config/dreamference"), home.join(".ragon"));
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&ragon).unwrap();
    let ip = own_address();
    let listener = TcpListener::bind((ip, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let assert_no_probe = |question: &str, saved: &str, network: &str| {
        loop {
            let (mut stream, peer) = match listener.accept() {
                Ok(connection) => connection,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(err) => panic!("could not check for a scheduler probe: {err}"),
            };
            // This address must be non-loopback to exercise VPN classification. Ignore LAN
            // peers and idle connections, but reject request bytes, including a TLS handshake.
            if peer.ip() == ip || peer.ip().is_loopback() {
                stream.set_nonblocking(true).unwrap();
                match stream.read(&mut [0; 1]) {
                    Ok(0) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                    result => panic!("{saved} was asked {question}, {network:?}: {result:?}"),
                }
            }
        }
    };
    let address = listener.local_addr().unwrap();
    let port = address.port();
    // An unrelated connection can arrive before any scheduler probe.
    drop(std::net::TcpStream::connect(address).unwrap());
    let path = std::env::var("PATH").unwrap();
    let with_netbird = format!("{}:{path}", home.display());
    let netbird = |up: bool, address: &str| {
        let status = format!(r#"{{"management": {{"connected": {up}}}, "netbirdIp": "{address}", "fqdn": "me.vpn.example"}}"#);
        common::script(&home.join("netbird"), 0o755, &format!("#!/bin/sh\necho '{status}'\n"));
    };
    let node = ragon.join("node.json");
    let recorded = format!(r#"{{"netbird_network": "{ip}/32", "netbird_domain": "vpn.example"}}"#);
    // NetBird tells its network, or it tells none and the launcher wrote it down before.
    for (address, record) in [(format!("{ip}/32"), "{}"), (String::new(), recorded.as_str())] {
        std::fs::write(&node, record).unwrap();
        for up in [true, false] {
            netbird(up, &address);
            for saved in [format!("http://{ip}:{port}"), format!("https://user:password@{ip}:{port}/team"), "http://box.vpn.example:8000".to_string()] {
                std::fs::write(config.join("config.toml"), format!("vllm_host = \"{saved}\"\n")).unwrap();
                for given in [&[("DREAMFERENCE_VLLM_HOST", saved.as_str()), ("RAGON_SAVED_VLLM_HOST", &saved)][..], &[]] {
                    environment(home, &[given, &[("PATH", &with_netbird)]].concat());
                    assert_eq!(HostMachine::new(home, &ragon).model_up(), up, "{saved}, {address:?}");
                    assert_no_probe("for its health", &saved, &address);
                    assert_eq!(the_window_calls(home), saved);
                    assert_no_probe("who it is", &saved, &address);
                }
            }
        }
    }

    // Beside the VPN the same address is asked as before.
    std::fs::write(&node, "{}").unwrap();
    netbird(false, "198.51.100.1/32");
    let (tls, asked) = behind_tls(ip, "", r#"{"node_id": "primary-id", "follows": null}"#);
    let saved = format!("https://{ip}:{tls}");
    environment(home, &[("DREAMFERENCE_VLLM_HOST", &saved), ("RAGON_SAVED_VLLM_HOST", &saved), ("PATH", &with_netbird)]);
    assert!(HostMachine::new(home, &ragon).model_up());
    assert_eq!(asked.lock().unwrap().len(), 2, "who it is, and its health");
    environment(home, &[("PATH", &path)]);
}

/// Tracker #2471: such a server counts as up, so the runs that are due must not wait for a number nobody may ask for.
#[test]
fn a_server_inside_the_vpn_is_not_asked_for_its_sessions_and_the_runs_start_under_max_parallel() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let ip = own_address();
    let listener = TcpListener::bind((ip, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{ip}:{}", listener.local_addr().unwrap().port());
    let path = std::env::var("PATH").unwrap();
    for (up, max_parallel) in [(true, 1), (true, 2), (false, 2)] {
        let dir = tempfile::TempDir::new().unwrap();
        let (home, ragon) = (dir.path(), dir.path().join(".ragon"));
        std::fs::create_dir_all(&ragon).unwrap();
        let status = format!(r#"{{"management": {{"connected": {up}}}, "netbirdIp": "{ip}/32", "fqdn": "me.vpn.example"}}"#);
        common::script(&home.join("netbird"), 0o755, &format!("#!/bin/sh\necho '{status}'\n"));
        environment(home, &[("PATH", &format!("{}:{path}", home.display()))]);

        let store = AutomationStore::new(&ragon);
        for id in ["first", "second", "third"] {
            store.create(&hourly(id), None).unwrap();
        }
        let mut settings = Settings::new("box-a", "UTC");
        settings.max_parallel = max_parallel;
        let mut scheduler = Scheduler::new(store, settings);
        let mut machine = HostMachine::new(home, &ragon)
            .with_model_host(Some(ModelHost { url: url.clone(), saved: false }))
            .with_session_pool(None)
            .with_runner(vec!["/bin/sh".into(), "-c".into(), "sleep 5".into()])
            .with_search_path("");
        let control = Control::default();
        scheduler.tick(&mut machine, &control, CREATED + 10 * 60_000).unwrap();
        let tick = scheduler.tick(&mut machine, &control, CREATED + 3_610_000).unwrap();
        assert_eq!(tick.started.len(), if up { max_parallel } else { 0 }, "overlay up: {up}, max_parallel = {max_parallel}");
        assert!(tick.skipped.is_empty(), "{tick:?}");
        assert!(listener.accept().is_err(), "the server was asked before anybody proved who it is");
    }
    environment(Path::new("/nonexistent"), &[("PATH", &path)]);
}

/// 2026-11-30 00:00 UTC.
const CREATED: i64 = 1_796_000_000_000 - 1_796_000_000_000 % 86_400_000;

fn hourly(id: &str) -> AutomationFile {
    AutomationFile::new(
        AutomationCreate {
            id: Some(id.to_string()),
            kind: AutomationKind::Cron,
            name: id.to_string(),
            prompt: "Look.".to_string(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=HOURLY;INTERVAL=1".to_string(),
            cwds: Vec::new(),
            model: None,
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: Default::default(),
        },
        CREATED,
    )
    .unwrap()
}

/// Tracker #1898: a node's own certificate is trusted under its pin, which `ragon` has and the scheduler has not.
#[test]
fn a_model_server_with_a_nodes_own_certificate_is_up_and_gets_no_password() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let ip = own_address();
    let (port, asked) = behind_tls(ip, "", r#"{"node_id": "primary-id", "follows": null}"#);
    let saved = format!("https://user:password@{ip}:{port}/team/");
    environment(dir.path(), &[("DREAMFERENCE_VLLM_HOST", &saved), ("RAGON_SAVED_VLLM_HOST", &saved)]);
    assert!(HostMachine::new(dir.path(), &dir.path().join(".ragon")).model_up());
    let asked = asked.lock().unwrap();
    assert!(asked.last().unwrap().starts_with("GET /team/health "));
    assert!(asked.iter().all(|request| !request.to_ascii_lowercase().contains("authorization")), "{asked:?}");
}

/// Tracker #1944 and the credentials of the address: whoever answers has not proved who it is.
#[test]
fn the_health_of_a_saved_address_is_asked_below_its_path_and_without_its_credentials() {
    let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::TempDir::new().unwrap();
    let ip = own_address();
    let listener = TcpListener::bind((ip, 0)).unwrap();
    let saved = format!("http://user:password@{ip}:{}/team/", listener.local_addr().unwrap().port());
    let (told, asked) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = [0; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            let _ = told.send(String::from_utf8_lossy(&request[..read]).to_ascii_lowercase());
            let _ = write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    environment(dir.path(), &[("DREAMFERENCE_VLLM_HOST", &saved), ("RAGON_SAVED_VLLM_HOST", &saved)]);
    assert!(HostMachine::new(dir.path(), &dir.path().join(".ragon")).model_up());
    let asked: Vec<String> = asked.try_iter().filter(|request| request.contains("/health ")).collect();
    let [health] = &asked[..] else { panic!("{asked:?}") };
    assert!(!health.contains("authorization"), "{health}");
    assert!(health.starts_with("get /team/health "), "{health}");
}
