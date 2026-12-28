//! The public page on Windows: `ragon web serve`'s own wiring opens it only with `[features]
//! public_web` on and a start permission that this account alone can open, serves the sign-in page
//! through the relay box's header, and records it as off when the air gap closes it. The rules of the
//! permission file itself: src/public_restart.rs.

#![cfg(windows)]

mod public_node;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use public_node::{NAME, enable, private, proxy_v2, staging_pair};
use ragon_web_server::public_wiring::{self, Running, Settings, record_off};
use ragon_web_server::server::{Config, Server};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn switch(home: &Path, on: bool) {
    let config = home.join(".config/dreamference/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(config, format!("[features]\npublic_web = {on}\n")).unwrap();
}

fn grant(home: &Path) -> Vec<u8> {
    std::fs::read(home.join(public_wiring::SETTINGS).with_extension("resume")).unwrap()
}

/// The page as `ragon web serve` starts it, on free loopback ports.
async fn start(home: &Path, airgap: &Arc<AtomicBool>) -> Result<Option<Running>, String> {
    let config = Config { public_names: public_wiring::page_names(home), ..Config::for_test(home, home.join(".ragon"), 1) };
    let server = Server::new(config).unwrap();
    std::fs::create_dir_all(&server.config.state_dir).unwrap();
    let front = ragon_web_server::public_front::front(server, home).expect("the startup front builds");
    let any: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let level = airgap.clone();
    public_wiring::start_on(home, front, any, any, Arc::new(move || level.load(Ordering::SeqCst)), Duration::from_millis(50), Duration::from_secs(60)).await.map_err(|error| error.to_string())
}

/// Lets every user of the machine read `path`; with `below`, also what is made in that folder later.
fn open_to_users(path: &Path, below: bool) {
    let grant = if below { "*S-1-5-32-545:(OI)(CI)R" } else { "*S-1-5-32-545:R" };
    let done = std::process::Command::new("icacls").arg(path).args(["/grant", grant]).output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stdout));
}

/// The answer to `GET /auth/signin`, over TLS that `authority` signed and behind the box's header.
async fn sign_in_page(addr: SocketAddr, authority: Vec<u8>) -> String {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(authority.into()).unwrap();
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    tcp.write_all(&proxy_v2()).await.unwrap();
    let mut stream = tokio_rustls::TlsConnector::from(Arc::new(client)).connect(NAME.try_into().unwrap(), tcp).await.expect("the staging certificate verifies");
    stream.write_all(format!("GET /auth/signin HTTP/1.1\r\nHost: {NAME}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer).await;
    String::from_utf8_lossy(&answer).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_answers_once_per_grant_and_a_clean_stop_grants_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let (home, airgap) = (dir.path(), Arc::new(AtomicBool::new(false)));
    switch(home, true);
    enable(home);
    let (_, authority) = staging_pair(home);

    let running = start(home, &airgap).await.unwrap().expect("the page is on");
    let answer = sign_in_page(running.tls_addr().expect("the staging pair is served"), authority).await;
    assert!(answer.starts_with("HTTP/1.1 200 ") && answer.contains("/auth/signin.js"), "{answer}");
    running.stop().await.unwrap();
    assert_eq!(grant(home), b"1", "a clean stop grants one more start");

    // A server that dies leaves the grant spent.
    drop(start(home, &airgap).await.unwrap().expect("starts again"));
    assert!(grant(home).is_empty());
    assert!(start(home, &airgap).await.is_err(), "a spent grant opens nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_opens_without_the_switch_or_with_files_others_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let (home, airgap) = (dir.path(), Arc::new(AtomicBool::new(false)));
    enable(home);
    staging_pair(home);
    for config in ["none", "off"] {
        if config == "off" {
            switch(home, false);
        }
        let refused = start(home, &airgap).await.expect_err("the switch is off");
        assert!(refused.contains("public_web = true"), "{refused}");
    }
    switch(home, true);
    let settings = home.join(public_wiring::SETTINGS);
    for file in [settings.clone(), settings.with_extension("resume"), home.join(".config/dreamference/remote/public/route-secret")] {
        open_to_users(&file, false);
        let refused = start(home, &airgap).await.expect_err("readable by every user");
        assert!(refused.contains("S-1-5-32-545 has access"), "{}: {refused}", file.display());
        let bytes = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        private(&file, &bytes);
    }
    assert_eq!(grant(home), b"1", "a refused start spends nothing");
    start(home, &airgap).await.unwrap().expect("closed again, it starts").stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_air_gap_closes_the_page_and_records_it_as_off() {
    let dir = tempfile::tempdir().unwrap();
    let (home, airgap) = (dir.path(), Arc::new(AtomicBool::new(false)));
    switch(home, true);
    enable(home);
    staging_pair(home);
    // The record must not take its access from the folder: the next start would refuse to read it.
    open_to_users(&home.join(".config/dreamference"), true);
    let running = start(home, &airgap).await.unwrap().expect("the page is on");
    airgap.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(10), running.closed()).await.expect("closed at once");
    running.stop().await.expect("the record was written");
    let settings = std::fs::read_to_string(home.join(public_wiring::SETTINGS)).expect("kept, as off");
    assert!(settings.starts_with("enabled = false\n"), "{settings}");
    assert!(grant(home).is_empty(), "only enable opens it again");
    airgap.store(false, Ordering::SeqCst);
    assert!(start(home, &airgap).await.unwrap().is_none(), "a restart leaves it off");
}

/// Tracker #1521: whoever can change the folder could put another file in the setting's place.
#[test]
fn the_off_record_is_written_only_to_the_private_file_itself() {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings { name: NAME.into(), staging: true, limits: Default::default() };
    let (path, other) = (dir.path().join("web-public.toml"), dir.path().join("other"));
    let untouched = |why: &str| {
        let refused = record_off(&path, &settings).expect_err(why);
        assert!(refused.contains("web-public.toml"), "{why}: {refused}");
        assert_eq!(std::fs::read(&other).unwrap(), b"another file", "{why}");
        assert!(std::fs::symlink_metadata(&path).is_ok(), "{why}: not removed either");
    };
    private(&other, b"another file");

    std::fs::hard_link(&other, &path).unwrap();
    untouched("a second name of another file");
    std::fs::remove_file(&path).unwrap();

    match std::os::windows::fs::symlink_file(&other, &path) {
        Ok(()) => {
            untouched("a link to another file");
            std::fs::remove_file(&path).unwrap();
        }
        // ERROR_PRIVILEGE_NOT_HELD: this account may not make links.
        Err(error) if error.raw_os_error() == Some(1314) => eprintln!("no right to make a link: that case is left out"),
        Err(error) => panic!("{error}"),
    }

    private(&path, b"kept");
    open_to_users(&path, false);
    record_off(&path, &settings).expect_err("a file other accounts can open");
    assert_eq!(std::fs::read(&path).unwrap(), b"kept");

    std::fs::remove_file(&path).unwrap();
    record_off(&path, &settings).expect("no setting is off already");
    assert!(!path.exists());
    private(&path, b"enabled = true");
    record_off(&path, &settings).unwrap();
    assert!(std::fs::read_to_string(&path).unwrap().starts_with("enabled = false\n"));
}
