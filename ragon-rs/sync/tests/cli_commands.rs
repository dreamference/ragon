//! `ragon sync disable | forget | exclude` run as the user runs them (`run_cli`), against a real
//! `ragon web` hub on loopback and scratch homes. A file of its own: `exclude` reads `HOME` and the
//! working folder, and `disable` runs `systemctl` from `PATH` (a stand-in that records its argv).
#![cfg(unix)]

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Once;

use ragon_sync::Environment;
use ragon_sync::agent::Agent;
use ragon_sync::client::HubClient;
use ragon_sync::config::DeviceFile;
use ragon_sync::config::Settings;
use ragon_sync::run_cli;
use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use ragon_web_server::sync_store;

const MINE: &str = "01501d9e-35a4-7942-99ae-c3151dc137cc";
const KEPT: &str = "01501d9e-35a4-7942-99ae-c3151dc1aaaa";
const SECRET: &str = "01501d9e-35a4-7942-99ae-c3151dc15ec7";

fn root() -> &'static Path {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("ragon-sync-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("home/.config/dreamference")).unwrap();
        // A stand-in `systemctl`: records its command line, succeeds.
        let systemctl = dir.join("bin/systemctl");
        std::fs::write(&systemctl, format!("#!/bin/sh\necho \"$*\" >> '{}'\nexit 0\n", dir.join("systemctl-calls").display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir
    })
}

/// `HOME` and `PATH` are set once, before any test reads them; every test calls this first.
fn setup() -> &'static Path {
    static ONCE: Once = Once::new();
    let root = root();
    ONCE.call_once(|| {
        let path = format!("{}:{}", root.join("bin").display(), std::env::var("PATH").unwrap_or_default());
        // SAFETY: every test calls `setup` first and this runs once, before any of them reads either.
        unsafe {
            std::env::set_var("HOME", root.join("home"));
            std::env::set_var("PATH", path);
        }
    });
    root
}

fn scratch(tag: &str) -> PathBuf {
    let dir = setup().join(tag);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

fn environment(codex_home: &Path, home: &Path, is_node: bool) -> Environment {
    Environment {
        codex_home: codex_home.to_path_buf(),
        home: home.to_path_buf(),
        ragon: PathBuf::from("/nonexistent/ragon"),
        is_node,
        resolve_node: Arc::new(|port| Ok(ragon_sync::client::HubEndpoint::loopback(port))),
    }
}

struct Hub {
    server: Arc<Server>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    port: u16,
}

impl Drop for Hub {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

impl Hub {
    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

async fn listener() -> (tokio::net::TcpListener, u16) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

/// A `ragon web` on `listener` serving the node `codex_home`.
fn serve(dir: &Path, codex_home: &Path, listener: tokio::net::TcpListener, port: u16) -> Hub {
    let server = Server::new(Config::for_test(dir, codex_home.to_path_buf(), port)).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    Hub { server, stop: Some(stop), port }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn rollout(codex_home: &Path, id: &str, cwd: &str) {
    let meta = format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"{cwd}\",\"source\":\"cli\"}}}}\n");
    let said = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"item_completed\",\"item\":{\"type\":\"UserMessage\",\"content\":[{\"type\":\"text\",\"text\":\"hello\"}]}}}\n";
    write(&codex_home.join(format!("sessions/2015/10/22/rollout-2015-10-22T10-00-00-{id}.jsonl")), &format!("{meta}{said}"));
}

async fn publish(codex_home: &Path, base: &str, settings: Settings) {
    let secret = DeviceFile::load(codex_home).unwrap().secret;
    let mut agent = Agent::load(codex_home, Path::new("/nonexistent/ragon"), settings).expect("a paired device");
    agent.cycle(&HubClient::new(base, &secret).unwrap()).await;
}

fn sync_files(codex_home: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(ragon_sync::config::sync_dir(codex_home))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    names
}

/// The node as `ragon sync enable --no-unit` leaves it, with one thread published to its hub.
async fn enabled_node(tag: &str) -> (PathBuf, PathBuf, Hub) {
    let dir = scratch(tag);
    let (node, home) = (dir.join("home/.ragon"), dir.join("home"));
    std::fs::create_dir_all(&home).unwrap();
    let (listener, port) = listener().await;
    assert_eq!(run_cli(&args(&["enable", "--no-unit", "--port", &port.to_string()]), environment(&node, &home, true)).await, 0);
    let hub = serve(&dir, &node, listener, port);
    rollout(&node, MINE, "/home/u/app");
    publish(&node, &hub.base(), Settings::default()).await;
    assert_eq!(hub.server.sync_store().unwrap().threads().len(), 1, "the hub holds the thread");
    (dir, node, hub)
}

#[tokio::test]
async fn disable_turns_the_hub_off_stops_the_unit_and_keeps_the_store_and_the_pairing() {
    let (dir, node, hub) = enabled_node("disable").await;
    let home = dir.join("home");
    assert!(sync_store::enabled(&node));
    // The unit `enable` installs: disable stops it through systemctl and removes it.
    let unit = home.join(".config/systemd/user/ragon-sync.service");
    write(&unit, "[Service]\n");
    let log = setup().join("systemctl-calls");
    let _ = std::fs::remove_file(&log);
    drop(hub);

    assert_eq!(run_cli(&args(&["disable"]), environment(&node, &home, true)).await, 0);

    assert!(!sync_store::enabled(&node), "the hub is off");
    let (threads, _) = sync_store::summary(&node);
    assert_eq!(threads, 1, "its store is kept");
    assert!(DeviceFile::load(&node).is_some(), "this device's pairing is kept");
    assert!(!unit.exists(), "the unit file is removed");
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(calls.contains("--user disable --now ragon-sync.service"), "{calls}");
    assert!(calls.contains("--user daemon-reload"), "{calls}");
}

#[tokio::test]
#[ignore = "bug #6684"]
async fn disable_ends_an_agent_started_by_hand_and_one_started_later_runs() {
    let (dir, node, hub) = enabled_node("disable-by-hand").await;
    let home = dir.join("home");
    let laptop = dir.join("laptop");
    std::fs::create_dir_all(&laptop).unwrap();
    let (id, secret) = auth::add_device_of(&hub.server.config.state_dir, "laptop", auth::DeviceKind::Sync).unwrap();
    DeviceFile { device: id, name: "laptop".into(), secret, port: hub.port, local: false }.save(&laptop).unwrap();
    let env = environment(&laptop, &home, false);
    let start = || {
        let env = env.clone();
        tokio::spawn(async move { run_cli(&args(&["agent"]), env).await })
    };
    let store = hub.server.sync_store().unwrap();
    let uploaded = async |thread: &str| {
        for _ in 0..100 {
            if store.record(thread).is_some() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("the running agent never published {thread}");
    };
    // No unit: `ragon sync agent` in a terminal, the only way on a Mac.
    let running = start();
    rollout(&laptop, KEPT, "/home/u/app");
    uploaded(KEPT).await;

    assert_eq!(run_cli(&args(&["disable"]), env.clone()).await, 0);
    let ended = tokio::time::timeout(std::time::Duration::from_secs(10), running).await;
    assert_eq!(ended.expect("the agent went on after `ragon sync disable`").unwrap(), 0);
    assert!(DeviceFile::load(&laptop).is_some(), "the pairing is kept");
    assert!(sync_store::enabled(&node), "the node's hub is not this device's to turn off");

    // Only the agents that ran are ended: one started afterwards syncs.
    let later = start();
    rollout(&laptop, SECRET, "/home/u/app");
    uploaded(SECRET).await;
    later.abort();
}

#[tokio::test]
async fn forget_on_the_node_deletes_the_store_and_the_pairing_and_revokes_its_own_agent() {
    let (dir, node, hub) = enabled_node("forget-node").await;
    let local = DeviceFile::load(&node).unwrap();
    assert!(local.local);
    let web = auth::state_dir(&node);
    assert!(auth::load_devices(&web).iter().any(|device| device.id == local.device));
    assert!(sync_store::hub_dir(&node).join("hub.json").exists());
    assert!(sync_files(&node).contains(&"agent.json".to_string()) || sync_files(&node).contains(&"agent-status.json".to_string()), "{:?}", sync_files(&node));

    assert_eq!(run_cli(&args(&["forget"]), environment(&node, &dir.join("home"), true)).await, 0);

    assert!(!sync_store::hub_dir(&node).exists(), "the hub's store is deleted");
    assert!(!ragon_sync::config::sync_dir(&node).exists(), "device.toml and the agent files are gone: {:?}", sync_files(&node));
    assert!(auth::load_devices(&web).iter().all(|device| device.id != local.device), "the device is revoked");
    assert!(HubClient::new(&hub.base(), &local.secret).unwrap().status().await.is_err(), "its token opens nothing");
}

#[tokio::test]
#[ignore = "bug #4909"]
async fn enable_moves_existing_pairing_to_new_port() {
    let dir = scratch("change-paired-port");
    let (node, laptop, home) = (dir.join("node"), dir.join("laptop"), dir.join("home"));
    sync_store::set_enabled(&node, true).unwrap();
    let (old_listener, old_port) = listener().await;
    let (new_listener, new_port) = listener().await;
    let hub = serve(&dir, &node, new_listener, new_port);
    let (device, secret) =
        auth::add_device_of(&hub.server.config.state_dir, "laptop", auth::DeviceKind::Sync).unwrap();
    DeviceFile { device: device.clone(), name: "laptop".into(), secret: secret.clone(), port: old_port, local: false }
        .save(&laptop)
        .unwrap();

    // Reserve the former port without answering requests. The same hub store is now at new_port.
    let reenable = args(&["enable", "--no-unit", "--port", &new_port.to_string()]);
    assert_eq!(run_cli(&reenable, environment(&laptop, &home, false)).await, 0);
    let pairing = DeviceFile::load(&laptop).unwrap();
    assert_eq!(pairing.device, device);
    assert!(pairing.secret == secret, "changing ports must keep the original credential");
    assert_eq!(pairing.port, new_port, "reenabling left the device on the old port");

    assert_eq!(run_cli(&args(&["enable", "--no-unit"]), environment(&laptop, &home, false)).await, 0);
    assert_eq!(DeviceFile::load(&laptop).unwrap().port, new_port, "omitting --port must keep the stored port");
    rollout(&laptop, MINE, "/workspace/project");
    assert_eq!(run_cli(&args(&["agent", "--once"]), environment(&laptop, &home, false)).await, 0);
    assert!(hub.server.sync_store().unwrap().record(MINE).is_some());
    drop(old_listener);
}

#[tokio::test]
async fn existing_device_reaches_the_real_hub_over_paired_tls_only() {
    use ragon_sync::client::HubEndpoint;
    use ragon_web_server::{node_tls, tls};

    let dir = scratch("paired-sync-tls");
    let tls_dir = dir.join("tls");
    let other_tls_dir = dir.join("other-tls");
    let node = dir.join("node");
    let laptop = dir.join("laptop");
    let (listener, port) = listener().await;
    let host = "fixture.local";
    node_tls::ensure(&tls_dir, "fixture", &[host.into()]).unwrap();
    node_tls::ensure(&other_tls_dir, "other", &[host.into()]).unwrap();
    let mut config = Config::for_test(&dir, node.clone(), port);
    config.lan_names.push(host.into());
    sync_store::set_enabled(&node, true).unwrap();
    let server = Server::new(config).unwrap();
    let state = server.config.state_dir.clone();
    let (device, secret) = auth::add_device_of(&state, "laptop", auth::DeviceKind::Sync).unwrap();
    DeviceFile { device, name: "laptop".into(), secret: secret.clone(), port, local: false }.save(&laptop).unwrap();
    let serving = tokio::spawn(server::serve_with(server, vec![listener], tls::load(&tls_dir).unwrap(), std::future::pending()));

    let addresses = ["127.0.0.1".parse().unwrap()];
    let other_ca = node_tls::ca_pem(&other_tls_dir).unwrap();
    let endpoint = HubEndpoint::remote(host, port, &addresses, "fixture", other_ca.as_bytes()).unwrap();
    assert!(HubClient::with_endpoint(&endpoint, &secret).unwrap().status().await.is_err());
    let ca = node_tls::ca_pem(&tls_dir).unwrap();
    let mut environment = environment(&laptop, &dir.join("home"), false);
    environment.resolve_node = Arc::new(move |port| HubEndpoint::remote(host, port, &addresses, "fixture", ca.as_bytes()));
    let endpoint = (environment.resolve_node)(port).unwrap();
    assert!(HubClient::with_endpoint(&endpoint, &secret).unwrap().status().await.is_ok());
    assert_eq!(run_cli(&args(&["agent", "--once"]), environment).await, 0);
    let status: serde_json::Value =
        serde_json::from_slice(&std::fs::read(ragon_sync::agent::status_path(&laptop)).unwrap()).unwrap();
    assert_eq!(status["hub_node"], "fixture");
    assert!(HubClient::new(&format!("http://{host}:{port}"), &secret).is_err());
    serving.abort();
}

#[tokio::test]
async fn forget_on_a_device_removes_only_its_own_pairing_and_token_never_another_devices() {
    let dir = scratch("forget-device");
    let node = dir.join("node");
    sync_store::set_enabled(&node, true).unwrap();
    let (listener, port) = listener().await;
    let hub = serve(&dir, &node, listener, port);
    let state = hub.server.config.state_dir.clone();
    let mut homes = Vec::new();
    for name in ["laptop", "desktop"] {
        let home = dir.join(name);
        std::fs::create_dir_all(&home).unwrap();
        let (id, secret) = auth::add_device_of(&state, name, auth::DeviceKind::Sync).unwrap();
        DeviceFile { device: id, name: name.to_string(), secret, port, local: false }.save(&home).unwrap();
        homes.push(home);
    }
    let (laptop, desktop) = (&homes[0], &homes[1]);
    rollout(desktop, KEPT, "/home/u/app");
    publish(desktop, &hub.base(), Settings::default()).await;
    let mine = DeviceFile::load(laptop).unwrap();
    let theirs = DeviceFile::load(desktop).unwrap();

    assert_eq!(run_cli(&args(&["forget"]), environment(laptop, &dir.join("home-l"), false)).await, 0);

    assert!(!laptop.join("sync").exists(), "the laptop's pairing and state are gone");
    assert!(HubClient::new(&hub.base(), &mine.secret).unwrap().status().await.is_err(), "the laptop's token is revoked");
    let ids: Vec<String> = auth::load_devices(&state).into_iter().map(|device| device.id).collect();
    assert!(ids.contains(&theirs.device) && !ids.contains(&mine.device), "{ids:?}");
    assert!(HubClient::new(&hub.base(), &theirs.secret).unwrap().status().await.is_ok(), "the desktop still opens the hub");
    assert_eq!(DeviceFile::load(desktop), Some(theirs), "the desktop's pairing is untouched");
    assert_eq!(hub.server.sync_store().unwrap().threads().len(), 1, "the hub's store is untouched");
    assert!(sync_store::hub_dir(&node).join("hub.json").exists());
}

#[tokio::test]
async fn exclude_keeps_the_canonical_folder_in_the_user_config_and_its_threads_off_the_hub() {
    let dir = scratch("exclude");
    let work = dir.join("work");
    std::fs::create_dir_all(work.join("secret")).unwrap();
    std::os::unix::fs::symlink(work.join("secret"), work.join("alias")).unwrap();
    std::env::set_current_dir(&work).unwrap();
    let node = dir.join("node");
    let env = environment(&node, &dir.join("home"), true);

    // A relative folder, then the same folder through a symlink: one canonical entry.
    assert_eq!(run_cli(&args(&["exclude", "secret"]), env.clone()).await, 0);
    assert_eq!(run_cli(&args(&["exclude", "alias"]), env.clone()).await, 0);
    let canonical = work.join("secret").canonicalize().unwrap();
    let config = std::fs::read_to_string(setup().join("home/.config/dreamference/config.toml")).unwrap();
    assert_eq!(config.matches(&*canonical.to_string_lossy()).count(), 1, "{config}");
    let settings = Settings::load();
    assert_eq!(settings.exclude, [canonical.clone()]);

    // The next cycle with what the command wrote publishes nothing from the folder.
    sync_store::set_enabled(&node, true).unwrap();
    let (listener, port) = listener().await;
    let hub = serve(&dir, &node, listener, port);
    let laptop = dir.join("laptop");
    std::fs::create_dir_all(&laptop).unwrap();
    let (id, secret) = auth::add_device_of(&hub.server.config.state_dir, "laptop", auth::DeviceKind::Sync).unwrap();
    DeviceFile { device: id, name: "laptop".into(), secret, port, local: false }.save(&laptop).unwrap();
    rollout(&laptop, SECRET, &canonical.to_string_lossy());
    rollout(&laptop, MINE, "/home/u/app");
    publish(&laptop, &hub.base(), settings).await;
    let store = hub.server.sync_store().unwrap();
    let ids: Vec<String> = store.threads().iter().map(|view| view.current.thread.clone()).collect();
    assert_eq!(ids, [MINE]);
    assert!(store.record(SECRET).is_none());
}

#[tokio::test]
async fn disable_from_another_home_leaves_the_main_unit() {
    let _ = setup();
    let dir = scratch("other-home");
    let (other, home) = (dir.join("other"), dir.join("home"));
    let unit = home.join(".config/systemd/user/ragon-sync.service");
    write(&unit, "main account's unit");

    let (_listener, port) = listener().await;
    assert_eq!(run_cli(&args(&["enable", "--port", &port.to_string()]), environment(&other, &home, true)).await, 0);
    assert_eq!(std::fs::read_to_string(&unit).unwrap(), "main account's unit", "enable wrote over it");

    assert_eq!(run_cli(&args(&["disable"]), environment(&other, &home, true)).await, 0);
    assert!(!sync_store::enabled(&other), "the named folder's hub is off");
    assert_eq!(std::fs::read_to_string(&unit).unwrap(), "main account's unit", "disable removed it");
}
