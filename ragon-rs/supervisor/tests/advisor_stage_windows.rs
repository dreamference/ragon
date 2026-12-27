//! Native stop while the engine's stdin pipe contains an unread question.
#![cfg(windows)]

use std::fs;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ragon_supervisor::advisor_answers::{PAIR, STATE};
use ragon_supervisor::advisor_stage::{LINK, RUN, STAGE, run};
use ragon_supervisor::json::{Value, parse};
use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

fn wait_for(description: &str, seconds: u64, ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(seconds), "timed out waiting for {description}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_stop_ends_an_engine_that_does_not_read_a_long_question() {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("ragon-advisor-unread-{}-{nonce}", std::process::id()));
    fs::create_dir(&root).unwrap();
    struct Fixture<'a>(&'a Path);
    impl Drop for Fixture<'_> {
        fn drop(&mut self) { let _ = fs::remove_dir_all(self.0); }
    }
    let _fixture = Fixture(&root);
    for folder in [PAIR, LINK, RUN] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    let state = root.join(PAIR).join(STATE);
    fs::write(&state, "").unwrap();
    let engine = env!("CARGO_BIN_EXE_ragon-standin-engine");
    let build = Sha256::digest(fs::read(engine).unwrap());
    let path = Value::str(engine).to_json();
    fs::write(root.join(LINK).join(STAGE), format!(r#"{{"engine":{path},"build":"{build:x}","manifest":"m1","split":"24","node":"test"}}"#)).unwrap();

    let front = TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let folder = root.clone();
    let service = thread::spawn(move || {
        let words = ["--stage", "0", "--model-dir", folder.to_str().unwrap(), "--peer", "test"].map(String::from);
        run(&folder, &words, (0, front), &|_| Some("localhost".into()), &stopping)
    });
    wait_for("stage up", 10, || {
        fs::read_to_string(&state).ok().and_then(|s| parse(&s).ok()).is_some_and(|v| v.get("state").and_then(Value::as_str) == Some("up"))
    });
    let body = format!(r#"{{"messages":[{{"role":"user","content":"{}"}}]}}"#, "x".repeat(300_000));
    let mut caller = TcpStream::connect(("127.0.0.1", front)).unwrap();
    caller.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(caller, "POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();

    let read_pid = || fs::read_to_string(root.join("unread.pid")).ok().and_then(|s| s.parse::<u32>().ok());
    wait_for("unread bytes in the engine pipe", 5, || read_pid().is_some());
    let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, read_pid().unwrap()) };
    assert_ne!(raw, 0, "{}", std::io::Error::last_os_error());
    let engine = unsafe { OwnedHandle::from_raw_handle(raw as _) };
    let status = || unsafe { WaitForSingleObject(engine.as_raw_handle() as _, 0) };
    assert_eq!(status(), WAIT_TIMEOUT, "engine ended before stop");
    stop.store(true, Ordering::SeqCst);
    wait_for("service stop", 15, || service.is_finished());
    assert_eq!(service.join().unwrap(), 0);
    assert_eq!(status(), WAIT_OBJECT_0, "engine survived stop");
}
