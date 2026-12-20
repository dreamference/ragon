//! A stand-in advisor node for tests: answers `GET /v1/models` and `POST /v1/chat/completions` on a
//! local port with scripted answers, or misbehaves on purpose (never answers, still loading, busy).
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Answers the probe and every completion from the script.
    Normal,
    /// Answers the probe, accepts a completion and never answers it.
    Never,
    /// The model is listed with a state that is not ready.
    Loading,
    /// Answers every completion with 429.
    Busy,
    /// Accepts connections and never answers anything (the 2-second probe fails).
    Dead,
}

impl Mode {
    pub fn parse(name: &str) -> Option<Mode> {
        Some(match name {
            "normal" => Mode::Normal,
            "never" => Mode::Never,
            "loading" => Mode::Loading,
            "busy" => Mode::Busy,
            "dead" => Mode::Dead,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub auth: Option<String>,
    pub body: String,
}

pub const ACCEPT: &str = r#"{"verdict":"accept","findings":[],"next_step":""}"#;

pub struct Stub {
    port: u16,
    seen: Arc<Mutex<Vec<Request>>>,
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let split = loop {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(p) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
    };
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let length: usize = head
        .lines()
        .find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse().ok()))
        .unwrap_or(0);
    while raw.len() < split + 4 + length {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let mut first = head.lines().next()?.split_whitespace();
    let (method, path) = (first.next()?.to_string(), first.next()?.to_string());
    let auth = head.lines().find_map(|l| l.strip_prefix("Authorization: ").map(str::to_string));
    Some(Request { method, path, auth, body: String::from_utf8_lossy(&raw[split + 4..]).to_string() })
}

fn reply(stream: &mut TcpStream, status: &str, body: &str) {
    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

impl Stub {
    /// Starts serving on a free local port. `answers` are the contents of successive completions;
    /// when they run out the stub answers `accept`.
    pub fn start(mode: Mode, answers: Vec<String>) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the stub");
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let script = Arc::new(Mutex::new(answers.into_iter().collect::<std::collections::VecDeque<_>>()));
        let log = seen.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (log, script) = (log.clone(), script.clone());
                thread::spawn(move || {
                    let mut stream = stream;
                    if mode == Mode::Dead {
                        thread::sleep(Duration::from_secs(3600));
                        return;
                    }
                    let Some(request) = read_request(&mut stream) else { return };
                    log.lock().map(|mut l| l.push(request.clone())).ok();
                    if request.path == "/v1/models" {
                        let state = if mode == Mode::Loading { "loading" } else { "ready" };
                        reply(&mut stream, "200 OK", &format!(r#"{{"data":[{{"id":"stub-advisor","state":"{state}"}}]}}"#));
                        return;
                    }
                    match mode {
                        Mode::Never => thread::sleep(Duration::from_secs(3600)),
                        Mode::Busy => reply(&mut stream, "429 Too Many Requests", r#"{"error":"busy"}"#),
                        _ => {
                            let content = script.lock().ok().and_then(|mut s| s.pop_front()).unwrap_or_else(|| ACCEPT.to_string());
                            let body = serde_json::json!({"choices": [{"message": {"role": "assistant", "content": content}}]});
                            reply(&mut stream, "200 OK", &body.to_string());
                        }
                    }
                });
            }
        });
        Stub { port, seen }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn requests(&self) -> Vec<Request> {
        self.seen.lock().map(|l| l.clone()).unwrap_or_default()
    }

    /// How many completions were asked for.
    pub fn completions(&self) -> usize {
        self.requests().iter().filter(|r| r.path == "/v1/chat/completions").count()
    }
}
