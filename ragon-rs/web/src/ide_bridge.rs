//! `ragon ide-bridge --stdio` (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §7): the policy between an
//! editor plug-in that has no policy code of its own (the JetBrains plug-in) and the user's
//! `ragon app-server`. The plug-in speaks JSON lines to this process; every line it sends is vetted
//! by `policy.json` (`Policy::vet_outgoing`, the code `ragon web` runs) before the app-server sees it,
//! and the app-server's requests are remembered so only an answer to one of them is let through. An
//! approval carries what its card showed (`seen`, as `Asked::seen` builds it): it passes only while
//! the request still asks that, and one that lets a host through never while airgapped is on.
//!
//! Frames, one JSON object per line:
//! - plug-in to bridge: an app-server message (request, notification or answer), or
//!   `{"ragonAccount": <message>}`, an account message held to `desktopAccount` (answered with
//!   `{"ragonAccount": <the vetted message>}`).
//! - bridge to plug-in: what the app-server wrote (a line that is not a protocol message becomes
//!   `{"__ragonDiagnostic": <line>}`), and a refusal `{"__ragonFailed": <reason>, "id": <the id>}`.
//! - bridge startup: `{"__ragonIdeFeatures":{"jetbrains_plugin":true}}` when enabled in user config.
//!
//! A message the policy refuses is never written to the child. Nothing here falls back: when the
//! child cannot be started the bridge exits non-zero and the plug-in shows it failed.

use crate::approvals::{Asked, allows_host};
use crate::policy::{BusyTracker, Policy, PromptSource, WorkspaceSandbox};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The longest line read from the plug-in, and from the app-server. A longer line is refused (the
/// plug-in's) or turned into a diagnostic (the server's), never held: the rest of it is skipped.
pub const MAX_PANEL_LINE: usize = 8 * 1024 * 1024;
pub const MAX_SERVER_LINE: usize = 32 * 1024 * 1024;
/// How many requests of the server wait for an answer, and how many threads' folders are kept. Past
/// the limit the newest is not remembered, so an answer to it is refused: fail closed.
const MAX_PENDING: usize = 4096;
const MAX_PLACES: usize = 16384;
/// The longest a composed prompt may be, and the time it may take.
const MAX_PROMPT_BYTES: usize = 4 * 1024 * 1024;
const COMPOSE_TIMEOUT: Duration = Duration::from_secs(60);
const IDE_FEATURES_FRAME: &str = "__ragonIdeFeatures";

/// What the bridge knows about the child it fronts: the server's requests not yet answered, what its
/// approvals ask now and the folder of each thread the server named (where its air-gap level is read).
/// `asked` is locked before `pending`.
#[derive(Default)]
pub struct State {
    asked: Mutex<Asked>,
    pending: Mutex<HashSet<String>>,
    places: Mutex<HashMap<String, String>>,
}

pub type Shared = Arc<State>;

fn lock<T>(state: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What one line read gave.
#[derive(Debug, PartialEq, Eq)]
pub enum LineRead {
    Line(String),
    /// The line was longer than the limit; it was skipped to its end.
    TooLong,
    Eof,
}

/// Reads one line of at most `max` bytes. Longer input is dropped as it is read, so a huge line costs
/// no memory; bytes that are not UTF-8 are replaced.
pub fn read_bounded_line<R: BufRead>(reader: &mut R, max: usize) -> std::io::Result<LineRead> {
    let mut line: Vec<u8> = Vec::new();
    let mut over = false;
    let mut any = false;
    loop {
        let (consume, done) = {
            let buffer = match reader.fill_buf() {
                Ok(buffer) => buffer,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            };
            if buffer.is_empty() {
                return Ok(if !any { LineRead::Eof } else if over { LineRead::TooLong } else { LineRead::Line(String::from_utf8_lossy(&line).into_owned()) });
            }
            any = true;
            match buffer.iter().position(|b| *b == b'\n') {
                Some(end) => {
                    if !over {
                        if line.len() + end > max { over = true } else { line.extend_from_slice(&buffer[..end]) }
                    }
                    (end + 1, true)
                }
                None => {
                    if !over {
                        if line.len() + buffer.len() > max { over = true; line.clear() } else { line.extend_from_slice(buffer) }
                    }
                    (buffer.len(), false)
                }
            }
        };
        reader.consume(consume);
        if done {
            return Ok(if over { LineRead::TooLong } else { LineRead::Line(String::from_utf8_lossy(&line).into_owned()) });
        }
    }
}

/// A refusal as the plug-in reads it.
pub fn refusal(reason: &str, id: Option<&Value>) -> Value {
    let mut object = Map::new();
    object.insert("__ragonFailed".to_string(), Value::String(reason.to_string()));
    if let Some(id) = id {
        object.insert("id".to_string(), id.clone());
    }
    Value::Object(object)
}

/// What the host supplies for one vetted message: the prompt source the policy asks.
pub trait Host: Send + Sync {
    fn prompts<'a>(&'a self, state: &'a Shared) -> Box<dyn PromptSource + 'a>;

    fn codex_home(&self) -> Option<&Path> {
        None
    }
}

/// Why an answer that lets a host through is not passed on.
const HOST_REFUSED: &str = "airgapped is on: an answer that allows a host is not sent. Run ragon airgapped default off to allow one.";

/// Vets one line from the plug-in and gives what the child is to read to `send`, which must not wait
/// for the child: an answer is given while `asked` is held, so no newer request comes between.
/// `Ok(Some(frame))` answers an account message, and `Err` is the frame to send back to the plug-in;
/// nothing of a refused message is sent.
pub fn vet_panel_line(policy: &Policy, host: &dyn Host, state: &Shared, line: &str, send: &mut dyn FnMut(String)) -> Result<Option<Value>, Value> {
    let value: Value = serde_json::from_str(line).map_err(|_| refusal("a message must be JSON", None))?;
    if let Some(account) = value.as_object().filter(|o| o.contains_key("ragonAccount")) {
        // Only the one key: nothing rides along an account frame.
        if account.len() != 1 {
            return Err(refusal("an account frame carries nothing but the message", None));
        }
        let message = &account["ragonAccount"];
        return match policy.vet_desktop_account(message) {
            Ok(()) => Ok(Some(json!({ "ragonAccount": message }))),
            Err(reason) => Err(refusal(&reason, None)),
        };
    }
    let id = value.as_object().and_then(|o| o.get("id")).cloned();
    let prompts = host.prompts(state);
    let refused = |reason: &str| refusal(reason, id.as_ref());
    if let Some(method) = value.get("method") {
        // The app-server would read one beside a `result` as an answer.
        if !method.is_string() {
            return Err(refused("a method must be text"));
        }
        let vetted = policy.vet_outgoing(&value, &mut lock(&state.pending), prompts.as_ref());
        send(vetted.map_err(|reason| refused(&reason))?.to_string());
        return Ok(None);
    }
    // The level is read when the answer is sent: it may have been turned on since the card was drawn.
    if value.get("result").is_some_and(allows_host) {
        let thread = id.as_ref().and_then(|id| lock(&state.asked).request(id).map(|(thread, ..)| thread.to_string())).filter(|thread| !thread.is_empty());
        if prompts.airgapped_on(thread.as_deref()) {
            return Err(refused(HOST_REFUSED));
        }
    }
    let asked = lock(&state.asked);
    if let Some(reason) = asked.refusal(&value) {
        return Err(refused(reason));
    }
    let mut answer = value;
    // What the panel's card showed is not the server's to read.
    if let Some(answer) = answer.as_object_mut() {
        answer.remove("seen");
    }
    let vetted = policy.vet_outgoing(&answer, &mut lock(&state.pending), prompts.as_ref());
    send(vetted.map_err(|reason| refused(&reason))?.to_string());
    Ok(None)
}

/// Notes one line the server wrote and returns the frame for the plug-in.
pub fn route_server_line(state: &Shared, line: &str) -> Option<String> {
    route_server_line_with_marker(state, line, None)
}

fn route_server_line_with_marker(state: &Shared, line: &str, marker: Option<&mut BusyMarker>) -> Option<String> {
    if line.trim().is_empty() {
        return None;
    }
    let diagnostic = |text: &str| Some(json!({ "__ragonDiagnostic": text }).to_string());
    let Ok(value) = serde_json::from_str::<Value>(line) else { return diagnostic(line) };
    let Some(object) = value.as_object() else { return diagnostic(line) };
    if object.contains_key(IDE_FEATURES_FRAME) {
        return None;
    }
    let method = object.get("method").and_then(Value::as_str);
    let id = object.get("id");
    if method.is_none() && !(id.is_some() && (object.contains_key("result") || object.contains_key("error"))) {
        return diagnostic(line);
    }
    if let Some((thread, cwd)) = crate::policy::thread_place(&value) {
        let mut places = lock(&state.places);
        if places.len() < MAX_PLACES || places.contains_key(&thread) {
            places.insert(thread, cwd);
        } else {
            return diagnostic("too many thread folders");
        }
    }
    let mut asked = lock(&state.asked);
    let ended = asked.take(&value);
    let mut pending = lock(&state.pending);
    for request in ended {
        pending.remove(&request.key);
    }
    if method.is_some() && let Some(id) = id {
        if pending.len() >= MAX_PENDING {
            return diagnostic("too many pending server requests");
        }
        pending.insert(id.to_string());
    }
    if method == Some("serverRequest/resolved") && id.is_none()
        && let Some(request) = object.get("params").and_then(|p| p.get("requestId"))
    {
        pending.remove(&request.to_string());
    }
    drop(pending);
    drop(asked);
    if id.is_none() && let (Some(method), Some(marker)) = (method, marker) {
        marker.observe(method, object.get("params"));
    }
    Some(line.to_string())
}

struct BusyMarker {
    path: PathBuf,
    tracker: BusyTracker,
}

impl BusyMarker {
    fn observe(&mut self, method: &str, params: Option<&Value>) {
        if !self.tracker.observe(method, params) {
            return;
        }
        if self.tracker.is_busy() {
            if let Some(parent) = self.path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&self.path, self.tracker.marker_text());
        } else {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Drop for BusyMarker {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn write_frame<W: Write>(out: &Mutex<W>, frame: &str) -> bool {
    let mut out = out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    out.write_all(frame.as_bytes()).and_then(|()| out.write_all(b"\n")).and_then(|()| out.flush()).is_ok()
}

/// The child's command line: the launcher's own `app-server`, as the desktop app starts it.
pub fn app_server_command(ragon: &Path) -> Vec<String> {
    vec![ragon.to_string_lossy().into_owned(), "-c".into(), "features.code_mode_host=true".into(), "app-server".into()]
}

/// Runs the bridge until the plug-in closes its end or the child exits; returns the exit status.
/// `child_command` is the app-server's command line (`app_server_command`; tests give a stand-in).
pub fn run<R, W>(policy: &Policy, host: Arc<dyn Host>, child_command: &[String], cwd: Option<&Path>, panel_in: R, panel_out: W) -> i32
where
    R: BufRead + Send + 'static,
    W: Write + Send + 'static,
{
    run_with_state(policy, host, child_command, cwd, panel_in, panel_out, Shared::default())
}

/// [`run`] with the filter's state given (the conformance runner seeds the requests the server is waiting on).
pub fn run_with_state<R, W>(
    policy: &Policy,
    host: Arc<dyn Host>,
    child_command: &[String],
    cwd: Option<&Path>,
    panel_in: R,
    panel_out: W,
    state: Shared,
) -> i32
where
    R: BufRead + Send + 'static,
    W: Write + Send + 'static,
{
    let Some((program, args)) = child_command.split_first() else { return 2 };
    let mut command = match ragon_safegit::programs::given_in(program, cwd.unwrap_or(Path::new(".")), std::env::var_os("PATH").as_deref()) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("could not start {program}: {error}");
            return 1;
        }
    };
    command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            eprintln!("could not start {program}: {err}");
            return 1;
        }
    };
    let (Some(mut child_in), Some(child_out)) = (child.stdin.take(), child.stdout.take()) else { return 1 };
    let out = Arc::new(Mutex::new(panel_out));

    // Only this thread waits for the child to read. The one that vets waits for it in turn, but holds
    // nothing then: a child that writes before it reads would otherwise stop both sides.
    let (to_child, lines) = std::sync::mpsc::channel::<String>();
    let (wrote, written) = std::sync::mpsc::channel::<()>();
    let writer = std::thread::spawn(move || {
        for line in lines {
            if child_in.write_all(line.as_bytes()).and_then(|()| child_in.write_all(b"\n")).and_then(|()| child_in.flush()).is_err() || wrote.send(()).is_err() {
                break;
            }
        }
    });

    let mut marker = host.codex_home().map(|home| BusyMarker {
        path: home.join("night").join("busy").join(child.id().to_string()),
        tracker: BusyTracker::default(),
    });
    let from_server = {
        let (state, out) = (state.clone(), out.clone());
        std::thread::spawn(move || {
            let mut reader = std::io::BufReader::new(child_out);
            loop {
                match read_bounded_line(&mut reader, MAX_SERVER_LINE) {
                    Ok(LineRead::Line(line)) => {
                        if let Some(frame) = route_server_line_with_marker(&state, &line, marker.as_mut()) && !write_frame(&out, &frame) {
                            break;
                        }
                    }
                    Ok(LineRead::TooLong) => {
                        let note = json!({ "__ragonDiagnostic": "a line from the app-server was too long and was dropped" }).to_string();
                        if !write_frame(&out, &note) {
                            break;
                        }
                    }
                    Ok(LineRead::Eof) | Err(_) => break,
                }
            }
        })
    };

    let policy = policy.clone();
    let panel_state = state.clone();
    let panel_out = out.clone();
    let to_server = std::thread::spawn(move || {
        let mut reader = panel_in;
        let mut waits = false;
        loop {
            if std::mem::take(&mut waits) && written.recv().is_err() {
                break;
            }
            match read_bounded_line(&mut reader, MAX_PANEL_LINE) {
                Ok(LineRead::Line(line)) => {
                    if line.trim().is_empty() {
                        continue;
                    }
                    // A line the writer cannot take any more shows when its end is waited for.
                    let mut send = |forward: String| {
                        let _ = to_child.send(forward);
                        waits = true;
                    };
                    match vet_panel_line(&policy, host.as_ref(), &panel_state, &line, &mut send) {
                        Ok(Some(answer)) => {
                            write_frame(&panel_out, &answer.to_string());
                        }
                        Ok(None) => {}
                        Err(refused) => {
                            write_frame(&panel_out, &refused.to_string());
                        }
                    }
                }
                Ok(LineRead::TooLong) => {
                    write_frame(&panel_out, &refusal("a message from the editor was too long", None).to_string());
                }
                Ok(LineRead::Eof) | Err(_) => break,
            }
        }
        // The plug-in is gone: the writer ends and closes the child's stdin, which ends the app-server.
        drop(to_child);
        let _ = writer.join();
    });

    // The child ending ends the bridge; the plug-in closing its end ends the child.
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(1),
            Ok(None) => {
                if to_server.is_finished() {
                    // Its stdin is closed: give it a moment to end by itself, then end it.
                    let grace = Instant::now();
                    while grace.elapsed() < Duration::from_secs(2) {
                        if let Ok(Some(status)) = child.try_wait() {
                            let _ = from_server.join();
                            return status.code().unwrap_or(0);
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    let _ = child.kill();
                    break child.wait().ok().and_then(|s| s.code()).unwrap_or(0);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break 1,
        }
    };
    let _ = from_server.join();
    status
}

/// Runs `ragon prompt show <name> --composed` in `cwd`, at most `COMPOSE_TIMEOUT` and `MAX_PROMPT_BYTES`.
fn compose_with(ragon: &Path, name: &str, cwd: Option<&Path>) -> Result<String, String> {
    let mut command = ragon_safegit::programs::given(ragon).map_err(|error| error.to_string())?;
    command.args(["prompt", "show", name, "--composed"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command.spawn().map_err(|err| format!("could not run {}: {err}", ragon.display()))?;
    let mut stdout = child.stdout.take().ok_or("no output pipe")?;
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = (&mut stdout).take(MAX_PROMPT_BYTES as u64 + 1).read_to_end(&mut text);
        text
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < COMPOSE_TIMEOUT => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("composing the {name} prompt took too long"));
            }
        }
    };
    let text = reader.join().unwrap_or_default();
    if !status.success() || text.len() > MAX_PROMPT_BYTES || text.iter().all(|b| b.is_ascii_whitespace()) {
        return Err(format!("the {name} prompt could not be composed"));
    }
    String::from_utf8(text).map_err(|_| format!("the {name} prompt is not text"))
}

/// The host of a real editor session: the user's `ragon`, the project folder and `$CODEX_HOME`.
pub struct LiveHost {
    pub ragon: PathBuf,
    pub project: Option<PathBuf>,
    pub codex_home: PathBuf,
}

impl Host for LiveHost {
    fn codex_home(&self) -> Option<&Path> {
        Some(&self.codex_home)
    }

    fn prompts<'a>(&'a self, state: &'a Shared) -> Box<dyn PromptSource + 'a> {
        Box::new(LivePrompts { host: self, state })
    }
}

struct LivePrompts<'a> {
    host: &'a LiveHost,
    state: &'a Shared,
}

/// Whether the level is `on` at `place` for `thread`: the configured level, then the configuration
/// file of the folder. A folder that was named but cannot be read (it is gone, or is not a folder)
/// is a level that could not be read, and counts as `on`.
pub fn level_on_in(thread: Option<&str>, places: &[&Path]) -> bool {
    let ids = [thread.unwrap_or_default()];
    if ragon_airgapped::resolve(&ids).level == ragon_airgapped::Level::On {
        return true;
    }
    places.iter().any(|place| {
        !place.is_dir()
            || ragon_airgapped::resolve_in(&ids, std::env::var(ragon_airgapped::ENV_VAR).ok(), place).level == ragon_airgapped::Level::On
    })
}

impl LivePrompts<'_> {
    fn on(&self, thread: Option<&str>) -> bool {
        let named = if let Some(thread) = thread {
            let places = lock(&self.state.places);
            match places.get(thread) {
                Some(folder) => Some(PathBuf::from(folder)),
                None if places.len() >= MAX_PLACES => return true,
                None => None,
            }
        } else {
            None
        };
        let mut places: Vec<&Path> = Vec::new();
        if let Some(named) = named.as_deref() {
            places.push(named);
        }
        if let Some(project) = self.host.project.as_deref() {
            places.push(project);
        }
        level_on_in(thread, &places)
    }

    fn ask_root(&self) -> PathBuf {
        self.host.codex_home.join("ask")
    }
}

impl PromptSource for LivePrompts<'_> {
    fn composed(&self, name: &str) -> Result<String, String> {
        // The editor's panel starts no Ask thread: those prompts are the app's own.
        if Policy::embedded().scratch_prompts.contains(name) {
            return Err("the editor's panel starts no Ask thread: open Ask in the Ragon app".to_string());
        }
        compose_with(&self.host.ragon, name, self.host.project.as_deref())
    }
    fn new_scratch_folder(&self, _prompt: &str) -> Result<String, String> {
        Err("the editor's panel starts no Ask thread: open Ask in the Ragon app".to_string())
    }
    fn scratch_folder_of(&self, thread_id: &str) -> Option<String> {
        crate::ask::folder_of(&self.ask_root(), thread_id).map(|folder| folder.to_string_lossy().into_owned())
    }
    fn airgapped_on(&self, thread_id: Option<&str>) -> bool {
        self.on(thread_id)
    }
    fn automations_enabled(&self) -> bool {
        crate::ask::configured_automations_enabled(&self.host.codex_home)
    }
    fn work_folder(&self, cwd: &str) -> bool {
        crate::ask::is_work_folder(&self.ask_root(), Path::new(cwd))
    }
    fn workspace_sandbox(&self, thread_id: &str) -> WorkspaceSandbox {
        let mut sandbox = crate::ask::configured_workspace_sandbox(&self.host.codex_home);
        if self.on(Some(thread_id)) {
            sandbox.network_access = false;
        }
        sandbox
    }
}

/// The JetBrains opt-in is read only from the user's config. Missing or invalid settings stay off.
fn jetbrains_plugin_enabled(codex_home: &Path) -> bool {
    std::fs::read_to_string(codex_home.join("config.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|config| config.get("features")?.get("jetbrains_plugin")?.as_bool())
        .unwrap_or(false)
}

fn ide_features(enabled: bool) -> Value {
    json!({ "jetbrains_plugin": enabled })
}

fn announce_ide_features(out: &mut impl Write, enabled: bool) -> std::io::Result<()> {
    if enabled {
        writeln!(out, "{}", json!({ (IDE_FEATURES_FRAME): ide_features(enabled) }))?;
        out.flush()?;
    }
    Ok(())
}

const USAGE: &str = "usage: ragon ide-bridge --stdio [--cwd <folder>] | --features";

/// `ragon ide-bridge --stdio [--cwd <folder>]`: the entry the launcher calls. `ragon` is the launcher's
/// own binary, which starts the app-server and composes prompts.
pub fn run_cli(args: &[String], ragon: &Path, codex_home: &Path) -> i32 {
    if args.len() == 1 && args[0] == "--features" {
        println!("{}", ide_features(jetbrains_plugin_enabled(codex_home)));
        return 0;
    }
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return 0;
    }
    let mut cwd: Option<PathBuf> = None;
    let mut stdio = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--stdio" => stdio = true,
            "--cwd" => match iter.next() {
                Some(folder) => cwd = Some(PathBuf::from(folder)),
                None => {
                    eprintln!("ragon ide-bridge: --cwd needs a folder");
                    return 2;
                }
            },
            other => {
                eprintln!("ragon ide-bridge: unknown argument {other}");
                return 2;
            }
        }
    }
    if !stdio {
        eprintln!("{USAGE}");
        return 2;
    }
    let mut stdout = std::io::stdout();
    if announce_ide_features(&mut stdout, jetbrains_plugin_enabled(codex_home)).is_err() {
        return 1;
    }
    let host = Arc::new(LiveHost { ragon: ragon.to_path_buf(), project: cwd.clone(), codex_home: codex_home.to_path_buf() });
    run(
        &Policy::embedded(),
        host,
        &app_server_command(ragon),
        cwd.as_deref(),
        std::io::BufReader::new(std::io::stdin()),
        stdout,
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::io::Cursor;

    /// The stubs every implementation's conformance runner uses (vectors/outgoing.json), one per case.
    #[derive(Default)]
    struct VectorHost {
        airgapped: bool,
        automations_off: bool,
        repo_checkouts: BTreeMap<String, bool>,
        repo_threads: BTreeMap<String, String>,
        repo_full_access: HashSet<String>,
        bridge: bool,
        browser_switchable: bool,
        workspace: WorkspaceSandbox,
        made: Arc<Mutex<u32>>,
    }

    struct VectorPrompts<'a>(&'a VectorHost);

    impl Host for VectorHost {
        fn prompts<'a>(&'a self, _state: &'a Shared) -> Box<dyn PromptSource + 'a> {
            Box::new(VectorPrompts(self))
        }
    }

    impl PromptSource for VectorPrompts<'_> {
        fn composed(&self, name: &str) -> Result<String, String> {
            Ok(format!("PROMPT:{name}"))
        }
        fn new_scratch_folder(&self, _prompt: &str) -> Result<String, String> {
            let mut made = self.0.made.lock().unwrap();
            *made += 1;
            Ok(format!("SCRATCH/{made}"))
        }
        fn scratch_folder_of(&self, thread_id: &str) -> Option<String> {
            (thread_id.starts_with("ask-") || thread_id.starts_with("chat-")).then(|| format!("ASK/{thread_id}"))
        }
        fn airgapped_on(&self, _thread_id: Option<&str>) -> bool {
            self.0.airgapped
        }
        fn automations_enabled(&self) -> bool {
            !self.0.automations_off
        }
        fn repo_checkout(&self, cwd: &str) -> Option<bool> {
            self.0.repo_checkouts.get(cwd).copied()
        }
        fn repo_thread_cwd(&self, thread_id: &str) -> Option<String> {
            self.0.repo_threads.get(thread_id).cloned()
        }
        fn repo_thread_full_access(&self, thread_id: &str) -> bool {
            self.0.repo_full_access.contains(thread_id)
        }
        fn is_bridge(&self) -> bool {
            self.0.bridge
        }
        fn browser_switchable(&self) -> bool {
            self.0.browser_switchable
        }
        fn work_folder(&self, cwd: &str) -> bool {
            cwd.starts_with("WORK/")
        }
        fn workspace_sandbox(&self, _thread_id: &str) -> WorkspaceSandbox {
            self.0.workspace.clone()
        }
    }

    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);
    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Sink {
        fn frames(&self) -> Vec<Value> {
            String::from_utf8(self.0.lock().unwrap().clone())
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }
    }

    /// A stand-in app-server: copies stdin to stdout, so what reaches the child is what comes back.
    fn echo() -> Vec<String> {
        vec!["/bin/cat".to_string()]
    }

    fn drive(host: Arc<dyn Host>, child: &[String], input: &str, state: Shared) -> (i32, Vec<Value>) {
        let sink = Sink::default();
        let status = run_with_state(&Policy::embedded(), host, child, None, Cursor::new(input.as_bytes().to_vec()), sink.clone(), state);
        (status, sink.frames())
    }

    #[test]
    fn running_ide_turn_keeps_night_busy_marker() {
        struct ObserveMarker {
            home: PathBuf,
            pending: Vec<u8>,
            observations: Arc<Mutex<Vec<bool>>>,
        }
        impl Write for ObserveMarker {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.pending.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                let frame: Value = serde_json::from_slice(&self.pending)?;
                self.pending.clear();
                let child = frame.pointer("/params/threadId").and_then(Value::as_str).unwrap();
                lock(&self.observations).push(self.home.join("night/busy").join(child).is_file());
                Ok(())
            }
        }

        let home = tempfile::tempdir().unwrap();
        let host = Arc::new(LiveHost {
            ragon: home.path().join("unused"),
            project: None,
            codex_home: home.path().to_path_buf(),
        });
        let observations = Arc::new(Mutex::new(Vec::new()));
        let sink = ObserveMarker {
            home: home.path().to_path_buf(),
            pending: Vec::new(),
            observations: observations.clone(),
        };
        let child = vec!["/bin/sh".into(), "-c".into(), r#"
            for method in turn/started turn/completed turn/started; do
                printf '{"method":"%s","params":{"threadId":"%s","turn":{"id":"fixture"}}}\n' "$method" "$$"
            done
        "#.into()];
        assert_eq!(run(&Policy::embedded(), host, &child, None, Cursor::new(Vec::<u8>::new()), sink), 0);
        assert_eq!(*lock(&observations), [true, false, true]);
        assert_eq!(std::fs::read_dir(home.path().join("night/busy")).unwrap().count(), 0);
    }

    fn strings(case: &Value, key: &str) -> HashSet<String> {
        case.get(key).and_then(Value::as_array).map(|ids| ids.iter().map(|id| id.as_str().unwrap().to_string()).collect()).unwrap_or_default()
    }

    fn pairs<T>(case: &Value, key: &str, f: impl Fn(&Value) -> T) -> BTreeMap<String, T> {
        case.get(key).and_then(Value::as_object).map(|items| items.iter().map(|(k, v)| (k.clone(), f(v))).collect()).unwrap_or_default()
    }

    /// What the child receives, and the refusals, for `answers` once the server has written `said`.
    fn answered(host: VectorHost, said: &[Value], answers: &[Value]) -> (Vec<Value>, Vec<Value>) {
        let state = Shared::default();
        for message in said {
            route_server_line(&state, &message.to_string());
        }
        let input: String = answers.iter().map(|answer| format!("{answer}\n")).collect();
        let (status, frames) = drive(Arc::new(host), &echo(), &input, state);
        assert_eq!(status, 0);
        frames.into_iter().partition(|frame| frame.get("__ragonFailed").is_none())
    }

    fn command_request(command: &str) -> Value {
        json!({ "id": 7, "method": "item/commandExecution/requestApproval", "params": { "threadId": "t1", "turnId": "u1", "itemId": "c1", "command": command } })
    }

    fn shown(request: &Value) -> Value {
        json!({ "method": request["method"], "params": request["params"], "item": null })
    }

    #[test]
    fn an_approval_reaches_the_server_without_what_its_card_showed() {
        let request = command_request("ls");
        let answer = json!({ "id": 7, "result": { "decision": "accept" }, "seen": shown(&request) });
        let (sent, refused) = answered(VectorHost::default(), &[request], &[answer]);
        assert_eq!((sent, refused), (vec![json!({ "id": 7, "result": { "decision": "accept" } })], vec![]));
    }

    /// The shared cases of a request and what is said of its item before and after its card is shown
    /// (`approval-scope.json`): only an approval of what the request asks now reaches the server.
    #[test]
    fn an_approval_reaches_the_server_only_for_the_request_its_card_showed() {
        let vectors: Value = serde_json::from_str(include_str!("../vectors/approval-scope.json")).unwrap();
        let orders = vectors["orders"].as_array().unwrap();
        assert!(orders.len() >= 35);
        for case in orders {
            let name = &case["name"];
            let mut said: Vec<Value> = Vec::new();
            for message in case["before"].as_array().unwrap().iter().chain(case["after"].as_array().unwrap()) {
                said.push(match message.get("snapshot") {
                    Some(items) => json!({ "id": "read", "result": { "thread": { "id": "t1", "turns": [{ "id": "u1", "items": items }] } } }),
                    None => message.clone(),
                });
            }
            let accept = json!({ "id": 7, "result": { "decision": "accept" }, "seen": case["seen"] });
            let (sent, refused) = answered(VectorHost::default(), &said, &[accept]);
            assert_eq!((sent.len(), refused.len()), if case["passes"] == true { (1, 0) } else { (0, 1) }, "{name}");
            let (sent, _) = answered(VectorHost::default(), &said, &[json!({ "id": 7, "result": { "decision": "accept" } })]);
            assert!(sent.is_empty(), "{name}: an approval that does not say what was shown");
            let (sent, _) = answered(VectorHost::default(), &said, &[json!({ "id": 7, "result": { "decision": "decline" } })]);
            assert_eq!(!sent.is_empty(), case["declines"] == true, "{name}: a refusal");
        }
    }

    /// The app-server reads a message with a `result` as an answer whatever stands under `method`.
    #[test]
    fn an_approval_under_a_method_that_is_no_text_is_refused() {
        for method in [Value::Null, json!(1), json!({})] {
            let answer = json!({ "id": 7, "method": method, "result": { "decision": "accept" } });
            let (sent, refused) = answered(VectorHost::default(), &[command_request("ls")], &[answer]);
            assert_eq!((sent.len(), refused.len()), (0, 1), "{method}");
        }
    }

    /// An id used again asks something else: the card still open approves nothing, and the request stays to be answered.
    #[test]
    fn an_approval_of_a_replaced_request_is_refused_and_the_new_one_still_waits() {
        let (first, second) = (command_request("ls"), command_request("rm -rf build"));
        let accept = |of: &Value| json!({ "id": 7, "result": { "decision": "accept" }, "seen": shown(of) });
        let (sent, refused) = answered(VectorHost::default(), &[first.clone(), second.clone()], &[accept(&first), accept(&second)]);
        assert_eq!(sent, vec![json!({ "id": 7, "result": { "decision": "accept" } })]);
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0]["id"], 7);
    }

    /// An answer whose saved rule lets a host through is held to the level when it is sent, not when its card was drawn.
    #[test]
    fn an_answer_that_allows_a_host_is_refused_while_airgapped_is_on() {
        let answers: Value = serde_json::from_str(include_str!("../vectors/approval-answers.json")).unwrap();
        let cases = answers["hosts"].as_array().unwrap();
        assert!(cases.len() >= 8);
        for case in cases {
            let mut request = command_request("curl example.com");
            if let Some(method) = case.get("method") {
                request["method"] = method.clone();
            }
            let answer = json!({ "id": 7, "result": case["answer"], "seen": shown(&request) });
            for airgapped in [true, false] {
                let host = VectorHost { airgapped, ..VectorHost::default() };
                let (sent, refused) = answered(host, &[request.clone()], &[answer.clone()]);
                let stopped = airgapped && case["allows"] == true;
                assert_eq!((sent.len(), refused.len()), if stopped { (0, 1) } else { (1, 0) }, "{} airgapped={airgapped}", case["name"]);
                if stopped {
                    assert!(refused[0]["__ragonFailed"].as_str().unwrap().starts_with("airgapped is on"), "{refused:?}");
                }
            }
        }
    }

    /// A child that writes much before it reads: an answer on its way to it must not stop the bridge from reading what it writes.
    #[test]
    fn an_answer_to_a_child_that_is_still_writing_does_not_stop_the_bridge() {
        // Both pipes are filled: the child reads only after all its own lines are taken.
        let child = vec!["/bin/sh".to_string(), "-c".to_string(), r#"i=0; while [ $i -lt 3000 ]; do printf '{"method":"x/y","params":{"n":"%0200d"}}\n' $i; i=$((i+1)); done; exec cat"#.to_string()];
        let request = command_request("ls");
        let state = Shared::default();
        route_server_line(&state, &request.to_string());
        // One message fills the pipe to the child but for a few bytes, so the answer behind it has to wait for the child.
        let named = |name: String| json!({ "id": 1, "method": "thread/name/set", "params": { "threadId": "t1", "name": name } }).to_string();
        let fill = 65_500 - named(String::new()).len();
        let input = format!(
            "{}\n{}\n",
            named("x".repeat(fill)),
            json!({ "id": 7, "result": { "decision": "accept" }, "seen": shown(&request) }),
        );
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(drive(Arc::new(VectorHost::default()), &child, &input, state));
        });
        let (_, frames) = finished.recv_timeout(Duration::from_secs(60)).expect("the bridge stands still");
        assert_eq!(frames.iter().filter(|frame| frame["method"] == "x/y").count(), 3000);
        assert!(frames.contains(&json!({ "id": 7, "result": { "decision": "accept" } })), "the answer never arrived");
    }

    /// Every case of `outgoing.json` through the bridge's own stdin-to-child path: an accepted message
    /// is what the child received (the echo), a refused one is a refusal frame and the child saw nothing.
    #[test]
    fn every_outgoing_vector_holds_through_the_bridge() {
        let vectors: Value = serde_json::from_str(include_str!("../vectors/outgoing.json")).unwrap();
        let cases = vectors["cases"].as_array().unwrap();
        assert!(cases.len() >= 25);
        // The scratch-folder counter runs on through the cases, as the other runners' one stub does.
        let made = Arc::new(Mutex::new(0));
        for case in cases {
            let name = case["name"].as_str().unwrap();
            // The answers-only profile is the policy's own (policy.rs runs those cases); the IDE bridge has no such session.
            if case.get("profile").and_then(Value::as_str) == Some("answers") {
                continue;
            }
            let level = case.get("airgapped").and_then(Value::as_str).unwrap_or("off");
            let flag = |key: &str| case.get("workspaceSandbox").and_then(|w| w.get(key)).and_then(Value::as_bool).unwrap_or(false);
            let host = VectorHost {
                airgapped: level == "on",
                automations_off: case.get("automations").and_then(Value::as_str) == Some("off"),
                repo_checkouts: pairs(case, "repoCheckouts", |v| v.as_bool().unwrap()),
                repo_threads: pairs(case, "repoThreads", |v| v.as_str().unwrap().to_string()),
                repo_full_access: strings(case, "repoFullAccess"),
                bridge: case.get("bridge").and_then(Value::as_bool).unwrap_or(false),
                browser_switchable: case.get("browserSwitchable").and_then(Value::as_bool).unwrap_or(false),
                workspace: WorkspaceSandbox {
                    network_access: flag("networkAccess"),
                    writable_roots: case
                        .get("workspaceSandbox")
                        .and_then(|w| w.get("writableRoots"))
                        .and_then(Value::as_array)
                        .map(|roots| roots.iter().map(|r| r.as_str().unwrap().to_string()).collect())
                        .unwrap_or_default(),
                    exclude_tmpdir_env_var: flag("excludeTmpdirEnvVar"),
                    exclude_slash_tmp: flag("excludeSlashTmp"),
                },
                made: made.clone(),
            };
            let state: Shared = Arc::new(State { pending: Mutex::new(strings(case, "pending")), ..State::default() });
            let mut message = case["message"].clone();
            // An approval passes this bridge only for a request it has seen, with what its card showed.
            if message.get("method").is_none() && case["accept"] == true {
                let request = json!({ "id": message["id"], "method": "execCommandApproval", "params": {} });
                route_server_line(&state, &request.to_string());
                message["seen"] = shown(&request);
            }
            let (status, frames) = drive(Arc::new(host), &echo(), &format!("{message}\n"), state.clone());
            assert_eq!(status, 0, "{name}");
            if case["accept"].as_bool().unwrap() {
                // The echo of an accepted request is also noted as the server's, which the case's pending set does not model.
                assert_eq!(frames.len(), 1, "{name}: {frames:?}");
                assert_eq!(frames[0], case["out"], "{name}");
            } else {
                assert_eq!(frames.len(), 1, "{name}: {frames:?}");
                assert!(frames[0].get("__ragonFailed").is_some(), "{name}: accepted {frames:?}");
            }
            if let Some(after) = case.get("pendingAfter").and_then(Value::as_array) {
                let after: HashSet<String> = after.iter().map(|id| id.as_str().unwrap().to_string()).collect();
                let echoed: HashSet<String> = frames
                    .iter()
                    .filter(|f| f.get("method").is_some())
                    .filter_map(|f| f.get("id").map(|id| id.to_string()))
                    .collect();
                let held: HashSet<String> = lock(&state.pending).difference(&echoed).cloned().collect();
                assert_eq!(held, after, "{name}");
            }
        }
    }

    /// The production host reads the requirements gate: through `LiveHost` and the real policy, a
    /// requested `automation_update` is offered by default and dropped once requirements turn it off.
    #[test]
    fn live_host_drops_automation_update_when_requirements_turn_it_off() {
        let home = tempfile::tempdir().unwrap();
        let offered = |home: &Path| {
            let host = LiveHost { ragon: PathBuf::from("/bin/true"), project: None, codex_home: home.to_path_buf() };
            let message = json!({"id": 1, "method": "thread/start", "params": {"cwd": "/work/repo", "windowTools": ["automation_update"]}});
            let (status, frames) = drive(Arc::new(host), &echo(), &format!("{message}\n"), Default::default());
            assert_eq!(status, 0);
            assert_eq!(frames.len(), 1, "{frames:?}");
            frames[0]["params"].get("dynamicTools").map(|t| t.to_string().contains("automation_update")).unwrap_or(false)
        };
        assert!(offered(home.path()));
        std::fs::write(home.path().join("requirements.toml"), "[features]\nin_app_local_automation = false\n").unwrap();
        assert!(!offered(home.path()));
        std::fs::write(home.path().join("requirements.toml"), "[features]\nin_app_local_automation = true\n").unwrap();
        assert!(offered(home.path()));
    }

    #[test]
    fn every_account_vector_holds_through_the_bridge() {
        let vectors: Value = serde_json::from_str(include_str!("../vectors/account.json")).unwrap();
        for case in vectors["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let input = format!("{}\n", json!({ "ragonAccount": case["message"] }));
            let (_, frames) = drive(Arc::new(VectorHost::default()), &echo(), &input, Default::default());
            assert_eq!(frames.len(), 1, "{name}");
            if case["accept"].as_bool().unwrap() {
                assert_eq!(frames[0], json!({ "ragonAccount": case["message"] }), "{name}");
            } else {
                assert!(frames[0].get("__ragonFailed").is_some(), "{name}: {frames:?}");
            }
        }
    }

    #[test]
    fn an_account_frame_with_anything_beside_the_message_is_refused() {
        let line = format!("{}\n", json!({ "ragonAccount": { "type": "account/state" }, "id": 1, "method": "feedback/upload" }));
        let (_, frames) = drive(Arc::new(VectorHost::default()), &echo(), &line, Default::default());
        assert_eq!(frames.len(), 1);
        assert!(frames[0].get("__ragonFailed").is_some());
    }

    #[test]
    fn a_refused_message_reaches_the_child_never_and_the_refusal_names_its_id() {
        let (_, frames) = drive(Arc::new(VectorHost::default()), &echo(), "{\"id\":7,\"method\":\"feedback/upload\",\"params\":{}}\nnot json\n[1]\n", Default::default());
        assert_eq!(frames.len(), 3, "{frames:?}");
        assert!(frames.iter().all(|f| f.get("__ragonFailed").is_some()));
        assert_eq!(frames[0]["id"], 7);
    }

    #[test]
    fn an_answer_passes_only_when_the_server_asked_and_only_once() {
        // The stand-in server asks for one approval, then echoes what it is sent.
        let child = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            r#"echo '{"id":"a1","method":"item/commandExecution/requestApproval","params":{"threadId":"t1"}}'; exec cat"#.to_string(),
        ];
        let input = concat!(
            "{\"id\":\"zzz\",\"result\":{\"decision\":\"accept\"}}\n",
            "{\"id\":\"a1\",\"result\":{\"decision\":\"accept\"},\"seen\":{\"method\":\"item/commandExecution/requestApproval\",\"params\":{\"threadId\":\"t1\"},\"item\":null}}\n",
            "{\"id\":\"a1\",\"result\":{\"decision\":\"accept\"},\"seen\":{\"method\":\"item/commandExecution/requestApproval\",\"params\":{\"threadId\":\"t1\"},\"item\":null}}\n",
        );
        // The panel's lines arrive at once, before the server's request is noted: wait for it by feeding in two steps.
        let state: Shared = Default::default();
        let sink = Sink::default();
        let (reader, mut writer) = std::io::pipe().unwrap();
        let host: Arc<dyn Host> = Arc::new(VectorHost::default());
        let runner = {
            let (state, sink) = (state.clone(), sink.clone());
            std::thread::spawn(move || run_with_state(&Policy::embedded(), host, &child, None, std::io::BufReader::new(reader), sink, state))
        };
        let end = Instant::now() + Duration::from_secs(10);
        while !lock(&state.pending).contains("\"a1\"") {
            assert!(Instant::now() < end, "the server's request was never noted");
            std::thread::sleep(Duration::from_millis(10));
        }
        writer.write_all(input.as_bytes()).unwrap();
        drop(writer);
        assert_eq!(runner.join().unwrap(), 0);
        let frames = sink.frames();
        let refusals = frames.iter().filter(|f| f.get("__ragonFailed").is_some()).count();
        let echoed = frames.iter().filter(|f| f.get("result").is_some()).count();
        assert_eq!((refusals, echoed), (2, 1), "{frames:?}");
        assert!(lock(&state.pending).is_empty());
    }

    #[test]
    fn a_line_that_is_not_protocol_becomes_a_diagnostic_and_stderr_is_not_the_panel() {
        let child = vec!["/bin/sh".to_string(), "-c".to_string(), "echo not json at all; echo '{\"method\":\"x/y\",\"params\":{}}'; echo err >&2".to_string()];
        let (status, frames) = drive(Arc::new(VectorHost::default()), &child, "", Default::default());
        assert_eq!(status, 0);
        assert_eq!(frames, vec![json!({ "__ragonDiagnostic": "not json at all" }), json!({ "method": "x/y", "params": {} })]);
    }

    #[test]
    fn a_child_that_cannot_start_ends_the_bridge_and_nothing_is_written() {
        let (status, frames) = drive(Arc::new(VectorHost::default()), &["/nonexistent/ragon".to_string()], "{\"id\":1,\"method\":\"thread/list\"}\n", Default::default());
        assert_eq!(status, 1);
        assert!(frames.is_empty());
    }

    #[test]
    fn the_exit_status_of_the_child_is_the_bridges() {
        let child = vec!["/bin/sh".to_string(), "-c".to_string(), "exit 3".to_string()];
        let (status, _) = drive(Arc::new(VectorHost::default()), &child, "", Default::default());
        assert_eq!(status, 3);
    }

    #[test]
    fn the_line_reader_bounds_every_line_however_it_arrives() {
        // One byte per read: chunking cannot get a long line past the limit.
        let mut reader = std::io::BufReader::with_capacity(1, Cursor::new(b"abcdefghij\nok\nlast".to_vec()));
        assert_eq!(read_bounded_line(&mut reader, 5).unwrap(), LineRead::TooLong);
        assert_eq!(read_bounded_line(&mut reader, 5).unwrap(), LineRead::Line("ok".into()));
        assert_eq!(read_bounded_line(&mut reader, 5).unwrap(), LineRead::Line("last".into()));
        assert_eq!(read_bounded_line(&mut reader, 5).unwrap(), LineRead::Eof);
        // A line with no end at all is too long too, and holds no memory.
        let mut endless = std::io::BufReader::with_capacity(4, Cursor::new(vec![b'x'; 100]));
        assert_eq!(read_bounded_line(&mut endless, 10).unwrap(), LineRead::TooLong);
        let mut exact = Cursor::new(b"12345\n".to_vec());
        assert_eq!(read_bounded_line(&mut exact, 5).unwrap(), LineRead::Line("12345".into()));
    }

    #[test]
    fn an_oversized_panel_line_is_refused_and_the_next_one_still_works() {
        let mut input = vec![b'a'; MAX_PANEL_LINE + 10];
        input.push(b'\n');
        input.extend_from_slice(b"{\"id\":1,\"method\":\"thread/list\",\"params\":{}}\n");
        let sink = Sink::default();
        let status = run_with_state(&Policy::embedded(), Arc::new(VectorHost::default()), &echo(), None, Cursor::new(input), sink.clone(), Default::default());
        assert_eq!(status, 0);
        let frames = sink.frames();
        assert_eq!(frames.len(), 2, "{frames:?}");
        assert!(frames[0].get("__ragonFailed").is_some());
        assert_eq!(frames[1]["method"], "thread/list");
    }

    #[test]
    fn the_server_requests_kept_are_bounded_and_one_past_the_limit_is_not_answerable() {
        let state: Shared = Default::default();
        for n in 0..(MAX_PENDING + 5) {
            route_server_line(&state, &format!("{{\"id\":{n},\"method\":\"item/commandExecution/requestApproval\",\"params\":{{}}}}"));
        }
        assert_eq!(lock(&state.pending).len(), MAX_PENDING);
        let frame = route_server_line(&state, r#"{"id":"extra","method":"item/fileChange/requestApproval"}"#).unwrap();
        assert!(serde_json::from_str::<Value>(&frame).unwrap().get("__ragonDiagnostic").is_some());
        assert!(!lock(&state.pending).contains(&format!("{}", MAX_PENDING + 1)));
        let (_, frames) = drive(Arc::new(VectorHost::default()), &echo(), &format!("{{\"id\":{},\"result\":{{\"decision\":\"accept\"}}}}\n", MAX_PENDING + 1), state);
        assert!(frames[0].get("__ragonFailed").is_some(), "{frames:?}");
    }

    #[test]
    fn the_folders_kept_are_bounded() {
        let state: Shared = Default::default();
        for n in 0..(MAX_PLACES + 5) {
            route_server_line(&state, &format!("{{\"method\":\"thread/started\",\"params\":{{\"thread\":{{\"id\":\"t{n}\",\"cwd\":\"/w\"}}}}}}"));
        }
        assert_eq!(lock(&state.places).len(), MAX_PLACES);
        let frame = route_server_line(&state, r#"{"method":"thread/started","params":{"thread":{"id":"extra","cwd":"/w"}}}"#).unwrap();
        assert!(serde_json::from_str::<Value>(&frame).unwrap().get("__ragonDiagnostic").is_some());
    }

    #[test]
    fn live_thread_policy_uses_the_named_folder_and_refuses_a_missing_folder() {
        // Run the real resolver with no ambient user configuration. Only the child has this environment.
        if std::env::var_os("RAGON_BRIDGE_TEST_FIXTURE").is_none() {
            let fixture = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "ide_bridge::tests::live_thread_policy_uses_the_named_folder_and_refuses_a_missing_folder"])
                .env_clear()
                .env("RAGON_BRIDGE_TEST_FIXTURE", "1")
                .env("XDG_RUNTIME_DIR", fixture.path())
                .current_dir(fixture.path()).status().unwrap();
            assert!(status.success());
            return;
        }
        let root = std::env::current_dir().unwrap();
        let workspace = tempfile::tempdir_in(&root).unwrap();
        let config = workspace.path().join("dreamference.toml");
        std::fs::File::create_new(config).unwrap().write_all(b"ragon_airgapped = \"off\"\n").unwrap();
        let state: Shared = Default::default();
        route_server_line(&state, &json!({"method":"thread/started","params":{"thread":{"id":"t1","cwd":workspace.path()}}}).to_string());
        let host = Arc::new(LiveHost { ragon: root.join("unused"), project: Some(root.clone()), codex_home: root });
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let request = json!({"id": 7, "method": "plugin/install", "params": {"threadId": "t1"}});
            let input = format!("{request}\n");
            let (status, frames) = drive(host.clone(), &echo(), &input, state.clone());
            assert_eq!(status, 0);
            assert_eq!(frames, [request], "off control must reach the child");
            {
                let mut places = lock(&state.places);
                for n in 1..MAX_PLACES {
                    places.insert(n.to_string(), String::new());
                }
            }
            assert!(host.prompts(&state).airgapped_on(Some("untracked")), "overflow must fail closed even with policy off");
            workspace.close().unwrap();
            let (status, frames) = drive(host, &echo(), &input, state);
            assert_eq!(status, 0);
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0]["id"], 7);
            assert!(frames[0].get("__ragonFailed").is_some(), "missing thread folder reached child: {frames:?}");
            send.send(()).unwrap();
        });
        receive.recv_timeout(Duration::from_secs(10)).expect("live thread policy must complete");
    }

    #[test]
    fn the_editor_starts_no_ask_thread() {
        let state: Shared = Default::default();
        let host = LiveHost { ragon: PathBuf::from("/nonexistent/ragon"), project: None, codex_home: PathBuf::from("/nonexistent/home") };
        let prompts = host.prompts(&state);
        assert!(prompts.composed("ask").is_err());
        assert!(prompts.new_scratch_folder("ask").is_err());
        assert!(prompts.composed("some-other-prompt").is_err(), "a ragon that cannot run composes nothing");
    }

    #[test]
    fn only_a_user_opt_in_announces_jetbrains_ix4c() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config.toml");
        let frame = |out: &mut Vec<u8>| announce_ide_features(out, jetbrains_plugin_enabled(home.path())).unwrap();
        let mut out = Vec::new();
        frame(&mut out);
        assert!(out.is_empty());
        for text in [
            "[features]\njetbrains_plugin = false",
            "[features]\njetbrains_plugin = \"true\"",
            "[features]\njetbrains_plugin = true\n[",
            "[other]\njetbrains_plugin = true",
        ] {
            std::fs::write(&config, text).unwrap();
            frame(&mut out);
            assert!(out.is_empty(), "{text}");
        }
        std::fs::write(config, "[features]\njetbrains_plugin = true").unwrap();
        frame(&mut out);
        let announced: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(announced, json!({"__ragonIdeFeatures": {"jetbrains_plugin": true}}));
        assert_eq!(
            route_server_line(&Default::default(), r#"{"method":"test","__ragonIdeFeatures":{"jetbrains_plugin":true}}"#),
            None
        );
    }

    #[test]
    fn the_command_line_takes_arguments_strictly() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (ragon, home) = (Path::new("/nonexistent/ragon"), Path::new("/nonexistent/home"));
        assert_eq!(run_cli(&args(&[]), ragon, home), 2);
        assert_eq!(run_cli(&args(&["--help"]), ragon, home), 0);
        assert_eq!(run_cli(&args(&["--stdio", "--bogus"]), ragon, home), 2);
        assert_eq!(run_cli(&args(&["--stdio", "--cwd"]), ragon, home), 2);
        assert_eq!(app_server_command(ragon), ["/nonexistent/ragon", "-c", "features.code_mode_host=true", "app-server"]);
    }
}
