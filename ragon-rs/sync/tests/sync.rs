//! `ragon sync` end to end (specs/DREAMFERENCE_RAGON_SYNC.md §13): a real `ragon web` hub on an
//! ephemeral loopback port, sync agents over HTTP, scratch homes, and a stand-in for `ragon` that
//! records Codex's commands instead of running them. No real network, no real `ragon`, no real
//! `~/.ragon`.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use ragon_sync::agent::Agent;
use ragon_sync::client::HubClient;
use ragon_sync::config::DeviceFile;
use ragon_sync::config::Settings;
use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use ragon_web_server::sync_store;
use serde_json::Value;

const THREAD: &str = "01501d9e-35a4-7942-99ae-c3151dc137cc";
const EXEC: &str = "01501d9e-35a4-7942-99ae-c3151dc1eeee";
const REVERTED: &str = "01501d9e-35a4-7942-99ae-c3151dc14e4e";
const SECRET_PROJECT: &str = "01501d9e-35a4-7942-99ae-c3151dc15ec7";

struct Scratch {
    dir: PathBuf,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn scratch(tag: &str) -> Scratch {
    let dir = PathBuf::from("/tmp").join(format!("ls-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch { dir }
}

const DAY: u64 = 24 * 60 * 60;

fn archived_path(home: &Path) -> PathBuf {
    home.join("archived_sessions").join(rollout_path(home, THREAD).file_name().unwrap())
}

/// A stand-in for `ragon`: records every command line in `calls`, and does what Codex's `delete` and
/// `archive` do to the files (remove the thread's rollouts, move them), so the agent sees the result.
fn fake_ragon(dir: &Path, codex_home: &Path) -> PathBuf {
    let path = dir.join("ragon");
    std::fs::write(
        &path,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{calls}'\n\
             if [ \"$1\" = delete ]; then find '{home}' -name \"rollout-*$3*\" -delete; fi\n\
             if [ \"$1\" = archive ]; then\n\
               mkdir -p '{home}/archived_sessions'\n\
               moved=$(find '{home}/sessions' -type f \\( -name \"rollout-*-$2.jsonl\" -o -name \"rollout-*-$2.jsonl.zst\" -o -name \"rollout-*-${{2}}_*.jsonl*\" \\) -exec mv {{}} '{home}/archived_sessions/' \\; -print)\n\
               [ -n \"$moved\" ] || exit 1\n\
             fi\n\
             exit 0\n",
            calls = dir.join("calls").display(),
            home = codex_home.display()
        ),
    )
    .unwrap();
    make_executable(&path);
    path
}

/// Mark a stand-in script runnable (unix only; Windows has no execute bit).
#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) {}

fn calls(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("calls")).unwrap_or_default().lines().map(str::to_string).collect()
}

struct Hub {
    server: Arc<Server>,
    base: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Drop for Hub {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

/// A `ragon web` on loopback with the hub on, as `ragon sync enable` leaves the node.
async fn hub(dir: &Path, enabled: bool) -> Hub {
    let codex_home = dir.join("node");
    if enabled {
        sync_store::set_enabled(&codex_home, true).unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = Config {
        user_config: Some(dir.join("user/.config/dreamference/config.toml")),
        ..Config::for_test(&dir, codex_home.clone(), port)
    };
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    Hub { server, base: format!("http://127.0.0.1:{port}"), stop: Some(stop) }
}

/// A device paired with the hub: its own home with a device file, as `ragon sync enable` leaves it.
fn device(dir: &Path, hub: &Hub, name: &str) -> (PathBuf, PathBuf) {
    let codex_home = dir.join(name);
    std::fs::create_dir_all(&codex_home).unwrap();
    let (id, secret) = auth::add_device_of(&hub.server.config.state_dir, name, auth::DeviceKind::Sync).unwrap();
    DeviceFile { device: id, name: name.to_string(), secret, port: 0, local: false }.save(&codex_home).unwrap();
    let ragon = fake_ragon(&dir.join(format!("{name}-bin")).tap_mkdir(), &codex_home);
    (codex_home, ragon)
}

trait TapMkdir {
    fn tap_mkdir(self) -> Self;
}

impl TapMkdir for PathBuf {
    fn tap_mkdir(self) -> Self {
        std::fs::create_dir_all(&self).unwrap();
        self
    }
}

fn rollout_path(codex_home: &Path, id: &str) -> PathBuf {
    codex_home.join("sessions/2015/10/22").join(format!("rollout-2015-10-22T10-00-00-{id}.jsonl"))
}

fn meta_line(id: &str, source: &str, cwd: &str) -> String {
    format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"{cwd}\",\"source\":\"{source}\"}}}}\n")
}

fn said(who: &str, text: &str) -> String {
    format!("{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"item_completed\",\"item\":{{\"type\":\"{who}\",\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}}}\n")
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn append(path: &Path, text: &str) {
    use std::io::Write;
    std::fs::OpenOptions::new().append(true).open(path).unwrap().write_all(text.as_bytes()).unwrap();
}

async fn get(hub: &Hub, path: &str, cookie: Option<&str>) -> (u16, Value) {
    let mut request = reqwest::Client::new().get(format!("{}{path}", hub.base));
    if let Some(cookie) = cookie {
        request = request.header("Cookie", cookie);
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap_or(Value::Null))
}

async fn post(hub: &Hub, path: &str, cookie: &str) -> u16 {
    reqwest::Client::new()
        .post(format!("{}{path}", hub.base))
        .header("Cookie", cookie)
        .header("Origin", &hub.base)
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// A phone's device cookie, with its scope. Since sign-in replaced pairing a paired browser opens
/// nothing; the device cookies that still open the hub (and carry a scope) are the Signal bridges'.
fn phone(hub: &Hub, scope: auth::Scope) -> String {
    let state = &hub.server.config.state_dir;
    let (id, token) = auth::add_device(state, "signal-phone").unwrap();
    auth::set_scope(state, &id, scope).unwrap();
    format!("{}={token}", auth::DEVICE_COOKIE)
}

fn agent(codex_home: &Path, ragon: &Path, settings: Settings) -> Agent {
    Agent::load(codex_home, ragon, settings).expect("a paired device")
}

fn client(hub: &Hub, codex_home: &Path) -> HubClient {
    HubClient::new(&hub.base, &DeviceFile::load(codex_home).unwrap().secret).unwrap()
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            } else {
                found.push(entry.path());
            }
        }
    }
    found.sort();
    found
}

#[tokio::test]
async fn a_thread_started_on_the_laptop_is_on_the_hub_within_seconds_and_grows_there() {
    let scratch = scratch("publish");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "vscode", "/home/u/app"), said("UserMessage", "Fix the login redirect")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    let started = Instant::now();
    let report = agent.cycle(&hub_client).await;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let browser = phone(&hub, auth::Scope::Control);
    let (status, listed) = get(&hub, "/api/sync/threads", Some(&browser)).await;
    assert!(started.elapsed() < Duration::from_secs(5), "the acceptance bar is five seconds");
    assert_eq!(status, 200);
    let thread = &listed["threads"][0];
    assert_eq!((thread["thread"].as_str(), thread["title"].as_str(), thread["owner_name"].as_str()), (Some(THREAD), Some("Fix the login redirect"), Some("laptop")));
    // A partial line waits for its end; whole lines go up on the next cycle.
    append(&path, &said("AgentMessage", "Done: the redirect keeps the query."));
    append(&path, "{\"type\":\"event_msg\",\"pay");
    agent.cycle(&hub_client).await;
    let (_, shown) = get(&hub, &format!("/api/sync/threads/{THREAD}"), Some(&browser)).await;
    let texts: Vec<&str> = shown["items"].as_array().unwrap().iter().map(|item| item["text"].as_str().unwrap()).collect();
    assert_eq!(texts, ["Fix the login redirect", "Done: the redirect keeps the query."]);
    let on_disk = std::fs::read(&path).unwrap();
    let held = hub.server.sync_store().unwrap().record(THREAD).unwrap();
    assert_eq!(held.length as usize, on_disk.len() - "{\"type\":\"event_msg\",\"pay".len());
    assert_eq!(held.hash, sync_store::prefix_hash(&on_disk[..held.length as usize]));
    // Nothing of the hub's was written into the laptop's store: only its own sync folder.
    let written: Vec<PathBuf> = files_under(&laptop).into_iter().filter(|file| !file.starts_with(laptop.join("sessions"))).collect();
    assert!(written.iter().all(|file| file.starts_with(laptop.join("sync"))), "{written:?}");
    assert!(calls(&scratch.dir.join("laptop-bin")).is_empty());
}

#[tokio::test]
async fn exec_sessions_and_excluded_folders_never_reach_the_hub() {
    let scratch = scratch("held");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    write(&rollout_path(&laptop, THREAD), &format!("{}{}", meta_line(THREAD, "cli", "/home/u/app"), said("UserMessage", "hello")));
    write(&rollout_path(&laptop, EXEC), &format!("{}{}", meta_line(EXEC, "exec", "/home/u/app"), said("UserMessage", "a script")));
    write(&rollout_path(&laptop, SECRET_PROJECT), &format!("{}{}", meta_line(SECRET_PROJECT, "vscode", "/home/u/secret/x"), said("UserMessage", "secret")));
    let settings = Settings { exclude: vec![PathBuf::from("/home/u/secret")], ..Settings::default() };
    let mut agent = agent(&laptop, &ragon, settings);
    agent.cycle(&client(&hub, &laptop)).await;
    let store = hub.server.sync_store().unwrap();
    let ids: Vec<String> = store.threads().iter().map(|view| view.current.thread.clone()).collect();
    assert_eq!(ids, [THREAD]);
    // On the wire too: the hub never received a byte of them.
    for held in [EXEC, SECRET_PROJECT] {
        assert!(store.record(held).is_none());
        assert!(!sync_store::hub_dir(&hub.server.config.codex_home).join("rollouts").join(format!("{held}.jsonl")).exists());
    }
    // `[sync] exec = true` publishes `ragon exec` sessions too.
    agent.settings = Settings { exec: true, ..agent.settings.clone() };
    agent.cycle(&client(&hub, &laptop)).await;
    assert!(store.record(EXEC).is_some());
    // A folder excluded after its thread was published: taken off the hub, kept on the laptop.
    agent.settings.exclude.push(PathBuf::from("/home/u/app"));
    agent.cycle(&client(&hub, &laptop)).await;
    assert!(store.threads().is_empty());
    assert!(rollout_path(&laptop, THREAD).exists());
    assert!(calls(&scratch.dir.join("laptop-bin")).is_empty(), "a withdrawal deletes nothing on the device");
}

#[tokio::test]
async fn a_withdrawal_that_could_not_reach_the_hub_is_tried_again() {
    let scratch = scratch("withdraw-retry");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    write(&rollout_path(&laptop, THREAD), &format!("{}{}", meta_line(THREAD, "cli", "/home/u/app"), said("UserMessage", "hello")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    agent.cycle(&client(&hub, &laptop)).await;
    let store = hub.server.sync_store().unwrap();
    assert_eq!(store.threads().len(), 1);
    // The folder is excluded while the laptop is away from the node: the withdrawal fails.
    agent.settings.exclude.push(PathBuf::from("/home/u/app"));
    let away = HubClient::new("http://127.0.0.1:1", &DeviceFile::load(&laptop).unwrap().secret).unwrap();
    let report = agent.cycle(&away).await;
    assert!(!report.errors.is_empty());
    assert_eq!(store.threads().len(), 1);
    // Back on the node's network, the next cycle takes it off the hub.
    let report = agent.cycle(&client(&hub, &laptop)).await;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(store.threads().is_empty());
}

// Drives a `/bin/sh` stand-in for `ragon`: there is no shell script to run on Windows.
#[cfg(unix)]
#[tokio::test]
async fn a_deletion_anywhere_is_a_deletion_everywhere() {
    let scratch = scratch("delete");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let other = "01501d9e-35a4-7942-99ae-c3151dc10002";
    write(&rollout_path(&laptop, THREAD), &format!("{}{}", meta_line(THREAD, "vscode", "/w"), said("UserMessage", "one")));
    write(&rollout_path(&laptop, other), &format!("{}{}", meta_line(other, "cli", "/w"), said("UserMessage", "two")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    let store = hub.server.sync_store().unwrap();
    assert_eq!(store.threads().len(), 2);
    // From the phone: the hub's copy goes now, the laptop archives its copy on the next cycle.
    let browser = phone(&hub, auth::Scope::Control);
    assert_eq!(post(&hub, &format!("/api/sync/threads/{THREAD}/delete"), &browser).await, 200);
    assert!(store.record(THREAD).is_none());
    let report = agent.cycle_with_clock(&hub_client, || DAY).await;
    assert!(archived_path(&laptop).is_file(), "acknowledged copy was not archived");
    agent.cycle_with_clock(&hub_client, || 8 * DAY - 1).await;
    assert!(archived_path(&laptop).is_file(), "copy disappeared before seven days");
    agent.cycle_with_clock(&hub_client, || 8 * DAY).await;
    assert!(!archived_path(&laptop).exists(), "unchanged archive survived the deadline");
    assert_eq!(calls(&scratch.dir.join("laptop-bin")), [format!("archive {THREAD}"), format!("delete --force {THREAD}")]);
    assert!(report.applied.iter().any(|line| line.contains(THREAD)));
    assert!(!rollout_path(&laptop, THREAD).exists());
    // On the laptop (`ragon delete` there): gone from the hub after two scans without it.
    std::fs::remove_file(rollout_path(&laptop, other)).unwrap();
    agent.cycle(&hub_client).await;
    assert!(store.record(other).is_some(), "one scan without it is not yet a deletion");
    let report = agent.cycle(&hub_client).await;
    assert_eq!(report.deleted_on_hub, [other]);
    assert!(store.threads().is_empty());
    assert_eq!(store.manifest(0).tombstones.len(), 2);
    // The deleted thread is never published again.
    write(&rollout_path(&laptop, THREAD), &format!("{}{}", meta_line(THREAD, "vscode", "/w"), said("UserMessage", "one")));
    agent.cycle(&hub_client).await;
    assert!(store.record(THREAD).is_none());
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "bug #4901"]
async fn remote_delete_and_archive_are_retried_after_a_local_failure() {
    let scratch = scratch("retry-remote-decisions");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let other = "01501d9e-35a4-7942-99ae-c3151dc10002";
    let deleted = rollout_path(&laptop, THREAD);
    let archived = rollout_path(&laptop, other);
    for (id, path) in [(THREAD, &deleted), (other, &archived)] {
        write(path, &format!("{}{}", meta_line(id, "cli", "/w"), said("UserMessage", "hello")));
    }
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    let store = hub.server.sync_store().unwrap();
    assert_eq!(store.threads().len(), 2);

    let parked = ragon.with_extension("parked");
    std::fs::rename(&ragon, &parked).unwrap();
    let browser = phone(&hub, auth::Scope::Control);
    assert_eq!(post(&hub, &format!("/api/sync/threads/{THREAD}/delete"), &browser).await, 200);
    let response = reqwest::Client::new()
        .post(format!("{}/api/sync/threads/{other}/meta", hub.base))
        .header("Cookie", &browser)
        .header("Origin", &hub.base)
        .json(&serde_json::json!({ "archived": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let failed = agent.cycle(&hub_client).await;
    assert!(failed.errors.iter().any(|error| error.contains(&format!("could not delete {THREAD}"))), "{:?}", failed.errors);
    assert!(failed.errors.iter().any(|error| error.contains(&format!("could not archive {other}"))), "{:?}", failed.errors);
    assert!(deleted.is_file() && archived.is_file());

    std::fs::rename(&parked, &ragon).unwrap();
    for _ in 0..2 {
        agent.cycle(&hub_client).await;
    }
    let moved = laptop.join("archived_sessions").join(archived.file_name().unwrap());
    assert_eq!(
        (deleted.exists(), archived.exists(), moved.is_file()),
        (false, false, true),
        "both phone decisions must take effect on the owner after the local command recovers",
    );
}

// Drives a `/bin/sh` stand-in for `ragon`: there is no shell script to run on Windows.
#[cfg(unix)]
#[tokio::test]
async fn a_watch_device_may_read_but_not_delete_and_archiving_reaches_the_owner() {
    let scratch = scratch("scopes");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    write(&rollout_path(&laptop, THREAD), &format!("{}{}", meta_line(THREAD, "vscode", "/w"), said("UserMessage", "one")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    let watcher = phone(&hub, auth::Scope::Watch);
    assert_eq!(get(&hub, &format!("/api/sync/threads/{THREAD}"), Some(&watcher)).await.0, 200);
    assert_eq!(post(&hub, &format!("/api/sync/threads/{THREAD}/delete"), &watcher).await, 403);
    // An agent narrowed to watching may publish its own threads, but not delete another's.
    let (desktop, _) = device(&scratch.dir, &hub, "desktop");
    let desktop_id = DeviceFile::load(&desktop).unwrap().device;
    auth::set_scope(&hub.server.config.state_dir, &desktop_id, auth::Scope::Watch).unwrap();
    assert!(client(&hub, &desktop).delete(THREAD).await.unwrap_err().contains("403"));
    assert!(hub.server.sync_store().unwrap().record(THREAD).is_some());
    let controller = phone(&hub, auth::Scope::Control);
    let archive = reqwest::Client::new()
        .post(format!("{}/api/sync/threads/{THREAD}/meta", hub.base))
        .header("Cookie", &controller)
        .header("Origin", &hub.base)
        .json(&serde_json::json!({ "archived": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(archive.status().as_u16(), 200);
    agent.cycle(&hub_client).await;
    assert_eq!(calls(&scratch.dir.join("laptop-bin")), [format!("archive {THREAD}")]);
    // Applied once, and it holds: the next cycle sees the rollout archived, as the hub says.
    agent.cycle(&hub_client).await;
    assert_eq!(calls(&scratch.dir.join("laptop-bin")).len(), 1);
    assert!(hub.server.sync_store().unwrap().threads()[0].current.archived);
}

#[tokio::test]
async fn names_and_archive_state_follow_the_owner() {
    let scratch = scratch("meta");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    write(&rollout_path(&laptop, THREAD), &format!("{}{}", meta_line(THREAD, "vscode", "/w"), said("UserMessage", "one")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    write(&laptop.join("session_index.jsonl"), &format!("{{\"id\":\"{THREAD}\",\"thread_name\":\"Login fix\",\"updated_at\":\"t\"}}\n"));
    // Archived on the laptop: Codex moves the rollout into `archived_sessions/`.
    let archived = laptop.join("archived_sessions").join(rollout_path(&laptop, THREAD).file_name().unwrap());
    std::fs::create_dir_all(archived.parent().unwrap()).unwrap();
    std::fs::rename(rollout_path(&laptop, THREAD), &archived).unwrap();
    agent.cycle(&hub_client).await;
    let store = hub.server.sync_store().unwrap();
    let view = &store.threads()[0];
    assert_eq!((view.title(), view.current.archived), ("Login fix".to_string(), true));
    assert!(calls(&scratch.dir.join("laptop-bin")).is_empty(), "its own change is not applied back");
    // A name gone from Codex's index (its entries rewritten) does not unname the thread.
    write(&laptop.join("session_index.jsonl"), "");
    let report = agent.cycle(&hub_client).await;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(store.threads()[0].title(), "Login fix");
}

#[tokio::test]
async fn a_second_device_publishing_the_same_thread_gets_a_continued_one() {
    let scratch = scratch("split");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, laptop_ragon) = device(&scratch.dir, &hub, "laptop");
    let (desktop, desktop_ragon) = device(&scratch.dir, &hub, "desktop");
    let opening = format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "Plan the release"));
    write(&rollout_path(&laptop, THREAD), &opening);
    write(&rollout_path(&desktop, THREAD), &format!("{opening}{}", said("UserMessage", "and on the desktop")));
    agent(&laptop, &laptop_ragon, Settings::default()).cycle(&client(&hub, &laptop)).await;
    let mut second = agent(&desktop, &desktop_ragon, Settings::default());
    second.cycle(&client(&hub, &desktop)).await;
    second.cycle(&client(&hub, &desktop)).await;
    let store = hub.server.sync_store().unwrap();
    let threads = store.threads();
    assert_eq!(threads.len(), 2);
    let continued = threads.iter().find(|view| view.current.owner_name == "desktop").unwrap();
    assert_eq!(continued.current.fork_of.as_deref(), Some(THREAD));
    assert_eq!(continued.title(), "Plan the release (continued on desktop)");
    assert_eq!(store.record(THREAD).unwrap().length as usize, opening.len(), "the two transcripts are never merged");
}

#[tokio::test]
async fn an_agent_that_lost_its_state_resumes_where_the_hub_is() {
    let scratch = scratch("resume");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    agent(&laptop, &ragon, Settings::default()).cycle(&client(&hub, &laptop)).await;
    std::fs::remove_file(laptop.join("sync/agent.json")).unwrap();
    append(&path, &said("AgentMessage", "two"));
    let mut fresh = agent(&laptop, &ragon, Settings::default());
    for _ in 0..3 {
        let report = fresh.cycle(&client(&hub, &laptop)).await;
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    let store = hub.server.sync_store().unwrap();
    assert_eq!(store.record(THREAD).unwrap().length, std::fs::metadata(&path).unwrap().len());
    assert_eq!(store.threads().len(), 1);
}

#[tokio::test]
async fn compressed_rollouts_publish_their_bytes() {
    let scratch = scratch("zst");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let text = format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "old thread"));
    let path = rollout_path(&laptop, THREAD);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path.with_extension("jsonl.zst"), zstd::encode_all(text.as_bytes(), 3).unwrap()).unwrap();
    agent(&laptop, &ragon, Settings::default()).cycle(&client(&hub, &laptop)).await;
    let record = hub.server.sync_store().unwrap().record(THREAD).unwrap();
    assert_eq!(record.hash, sync_store::prefix_hash(text.as_bytes()));
}

#[tokio::test]
async fn with_the_hub_off_no_sync_route_answers_and_nothing_is_written() {
    let scratch = scratch("off");
    let hub = hub(&scratch.dir, false).await;
    let browser = phone(&hub, auth::Scope::Control);
    for path in ["/api/sync/status", "/api/sync/threads", "/api/sync/manifest", &format!("/api/sync/threads/{THREAD}")] {
        assert_eq!(get(&hub, path, Some(&browser)).await.0, 404, "{path}");
    }
    let pair = reqwest::Client::new()
        .post(format!("{}/api/sync/pair", hub.base))
        .header("Origin", &hub.base)
        .json(&serde_json::json!({ "code": "12345678", "name": "x" }))
        .send()
        .await
        .unwrap();
    assert_eq!(pair.status().as_u16(), 404);
    assert!(!sync_store::hub_dir(&hub.server.config.codex_home).exists());
    // And a device that never paired has no agent.
    let home = scratch.dir.join("never");
    std::fs::create_dir_all(&home).unwrap();
    assert!(Agent::load(&home, Path::new("/bin/false"), Settings::default()).is_none());
    assert!(!home.join("sync").exists());
}

#[tokio::test]
async fn an_agent_pairs_with_a_code_and_its_secret_opens_only_the_sync_routes() {
    let scratch = scratch("pair");
    let hub = hub(&scratch.dir, true).await;
    assert!(ragon_sync::client::pair(&hub.base, "00000000", "laptop").await.unwrap_err().contains("wrong or has expired"));
    let code = auth::issue_pairing_code(&hub.server.config.state_dir).unwrap();
    let (device, secret) = ragon_sync::client::pair(&hub.base, &code, "laptop").await.unwrap();
    assert!(ragon_sync::client::pair(&hub.base, &code, "again").await.is_err(), "a code works once");
    let paired = auth::load_devices(&hub.server.config.state_dir).into_iter().find(|d| d.id == device).unwrap();
    assert_eq!((paired.kind, paired.scope), (auth::DeviceKind::Sync, auth::Scope::Control));
    let hub_client = HubClient::new(&hub.base, &secret).unwrap();
    assert_eq!(hub_client.status().await.unwrap()["caller"]["device"], device.as_str());
    // As a bearer credential anywhere else, or as a cookie, it opens nothing.
    let http = reqwest::Client::new();
    for path in ["/", "/api/night/status", "/devices", "/healthz"] {
        let status = http.get(format!("{}{path}", hub.base)).bearer_auth(&secret).send().await.unwrap().status();
        assert_eq!(status.as_u16(), 401, "{path}");
    }
    let as_cookie = format!("{}={secret}", auth::DEVICE_COOKIE);
    assert_eq!(get(&hub, "/api/sync/threads", Some(&as_cookie)).await.0, 401);
    // `ragon sync forget` ends it.
    hub_client.forget().await.unwrap();
    assert!(hub_client.status().await.is_err());
}

#[tokio::test]
async fn an_archive_codex_did_not_carry_out_is_not_published_back_over_the_hubs() {
    let scratch = scratch("stuck");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, _) = device(&scratch.dir, &hub, "laptop");
    // A `ragon` whose `archive` succeeds and moves nothing (a loaded thread, say).
    let ragon = scratch.dir.join("still-ragon");
    std::fs::write(&ragon, "#!/bin/sh\nexit 0\n").unwrap();
    make_executable(&ragon);
    write(&rollout_path(&laptop, THREAD), &format!("{}{}", meta_line(THREAD, "vscode", "/w"), said("UserMessage", "one")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    let controller = phone(&hub, auth::Scope::Control);
    let archive = reqwest::Client::new()
        .post(format!("{}/api/sync/threads/{THREAD}/meta", hub.base))
        .header("Cookie", &controller)
        .header("Origin", &hub.base)
        .json(&serde_json::json!({ "archived": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(archive.status().as_u16(), 200);
    for _ in 0..3 {
        agent.cycle(&hub_client).await;
    }
    assert!(hub.server.sync_store().unwrap().threads()[0].current.archived, "the phone's choice stands");
}

/// A hub nobody answers at: whatever the agent tries to send there shows in its report.
fn away(codex_home: &Path) -> HubClient {
    HubClient::new("http://127.0.0.1:1", &DeviceFile::load(codex_home).unwrap().secret).unwrap()
}

fn tried_to_send(report: &ragon_sync::agent::Report, id: &str) -> bool {
    report.errors.iter().any(|err| err.starts_with("rollout-") && err.contains(id))
}

#[tokio::test]
async fn a_thread_the_hub_answered_as_deleted_is_never_sent_again() {
    let scratch = scratch("gone");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    agent(&laptop, &ragon, Settings::default()).cycle(&client(&hub, &laptop)).await;
    // Deleted from the phone while the laptop had lost its state: its upload is answered as gone.
    std::fs::remove_file(laptop.join("sync/agent.json")).unwrap();
    let browser = phone(&hub, auth::Scope::Control);
    assert_eq!(post(&hub, &format!("/api/sync/threads/{THREAD}/delete"), &browser).await, 200);
    let mut fresh = agent(&laptop, &ragon, Settings::default());
    let report = fresh.cycle(&client(&hub, &laptop)).await;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    // From then on the agent does not even try.
    append(&path, &said("AgentMessage", "two"));
    let report = fresh.cycle(&away(&laptop)).await;
    assert!(!tried_to_send(&report, THREAD), "{:?}", report.errors);
}

#[tokio::test]
async fn a_rollout_whose_folder_is_not_known_yet_stays_on_the_device() {
    let scratch = scratch("no-meta");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    // No `session_meta` first: its folder, and so whether it is excluded, is not known.
    write(&path, &said("UserMessage", "secret plans"));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    let store = hub.server.sync_store().unwrap();
    assert!(store.record(THREAD).is_none());
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "secret plans")));
    agent.cycle(&hub_client).await;
    assert!(store.record(THREAD).is_some(), "read again once Codex wrote its meta");
}

#[tokio::test]
async fn a_rollout_with_no_whole_line_yet_is_no_thread_on_the_hub() {
    let scratch = scratch("no-line");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    write(&rollout_path(&laptop, THREAD), meta_line(THREAD, "cli", "/w").trim_end());
    let report = agent(&laptop, &ragon, Settings::default()).cycle(&client(&hub, &laptop)).await;
    assert!(report.published.is_empty(), "{:?}", report.published);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[tokio::test]
async fn an_excluded_thread_asks_nothing_of_the_hub_and_its_later_name_stays_here() {
    let scratch = scratch("excluded-name");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    write(&rollout_path(&laptop, THREAD), &format!("{}{}", meta_line(THREAD, "cli", "/home/u/app"), said("UserMessage", "hello")));
    write(&rollout_path(&laptop, SECRET_PROJECT), &format!("{}{}", meta_line(SECRET_PROJECT, "cli", "/home/u/secret/x"), said("UserMessage", "secret")));
    let settings = Settings { exclude: vec![PathBuf::from("/home/u/secret")], ..Settings::default() };
    let mut agent = agent(&laptop, &ragon, settings);
    let hub_client = client(&hub, &laptop);
    let report = agent.cycle(&hub_client).await;
    assert!(report.errors.is_empty(), "never published, so nothing to withdraw: {:?}", report.errors);
    // Excluded after it was published: withdrawn, and a name given later does not follow it.
    agent.settings.exclude.push(PathBuf::from("/home/u/app"));
    agent.cycle(&hub_client).await;
    let store = hub.server.sync_store().unwrap();
    assert!(store.threads().is_empty());
    write(&laptop.join("session_index.jsonl"), &format!("{{\"id\":\"{THREAD}\",\"thread_name\":\"Secret name\",\"updated_at\":\"t\"}}\n"));
    let report = agent.cycle(&hub_client).await;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(store.threads().is_empty());
}

#[tokio::test]
async fn a_rollout_rewritten_shorter_is_refused_and_the_hub_keeps_its_copy() {
    let scratch = scratch("shorter");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    let longer = format!("{}{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one"), said("AgentMessage", "two"));
    write(&path, &longer);
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    let report = agent.cycle(&hub_client).await;
    assert!(report.errors.iter().any(|err| err.contains("rewritten")), "{:?}", report.errors);
    assert_eq!(hub.server.sync_store().unwrap().record(THREAD).unwrap().length as usize, longer.len());
}

#[tokio::test]
async fn restored_device_rollout_reports_stable_divergence() {
    let scratch = scratch("restore-conflict");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let hub_client = client(&hub, &laptop);
    let path = rollout_path(&laptop, THREAD);
    let state_path = laptop.join("sync/agent.json");
    let base = format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "start"));
    write(&path, &base);
    let mut before_restore = agent(&laptop, &ragon, Settings::default());
    assert_eq!(before_restore.cycle(&hub_client).await.uploads, 1);
    let snapshot = std::fs::read(&state_path).unwrap();
    let hub_copy = format!("{base}{}", said("AgentMessage", "answer from the original history"));
    write(&path, &hub_copy);
    assert_eq!(before_restore.cycle(&hub_client).await.uploads, 1);
    drop(before_restore);

    std::fs::write(&state_path, snapshot).unwrap();
    let local_copy = format!("{base}{}", said("AgentMessage", "different answer from the restored history"));
    write(&path, &local_copy);
    let other = rollout_path(&laptop, SECRET_PROJECT);
    write(&other, &format!("{}{}", meta_line(SECRET_PROJECT, "cli", "/w"), said("UserMessage", "another thread")));
    let mut first = agent(&laptop, &ragon, Settings::default());
    let report = first.cycle(&hub_client).await;
    let store = hub.server.sync_store().unwrap();
    assert_eq!(report.uploads, 1, "the other conversation syncs");
    assert!(store.record(SECRET_PROJECT).is_some());
    first.write_status(hub_client.base(), None, &report, 0);
    let status_path = ragon_sync::agent::status_path(&laptop);
    let read_status = || serde_json::from_slice::<Value>(&std::fs::read(&status_path).unwrap()).unwrap();
    let conflicts = read_status()["conflicts"].clone();
    assert_eq!(conflicts.as_array().map(Vec::len), Some(1));
    assert!(conflicts[0].as_str().unwrap().contains(&format!("ragon fork {THREAD}")));
    assert!(report.errors.is_empty(), "a held conflict is separate from transient sync errors");
    drop(first);

    append(&other, &said("AgentMessage", "the other thread still grows"));
    let mut restarted = agent(&laptop, &ragon, Settings::default());
    let report = restarted.cycle(&hub_client).await;
    assert_eq!(report.uploads, 1);
    restarted.write_status(hub_client.base(), None, &report, 0);
    assert_eq!(read_status()["conflicts"], conflicts);
    assert!(report.errors.is_empty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), local_copy);
    assert_eq!(store.record(THREAD).unwrap().hash, sync_store::prefix_hash(hub_copy.as_bytes()));
}

/// A hub, and a device whose agent holds `THREAD` as a conflict: its older folder came back, or its
/// state was lost (`lost`), while the hub kept a history this device's file does not continue.
async fn held_conflict(tag: &str, lost: bool) -> (Scratch, Hub, PathBuf, Agent) {
    let scratch = scratch(tag);
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let hub_client = client(&hub, &laptop);
    let path = rollout_path(&laptop, THREAD);
    let state_path = laptop.join("sync/agent.json");
    let base = format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "start"));
    write(&path, &base);
    let mut before = agent(&laptop, &ragon, Settings::default());
    before.cycle(&hub_client).await;
    let snapshot = std::fs::read(&state_path).unwrap();
    append(&path, &said("AgentMessage", "the hub's history"));
    before.cycle(&hub_client).await;
    drop(before);
    if lost {
        std::fs::remove_file(&state_path).unwrap();
    } else {
        std::fs::write(&state_path, snapshot).unwrap();
    }
    write(&path, &format!("{base}{}", said("AgentMessage", "another history, longer than the hub's own")));
    let mut held = agent(&laptop, &ragon, Settings::default());
    let report = held.cycle(&hub_client).await;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(shown_conflicts(&mut held, &laptop), 1, "held after the first cycle");
    (scratch, hub, laptop, held)
}

/// How many conflicts `ragon sync status` shows.
fn shown_conflicts(agent: &mut Agent, codex_home: &Path) -> usize {
    agent.write_status("hub", None, &Default::default(), 0);
    let status: Value = serde_json::from_slice(&std::fs::read(ragon_sync::agent::status_path(codex_home)).unwrap()).unwrap();
    status["conflicts"].as_array().unwrap().len()
}

#[tokio::test]
async fn excluding_the_folder_of_a_held_conversation_takes_it_off_the_hub() {
    for lost in [false, true] {
        let (_scratch, hub, laptop, mut agent) = held_conflict("held-exclude", lost).await;
        agent.settings.exclude.push(PathBuf::from("/w"));
        let report = agent.cycle(&client(&hub, &laptop)).await;
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(hub.server.sync_store().unwrap().record(THREAD).is_none(), "withdrawn, state lost: {lost}");
        assert!(rollout_path(&laptop, THREAD).is_file(), "kept here");
        assert_eq!(shown_conflicts(&mut agent, &laptop), 0);
    }
}

#[tokio::test]
async fn deleting_a_held_conversation_here_deletes_it_on_the_hub() {
    for lost in [false, true] {
        let (_scratch, hub, laptop, mut agent) = held_conflict("held-delete", lost).await;
        let hub_client = client(&hub, &laptop);
        std::fs::remove_file(rollout_path(&laptop, THREAD)).unwrap();
        agent.cycle(&hub_client).await;
        let report = agent.cycle(&hub_client).await;
        assert_eq!(report.deleted_on_hub, [THREAD], "state lost: {lost}");
        assert!(hub.server.sync_store().unwrap().record(THREAD).is_none());
        assert_eq!(shown_conflicts(&mut agent, &laptop), 0);
    }
}

#[cfg(unix)] // Its `ragon` stand-in is a `/bin/sh` script.
#[tokio::test]
async fn a_held_conversation_is_archived_and_deleted_from_another_device() {
    let (scratch, hub, laptop, mut agent) = held_conflict("held-remote", false).await;
    let hub_client = client(&hub, &laptop);
    let browser = phone(&hub, auth::Scope::Control);
    let archive = reqwest::Client::new()
        .post(format!("{}/api/sync/threads/{THREAD}/meta", hub.base))
        .header("Cookie", &browser)
        .header("Origin", &hub.base)
        .json(&serde_json::json!({ "archived": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(archive.status().as_u16(), 200);
    agent.cycle(&hub_client).await;
    assert_eq!(calls(&scratch.dir.join("laptop-bin")), [format!("archive {THREAD}")]);
    assert_eq!(shown_conflicts(&mut agent, &laptop), 1, "archived, and still in conflict");
    assert_eq!(post(&hub, &format!("/api/sync/threads/{THREAD}/delete"), &browser).await, 200);
    agent.cycle(&hub_client).await;
    // Its file holds turns the hub never had, so it is kept and said to be (#5615); the conflict ends.
    assert_eq!(calls(&scratch.dir.join("laptop-bin")), [format!("archive {THREAD}")]);
    assert!(agent.state.kept.contains_key(THREAD), "{:?}", agent.state.kept);
    assert_eq!(shown_conflicts(&mut agent, &laptop), 0);
}

#[tokio::test]
async fn a_fork_of_a_held_conversation_ends_the_shown_conflict_and_keeps_both_histories() {
    let (_scratch, hub, laptop, mut agent) = held_conflict("held-fork", false).await;
    let hub_client = client(&hub, &laptop);
    let store = hub.server.sync_store().unwrap();
    let kept = store.record(THREAD).unwrap().hash;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    let fork = |at: u128| {
        let time = format!("{at:012x}");
        let id = format!("{}-{}-7942-99ae-c3151dc10003", &time[..8], &time[8..]);
        let meta = format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"forked_from_id\":\"{THREAD}\",\"cwd\":\"/w\",\"source\":\"cli\"}}}}\n");
        write(&rollout_path(&laptop, &id), &format!("{meta}{}", said("AgentMessage", "the local history")));
        id
    };
    // A fork from before the conflict does not hold what this device wrote since.
    fork(now - 86_400_000);
    agent.cycle(&hub_client).await;
    assert_eq!(shown_conflicts(&mut agent, &laptop), 1);
    let id = fork(now + 1_000);
    let report = agent.cycle(&hub_client).await;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(store.record(&id).is_some(), "the local history syncs as its own conversation");
    assert_eq!(shown_conflicts(&mut agent, &laptop), 0);
    append(&rollout_path(&laptop, THREAD), &said("UserMessage", "typed into the old one"));
    agent.cycle(&hub_client).await;
    assert_eq!(store.record(THREAD).unwrap().hash, kept, "the hub keeps the original history");
    assert_eq!(shown_conflicts(&mut agent, &laptop), 0);
}

#[tokio::test]
async fn a_hub_copy_that_is_not_this_devices_file_is_not_continued() {
    let scratch = scratch("differs");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    let first = format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "first version"));
    write(&path, &first);
    agent(&laptop, &ragon, Settings::default()).cycle(&client(&hub, &laptop)).await;
    // The state is lost and the file is another one under the same name.
    std::fs::remove_file(laptop.join("sync/agent.json")).unwrap();
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "other version, and longer than the first")));
    let mut fresh = agent(&laptop, &ragon, Settings::default());
    let report = fresh.cycle(&client(&hub, &laptop)).await;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(fresh.state.conflicts.contains_key(THREAD));
    fresh.cycle(&client(&hub, &laptop)).await;
    assert_eq!(hub.server.sync_store().unwrap().record(THREAD).unwrap().length as usize, first.len());
}

#[tokio::test]
async fn the_newest_rollout_of_a_thread_says_whether_it_is_archived() {
    let scratch = scratch("newest");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let other = "01501d9e-35a4-7942-99ae-c3151dc10002";
    let opening = format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one"));
    write(&laptop.join("archived_sessions").join(format!("rollout-2015-10-22T09-00-00-{THREAD}.jsonl")), &opening);
    write(&rollout_path(&laptop, &format!("{THREAD}_{other}")), &format!("{opening}{}", said("UserMessage", "after the revert")));
    agent(&laptop, &ragon, Settings::default()).cycle(&client(&hub, &laptop)).await;
    let threads = hub.server.sync_store().unwrap().threads();
    assert_eq!(threads.len(), 1);
    assert!(!threads[0].current.archived);
}

#[tokio::test]
async fn a_rollout_missing_for_a_scan_now_and_then_is_no_deletion() {
    let scratch = scratch("flicker");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    let aside = scratch.dir.join("aside.jsonl");
    for _ in 0..2 {
        std::fs::rename(&path, &aside).unwrap();
        agent.cycle(&hub_client).await;
        std::fs::rename(&aside, &path).unwrap();
        agent.cycle(&hub_client).await;
    }
    assert!(hub.server.sync_store().unwrap().record(THREAD).is_some());
}

#[tokio::test]
async fn a_thread_deleted_here_that_the_hub_does_not_know_is_let_go() {
    let scratch = scratch("unknown");
    let first = hub(&scratch.dir.join("first"), true).await;
    let (laptop, ragon) = device(&scratch.dir, &first, "laptop");
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    assert_eq!(agent.cycle(&client(&first, &laptop)).await.published.len(), 1);
    std::fs::remove_file(&path).unwrap();
    // The hub was set up anew in between: it never had the thread, and answers so.
    let second = hub(&scratch.dir.join("second"), true).await;
    let (_, secret) = auth::add_device_of(&second.server.config.state_dir, "laptop", auth::DeviceKind::Sync).unwrap();
    let second_client = HubClient::new(&second.base, &secret).unwrap();
    for _ in 0..3 {
        let report = agent.cycle(&second_client).await;
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.deleted_on_hub.is_empty(), "{:?}", report.deleted_on_hub);
    }
    assert!(calls(&scratch.dir.join("laptop-bin")).is_empty(), "nothing is left to delete here");
}

#[tokio::test]
async fn a_thread_deleted_while_the_hub_is_off_is_deleted_once_it_is_back() {
    let scratch = scratch("delete-hub-off");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    assert_eq!(agent.cycle(&hub_client).await.published.len(), 1);
    // `ragon sync disable` on the node keeps the store; every route answers 404 until it is on again.
    let node = &hub.server.config.codex_home;
    sync_store::set_enabled(node, false).unwrap();
    std::fs::remove_file(&path).unwrap();
    for _ in 0..4 {
        assert!(!agent.cycle(&hub_client).await.errors.is_empty(), "the hub is off");
    }
    sync_store::set_enabled(node, true).unwrap();
    assert!(hub.server.sync_store().unwrap().record(THREAD).is_some(), "the store was kept");
    agent.cycle(&hub_client).await;
    assert!(hub.server.sync_store().unwrap().record(THREAD).is_none(), "the deletion was forgotten while the hub was off");
}

#[tokio::test]
async fn a_deletion_codex_could_not_carry_out_is_reported_and_still_holds() {
    let scratch = scratch("delete-fails");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, _) = device(&scratch.dir, &hub, "laptop");
    let ragon = scratch.dir.join("failing-ragon");
    std::fs::write(&ragon, "#!/bin/sh\nexit 1\n").unwrap();
    make_executable(&ragon);
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    let browser = phone(&hub, auth::Scope::Control);
    assert_eq!(post(&hub, &format!("/api/sync/threads/{THREAD}/delete"), &browser).await, 200);
    let report = agent.cycle(&hub_client).await;
    assert!(report.applied.is_empty(), "{:?}", report.applied);
    assert!(report.errors.iter().any(|err| err.contains("could not archive")), "{:?}", report.errors);
    // The rollout is still here, and still never sent again.
    append(&path, &said("AgentMessage", "two"));
    let report = agent.cycle(&away(&laptop)).await;
    assert!(!tried_to_send(&report, THREAD), "{:?}", report.errors);
}

/// The other device deletes `thread` from its synced copy.
#[cfg(unix)]
async fn deleted_elsewhere(hub: &Hub, thread: &str) {
    let browser = phone(hub, auth::Scope::Control);
    assert_eq!(post(hub, &format!("/api/sync/threads/{thread}/delete"), &browser).await, 200);
}

/// Bug #5615: the laptop was offline for its last turn when the phone deleted the stale copy.
#[cfg(unix)]
#[tokio::test]
async fn tombstone_preserves_unsynced_offline_turns() {
    let scratch = scratch("offline-turns");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    let store = hub.server.sync_store().unwrap();
    assert!(store.record(THREAD).is_some());

    append(&path, &said("AgentMessage", "only on the laptop"));
    let whole = std::fs::read_to_string(&path).unwrap();
    deleted_elsewhere(&hub, THREAD).await;
    agent.cycle(&hub_client).await;
    assert_eq!(std::fs::read_to_string(&path).ok(), Some(whole), "the turn the hub never had is lost");

    // It stays here, whatever is added to it, and never goes back to the hub.
    append(&path, &said("UserMessage", "later"));
    for _ in 0..3 {
        agent.cycle(&hub_client).await;
    }
    assert!(path.exists());
    assert!(store.record(THREAD).is_none());
    assert!(store.threads().is_empty());
}

/// Bug #5615: a revert made offline starts a second rollout of the thread, which the hub never saw.
#[cfg(unix)]
#[tokio::test]
async fn tombstone_preserves_a_rollout_the_hub_never_had() {
    let scratch = scratch("offline-revert");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;

    let reverted = rollout_path(&laptop, &format!("{THREAD}_{REVERTED}"));
    write(&reverted, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "another way")));
    deleted_elsewhere(&hub, THREAD).await;
    agent.cycle(&hub_client).await;
    agent.cycle(&hub_client).await;
    assert!(path.exists() && reverted.exists(), "the reverted turns the hub never had are lost");
    assert!(hub.server.sync_store().unwrap().threads().is_empty());
}

/// Bug #5615: Codex's `delete` takes a thread's sub-agents with it, so their unsent turns count too.
/// The sub-agents still leave the hub, as they do when the thread is deleted here.
#[cfg(unix)]
#[tokio::test]
async fn tombstone_preserves_unsynced_turns_of_a_subagent() {
    let scratch = scratch("offline-subagent");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let (child, grandchild) = ("01501d9e-35a4-7942-99ae-c3151dc1c41d", "01501d9e-35a4-7942-99ae-c3151dc19c41");
    let spawned = |id: &str, parent: &str| {
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"parent_thread_id\":\"{parent}\",\"cwd\":\"/w\",\
             \"source\":{{\"subagent\":{{\"thread_spawn\":{{\"parent_thread_id\":\"{parent}\",\"depth\":1}}}}}}}}}}\n"
        )
    };
    write(&rollout_path(&laptop, THREAD), &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    write(&rollout_path(&laptop, child), &format!("{}{}", spawned(child, THREAD), said("AgentMessage", "two")));
    write(&rollout_path(&laptop, grandchild), &format!("{}{}", spawned(grandchild, child), said("AgentMessage", "three")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    let store = hub.server.sync_store().unwrap();
    assert_eq!(store.threads().len(), 3);

    // The last line is still being written, so the hub does not have it.
    append(&rollout_path(&laptop, grandchild), "{\"type\":\"event_msg\"");
    deleted_elsewhere(&hub, THREAD).await;
    for _ in 0..4 {
        agent.cycle(&hub_client).await;
    }
    assert_eq!(calls(&scratch.dir.join("laptop-bin")), [] as [&str; 0], "a delete takes the sub-agent's unsent turn");
    assert!(store.threads().is_empty(), "the deleted thread's sub-agents are still on the hub");
}

/// The lines of `ragon sync status` about a thread that was kept.
#[cfg(unix)]
fn told(agent: &mut Agent, codex_home: &Path, report: &ragon_sync::agent::Report) -> usize {
    agent.write_status("http://hub", None, report, 0);
    let status: Value = serde_json::from_str(&std::fs::read_to_string(ragon_sync::agent::status_path(codex_home)).unwrap()).unwrap();
    status["errors"].as_array().unwrap().iter().filter(|line| line.as_str().unwrap().contains("it is kept here")).count()
}

#[cfg(unix)]
#[tokio::test]
async fn a_kept_conversation_is_told_once_and_named_in_the_status_while_it_is_here() {
    let scratch = scratch("kept-told");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    write(&laptop.join("session_index.jsonl"), &format!("{{\"id\":\"{THREAD}\",\"thread_name\":\"Tax letter\"}}\n"));
    let mut first = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    first.cycle(&hub_client).await;
    append(&path, &said("AgentMessage", "two"));
    deleted_elsewhere(&hub, THREAD).await;
    let report = first.cycle(&hub_client).await;
    assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
    assert!(report.errors[0].contains("Tax letter") && report.errors[0].contains(&format!("ragon resume {THREAD}")), "{:?}", report.errors);
    assert_eq!(told(&mut first, &laptop, &report), 1);

    // No later cycle says it again, nor does an agent started anew; the status still names it.
    let mut next = agent(&laptop, &ragon, Settings::default());
    for agent in [&mut first, &mut next] {
        let report = agent.cycle(&hub_client).await;
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(told(agent, &laptop, &report), 1);
    }

    // Deleted here in the end: nothing is left to say, and nothing is asked of the hub.
    std::fs::remove_file(&path).unwrap();
    for _ in 0..3 {
        let report = next.cycle(&hub_client).await;
        assert!(report.errors.is_empty() && report.deleted_on_hub.is_empty(), "{report:?}");
        assert_eq!(told(&mut next, &laptop, &report), 0);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_subagent_started_by_a_kept_conversation_stays_on_the_device() {
    let scratch = scratch("kept-spawns");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    append(&path, &said("AgentMessage", "two"));
    deleted_elsewhere(&hub, THREAD).await;
    agent.cycle(&hub_client).await;

    let meta = meta_line(REVERTED, "cli", "/w").replace("\"cwd\"", &format!("\"parent_thread_id\":\"{THREAD}\",\"cwd\""));
    write(&rollout_path(&laptop, REVERTED), &format!("{meta}{}", said("AgentMessage", "three")));
    let report = agent.cycle(&hub_client).await;
    assert!(report.published.is_empty(), "{:?}", report.published);
    assert!(hub.server.sync_store().unwrap().threads().is_empty());
}

/// What the hub holds whole is still deleted: compressed since, in two rollouts, with a sub-agent.
#[cfg(unix)]
#[tokio::test]
async fn a_fully_synced_conversation_is_still_deleted_whatever_its_files() {
    let scratch = scratch("delete-synced");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    let text = format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one"));
    write(&path, &text);
    write(&rollout_path(&laptop, &format!("{THREAD}_{REVERTED}")), &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "two")));
    let child = meta_line(EXEC, "cli", "/w").replace("\"cwd\"", &format!("\"parent_thread_id\":\"{THREAD}\",\"cwd\""));
    write(&rollout_path(&laptop, EXEC), &format!("{child}{}", said("AgentMessage", "three")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    let hub_client = client(&hub, &laptop);
    agent.cycle(&hub_client).await;
    std::fs::write(path.with_extension("jsonl.zst"), zstd::encode_all(text.as_bytes(), 3).unwrap()).unwrap();
    std::fs::remove_file(&path).unwrap();

    deleted_elsewhere(&hub, THREAD).await;
    // The pinned archive command includes spawned descendants.
    let script = std::fs::read_to_string(&ragon).unwrap().replace("exit 0", &format!(
        "if [ \"$1\" = archive ]; then mv '{}' '{}/archived_sessions/'; fi\nif [ \"$1\" = delete ]; then rm '{}/archived_sessions/{}'; fi\nexit 0",
        rollout_path(&laptop, EXEC).display(), laptop.display(), laptop.display(), rollout_path(&laptop, EXEC).file_name().unwrap().to_str().unwrap()));
    std::fs::write(&ragon, script).unwrap();
    let report = agent.cycle_with_clock(&hub_client, || DAY).await;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(files_under(&laptop.join("archived_sessions")).len(), 3, "whole family must be archived");
    agent.cycle_with_clock(&hub_client, || 8 * DAY).await;
    assert!(files_under(&laptop.join("archived_sessions")).is_empty());
    assert_eq!(calls(&scratch.dir.join("laptop-bin")), [format!("archive {THREAD}"), format!("delete --force {THREAD}")]);
    assert!(agent.state.kept.is_empty());
}

/// A thread withdrawn from the hub is private: its later turns are no conflict and are not sent.
#[tokio::test]
async fn a_withdrawn_conversation_with_later_turns_stays_private_and_unremarked() {
    let scratch = scratch("withdrawn-later");
    let hub = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "cli", "/secret/w"), said("UserMessage", "one")));
    let hub_client = client(&hub, &laptop);
    agent(&laptop, &ragon, Settings::default()).cycle(&hub_client).await;
    let mut agent = agent(&laptop, &ragon, Settings { exclude: vec![PathBuf::from("/secret")], ..Settings::default() });
    agent.cycle(&hub_client).await;
    append(&path, &said("AgentMessage", "two"));
    for _ in 0..3 {
        let report = agent.cycle(&hub_client).await;
        assert!(report.errors.is_empty() && report.published.is_empty(), "{report:?}");
    }
    assert!(path.exists() && agent.state.kept.is_empty());
    assert!(calls(&scratch.dir.join("laptop-bin")).is_empty());
    assert!(hub.server.sync_store().unwrap().threads().is_empty());
}

/// Lines of 8 KiB in the rollouts of the memory tests.
#[cfg(target_os = "linux")]
const BACKLOG_LINES: usize = 24 * 1024;

/// This process's peak memory, against a budget that leaves room for the test hub inside the 256 MiB unit budget.
#[cfg(target_os = "linux")]
fn assert_within_budget(what: &str) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak_kib: usize = status.lines().find_map(|line| line.strip_prefix("VmHWM:"))
        .unwrap().split_whitespace().next().unwrap().parse().unwrap();
    assert!(peak_kib < 160 * 1024, "{what} peak {peak_kib} KiB");
}

/// Tracker #5155 (#4907): an agent that lost its state finds where the hub is without reading the rollout
/// whole, and goes on from there, far past the first chunk boundary. In its own process, as below.
#[cfg(target_os = "linux")]
#[test]
fn a_lost_state_is_recovered_within_the_budget_and_resumed_past_a_chunk() {
    const CHILD: &str = "RAGON_TEST_BACKLOG_RECOVERY";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_lost_state_is_recovered_within_the_budget_and_resumed_past_a_chunk", "--nocapture"])
            .env(CHILD, "1")
            .status().unwrap();
        assert!(status.success(), "the recovery failed");
        return;
    }
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        use std::io::Write;

        let scratch = scratch("lost-state-backlog");
        let hub = hub(&scratch.dir, true).await;
        let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
        let path = rollout_path(&laptop, THREAD);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut expected = sync_store::Chain::new();
        let event = format!("{{\"message\":\"{}\"}}\n", "x".repeat(8192));
        let mut file = std::fs::File::create(&path).unwrap();
        let meta = meta_line(THREAD, "vscode", "/project");
        for line in std::iter::once(meta.as_str()).chain(std::iter::repeat_n(event.as_str(), BACKLOG_LINES)) {
            file.write_all(line.as_bytes()).unwrap();
            expected.push(line.as_bytes());
        }
        drop(file);
        let client = client(&hub, &laptop);
        let report = agent(&laptop, &ragon, Settings::default()).cycle(&client).await;
        assert!(report.errors.is_empty(), "{:?}", report.errors);

        std::fs::remove_file(laptop.join("sync/agent.json")).unwrap();
        append(&path, &event);
        expected.push(event.as_bytes());
        let mut agent = agent(&laptop, &ragon, Settings::default());
        // The first cycle is answered with where the hub is, the next one goes on from there.
        for _ in 0..2 {
            let report = agent.cycle(&client).await;
            assert!(report.errors.is_empty(), "{:?}", report.errors);
        }
        // Again, now from the chunk boundary the agent itself kept.
        append(&path, &event);
        expected.push(event.as_bytes());
        let report = agent.cycle(&client).await;
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let held = hub.server.sync_store().unwrap().record(THREAD).unwrap();
        assert!(held.length > 2 * sync_store::CHUNK as u64);
        assert_eq!((held.length, held.hash), (expected.len(), expected.digest()));
        assert_within_budget("recovery");
    });
}

/// Measure one upload in its own process so concurrent tests cannot inflate its RSS.
#[cfg(target_os = "linux")]
#[test]
fn large_rollout_within_service_budget() {
    const CHILD: &str = "RAGON_TEST_BACKLOG_FORMAT";
    let Ok(format) = std::env::var(CHILD) else {
        for format in ["plain", "zstd"] {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "large_rollout_within_service_budget", "--nocapture"])
                .env(CHILD, format)
                .status().unwrap();
            assert!(status.success(), "{format} backlog failed");
        }
        return;
    };
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        use std::io::Write;

        let scratch = scratch("offline-backlog");
        let hub = hub(&scratch.dir, true).await;
        let (laptop, ragon) = device(&scratch.dir, &hub, "laptop");
        let path = rollout_path(&laptop, THREAD);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let write_rollout = |out: &mut dyn Write| {
            let mut expected = sync_store::Chain::new();
            let meta = meta_line(THREAD, "vscode", "/project");
            let event = format!("{{\"message\":\"{}\"}}\n", "x".repeat(8192));
            // About 192 MiB: a single read of the whole file alone is past the budget below (tracker #5155).
            for line in std::iter::once(meta.as_str()).chain(std::iter::repeat_n(event.as_str(), BACKLOG_LINES)) {
                out.write_all(line.as_bytes()).unwrap();
                expected.push(line.as_bytes());
            }
            out.write_all(b"{\"pending\":").unwrap();
            expected
        };
        let expected = if format == "zstd" {
            let file = std::fs::File::create(path.with_extension("jsonl.zst")).unwrap();
            let mut writer = zstd::stream::Encoder::new(file, 1).unwrap();
            let expected = write_rollout(&mut writer);
            writer.finish().unwrap();
            expected
        } else {
            write_rollout(&mut std::fs::File::create(path).unwrap())
        };

        let mut agent = agent(&laptop, &ragon, Settings::default());
        let client = client(&hub, &laptop);
        let report = agent.cycle(&client).await;
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let held = hub.server.sync_store().unwrap().record(THREAD).unwrap();
        assert_eq!((held.length, held.hash), (expected.len(), expected.digest()));

        assert_within_budget(&format!("{format} backlog"));
    });
}

/// The running agent re-reads its pairing: once the pairing is removed it ends and sends nothing more.
#[tokio::test]
async fn sync_rereads_its_pairing() {
    let scratch = scratch("pairing");
    let dir = scratch.dir.as_path();
    let hub = hub(dir, true).await;
    let (codex_home, ragon) = device(dir, &hub, "laptop");
    let home = dir.join("home");
    let authority = |id: &str| ragon_primary_store::Primary {
        primary_id: id.into(), primary_name: id.into(), authority_sha256: "a".repeat(64),
        machine_sha256: None, kind: None, generation: None, key_mark: None,
    };
    let entry = serde_json::json!({"OPENAI_API_KEY": "fixture"});
    let first = ragon_primary_store::replace(&codex_home, None, authority("first"), &entry, false).unwrap();
    let mut device = DeviceFile::load(&codex_home).unwrap();
    device.local = true;
    device.port = hub.base.rsplit(':').next().unwrap().parse().unwrap();
    device.save(&codex_home).unwrap();

    let write_thread = |id: &str, marker: &str| {
        write(&rollout_path(&codex_home, id), &format!("{}{}", meta_line(id, "cli", "/work/project"), said("UserMessage", marker)));
    };
    let on_hub = |marker: &str| {
        files_under(&dir.join("node")).iter().any(|file| {
            std::fs::read(file).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(marker))
        })
    };
    write_thread(THREAD, "marker-before-replacement");
    let environment = ragon_sync::Environment {
        codex_home: codex_home.clone(), home, ragon, is_node: false,
        resolve_node: Arc::new(|_| Err("unused".to_string())),
    };
    let running = tokio::spawn(async move { ragon_sync::run_cli(&["agent".to_string()], environment).await });
    let begun = Instant::now();
    while !on_hub("marker-before-replacement") {
        assert!(begun.elapsed() < Duration::from_secs(30), "control: the first thread never reached the hub");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    ragon_primary_store::replace(&codex_home, Some(&first), authority("second"), &entry, true).unwrap();
    assert!(!codex_home.join("sync/device.toml").exists(), "control: the replacement removes the pairing");
    tokio::time::sleep(Duration::from_secs(3)).await;
    write_thread("01501d9e-35a4-7942-99ae-c3151dc1aaaa", "marker-after-replacement");
    tokio::time::sleep(Duration::from_secs(8)).await;
    let sent = on_hub("marker-after-replacement");
    let ended = running.is_finished();
    running.abort();
    assert!(!sent, "a thread written after the pairing was removed reached the hub (agent ended: {ended})");
    assert!(ended, "the agent is still running without its pairing");
}

#[cfg(unix)]
async fn check_pairing_after_sign_out(next: Option<&str>, read_only: bool) {
    use std::os::unix::fs::PermissionsExt;
    let scratch = scratch(&format!("pairing-{}-{read_only}", next.unwrap_or("none")));
    let home = &scratch.dir;
    let authority = |id: &str| ragon_primary_store::Primary {
        primary_id: id.into(), primary_name: id.into(), authority_sha256: "a".repeat(64),
        machine_sha256: None, kind: None, generation: None, key_mark: None,
    };
    let entry = serde_json::json!({"OPENAI_API_KEY": "fixture"});
    let first = ragon_primary_store::replace(home, None, authority("first"), &entry, false).unwrap();
    let device = DeviceFile { device: "fixture".into(), name: "fixture".into(), secret: "first".into(), port: 0, local: false };
    device.save(home).unwrap();
    let resolutions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = resolutions.clone();
    let environment = ragon_sync::Environment {
        codex_home: home.clone(), home: home.clone(), ragon: home.join("ragon"), is_node: false,
        resolve_node: Arc::new(move |_| {
            observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err("fixture has no network endpoint".into())
        }),
    };
    let running = tokio::spawn(async move { ragon_sync::run_cli(&["agent".into()], environment).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ragon_sync::agent::status_path(home).exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.unwrap();
    let before = resolutions.load(std::sync::atomic::Ordering::SeqCst);
    assert!(before > 0);
    let dir = home.join("sync");
    let permissions = std::fs::metadata(&dir).unwrap().permissions();
    if read_only {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    }
    let signed_out = ragon_primary_store::sign_out(home, &first);
    std::fs::set_permissions(&dir, permissions).unwrap();
    assert!(signed_out.unwrap());
    if let Some(id) = next {
        ragon_primary_store::replace(home, None, authority(id), &entry, false).unwrap();
    }
    assert!(DeviceFile::load(home).is_none());
    // Failed discovery sleeps for 30 seconds before the next pairing check.
    assert_eq!(tokio::time::timeout(Duration::from_secs(40), running).await.unwrap().unwrap(), 0);
    assert_eq!(resolutions.load(std::sync::atomic::Ordering::SeqCst), before);
    if read_only {
        assert!(dir.join("device.toml").is_file());
    }
    let paired = DeviceFile { secret: "second".into(), ..device };
    paired.save(home).unwrap();
    assert_eq!(DeviceFile::load(home), Some(paired));
}

#[cfg(unix)]
#[tokio::test]
async fn sync_rechecks_after_sign_out() { check_pairing_after_sign_out(None, false).await; }

#[cfg(unix)]
#[tokio::test]
async fn sync_rechecks_at_the_same_primary() { check_pairing_after_sign_out(Some("first"), false).await; }

#[cfg(unix)]
#[tokio::test]
async fn sync_rechecks_at_another_primary() { check_pairing_after_sign_out(Some("second"), false).await; }

#[cfg(unix)]
#[tokio::test]
async fn sync_rechecks_with_a_read_only_directory() { check_pairing_after_sign_out(None, true).await; }

#[cfg(unix)]
fn child_meta(child: &str, parent: &str) -> String {
    meta_line(child, "cli", "/w").replace("\"cwd\"", &format!("\"parent_thread_id\":\"{parent}\",\"cwd\""))
}

#[cfg(unix)]
#[tokio::test]
async fn review_5615_incomplete_family_retries_without_deleting() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = scratch("family-unreadable");
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    let root = rollout_path(&home, THREAD);
    let child = rollout_path(&home, EXEC);
    write(&root, &meta_line(THREAD, "cli", "/w"));
    write(&child, &child_meta(EXEC, THREAD));
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle(&client).await;
    deleted_elsewhere(&hub, THREAD).await;
    append(&child, "offline");
    let perms = child.metadata().unwrap().permissions();
    std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0)).unwrap();
    assert!(std::fs::File::open(&child).is_err(), "fixture requires an unprivileged user");
    writer.cycle(&client).await;
    std::fs::set_permissions(&child, perms).unwrap();
    assert!(root.exists(), "incomplete scan deleted the readable parent");
    let hidden = home.join("sessions/hidden");
    std::fs::create_dir(&hidden).unwrap();
    std::fs::rename(&child, hidden.join(child.file_name().unwrap())).unwrap();
    std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0)).unwrap();
    writer.cycle(&client).await;
    std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(calls(ragon.parent().unwrap()).is_empty());
    let moved = hidden.join(child.file_name().unwrap());
    std::fs::copy(&moved, &child).unwrap();
    writer.cycle(&client).await;
    assert!(root.exists() && !writer.state.kept.contains_key(THREAD), "duplicate rollout must defer the decision");
    std::fs::remove_file(&child).unwrap();
    let bytes = std::fs::read(&moved).unwrap();
    let long = child_meta(EXEC, THREAD).replace("/w", &"x".repeat(1 << 20));
    write(&moved, &long);
    writer.cycle(&client).await;
    assert!(root.exists() && !writer.state.kept.contains_key(THREAD), "overlong metadata must defer the decision");
    std::fs::write(&moved, bytes).unwrap();
    writer.cycle(&client).await;
    assert!(writer.state.kept.contains_key(THREAD), "retry must discover the offline child");
}

const BROKEN: &str = "01501d9e-35a4-7942-99ae-c3151dc1b0b0";

/// A device with a published THREAD, EXEC and REVERTED, and one empty rollout that never got its first line.
#[cfg(unix)]
async fn broken_rollout_beside_three_threads(tag: &str) -> (Scratch, Hub, PathBuf, HubClient, Agent) {
    let scratch = scratch(tag);
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    for id in [THREAD, EXEC, REVERTED] {
        write(&rollout_path(&home, id), &meta_line(id, "cli", "/w"));
    }
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    assert_eq!(writer.cycle(&client).await.published.len(), 3);
    (scratch, hub, home, client, writer)
}

#[cfg(unix)]
#[tokio::test]
async fn one_empty_rollout_holds_back_only_what_may_belong_to_a_deleted_family() {
    let (_scratch, hub, home, client, mut writer) = broken_rollout_beside_three_threads("broken-rollout").await;
    append(&rollout_path(&home, THREAD), "offline");
    deleted_elsewhere(&hub, THREAD).await;
    writer.cycle(&client).await;
    assert!(writer.state.kept.contains_key(THREAD), "a deletion is known from here on");

    write(&rollout_path(&home, BROKEN), "");
    write(&rollout_path(&home, SECRET_PROJECT), &child_meta(SECRET_PROJECT, THREAD));
    append(&rollout_path(&home, EXEC), &said("AgentMessage", "a new turn"));
    std::fs::remove_file(rollout_path(&home, REVERTED)).unwrap();
    let mut errors = Vec::new();
    for _ in 0..3 {
        errors = writer.cycle(&client).await.errors;
    }
    let store = hub.server.sync_store().unwrap();
    assert_eq!(store.record(EXEC).unwrap().length, std::fs::metadata(rollout_path(&home, EXEC)).unwrap().len(), "the new turn stayed on the device");
    assert!(store.record(REVERTED).is_none(), "the thread deleted here stayed on the hub");
    assert!(store.record(SECRET_PROJECT).is_none(), "a deleted thread's sub-agent was published");
    assert!(errors.iter().any(|err| err.contains("incomplete") && err.contains(BROKEN)), "{errors:?}");

    // Once the file reads, the family is decided: the sub-agent is private, the thread goes up.
    write(&rollout_path(&home, BROKEN), &meta_line(BROKEN, "cli", "/w"));
    let report = writer.cycle(&client).await;
    assert!(store.record(BROKEN).is_some() && store.record(SECRET_PROJECT).is_none(), "{report:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_deletion_that_waits_for_an_empty_rollout_does_not_hold_other_threads_decisions() {
    let (_scratch, hub, home, client, mut writer) = broken_rollout_beside_three_threads("broken-decision").await;
    let broken = rollout_path(&home, BROKEN);
    write(&broken, "");
    deleted_elsewhere(&hub, THREAD).await;
    let archive = reqwest::Client::new()
        .post(format!("{}/api/sync/threads/{EXEC}/meta", hub.base))
        .header("Cookie", phone(&hub, auth::Scope::Control))
        .header("Origin", &hub.base)
        .json(&serde_json::json!({ "archived": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(archive.status().as_u16(), 200);
    for _ in 0..2 {
        writer.cycle(&client).await;
    }
    assert!(rollout_path(&home, THREAD).exists(), "an incomplete family was archived");
    assert!(!rollout_path(&home, EXEC).exists(), "the other thread's archive waited too");

    std::fs::remove_file(&broken).unwrap();
    writer.cycle(&client).await;
    assert!(archived_path(&home).is_file(), "the waiting deletion was not carried out");
}

#[cfg(unix)]
#[tokio::test]
async fn review_5615_turn_started_inside_delete_survives_restart() {
    let scratch = scratch("delete-barrier");
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    let root = rollout_path(&home, THREAD);
    write(&root, &meta_line(THREAD, "cli", "/w"));
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle(&client).await;
    deleted_elsewhere(&hub, THREAD).await;
    // Write after sync verifies, before the real command's rename or unlink.
    let script = std::fs::read_to_string(&ragon).unwrap().replacen(
        "#!/bin/sh", &format!("#!/bin/sh\nprintf '%s\\n' 'late user turn' >> '{}'", root.display()), 1);
    std::fs::write(&ragon, script).unwrap();
    writer.cycle_with_clock(&client, || DAY).await;
    drop(writer);
    let mut restarted = agent(&home, &ragon, Settings::default());
    restarted.cycle_with_clock(&client, || 8 * DAY).await;
    assert!(std::fs::read_to_string(archived_path(&home)).unwrap_or_default().contains("late user turn"), "turn written after final check was lost");
    assert!(restarted.state.kept.contains_key(THREAD));
}

#[cfg(unix)]
#[tokio::test]
async fn review_5615_kept_grandchild_is_private_in_every_cycle() {
    let scratch = scratch("private-grandchild");
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    let root = rollout_path(&home, THREAD);
    write(&root, &meta_line(THREAD, "cli", "/w"));
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle(&client).await;
    append(&root, "offline");
    deleted_elsewhere(&hub, THREAD).await;
    writer.cycle(&client).await;
    assert!(writer.state.kept.contains_key(THREAD));
    assert!(REVERTED < EXEC);
    let leaf = rollout_path(&home, REVERTED);
    write(&leaf, &child_meta(REVERTED, EXEC));
    writer.cycle(&client).await;
    assert!(hub.server.sync_store().unwrap().threads().is_empty(), "ancestor not visible yet");
    write(&rollout_path(&home, EXEC), &child_meta(EXEC, THREAD));
    for n in 0..3 {
        if n == 1 { writer = agent(&home, &ragon, Settings::default()); }
        append(&leaf, &said("AgentMessage", "private"));
        let report = writer.cycle(&client).await;
        assert!(report.published.is_empty() && hub.server.sync_store().unwrap().threads().is_empty(), "private descendant published in cycle {n}");
    }

    let fork = meta_line(SECRET_PROJECT, "cli", "/w").replace("\"cwd\"", &format!("\"forked_from_id\":\"{THREAD}\",\"cwd\""));
    write(&rollout_path(&home, SECRET_PROJECT), &fork);
    writer.cycle(&client).await;
    assert!(hub.server.sync_store().unwrap().record(SECRET_PROJECT).is_some());
}

#[cfg(unix)]
#[tokio::test]
async fn a_cached_rollout_is_withdrawn_when_its_missing_spawn_parent_appears() {
    let scratch = scratch("cached-descendant");
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    let root = rollout_path(&home, THREAD);
    write(&root, &meta_line(THREAD, "cli", "/w"));
    let leaf = rollout_path(&home, REVERTED);
    write(&leaf, &child_meta(REVERTED, EXEC));
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle(&client).await;
    let store = hub.server.sync_store().unwrap();
    assert!(store.record(REVERTED).is_some());
    append(&root, "offline");
    deleted_elsewhere(&hub, THREAD).await;
    writer.cycle(&client).await;
    assert!(writer.state.kept.contains_key(THREAD));

    write(&rollout_path(&home, EXEC), &child_meta(EXEC, THREAD));
    for _ in 0..3 {
        writer = agent(&home, &ragon, Settings::default());
        append(&leaf, &said("AgentMessage", "private"));
        assert!(writer.cycle(&client).await.published.is_empty());
    }
    assert!(store.threads().is_empty(), "the previously published descendant must leave the hub");
}

#[cfg(unix)]
async fn archived_on_laptop(tag: &str) -> (Scratch, Hub, PathBuf, PathBuf, HubClient) {
    let scratch = scratch(tag);
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    write(&rollout_path(&home, THREAD), &meta_line(THREAD, "cli", "/w"));
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle_with_clock(&client, || DAY).await;
    deleted_elsewhere(&hub, THREAD).await;
    writer.cycle_with_clock(&client, || DAY).await;
    assert!(archived_path(&home).is_file(), "remote deletion did not preserve an archive");
    (scratch, hub, home, ragon, client)
}

/// Deletes a synced conversation on another device and stops this device's agent while its
/// `ragon archive` command number `stop_at` runs, before that command moved a file. Returns with
/// the normal stand-in back in place.
#[cfg(unix)]
async fn stopped_during_archive(tag: &str, stop_at: usize, child: Option<&str>) -> (Scratch, Hub, PathBuf, PathBuf, HubClient) {
    let scratch = scratch(tag);
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    write(&rollout_path(&home, THREAD), &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    if let Some(child) = child {
        write(&rollout_path(&home, child), &format!("{}{}", child_meta(child, THREAD), said("UserMessage", "sub")));
    }
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle_with_clock(&client, || DAY).await;
    deleted_elsewhere(&hub, THREAD).await;
    let normal = std::fs::read_to_string(&ragon).unwrap();
    let (bin, started) = (ragon.parent().unwrap().to_path_buf(), scratch.dir.join("stopped-here"));
    let stop = format!(
        "if [ \"$1\" = archive ] && [ \"$(grep -c '^archive' '{}')\" = {stop_at} ]; then : > '{}'; exec sleep 20; fi\nif [",
        bin.join("calls").display(),
        started.display()
    );
    std::fs::write(&ragon, normal.replacen("if [", &format!("{stop} "), 1)).unwrap();
    {
        let stopped = async {
            while !started.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            _ = writer.cycle_with_clock(&client, || DAY) => panic!("the archive command did not wait"),
            _ = stopped => {}
        }
    }
    drop(writer);
    std::fs::write(&ragon, normal).unwrap();
    (scratch, hub, home, ragon, client)
}

/// Bug #6725: an agent stopped before `ragon archive` ran tries the deletion again.
#[cfg(unix)]
#[tokio::test]
async fn an_archive_that_never_ran_is_retried() {
    let (scratch, _hub, home, ragon, client) = stopped_during_archive("archive-never-ran", 1, None).await;
    assert!(rollout_path(&home, THREAD).is_file());
    let mut writer = agent(&home, &ragon, Settings::default());
    let report = writer.cycle_with_clock(&client, || DAY).await;
    assert!(!writer.state.kept.contains_key(THREAD), "{:?}", report.errors);
    assert!(archived_path(&home).is_file(), "{:?}", report.errors);
    assert_eq!(calls(&scratch.dir.join("writer-bin")), [format!("archive {THREAD}"), format!("archive {THREAD}")]);
}

/// Bug #6725: the same when the agent stopped between two members of a spawn family.
#[cfg(unix)]
#[tokio::test]
async fn a_family_archived_only_in_part_is_finished() {
    let child = "01501d9e-35a4-7942-99ae-c3151dc10002";
    let (_scratch, _hub, home, ragon, client) = stopped_during_archive("archive-in-part", 2, Some(child)).await;
    assert!(archived_path(&home).is_file() && rollout_path(&home, child).is_file());
    let mut writer = agent(&home, &ragon, Settings::default());
    let report = writer.cycle_with_clock(&client, || DAY).await;
    assert!(!writer.state.kept.contains_key(THREAD), "{:?}", report.errors);
    assert!(!rollout_path(&home, child).exists(), "{:?}", report.errors);
}

/// An interrupted archive whose files have changed since is still kept, as before.
#[cfg(unix)]
#[tokio::test]
async fn a_turn_after_an_interrupted_archive_keeps_the_conversation() {
    let (_scratch, _hub, home, ragon, client) = stopped_during_archive("archive-then-turn", 1, None).await;
    append(&rollout_path(&home, THREAD), &said("AgentMessage", "written after the stop"));
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle_with_clock(&client, || DAY).await;
    assert!(writer.state.kept.contains_key(THREAD));
    assert!(rollout_path(&home, THREAD).is_file());
}

/// Bug #6725: the first cycle after the restart may run before the hub is reachable again.
#[cfg(unix)]
#[tokio::test]
async fn a_family_archive_survives_an_offline_first_cycle() {
    let child = "01501d9e-35a4-7942-99ae-c3151dc10002";
    for stop_at in [1, 2] {
        let tag = format!("archive-offline-start-{stop_at}");
        let (_scratch, _hub, home, ragon, client) = stopped_during_archive(&tag, stop_at, Some(child)).await;
        let mut writer = agent(&home, &ragon, Settings::default());
        writer.cycle_with_clock(&away(&home), || DAY).await;
        let mut errors = Vec::new();
        for _ in 0..3 {
            errors.extend(writer.cycle_with_clock(&client, || DAY).await.errors);
        }
        assert!(!writer.state.kept.contains_key(THREAD), "stop {stop_at}: {errors:?}");
        assert!(archived_path(&home).is_file() && !rollout_path(&home, child).exists(), "stop {stop_at}: {errors:?}");
    }
}

/// Bug #6725: the intent is carried out here and now; it does not depend on the hub still having the
/// tombstone when this device reaches it again.
#[cfg(unix)]
#[tokio::test]
async fn an_interrupted_archive_is_finished_without_the_hub() {
    let (scratch, _hub, home, ragon, _client) = stopped_during_archive("archive-no-hub", 1, None).await;
    let mut writer = agent(&home, &ragon, Settings::default());
    let report = writer.cycle_with_clock(&away(&home), || DAY).await;
    assert!(archived_path(&home).is_file(), "{:?}", report.errors);
    assert!(!writer.state.kept.contains_key(THREAD), "{:?}", report.errors);
    assert_eq!(calls(&scratch.dir.join("writer-bin")), [format!("archive {THREAD}"), format!("archive {THREAD}")]);
}

/// Bug #6725: an `archive` that fails, rather than being interrupted, is tried again for a family too,
/// also after enough cycles that its subagent has left the hub.
#[cfg(unix)]
#[tokio::test]
async fn a_family_archive_that_failed_is_finished_later() {
    let scratch = scratch("archive-failed-family");
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    let child = "01501d9e-35a4-7942-99ae-c3151dc10002";
    write(&rollout_path(&home, THREAD), &format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "one")));
    write(&rollout_path(&home, child), &format!("{}{}", child_meta(child, THREAD), said("UserMessage", "sub")));
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle_with_clock(&client, || DAY).await;
    deleted_elsewhere(&hub, THREAD).await;
    let parked = ragon.with_extension("parked");
    std::fs::rename(&ragon, &parked).unwrap();
    for _ in 0..3 {
        let report = writer.cycle_with_clock(&client, || DAY).await;
        assert!(report.errors.iter().any(|err| err.contains("could not archive")), "{:?}", report.errors);
    }
    std::fs::rename(&parked, &ragon).unwrap();
    let mut errors = Vec::new();
    for _ in 0..2 {
        errors.extend(writer.cycle_with_clock(&client, || DAY).await.errors);
    }
    assert!(!writer.state.kept.contains_key(THREAD), "{errors:?}");
    assert!(archived_path(&home).is_file() && !rollout_path(&home, child).exists(), "{errors:?}");
}

/// Bug #6725: Codex compressing an archived rollout during the grace period is no change to it (§5.2).
#[cfg(unix)]
#[tokio::test]
async fn a_rollout_compressed_after_its_archive_is_deleted_after_the_grace() {
    let (_scratch, _hub, home, ragon, client) = archived_on_laptop("archived-then-compressed").await;
    let plain = archived_path(&home);
    let compressed = plain.with_extension("jsonl.zst");
    std::fs::write(&compressed, zstd::encode_all(&std::fs::read(&plain).unwrap()[..], 3).unwrap()).unwrap();
    std::fs::remove_file(&plain).unwrap();
    let mut writer = agent(&home, &ragon, Settings::default());
    let report = writer.cycle_with_clock(&client, || 2 * DAY).await;
    assert!(!writer.state.kept.contains_key(THREAD), "{:?}", report.errors);
    let report = writer.cycle_with_clock(&client, || 9 * DAY).await;
    assert!(!compressed.exists(), "{:?}", report.errors);
}

/// Bug #6725: an intent saved by an earlier build names a compressed rollout with its `.zst`.
#[cfg(unix)]
#[tokio::test]
async fn an_intent_saved_with_a_compressed_name_still_matches() {
    let (_scratch, _hub, home, ragon, client) = archived_on_laptop("intent-with-zst-name").await;
    let plain = archived_path(&home);
    let compressed = plain.with_extension("jsonl.zst");
    std::fs::write(&compressed, zstd::encode_all(&std::fs::read(&plain).unwrap()[..], 3).unwrap()).unwrap();
    std::fs::remove_file(&plain).unwrap();
    let state = files_under(&home).into_iter().find(|path| path.ends_with("sync/agent.json")).expect("saved state");
    let name = plain.file_name().unwrap().to_str().unwrap();
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    let files = saved["archives"][THREAD]["files"].as_object_mut().expect("a pending deletion");
    let fingerprint = files.remove(name).expect("recorded under the plain name");
    files.insert(format!("{name}.zst"), fingerprint);
    std::fs::write(&state, serde_json::to_vec(&saved).unwrap()).unwrap();
    let mut writer = agent(&home, &ragon, Settings::default());
    let report = writer.cycle_with_clock(&client, || 2 * DAY).await;
    assert!(!writer.state.kept.contains_key(THREAD), "{:?}", report.errors);
}

/// Bug #6725: no file moves before the intent is on disk, also in the cycles after the save that failed.
#[cfg(unix)]
#[tokio::test]
async fn an_archive_waits_until_its_intent_is_saved() {
    let scratch = scratch("archive-unsaved-intent");
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    write(&rollout_path(&home, THREAD), &meta_line(THREAD, "cli", "/w"));
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle_with_clock(&client, || DAY).await;
    deleted_elsewhere(&hub, THREAD).await;
    // A folder in its place: the state cannot be written, whoever runs the test.
    let state = files_under(&home).into_iter().find(|path| path.ends_with("sync/agent.json")).expect("saved state");
    let parked = state.with_extension("parked");
    std::fs::rename(&state, &parked).unwrap();
    std::fs::create_dir(&state).unwrap();
    for cycle in 1..=2 {
        let report = writer.cycle_with_clock(&client, || DAY).await;
        assert_eq!(calls(&scratch.dir.join("writer-bin")), Vec::<String>::new(), "cycle {cycle} archived without a saved intent");
        assert!(report.errors.iter().any(|err| err.contains("could not record archive intent")), "cycle {cycle}: {:?}", report.errors);
        assert!(rollout_path(&home, THREAD).is_file(), "cycle {cycle}");
    }
    std::fs::remove_dir(&state).unwrap();
    std::fs::rename(&parked, &state).unwrap();
    let report = writer.cycle_with_clock(&client, || DAY).await;
    assert!(archived_path(&home).is_file(), "{:?}", report.errors);
    assert!(!writer.state.kept.contains_key(THREAD), "{:?}", report.errors);
    assert_eq!(calls(&scratch.dir.join("writer-bin")), [format!("archive {THREAD}")]);
    let restarted = agent(&home, &ragon, Settings::default());
    let restarted = serde_json::to_value(&restarted.state).unwrap();
    assert!(restarted["archives"][THREAD]["archived_at"].is_u64(), "the grace period did not survive a restart");
}

/// Bug #6725: `ragon sync agent` finishes the archive after a restart, and saves that, when it finds no hub at all.
#[cfg(unix)]
#[tokio::test]
async fn a_restarted_agent_that_finds_no_hub_finishes_the_archive() {
    for once in [true, false] {
        let tag = format!("archive-no-discovery-{once}");
        let (scratch, _hub, home, ragon, _client) = stopped_during_archive(&tag, 1, None).await;
        let environment = ragon_sync::cli::Environment {
            codex_home: home.clone(),
            home: scratch.dir.clone(),
            ragon: ragon.clone(),
            is_node: false,
            resolve_node: Arc::new(|_| Err("no node found".to_string())),
        };
        let recorded = || {
            let state = agent(&home, &ragon, Settings::default()).state;
            assert!(!state.kept.contains_key(THREAD), "{:?}", state.kept);
            serde_json::to_value(&state).unwrap()["archives"][THREAD]["archived_at"].is_u64()
        };
        if once {
            let code = ragon_sync::cli::run_cli(&["agent".to_string(), "--once".to_string()], environment).await;
            assert_eq!(code, 1, "no hub is still an error");
        } else {
            let running = tokio::spawn(async move { ragon_sync::cli::run_cli(&["agent".to_string()], environment).await });
            let _ = tokio::time::timeout(Duration::from_secs(10), async {
                while !recorded() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }).await;
            assert!(!running.is_finished(), "the agent gave up");
            running.abort();
        }
        assert!(archived_path(&home).is_file(), "once {once}: the archive waited for a hub");
        assert!(recorded(), "once {once}: the grace period was not saved");
        assert_eq!(calls(&scratch.dir.join("writer-bin")), [format!("archive {THREAD}"), format!("archive {THREAD}")]);
    }
}

/// Lets the stand-in's `archive` take the thread's spawned descendants along, as Codex's does.
#[cfg(unix)]
fn archives_descendants(ragon: &Path, home: &Path) {
    let script = std::fs::read_to_string(ragon).unwrap();
    let family = format!(
        "if [ \"$1\" = archive ]; then\n\
           take() {{ for f in $(grep -rl \"\\\"parent_thread_id\\\":\\\"$1\\\"\" '{home}/sessions'); do\n\
             c=$(basename \"$f\" .jsonl); mv \"$f\" '{home}/archived_sessions/'; take \"${{c#rollout-????-??-??T??-??-??-}}\"; done; }}\n\
           take \"$2\"\nfi\nexit 0",
        home = home.display()
    );
    assert!(script.contains("exit 0"));
    std::fs::write(ragon, script.replace("exit 0", &family)).unwrap();
}

/// Bug #6725: a turn that reaches a subagent while its parent's `archive` command runs was not
/// verified, so the subagent's file does not move: in the first attempt and in a retry.
#[cfg(unix)]
#[tokio::test]
async fn a_subagent_that_changed_during_the_archive_stays_live() {
    let child = "01501d9e-35a4-7942-99ae-c3151dc10002";
    for retry in [false, true] {
        let tag = format!("archive-changed-member-{retry}");
        let (scratch, _hub, home, ragon, client) = if retry {
            stopped_during_archive(&tag, 1, Some(child)).await
        } else {
            let scratch = scratch(&tag);
            let hub = hub(&scratch.dir, true).await;
            let (home, ragon) = device(&scratch.dir, &hub, "writer");
            write(&rollout_path(&home, THREAD), &meta_line(THREAD, "cli", "/w"));
            write(&rollout_path(&home, child), &child_meta(child, THREAD));
            let client = client(&hub, &home);
            agent(&home, &ragon, Settings::default()).cycle_with_clock(&client, || DAY).await;
            deleted_elsewhere(&hub, THREAD).await;
            (scratch, hub, home, ragon, client)
        };
        let live = rollout_path(&home, child);
        let turn = scratch.dir.join("turn");
        write(&turn, &said("AgentMessage", "never sent"));
        let script = std::fs::read_to_string(&ragon).unwrap();
        let appends = format!("if [ \"$1 $2\" = 'archive {THREAD}' ]; then cat '{}' >> '{}'; fi\nexit 0", turn.display(), live.display());
        std::fs::write(&ragon, script.replace("exit 0", &appends)).unwrap();

        let mut writer = agent(&home, &ragon, Settings::default());
        let report = writer.cycle_with_clock(&client, || DAY).await;
        assert!(archived_path(&home).is_file(), "retry {retry}: {:?}", report.errors);
        assert!(live.is_file(), "retry {retry}: turns that were never sent were archived");
        let asked = calls(&scratch.dir.join("writer-bin"));
        assert!(!asked.contains(&format!("archive {child}")), "retry {retry}: {asked:?}");
        assert!(writer.state.kept.contains_key(THREAD), "retry {retry}: {:?}", report.errors);
        for _ in 0..3 {
            let report = writer.cycle_with_clock(&client, || 9 * DAY).await;
            assert!(report.published.is_empty(), "retry {retry}: {:?}", report.published);
        }
        assert!(live.is_file() && archived_path(&home).is_file(), "retry {retry}");
    }
}

/// Bug #6725: the seven days start when every file was first seen archived and unchanged, not when
/// the command returned: here the folders cannot be read whole right after it, for over a week.
#[cfg(unix)]
#[tokio::test]
async fn the_grace_starts_at_the_first_verified_archive() {
    for retry in [false, true] {
        let tag = format!("archive-grace-start-{retry}");
        let (_scratch, _hub, home, ragon, client) = if retry {
            stopped_during_archive(&tag, 1, None).await
        } else {
            let scratch = scratch(&tag);
            let hub = hub(&scratch.dir, true).await;
            let (home, ragon) = device(&scratch.dir, &hub, "writer");
            write(&rollout_path(&home, THREAD), &meta_line(THREAD, "cli", "/w"));
            let client = client(&hub, &home);
            agent(&home, &ragon, Settings::default()).cycle_with_clock(&client, || DAY).await;
            deleted_elsewhere(&hub, THREAD).await;
            (scratch, hub, home, ragon, client)
        };
        // Another conversation's first line is half written when the command returns.
        let partial = rollout_path(&home, EXEC);
        let script = std::fs::read_to_string(&ragon).unwrap();
        let unreadable = format!("if [ \"$1\" = archive ]; then printf '{{' > '{}'; fi\nexit 0", partial.display());
        std::fs::write(&ragon, script.replace("exit 0", &unreadable)).unwrap();
        let started = || serde_json::to_value(agent(&home, &ragon, Settings::default()).state).unwrap()["archives"][THREAD]["archived_at"].clone();

        let report = agent(&home, &ragon, Settings::default()).cycle_with_clock(&client, || DAY).await;
        assert!(archived_path(&home).is_file(), "retry {retry}: {:?}", report.errors);
        assert!(report.errors.iter().any(|err| err.contains("incomplete")), "retry {retry}: {:?}", report.errors);
        assert!(started().is_null(), "retry {retry}: the seven days started before the archive was verified");
        write(&partial, &meta_line(EXEC, "cli", "/w"));
        let report = agent(&home, &ragon, Settings::default()).cycle_with_clock(&client, || 9 * DAY).await;
        assert!(archived_path(&home).is_file(), "retry {retry}: deleted at the first verification");
        assert_eq!(started(), 9 * DAY, "retry {retry}: {:?}", report.errors);
        agent(&home, &ragon, Settings::default()).cycle_with_clock(&client, || 16 * DAY - 1).await;
        assert!(archived_path(&home).is_file(), "retry {retry}: deleted before seven days");
        let report = agent(&home, &ragon, Settings::default()).cycle_with_clock(&client, || 16 * DAY).await;
        assert!(!archived_path(&home).exists(), "retry {retry}: {:?}", report.errors);
    }
}

/// Bug #6725: a retry archives the family it verified. A subagent that appears while the files are
/// being read was not verified, so it is not archived, and neither is its parent: Codex would take
/// the subagent along.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_retry_archives_only_the_family_it_verified() {
    let (scratch, _hub, home, ragon, _client) = stopped_during_archive("archive-late-member", 1, None).await;
    let root = rollout_path(&home, THREAD);
    // Long enough to be seen while it is read; the intent records it as it is now.
    let line = said("AgentMessage", &"x".repeat(64 * 1024));
    let text = format!("{}{}", meta_line(THREAD, "cli", "/w"), line.repeat(1024));
    std::fs::write(&root, &text).unwrap();
    let mut chain = sync_store::Chain::new();
    chain.push(text.as_bytes());
    let state = files_under(&home).into_iter().find(|path| path.ends_with("sync/agent.json")).expect("saved state");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    let name = root.file_name().unwrap().to_str().unwrap();
    saved["archives"][THREAD]["files"][name] = serde_json::json!([chain.len(), chain.digest()]);
    std::fs::write(&state, serde_json::to_vec(&saved).unwrap()).unwrap();

    let child = "01501d9e-35a4-7942-99ae-c3151dc10002";
    let (late, prepared) = (rollout_path(&home, child), scratch.dir.join("late-member"));
    write(&prepared, &format!("{}{}", child_meta(child, THREAD), said("UserMessage", "sub")));
    archives_descendants(&ragon, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    let appears = std::thread::spawn({
        let late = late.clone();
        move || {
            let being_read = || {
                std::fs::read_dir("/proc/self/fd").unwrap().flatten().any(|fd| {
                    std::fs::read_link(fd.path()).is_ok_and(|path| path == root)
                        && std::fs::read_to_string(Path::new("/proc/self/fdinfo").join(fd.file_name())).is_ok_and(|info| {
                            let at = info.lines().find_map(|line| line.strip_prefix("pos:")).and_then(|at| at.trim().parse::<u64>().ok());
                            at.is_some_and(|at| (1 << 20..32 << 20).contains(&at))
                        })
                })
            };
            let started = Instant::now();
            while !being_read() {
                if started.elapsed() > Duration::from_secs(30) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            std::fs::rename(&prepared, &late).unwrap();
            true
        }
    });
    let report = writer.cycle_with_clock(&away(&home), || DAY).await;
    assert!(appears.join().unwrap(), "the rollout was never seen being read: {:?}", report.errors);
    assert_eq!(
        calls(&scratch.dir.join("writer-bin")),
        [format!("archive {THREAD}")],
        "a family with a subagent that was not verified was archived"
    );
    assert!(late.is_file(), "{:?}", report.errors);
    assert!(writer.state.kept.contains_key(THREAD), "the changed family is kept: {:?}", report.errors);
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "bug #7061: discovery rehashes the whole archived family during its grace period"]
async fn unchanged_pending_archives_do_not_read_the_whole_family_each_cycle() {
    use std::io::{Seek, SeekFrom, Write};

    // Only count reads on this test's runtime thread, independent of other tests in the process.
    let bytes_read = || -> u64 {
        std::fs::read_to_string("/proc/thread-self/io").unwrap().lines()
            .find_map(|line| line.strip_prefix("rchar: "))
            .unwrap().parse().unwrap()
    };
    let scratch = scratch("archive-read-budget");
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    let body = meta_line(THREAD, "cli", "/w") + &said("UserMessage", &"x".repeat(8192)).repeat(512);
    write(&rollout_path(&home, THREAD), &body);
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    let report = writer.cycle_with_clock(&client, || DAY).await;
    assert!(report.errors.is_empty(), "{report:?}");
    deleted_elsewhere(&hub, THREAD).await;
    let report = writer.cycle_with_clock(&client, || DAY).await;
    assert!(report.errors.is_empty(), "{report:?}");
    let archive = archived_path(&home);
    let metadata = archive.metadata().unwrap();

    let before = bytes_read();
    let report = writer.cycle_with_clock(&client, || 2 * DAY).await;
    assert!(report.errors.is_empty(), "{report:?}");
    let read = bytes_read() - before;

    // Preserving the size and time is insufficient to pass the final deletion check.
    let mut file = std::fs::OpenOptions::new().write(true).open(&archive).unwrap();
    file.seek(SeekFrom::End(-2)).unwrap();
    file.write_all(b" ").unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(metadata.modified().unwrap())).unwrap();
    drop(file);
    writer.cycle_with_clock(&client, || 8 * DAY).await;
    assert!(writer.state.kept.contains_key(THREAD));
    assert!(archive.is_file(), "the deadline must revalidate the archive's bytes");
    assert!(read < metadata.len(), "unchanged deferred archive was read in full ({read} bytes)");
}

#[cfg(unix)]
#[tokio::test]
async fn day_three_turn_keeps_the_archive() {
    let (_scratch, _hub, home, ragon, client) = archived_on_laptop("day-three-turn").await;
    append(&archived_path(&home), &said("UserMessage", "local turn"));
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle_with_clock(&client, || 4 * DAY).await;
    assert!(writer.state.kept.contains_key(THREAD), "turn was not reported on day three");
    writer.cycle_with_clock(&client, || 8 * DAY).await;
    assert!(std::fs::read_to_string(archived_path(&home)).unwrap().contains("local turn"));
}

#[cfg(unix)]
#[tokio::test]
async fn day_three_unarchive_keeps_the_conversation() {
    let (_scratch, _hub, home, ragon, client) = archived_on_laptop("day-three-unarchive").await;
    let live = rollout_path(&home, THREAD);
    std::fs::rename(archived_path(&home), &live).unwrap();
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle_with_clock(&client, || 4 * DAY).await;
    assert!(writer.state.kept.contains_key(THREAD), "unarchive was not reported on day three");
    writer.cycle_with_clock(&client, || 8 * DAY).await;
    assert!(live.is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn archive_hold_suppresses_publication_after_restart() {
    let (_scratch, hub, home, ragon, client) = archived_on_laptop("archive-restart").await;
    for day in [2, 3] {
        let mut writer = agent(&home, &ragon, Settings::default());
        let report = writer.cycle_with_clock(&away(&home), || day * DAY).await;
        assert_eq!(report.errors.len(), 1, "only the manifest request should fail: {report:?}");
        assert_eq!(report.uploads, 0);
        writer.cycle_with_clock(&client, || day * DAY).await;
        assert!(hub.server.sync_store().unwrap().threads().is_empty());
        assert!(archived_path(&home).is_file());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn active_writer_defers_archive_until_the_next_cycle() {
    let scratch = scratch("archive-active");
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    let live = rollout_path(&home, THREAD);
    write(&live, &meta_line(THREAD, "cli", "/w"));
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle_with_clock(&client, || DAY).await;
    deleted_elsewhere(&hub, THREAD).await;
    let script = std::fs::read_to_string(&ragon).unwrap();
    std::fs::write(&ragon, script.replace("if [", "if [ \"$1\" = archive ]; then exit 1; fi\nif [")).unwrap();
    writer.cycle_with_clock(&client, || DAY).await;
    assert!(live.is_file(), "active writer lost its rollout");
    std::fs::write(&ragon, script).unwrap();
    let mut restarted = agent(&home, &ragon, Settings::default());
    restarted.cycle_with_clock(&client, || 2 * DAY).await;
    assert!(archived_path(&home).is_file(), "refused archive was never retried");
}

#[cfg(unix)]
#[tokio::test]
async fn last_5615_archived_tombstone_allows_the_next_change() {
    let scratch = scratch("already-archived");
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    let other = rollout_path(&home, EXEC);
    write(&archived_path(&home), &meta_line(THREAD, "cli", "/w"));
    write(&other, &meta_line(EXEC, "cli", "/w"));
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle(&client).await;
    let cursor = writer.state.cursor;
    deleted_elsewhere(&hub, THREAD).await;
    let controller = phone(&hub, auth::Scope::Control);
    let response = reqwest::Client::new().post(format!("{}/api/sync/threads/{EXEC}/meta", hub.base))
        .header("Cookie", controller).header("Origin", &hub.base)
        .json(&serde_json::json!({"archived": true})).send().await.unwrap();
    assert!(response.status().is_success());
    let report = writer.cycle_with_clock(&client, || DAY).await;
    assert!(writer.state.cursor > cursor, "archived tombstone blocked the cursor: {report:?}");
    assert!(!other.exists());
    assert_eq!(calls(ragon.parent().unwrap()), [format!("archive {EXEC}")]);
    writer.cycle_with_clock(&client, || 8 * DAY - 1).await;
    assert!(archived_path(&home).exists());
    writer.cycle_with_clock(&client, || 8 * DAY).await;
    assert!(!archived_path(&home).exists());
}

#[cfg(unix)]
#[tokio::test]
async fn last_5615_mixed_family_archives_only_live_members() {
    let scratch = scratch("mixed-archive");
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    write(&archived_path(&home), &meta_line(THREAD, "cli", "/w"));
    let child = rollout_path(&home, EXEC);
    write(&child, &child_meta(EXEC, THREAD));
    let client = client(&hub, &home);
    let mut writer = agent(&home, &ragon, Settings::default());
    writer.cycle(&client).await;
    deleted_elsewhere(&hub, THREAD).await;
    let report = writer.cycle_with_clock(&client, || DAY).await;
    assert_eq!(calls(ragon.parent().unwrap()), [format!("archive {EXEC}")], "{report:?}");
    assert!(home.join("archived_sessions").join(child.file_name().unwrap()).exists());
    assert!(!child.exists());
}

#[cfg(unix)]
async fn incomplete_archive_scan(tag: &str, day: u64) {
    let (_scratch, _hub, home, ragon, client) = archived_on_laptop(tag).await;
    let other = rollout_path(&home, EXEC);
    let line = meta_line(EXEC, "cli", "/w");
    write(&other, line.trim_end());
    let mut writer = agent(&home, &ragon, Settings::default());
    let report = writer.cycle_with_clock(&client, || day * DAY).await;
    assert!(report.errors.iter().any(|e| e.contains("incomplete")), "{report:?}");
    assert!(archived_path(&home).exists(), "an incomplete scan authorized deletion");
    assert!(!writer.state.kept.contains_key(THREAD), "an unrelated partial line cancelled deletion");
    append(&other, "\n");
    let mut restarted = agent(&home, &ragon, Settings::default());
    restarted.cycle_with_clock(&client, || day * DAY).await;
    if day < 8 {
        assert!(archived_path(&home).exists());
        restarted.cycle_with_clock(&client, || 8 * DAY).await;
    }
    assert!(!archived_path(&home).exists(), "complete scan did not finish deletion");
    assert!(other.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn last_5615_day_two_incomplete_scan_retries() {
    incomplete_archive_scan("partial-day-two", 2).await;
}

#[cfg(unix)]
#[tokio::test]
async fn last_5615_day_eight_incomplete_scan_retries() {
    incomplete_archive_scan("partial-day-eight", 8).await;
}

#[cfg(unix)]
#[tokio::test]
async fn last_5615_restart_after_archive_allows_the_next_change() {
    let scratch = scratch("archive-handoff");
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    for id in [THREAD, EXEC] {
        write(&rollout_path(&home, id), &meta_line(id, "cli", "/w"));
    }
    let mut writer = agent(&home, &ragon, Settings::default());
    let client = client(&hub, &home);
    writer.cycle(&client).await;
    let cursor = writer.state.cursor;
    deleted_elsewhere(&hub, THREAD).await;
    let interrupted = tokio::spawn(async move {
        writer.cycle_with_clock(&client, || panic!("stop before recording the archive time")).await
    }).await;
    assert!(interrupted.unwrap_err().is_panic());
    assert!(archived_path(&home).exists(), "archive command must have finished before interruption");
    deleted_elsewhere(&hub, EXEC).await;
    let client = self::client(&hub, &home);
    let mut restarted = agent(&home, &ragon, Settings::default());
    let partial = rollout_path(&home, REVERTED);
    write(&partial, meta_line(REVERTED, "cli", "/w").trim_end());
    let report = restarted.cycle_with_clock(&client, || DAY).await;
    assert!(report.errors.iter().any(|e| e.contains("incomplete")), "{report:?}");
    assert!(!restarted.state.kept.contains_key(THREAD));
    append(&partial, "\n");
    restarted.cycle_with_clock(&client, || 2 * DAY).await;
    assert!(restarted.state.cursor > cursor);
    assert_eq!(calls(ragon.parent().unwrap()), [format!("archive {THREAD}"), format!("archive {EXEC}")]);
    let mut reloaded = agent(&home, &ragon, Settings::default());
    reloaded.cycle_with_clock(&client, || 9 * DAY - 1).await;
    assert!(archived_path(&home).is_file(), "seven full days start at the successful recovery scan");
    reloaded.cycle_with_clock(&client, || 9 * DAY).await;
    assert!(!archived_path(&home).exists(), "unchanged recovered archive must be deleted on day seven");
}

#[cfg(unix)]
#[tokio::test]
async fn reviewer_5615_crash_before_recorded_time_keeps_late_turn_and_holds_family() {
    let scratch = scratch("reviewer-crash-late-turn");
    let hub = hub(&scratch.dir, true).await;
    let (home, ragon) = device(&scratch.dir, &hub, "writer");
    let live_child = rollout_path(&home, REVERTED);
    let archived_child = home.join("archived_sessions").join(live_child.file_name().unwrap());
    let other_archived = home.join("archived_sessions").join(rollout_path(&home, SECRET_PROJECT).file_name().unwrap());
    write(&archived_path(&home), &meta_line(THREAD, "cli", "/w"));
    write(&live_child, &child_meta(REVERTED, THREAD));
    write(&rollout_path(&home, SECRET_PROJECT), &meta_line(SECRET_PROJECT, "cli", "/w"));
    let mut writer = agent(&home, &ragon, Settings::default());
    let client = client(&hub, &home);
    writer.cycle(&client).await;
    let cursor = writer.state.cursor;
    deleted_elsewhere(&hub, THREAD).await;
    let late = said("UserMessage", "late turn before crash");
    let script = std::fs::read_to_string(&ragon).unwrap().replacen(
        "#!/bin/sh\n",
        &format!(
            "#!/bin/sh\nif [ \"$1\" = archive ] && [ \"$2\" = \"{REVERTED}\" ]; then printf '%s\\n' '{}' >> '{}'; fi\n",
            late.trim_end(),
            live_child.display()
        ),
        1,
    );
    std::fs::write(&ragon, script).unwrap();
    let interrupted = tokio::spawn(async move {
        writer.cycle_with_clock(&client, || panic!("stop before recording the archive time")).await
    }).await;
    assert!(interrupted.unwrap_err().is_panic());
    assert!(archived_child.is_file(), "live child must be archived before the crash");
    deleted_elsewhere(&hub, SECRET_PROJECT).await;

    let client = self::client(&hub, &home);
    let mut restarted = agent(&home, &ragon, Settings::default());
    restarted.cycle_with_clock(&client, || 2 * DAY).await;
    restarted.cycle_with_clock(&client, || 2 * DAY).await;
    assert!(restarted.state.kept.contains_key(THREAD), "recovery must keep a family changed before the crash");
    assert!(restarted.state.cursor > cursor && other_archived.is_file(), "cursor must advance past the kept recovery");

    std::fs::rename(&archived_child, &live_child).unwrap();
    append(&live_child, &said("UserMessage", "turn after unarchive"));
    write(&rollout_path(&home, EXEC), &format!("{}{}", child_meta(EXEC, REVERTED), said("AgentMessage", "private grandchild")));
    let mut reloaded = agent(&home, &ragon, Settings::default());
    let offline = reloaded.cycle_with_clock(&away(&home), || 9 * DAY).await;
    assert_eq!(offline.uploads, 0, "{offline:?}");
    assert!(!tried_to_send(&offline, THREAD) && !tried_to_send(&offline, REVERTED) && !tried_to_send(&offline, EXEC), "{offline:?}");
    reloaded.cycle_with_clock(&client, || 9 * DAY).await;
    let survived = std::fs::read_to_string(&live_child).unwrap();
    assert!(survived.contains("late turn before crash") && survived.contains("turn after unarchive"));
    assert!(archived_path(&home).is_file() && rollout_path(&home, EXEC).is_file());
    assert!(!other_archived.exists(), "untouched sibling archive must still expire after seven days");
    assert!(hub.server.sync_store().unwrap().threads().is_empty(), "kept family and its descendants must leave and stay off the hub");
}

#[tokio::test]
async fn a_rebuilt_hub_gets_the_new_turns_of_a_synced_thread() {
    let scratch = scratch("rebuilt");
    let first = hub(&scratch.dir, true).await;
    let (laptop, ragon) = device(&scratch.dir, &first, "laptop");
    let path = rollout_path(&laptop, THREAD);
    write(&path, &format!("{}{}", meta_line(THREAD, "vscode", "/w"), said("UserMessage", "one")));
    let mut agent = agent(&laptop, &ragon, Settings::default());
    agent.cycle(&client(&first, &laptop)).await;
    drop(first);
    // `ragon sync forget` on the node, then enabled again: the device stays paired.
    sync_store::forget(&scratch.dir.join("node")).unwrap();
    let again = hub(&scratch.dir, true).await;
    let hub_client = client(&again, &laptop);
    append(&path, &said("AgentMessage", "two"));
    agent.cycle(&hub_client).await;
    let report = agent.cycle(&hub_client).await;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let on_disk = std::fs::read(&path).unwrap();
    let held = again.server.sync_store().unwrap().record(THREAD).expect("the rebuilt hub holds the thread");
    assert_eq!((held.length as usize, held.hash), (on_disk.len(), sync_store::prefix_hash(&on_disk)));
}

#[tokio::test]
async fn a_rebuilt_hub_takes_a_continued_thread_without_its_original() {
    let scratch = scratch("rebuilt-fork");
    let first = hub(&scratch.dir, true).await;
    let (laptop, laptop_ragon) = device(&scratch.dir, &first, "laptop");
    let (desktop, desktop_ragon) = device(&scratch.dir, &first, "desktop");
    let opening = format!("{}{}", meta_line(THREAD, "cli", "/w"), said("UserMessage", "Plan the release"));
    write(&rollout_path(&laptop, THREAD), &opening);
    let path = rollout_path(&desktop, THREAD);
    write(&path, &opening);
    agent(&laptop, &laptop_ragon, Settings::default()).cycle(&client(&first, &laptop)).await;
    let mut second = agent(&desktop, &desktop_ragon, Settings::default());
    append(&path, &said("UserMessage", "and on the desktop"));
    second.cycle(&client(&first, &desktop)).await;
    second.cycle(&client(&first, &desktop)).await;
    drop(first);
    // Both rows are lost, and the device that holds the original is not there to send it again.
    sync_store::forget(&scratch.dir.join("node")).unwrap();
    let again = hub(&scratch.dir, true).await;
    let hub_client = client(&again, &desktop);
    append(&path, &said("AgentMessage", "two"));
    second.cycle(&hub_client).await;
    let report = second.cycle(&hub_client).await;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let threads = again.server.sync_store().unwrap().threads();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].current.length as usize, std::fs::read(&path).unwrap().len());
    assert_eq!(threads[0].current.fork_of.as_deref(), Some(THREAD));
    assert_eq!(threads[0].title(), "Plan the release (continued on desktop)");
}
