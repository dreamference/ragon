//! The service `RagonAdvisor`: one half of the Advisor pair on a native Windows box (tracker #2953),
//! `ragon node advisor-stage --stage N --model-dir DIR --peer NAME`.
//!
//! The service manager starts this program, and this program starts the engine's stage program: it
//! hands it the pair's key, reads what it says of itself, a JSON object a line, and leaves that in
//! [`advisor_answers::STATE`] for `advisor status` and the other box. Half 0 also serves the launcher's
//! two routes on the loopback, as `advisor_http_handler.py` does on Linux.
//!
//! A stop closes the engine's standard input, which ends it, and exits 0. An engine that ends unasked
//! ends the service with the engine's own exit code, so the service manager shows what the engine
//! said. What to start is read from [`LINK`] alone, which only administrators write; [`RUN`], where
//! the service writes, is never read.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use sha2::Digest as _;

use crate::advisor_answers::{PAIR, STATE, STATE_EVERY, since_boot};
use crate::json::{self, Value};

pub const SERVICE: &str = "RagonAdvisor";
/// The folder with [`LINK_KEY`], [`LINK_PEERS`] and [`STAGE`]: the service reads it, administrators write it.
pub const LINK: &str = "link";
pub const LINK_KEY: &str = "link.key";
pub const LINK_PEERS: &str = "link.peers";
pub const STAGE: &str = "stage.json";
/// The folder for the engine's log, the one that the service may write in.
pub const RUN: &str = "run";
pub const ENGINE_LOG: &str = "engine.log";
/// Half 1 listens here for half 0 (`LINK_PORT` in process_engine.py).
pub const LINK_PORT: u16 = 7611;
/// Half 0 serves the launcher here (`DEFAULT_PORT` in http_constants.py).
pub const FRONT_PORT: u16 = 8730;

/// The one limit of a stop: the engine frees the GPU's memory after its input closed, and is killed
/// when it has not ended by then, whatever it or a writer to it is doing.
const ENDS_WITHIN: Duration = Duration::from_secs(10);
// Bound only delivery into the engine pipe. Generation starts after the write and can take longer.
const INPUT_WITHIN: Duration = Duration::from_secs(10);
// A short question may fit in an unread pipe. Give inference the same hour as the paired stage generator.
const ANSWER_WITHIN: Duration = Duration::from_secs(3600);
const LOOK_EVERY: Duration = Duration::from_millis(100);
const FAILED: i32 = 1;
const MAX_HEAD: u64 = 16 * 1024;
const MAX_BODY: u64 = 4 * 1024 * 1024;
const MAX_CALLERS: usize = 16;
const CALLER_WAIT: Duration = Duration::from_secs(10);
const DEFAULT_MAX_NEW: u64 = 1024;
const MODEL: &str = "glm-5.3-advisor";
const NOT_UP: &str = "the other half of the pair is not connected";

/// What one start of the service runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage {
    pub half: u8,
    pub model: PathBuf,
    /// The other box's name, for a person and as its last address, and its node id.
    pub peer: String,
    pub node: String,
    pub engine: PathBuf,
    /// The SHA-256 of the engine program that setup saw.
    pub build: String,
    pub manifest: String,
    /// The first layer of half 1.
    pub split: String,
}

impl Stage {
    /// Reads the service's command line, after `advisor-stage`, and [`STAGE`].
    pub fn read(folder: &Path, words: &[String]) -> Result<Stage, String> {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let ["--stage", half @ ("0" | "1"), "--model-dir", model, "--peer", peer] = words[..] else {
            return Err("the service's command line is not the one that setup registers".into());
        };
        let path = folder.join(LINK).join(STAGE);
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{} could not be read: {e}", path.display()))?;
        let read = json::parse(&text).map_err(|e| format!("{} is damaged: {e}", path.display()))?;
        let field = |name: &str| {
            let value = read.get(name).and_then(Value::as_str).filter(|value| !value.is_empty());
            value.map(str::to_string).ok_or_else(|| format!("{} does not name the {name}", path.display()))
        };
        Ok(Stage {
            half: u8::from(half == "1"),
            model: model.into(),
            peer: peer.to_string(),
            node: field("node")?,
            engine: field("engine")?.into(),
            build: field("build")?,
            manifest: field("manifest")?,
            split: field("split")?,
        })
    }

    /// The engine's arguments; `other` is where half 1 listens, for half 0.
    fn arguments(&self, folder: &Path, other: &str) -> Vec<String> {
        let link = folder.join(LINK);
        let path = |path: PathBuf| path.to_string_lossy().into_owned();
        let (mode, end) = if self.half == 0 { ("drive", "--peer") } else { ("serve", "--listen") };
        let mut words = vec!["--mode".into(), mode.into(), "--stage".into(), self.half.to_string()];
        words.extend(["--stage-cuts".into(), self.split.clone(), "--manifest-sha256".into(), self.manifest.clone()]);
        words.extend(["--ckpt".into(), path(self.model.clone()), end.into(), other.into()]);
        words.extend(["--link-key".into(), path(link.join(LINK_KEY)), "--link-peers".into(), path(link.join(LINK_PEERS))]);
        if self.half == 0 {
            words.extend(["--tokenizer".into(), path(self.model.join("tokenizer.json"))]);
        }
        words
    }

    /// Refuses another engine program than the one the two boxes compared.
    fn check_engine(&self) -> Result<(), String> {
        let digest = File::open(&self.engine).and_then(|mut file| {
            let mut hash = sha2::Sha256::new();
            io::copy(&mut file, &mut hash)?;
            Ok(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect::<String>())
        });
        match digest {
            Err(e) => Err(format!("the engine program {} could not be read: {e}", self.engine.display())),
            Ok(digest) if digest != self.build => Err("the engine program is not the one that setup recorded; run the setup again".into()),
            Ok(_) => Ok(()),
        }
    }
}

enum Delivery {
    Idle,
    Writing(Instant),
    Awaiting(Instant),
    TimedOut(String),
}

impl Delivery {
    fn timeout(&self) -> Option<String> {
        match self {
            Self::Writing(at) if at.elapsed() >= INPUT_WITHIN => {
                Some(format!("the stage engine did not read its input within {} seconds", INPUT_WITHIN.as_secs()))
            }
            Self::Awaiting(at) if at.elapsed() >= ANSWER_WITHIN => {
                Some(format!("the stage engine did not answer within {} seconds", ANSWER_WITHIN.as_secs()))
            }
            _ => None,
        }
    }
}

/// What the engine last said, and the answer somebody waits for.
struct Shared {
    said: Mutex<(String, String)>,
    asked: Mutex<Option<(u64, Sender<Value>)>>,
    engine: Mutex<Option<ChildStdin>>,
    delivery: Mutex<Delivery>,
    /// Held while one conversation runs; there is one at a time.
    busy: Mutex<u64>,
    callers: AtomicUsize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn say(&self, state: &str, why: &str) {
        *lock(&self.said) = (state.into(), why.into());
    }

    fn up(&self) -> bool {
        lock(&self.said).0 == "up"
    }

    /// Takes one line of the engine: how the stage is, or an answer.
    fn heard(&self, line: &str) {
        let Ok(said) = json::parse(line) else { return };
        if let Some(state) = said.get("state").and_then(Value::as_str) {
            self.say(state, said.get("why").and_then(Value::as_str).unwrap_or(""));
        } else if let Some(id) = said.get("id").and_then(Value::as_u64) {
            let mut asked = lock(&self.asked);
            if asked.as_ref().is_some_and(|(wanted, _)| *wanted == id) {
                asked.take().map(|(_, waiting)| waiting.send(said));
            }
        }
    }

    /// One question to the engine: its text, or why there is none.
    fn ask(&self, id: u64, messages: Value, max_new: u64, caller_gone: impl Fn() -> bool) -> Result<String, String> {
        if !self.up() {
            let (state, why) = lock(&self.said).clone();
            return Err(match state.as_str() {
                "down" if !why.is_empty() => why,
                "loading" => "the model is loading".into(),
                _ => NOT_UP.into(),
            });
        }
        let mut job = Value::Object(Vec::new());
        job.set("id", Value::num(id as f64));
        job.set("messages", messages);
        job.set("max_new", Value::num(max_new as f64));
        let (send, answer) = channel();
        *lock(&self.asked) = Some((id, send));
        let ended = || "the stage has ended".to_string();
        let answer = self.send_line(&job.to_json()).and_then(|()| loop {
            match answer.recv_timeout(LOOK_EVERY) {
                Ok(answer) => break Ok(answer),
                Err(RecvTimeoutError::Disconnected) => break Err(ended()),
                Err(RecvTimeoutError::Timeout) if caller_gone() => {
                    // Hold the busy slot until the engine finishes this ID, even after the caller goes.
                    break self.send_line(&format!(r#"{{"cancel":{id}}}"#))
                        .and_then(|()| answer.recv().map_err(|_| ended()));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        });
        {
            let mut delivery = lock(&self.delivery);
            lock(&self.asked).take();
            if let Delivery::TimedOut(why) = &*delivery {
                return Err(why.clone());
            }
            *delivery = Delivery::Idle;
        }
        let answer = answer?;
        let text = |name: &str| answer.get(name).and_then(Value::as_str).map(str::to_string);
        match text("text").filter(|_| answer.get("error").is_none()) {
            Some(text) => Ok(text),
            None => Err(text("why").or_else(|| text("error")).unwrap_or_else(|| "the engine gave no answer".into())),
        }
    }

    fn send_line(&self, line: &str) -> Result<(), String> {
        let waiting_since = {
            let mut delivery = lock(&self.delivery);
            let waiting_since = match &*delivery {
                Delivery::TimedOut(why) => return Err(why.clone()),
                Delivery::Awaiting(at) => Some(*at),
                _ => None,
            };
            *delivery = Delivery::Writing(Instant::now());
            waiting_since
        };
        let sent = lock(&self.engine).as_mut().is_some_and(|engine| writeln!(engine, "{line}").and_then(|()| engine.flush()).is_ok());
        let mut delivery = lock(&self.delivery);
        if let Delivery::TimedOut(why) = &*delivery {
            return Err(why.clone());
        }
        if !sent {
            return Err("the stage has ended".into());
        }
        // Sending cancellation keeps the original deadline for the stage's reply.
        *delivery = Delivery::Awaiting(waiting_since.unwrap_or_else(Instant::now));
        Ok(())
    }
}

/// Which start of the service this is: the process's id and its creation time in units of 100 ns.
/// `advisor status` asks Windows for the same two (`running_start` in windows_service_manager.py). It is
/// text, for a JSON reader that keeps numbers as doubles would round the time.
#[cfg(windows)]
pub fn this_start() -> String {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut ended, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the handle is this process's own and needs no closing; all four outlive the call. It
    // cannot fail for them, and a time of 0 would match no start.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut ended, &mut kernel, &mut user) };
    let created = u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime);
    format!("{} {created}", std::process::id())
}

/// No service manager compares it elsewhere.
#[cfg(not(windows))]
pub fn this_start() -> String {
    format!("{} 0", std::process::id())
}

/// Where the service writes how its stage is. The file is setup's: the service may change it, and may
/// make no other beside it.
struct Told<'a> {
    path: PathBuf,
    stage: &'a Stage,
    last: Option<(Instant, (String, String))>,
}

impl Told<'_> {
    fn tell(&mut self, said: &(String, String)) {
        if self.last.as_ref().is_some_and(|(when, last)| last == said && when.elapsed() < STATE_EVERY) {
            return;
        }
        let mut value = Value::Object(Vec::new());
        value.set("half", Value::num(f64::from(self.stage.half)));
        for (name, text) in [("state", &said.0), ("why", &said.1), ("build", &self.stage.build), ("manifest", &self.stage.manifest), ("split", &self.stage.split)] {
            value.set(name, Value::str(text.as_str()));
        }
        value.set("start", Value::str(this_start()));
        value.set("at", Value::num(since_boot().as_millis() as f64));
        let text = value.to_json();
        // Written over and cut afterwards: a reader never finds the file empty.
        let written = OpenOptions::new().write(true).open(&self.path).and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.set_len(text.len() as u64)
        });
        if let Err(e) = written {
            eprintln!("ragon advisor-stage: {} could not be written: {e}", self.path.display());
        }
        self.last = Some((Instant::now(), said.clone()));
    }
}

/// The engine's process. On Windows it is in a job of its own and dies with the service.
struct Engine {
    child: Child,
    #[cfg(windows)]
    _job: crate::windows_job::Job,
}

impl Engine {
    fn start(stage: &Stage, folder: &Path, other: &str) -> io::Result<Engine> {
        let log = File::create(folder.join(RUN).join(ENGINE_LOG))?;
        let mut command = Command::new(&stage.engine);
        command.args(stage.arguments(folder, other)).env("RAGON_ADVISOR_WINDOWS_PAIR", "1");
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(log);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let job = crate::windows_job::Job::new()?;
            command.creation_flags(crate::windows_job::ENGINE_CREATION_FLAGS);
            let mut child = command.spawn()?;
            if let Err(e) = job.adopt_suspended(&child) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
            Ok(Engine { child, _job: job })
        }
        #[cfg(not(windows))]
        Ok(Engine { child: command.spawn()? })
    }

    /// Closes the input, which asks the engine to end, and waits for that; kills what is left.
    ///
    /// A question that the engine does not read keeps its writer in the pipe with `input` locked, so
    /// this never waits for that lock: the kill breaks the pipe and lets the writer go.
    fn end(&mut self, input: &Mutex<Option<ChildStdin>>) {
        let asked = Instant::now();
        while asked.elapsed() < ENDS_WITHIN {
            match input.try_lock() {
                Ok(mut input) => drop(input.take()),
                Err(TryLockError::Poisoned(input)) => drop(input.into_inner().take()),
                Err(TryLockError::WouldBlock) => {}
            }
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(LOOK_EVERY);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Runs the stage until `stop` or its end. Returns the exit code of the service.
///
/// `find` names the host of the other half now: a box's address changes, so none is kept. `ports` are
/// the link's and the front's.
pub fn run(folder: &Path, words: &[String], ports: (u16, u16), find: &dyn Fn(&Stage) -> Option<String>, stop: &AtomicBool) -> i32 {
    let stage = match Stage::read(folder, words) {
        Ok(stage) => stage,
        Err(why) => {
            eprintln!("ragon advisor-stage: {why}");
            return FAILED;
        }
    };
    let mut told = Told { path: folder.join(PAIR).join(STATE), stage: &stage, last: None };
    let shared = Arc::new(Shared {
        said: Mutex::new(("starting".into(), String::new())),
        asked: Mutex::new(None),
        delivery: Mutex::new(Delivery::Idle),
        engine: Mutex::new(None),
        busy: Mutex::new(0),
        callers: AtomicUsize::new(0),
    });
    let (code, why) = match serve(folder, &stage, ports, find, stop, &shared, &mut told) {
        Ok(code) => (code, if code == 0 { String::new() } else { format!("the engine ended with exit code {code}") }),
        Err(why) => (FAILED, why),
    };
    if !why.is_empty() {
        eprintln!("ragon advisor-stage: {why}");
    }
    told.tell(&("stopped".into(), why));
    code
}

fn serve(
    folder: &Path,
    stage: &Stage,
    (link, front): (u16, u16),
    find: &dyn Fn(&Stage) -> Option<String>,
    stop: &AtomicBool,
    shared: &Arc<Shared>,
    told: &mut Told,
) -> Result<i32, String> {
    told.tell(&lock(&shared.said).clone());
    stage.check_engine()?;
    let mut other = format!(":{link}");
    if stage.half == 0 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, front)).map_err(|err| crate::firewall::listener_error(front, err))?;
        let served = shared.clone();
        std::thread::spawn(move || {
            for caller in listener.incoming().flatten() {
                let shared = served.clone();
                std::thread::spawn(move || {
                    if shared.callers.fetch_add(1, Ordering::SeqCst) < MAX_CALLERS {
                        let _ = answer(caller, &shared);
                    }
                    shared.callers.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        other = loop {
            if let Some(host) = find(stage) {
                break format!("{host}:{link}");
            }
            shared.say("down", &format!("{} was not found on the network", stage.peer));
            told.tell(&lock(&shared.said).clone());
            if waited(stop) {
                return Ok(0);
            }
        };
        shared.say("starting", "");
    }
    let mut engine = Engine::start(stage, folder, &other).map_err(|e| format!("the engine did not start: {e}"))?;
    *lock(&shared.engine) = engine.child.stdin.take();
    if let Some(lines) = engine.child.stdout.take() {
        let shared = shared.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(lines).lines().map_while(Result::ok) {
                shared.heard(&line);
            }
            lock(&shared.asked).take();
        });
    }
    loop {
        if stop.load(Ordering::SeqCst) {
            engine.end(&shared.engine);
            return Ok(0);
        }
        {
            let mut delivery = lock(&shared.delivery);
            if let Some(why) = delivery.timeout() {
                *delivery = Delivery::TimedOut(why.clone());
                drop(delivery);
                shared.say("down", &why);
                lock(&shared.asked).take();
                engine.child.kill().map_err(|e| format!("{why}; could not end it: {e}"))?;
                engine.child.wait().map_err(|e| format!("{why}; could not wait for it: {e}"))?;
                return Err(why);
            }
        }
        match engine.child.try_wait() {
            // Nobody asked it to end, so an end without an error is one too.
            Ok(Some(status)) => return Ok(status.code().filter(|code| *code != 0).unwrap_or(FAILED)),
            Ok(None) => {}
            Err(e) => return Err(format!("the engine could not be watched: {e}")),
        }
        told.tell(&lock(&shared.said).clone());
        std::thread::sleep(LOOK_EVERY);
    }
}

/// Waits [`STATE_EVERY`]; true once the service is to stop.
fn waited(stop: &AtomicBool) -> bool {
    let start = Instant::now();
    while start.elapsed() < STATE_EVERY {
        if stop.load(Ordering::SeqCst) {
            return true;
        }
        std::thread::sleep(LOOK_EVERY);
    }
    false
}

/// One request of the launcher: the model's state, or one completion.
fn answer(mut caller: TcpStream, shared: &Shared) -> io::Result<()> {
    caller.set_read_timeout(Some(CALLER_WAIT))?;
    caller.set_write_timeout(Some(CALLER_WAIT))?;
    let mut from = BufReader::new(caller.try_clone()?);
    let (mut line, mut length) = (String::new(), 0u64);
    let mut head = from.by_ref().take(MAX_HEAD);
    head.read_line(&mut line)?;
    let request = line.split(' ').take(2).collect::<Vec<_>>().join(" ");
    loop {
        line.clear();
        if head.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let Some((name, value)) = line.split_once(':') else { break };
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    match request.as_str() {
        "GET /v1/models" => {
            let state = if shared.up() { "ready" } else { "loading" };
            reply(&mut caller, "200 OK", &format!(r#"{{"data": [{{"id": "{MODEL}", "object": "model", "state": "{state}"}}]}}"#))
        }
        "POST /v1/chat/completions" => {
            let mut body = Vec::new();
            if (1..=MAX_BODY).contains(&length) {
                from.take(length).read_to_end(&mut body)?;
            }
            let asked = String::from_utf8(body).ok().and_then(|body| json::parse(&body).ok());
            let messages = asked.as_ref().and_then(|asked| asked.get("messages")).filter(|messages| messages.as_array().is_some());
            let (Some(asked), Some(messages)) = (&asked, messages) else {
                return reply(&mut caller, "400 Bad Request", &error("bad request"));
            };
            let Ok(mut id) = shared.busy.try_lock() else {
                return reply(&mut caller, "429 Too Many Requests", &error("busy"));
            };
            *id += 1;
            let max_new = asked.get("max_tokens").and_then(Value::as_u64).filter(|max| *max > 0).unwrap_or(DEFAULT_MAX_NEW);
            caller.set_read_timeout(Some(Duration::from_millis(1)))?;
            let caller_gone = || match caller.peek(&mut [0]) {
                Ok(bytes) => bytes == 0,
                Err(err) => !matches!(err.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted),
            };
            match shared.ask(*id, messages.clone(), max_new, caller_gone) {
                Err(why) => reply(&mut caller, "503 Service Unavailable", &error(&why)),
                Ok(text) if matches!(asked.get("stream"), Some(Value::Bool(true))) => {
                    let text = Value::str(text).to_json();
                    write!(caller, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")?;
                    write!(caller, "data: {{\"choices\": [{{\"index\": 0, \"delta\": {{\"content\": {text}}}}}]}}\n\ndata: [DONE]\n\n")
                }
                Ok(text) => {
                    let text = Value::str(text).to_json();
                    let body = format!(r#"{{"model": "{MODEL}", "choices": [{{"index": 0, "message": {{"role": "assistant", "content": {text}}}}}]}}"#);
                    reply(&mut caller, "200 OK", &body)
                }
            }
        }
        _ => reply(&mut caller, "404 Not Found", &error("not found")),
    }
}

fn error(why: &str) -> String {
    format!(r#"{{"error": {}}}"#, Value::str(why).to_json())
}

fn reply(caller: &mut TcpStream, status: &str, body: &str) -> io::Result<()> {
    write!(caller, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn stalled_input_ends_the_engine_and_names_the_delivery_deadline() {
        check_deadline(false);
    }

    #[test]
    fn a_delivered_question_that_never_gets_a_reply_ends_the_engine() {
        check_deadline(true);
    }

    fn check_deadline(await_reply: bool) {
        let root = std::env::temp_dir().join(format!("advisor-input-test-{}-{await_reply}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(RUN)).unwrap();
        let program = root.join("stage");
        let body = b"#!/bin/sh\necho $$ > \"$0.pid\"\necho '{\"state\":\"up\"}'\nwhile read -r line; do :; done\n";
        std::fs::write(&program, body).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let stage = Stage {
            half: 1, model: root.clone(), peer: "peer".into(), node: "node".into(),
            engine: program, build: format!("{:x}", sha2::Sha256::digest(body)),
            manifest: "model".into(), split: "24".into(),
        };
        let path = root.join(STATE);
        File::create(&path).unwrap();
        let shared = Arc::new(Shared {
            said: Mutex::new(("starting".into(), String::new())), asked: Mutex::new(None),
            delivery: Mutex::new(Delivery::Idle), engine: Mutex::new(None), busy: Mutex::new(0), callers: AtomicUsize::new(0),
        });
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let service = scope.spawn(|| {
                let mut told = Told { path, stage: &stage, last: None };
                serve(&root, &stage, (0, 0), &|_| None, &stop, &shared, &mut told)
            });
            let start = Instant::now();
            while !shared.up() && !service.is_finished() && start.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(LOOK_EVERY);
            }
            // Hold the writer so a normal question cannot be delivered. No network or model is involved.
            let writer = (!await_reply).then(|| lock(&shared.engine));
            let caller = scope.spawn(|| shared.ask(1, Value::Array(Vec::new()), 1, || false));
            let start = Instant::now();
            while !service.is_finished() && start.elapsed() < Duration::from_secs(13) {
                if await_reply {
                    // Advance the wait for generation without holding a test process for an hour.
                    let mut delivery = lock(&shared.delivery);
                    if let Delivery::Awaiting(at) = &mut *delivery {
                        *at = Instant::now() - ANSWER_WITHIN;
                    }
                }
                std::thread::sleep(LOOK_EVERY);
            }
            let ended_on_its_own = service.is_finished();
            let pid = std::fs::read_to_string(root.join("stage.pid")).unwrap_or_default();
            let alive = !pid.trim().is_empty() && Command::new("kill").args(["-0", pid.trim()]).output().unwrap().status.success();
            stop.store(true, Ordering::SeqCst);
            drop(writer);
            let result = service.join().unwrap();
            let caller = caller.join().unwrap();
            std::fs::remove_dir_all(&root).unwrap();
            assert!(ended_on_its_own && !alive, "engine still running after 13 seconds: exited={ended_on_its_own}, alive={alive}");
            let expected = if await_reply { "answer within 3600 seconds" } else { "input within 10 seconds" };
            assert!(result.unwrap_err().contains(expected));
            assert!(caller.unwrap_err().contains(expected));
        });
    }

    #[cfg(windows)]
    #[test]
    fn a_start_is_what_windows_says_of_the_process() {
        let ask = "$p = Get-Process -Id $args[0]; '{0} {1}' -f $p.Id, $p.StartTime.ToFileTimeUtc()";
        let ask = ask.replace("$args[0]", &std::process::id().to_string());
        let said = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &ask]).output().unwrap();
        assert_eq!(String::from_utf8(said.stdout).unwrap().trim(), this_start());
    }
}
