//! The service binary's exit codes and the loopback-only listener rule: usage errors exit 2,
//! start-up failures exit 1, and `http::serve` returns at once on a non-loopback listener.

use ragon_names::dns::MemoryZone;
use ragon_names::http;
use ragon_names::service::{Config, Service};
use ragon_names::store::Store;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

fn dir(label: &str) -> PathBuf {
    let d = tempfile::Builder::new().prefix(&format!("names-bin-{label}-")).tempdir().unwrap();
    d.keep()
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ragon-names-service")).args(args).output().unwrap()
}

#[test]
fn an_unknown_flag_or_a_missing_required_flag_is_a_usage_error_with_exit_two() {
    let data = dir("usage");
    let d = data.to_str().unwrap();
    let unknown = run(&["--bogus"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("usage:"));
    let no_zone = run(&["--data", d]);
    assert_eq!(no_zone.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&no_zone.stderr).contains("--zone and --data are required"));
    let no_data = run(&["--zone", "names.test"]);
    assert_eq!(no_data.status.code(), Some(2));
    // Nothing was created for a refused command line.
    assert!(!data.join("names.json").exists());
}

#[test]
fn a_non_loopback_listener_exits_one_naming_the_address_and_leaves_no_listener() {
    let data = dir("nonloop");
    let out = run(&["--listen", "0.0.0.0:0", "--zone", "names.test", "--data", data.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("0.0.0.0:0") && err.contains("not a loopback address"), "{err}");
}

#[test]
fn a_data_path_that_is_a_file_exits_one_before_listening() {
    let base = dir("datafile");
    let file = base.join("not-a-folder");
    std::fs::write(&file, b"x").unwrap();
    let out = run(&["--listen", "127.0.0.1:0", "--zone", "names.test", "--data", file.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot create the data folder"));
}

#[test]
fn a_corrupt_store_file_exits_one_and_is_left_untouched() {
    let data = dir("corrupt");
    let store = data.join("names.json");
    std::fs::write(&store, b"{ not json").unwrap();
    let out = run(&["--listen", "127.0.0.1:0", "--zone", "names.test", "--data", data.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(std::fs::read(&store).unwrap(), b"{ not json");
    assert!(!data.join("zone.inc").exists());
}

#[test]
fn serve_returns_at_once_on_a_non_loopback_listener_and_the_check_tells_them_apart() {
    let loop_l = TcpListener::bind("127.0.0.1:0").unwrap();
    let any_l = TcpListener::bind("0.0.0.0:0").unwrap();
    assert!(http::is_loopback_listener(&loop_l));
    assert!(!http::is_loopback_listener(&any_l));

    let data = dir("serve");
    let store = Store::open(data.join("names.json")).unwrap();
    let svc = Arc::new(Mutex::new(Service::new(Config::new("names.test"), store, MemoryZone::new())));
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        http::serve(any_l, svc);
        let _ = tx.send(());
    });
    assert!(rx.recv_timeout(Duration::from_secs(10)).is_ok(), "serve kept running on a non-loopback listener");
}
