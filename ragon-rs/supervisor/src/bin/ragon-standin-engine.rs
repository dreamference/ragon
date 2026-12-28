//! A stand-in for the model server, for the supervisor's tests and drills: it answers
//! `GET /v1/models` with a one-model list, `POST /v1/responses` with a streamed `get_weather` call
//! (what the tool-call canary asks for), `GET /ragon/v1/version` with the release it was started with, as
//! ragon-serve does, and 404 to anything else, and can be killed on demand
//! (by pid, or `GET /exit` makes it exit with `--exit-code`).
//!
//! `ragon-standin-engine --port P [--host H] [--pid-file F] [--exit-code N] [--exit-after-ms MS] [--fail-once F] [--refuse] [--print TEXT] [--read FILE]`
//! `--fail-once` removes the file F and exits 1 at once, and starts as usual when there is none;
//! `--refuse` exits 3 at once (the "do not retry" code); `--exit-after-ms` exits on its own;
//! `--print` writes a line of text to stdout and to stderr; `--read` says whether its account may read FILE.
//!
//! `ragon-standin-engine --mode drive … --ckpt DIR` (Windows only; `--mode drive` has to come first) is an Advisor
//! stage that says it is up and never reads its question: once one waits in its stdin it writes its process id to
//! `DIR/unread.pid`, and it ends by itself after 60 s.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if args.starts_with(&["--mode".into(), "drive".into()]) {
        unread_stage(&args);
        return;
    }
    let mut port = 0u16;
    let mut host = "127.0.0.1".to_string();
    let mut pid_file = None;
    let mut exit_code = 1i32;
    let mut exit_after_ms = None;
    let mut hold_file = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let value = it.clone().next().cloned().unwrap_or_default();
        match arg.as_str() {
            "--port" => port = value.parse().expect("--port needs a number"),
            "--host" => host = value,
            "--pid-file" => pid_file = Some(value),
            "--hold-file" => hold_file = Some(value),
            "--fail-once" => {
                if std::fs::remove_file(&value).is_ok() {
                    eprintln!("standin: failed once, as asked");
                    std::process::exit(1);
                }
            }
            "--exit-code" => exit_code = value.parse().expect("--exit-code needs a number"),
            "--exit-after-ms" => exit_after_ms = Some(value.parse::<u64>().expect("--exit-after-ms needs a number")),
            "--print" => {
                println!("out {value}");
                eprintln!("err {value}");
            }
            "--read" => match std::fs::read(&value) {
                Ok(_) => println!("allowed: read {value}"),
                Err(e) => println!("denied: read {value}: {e}"),
            },
            "--refuse" => std::process::exit(3),
            other => panic!("unknown argument {other}"),
        }
        it.next();
    }
    if let Some(path) = pid_file {
        std::fs::write(path, format!("{}\n", std::process::id())).expect("pid file");
    }
    if let Some(ms) = exit_after_ms {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            std::process::exit(exit_code);
        });
    }
    if let Some(path) = hold_file {
        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        while std::fs::exists(&path).expect("read the hold file") {
            assert!(std::time::Instant::now() < deadline, "the drill did not release the engine");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let listener = TcpListener::bind((host.as_str(), port)).expect("bind");
    eprintln!("standin: listening on {} pid {}", listener.local_addr().unwrap(), std::process::id());
    for stream in listener.incoming().flatten() {
        if handle(stream) {
            std::process::exit(exit_code);
        }
    }
}

/// Answers one request; true when it asked the stand-in to exit.
fn handle(mut stream: TcpStream) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    // The whole request, body included: closing with unread bytes would reset the connection.
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = stream.read(&mut buf).unwrap_or(0);
        raw.extend_from_slice(&buf[..n]);
        let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
            if n == 0 {
                break;
            }
            continue;
        };
        let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
        let length = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        if n == 0 || raw.len() >= end + 4 + length {
            break;
        }
    }
    let request = String::from_utf8_lossy(&raw);
    let path = request.split_whitespace().nth(1).unwrap_or("");
    if path == "/v1/responses" {
        // The tool-call canary's request: one streamed `get_weather` call, sent chunked as servers do.
        let item = r#"{"type":"function_call","name":"get_weather","call_id":"call_standin","arguments":"{\"city\":\"Paris\"}"}"#;
        let events = format!(
            "event: response.created\ndata: {{\"type\":\"response.created\"}}\n\n\
             event: response.output_item.done\ndata: {{\"type\":\"response.output_item.done\",\"item\":{item}}}\n\n\
             event: response.completed\ndata: {{\"type\":\"response.completed\"}}\n\n"
        );
        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
        for part in events.as_bytes().chunks(64) {
            let _ = write!(stream, "{:x}\r\n", part.len());
            let _ = stream.write_all(part);
            let _ = write!(stream, "\r\n");
        }
        let _ = write!(stream, "0\r\n\r\n");
        let _ = stream.flush();
        return false;
    }
    let version = match std::env::var("RAGON_RELEASE") {
        Ok(release) if !release.is_empty() => format!(r#"{{"version":"{release}"}}"#),
        _ => r#"{"version":null}"#.to_string(),
    };
    let (status, body, exit) = match path {
        "/v1/models" => (
            "200 OK",
            r#"{"object":"list","data":[{"id":"standin","object":"model","owned_by":"ragon"}]}"#,
            false,
        ),
        "/ragon/v1/version" => ("200 OK", version.as_str(), false),
        "/exit" => ("200 OK", r#"{"exiting":true}"#, true),
        _ => ("404 Not Found", r#"{"error":"not found"}"#, false),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.flush();
    exit
}

/// An Advisor engine that announces readiness but never consumes the question.
#[cfg(windows)]
fn unread_stage(args: &[String]) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;
    let folder = args.windows(2).find(|pair| pair[0] == "--ckpt").expect("stage model directory");
    println!(r#"{{"state":"up"}}"#);
    let stdin = std::io::stdin();
    let mut available = 0;
    while available == 0 {
        let ok = unsafe { PeekNamedPipe(stdin.as_raw_handle() as _, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut available, std::ptr::null_mut()) };
        assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::write(std::path::Path::new(&folder[1]).join("unread.pid"), std::process::id().to_string()).unwrap();
    std::thread::sleep(Duration::from_secs(60));
}
