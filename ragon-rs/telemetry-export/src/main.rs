//! `ragon-telemetry-export run`: records on standard input, to the collector in the settings.
//! `enable` takes the settings as JSON on standard input, `disable` removes them, `status` shows
//! where export stands, and `ended` returns once no export runs any more and the next one reads the air gap
//! as on. If it refuses, nothing is exported until it succeeds or `lifted` says that the air gap is off
//! again. With a switch off or no collector there is no next one: it succeeds, and the export that comes
//! later answers before it may connect. The admin actions run these five; nobody has to start `run` by hand.

use std::fs::{File, TryLockError};
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ragon_log::telemetry::TraceContext;
use ragon_telemetry_export::export::{GATHER, Generation, WATCH, next_line, now_ns};
use ragon_telemetry_export::net::System;
use ragon_telemetry_export::policy::{Closed, Files, NO_ANSWER_YET, Policy};
use ragon_telemetry_export::settings::{
    self, ANSWER_FILE, ASKED_FILE, FILE, MOVED_FILE, NOT_CONFIRMED_FILE, STATUS_FILE, Settings,
    UNANSWERED_FILE,
};
use serde_json::{Value, json};

/// Every variable this program may see. The rest is removed before anything reads it: proxies, the
/// variables of OpenTelemetry SDKs, `SSL_CERT_FILE`, `RES_OPTIONS`, `HOSTALIASES` and the like could
/// each change where a batch goes or who may take it.
const ENVIRONMENT: [&str; 12] = [
    "HOME",
    "CODEX_HOME",
    "XDG_RUNTIME_DIR",
    "XDG_STATE_HOME",
    "DREAMFERENCE_CONFIG_PATH",
    ragon_airgapped::ENV_VAR,
    "USERPROFILE",
    "LOCALAPPDATA",
    "SYSTEMROOT",
    "SystemRoot",
    "TEMP",
    "TMPDIR",
];

/// How long `ended` and `disable` wait for the export that runs. An export looks at the policy ten times a second.
const ENDED: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    let extra: Vec<_> = std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| !ENVIRONMENT.iter().any(|known| name == known))
        .collect();
    for name in extra {
        // SAFETY: the first thing the program does; it has one thread.
        unsafe { std::env::remove_var(name) };
    }
    let Some(files) = Files::of_the_user() else {
        eprintln!("this account has no home folder");
        return ExitCode::FAILURE;
    };
    let mut words = std::env::args().skip(1);
    let result = match (words.next().as_deref(), words.next()) {
        (Some("run"), None) => run(files),
        (Some("enable"), None) => enable(&files),
        (Some("disable"), None) => disable(&files.dir),
        (Some("status"), None) => status(&files),
        (Some("ended"), None) => ended(&files),
        (Some("lifted"), None) => lifted(&files.dir),
        _ => Err("usage: ragon-telemetry-export <run|enable|disable|status|ended|lifted>".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

fn enable(files: &Files) -> Result<(), String> {
    let mut text = String::new();
    std::io::stdin()
        .take(256 * 1024)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    let mut settings = Settings::from_json(&text)?;
    files.switched_on().map_err(|e| e.to_string())?;
    files.network_allowed().map_err(|e| e.to_string())?;
    not_asked_any_more(files)?;
    // What the name stands for now is what the owner approves with it (O7).
    let environment = std::env::var(ragon_airgapped::ENV_VAR).ok();
    settings.approved = files.look_up(&System, &settings.collector, environment)?;
    let approval = TraceContext::root().map_err(|e| e.to_string())?;
    settings.approval = approval.trace_id();
    // Before the settings, which let an export begin.
    files.name_admins_file()?;
    settings.write(&files.dir).map_err(|e| e.to_string())?;
    println!("{}", settings.collector.authority());
    Ok(())
}

/// The policy files say off: an air gap that was set on before needs no answer now. An "off" that only
/// the environment says changes nothing about it.
fn not_asked_any_more(files: &Files) -> Result<(), String> {
    if !files.set_off_since_asked() {
        return Ok(());
    }
    remove(&files.dir, UNANSWERED_FILE)?;
    // Set on in the meantime: the policy is written before the question.
    if !files.files_allow_network() {
        ask(&files.dir)?;
        return Err("the air gap changed".into());
    }
    Ok(())
}

/// Leaves the question that the next export answers.
fn ask(dir: &Path) -> Result<(), String> {
    let policy = ragon_airgapped::user_config_file().unwrap_or_default();
    settings::replace(dir, UNANSWERED_FILE, &policy.to_string_lossy()).map_err(|e| e.to_string())
}

/// The admin set the air gap off: no answer is needed, and a refusal counts no more. In this order,
/// see `settle`.
fn lifted(dir: &Path) -> Result<(), String> {
    remove(dir, UNANSWERED_FILE)?;
    remove(dir, NOT_CONFIRMED_FILE)
}

/// Returns when the settings are gone and no export runs any more.
fn disable(dir: &Path) -> Result<(), String> {
    // First the settings: without them the export that runs ends, and no other one begins.
    remove(dir, FILE)?;
    let _stopped = stopped(dir)?;
    // What it said last goes after it.
    remove(dir, STATUS_FILE)?;
    for name in [MOVED_FILE, ASKED_FILE, ANSWER_FILE] {
        remove(dir, name)?;
    }
    Ok(())
}

fn remove(dir: &Path, name: &str) -> Result<(), String> {
    match std::fs::remove_file(dir.join(name)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

fn status(files: &Files) -> Result<(), String> {
    let permission = files.read();
    let settings = Settings::read(&files.dir).ok();
    let last = std::fs::read_to_string(files.dir.join(STATUS_FILE)).ok();
    let last: Option<Value> = last.and_then(|text| serde_json::from_str(&text).ok());
    // An answer is missed only where an export could give it.
    let open =
        settings.is_some() && files.switched_on().is_ok() && settings::unanswered(&files.dir);
    let not_confirmed = settings::not_confirmed(&files.dir)
        .or_else(|| open.then(|| "no telemetry export has answered yet".into()));
    let shown = json!({
        "allowed": permission.is_ok(),
        "why_not": permission.as_ref().err().map(Closed::to_string),
        "collector": settings.as_ref().map(|s| s.collector.authority()),
        "approved": settings.map(|s| s.approved),
        "running": settings::is_running(&files.dir),
        "not_confirmed": not_confirmed,
        "last": last,
    });
    println!("{shown}");
    Ok(())
}

/// Waits until the export that ran has ended, sockets and queue included, and until the next one has
/// answered that it reads the air gap as on. It runs in another environment than this process, so
/// nobody else can say that. Until then the lock is kept: no export begins in between.
fn ended(files: &Files) -> Result<(), String> {
    let mut lock = None;
    // Written down while the lock is kept, so that no export begins before it can read it.
    match confirmed(files, &mut lock) {
        Ok(true) => lifted(&files.dir),
        // The question stays for the export that comes later.
        Ok(false) => Ok(()),
        Err(why) => match settings::replace(&files.dir, NOT_CONFIRMED_FILE, &why) {
            Ok(()) => Err(why),
            Err(e) => Err(format!("{why}; this could not be written down: {e}")),
        },
    }
}

/// Whether an export has answered; `false` when there is none that could.
fn confirmed(files: &Files, lock: &mut Option<File>) -> Result<bool, String> {
    let dir = &files.dir;
    *lock = stopped(dir)?;
    // First, so that it is there too if this program is ended while it waits.
    ask(dir)?;
    // Without a collector, or with a switch off, there is no next one, and none to take back what the
    // last one answered.
    if !dir.join(FILE).exists() || files.switched_on().is_err() {
        return settings::not_confirmed(dir).map_or(Ok(false), Err);
    }
    let question = TraceContext::root().map_err(|e| e.to_string())?.trace_id();
    settings::replace(dir, ASKED_FILE, &question).map_err(|e| e.to_string())?;
    let end = Instant::now() + ANSWERED;
    let answer = loop {
        let answer = std::fs::read_to_string(dir.join(ANSWER_FILE)).ok();
        let answer: Option<Value> = answer.and_then(|text| serde_json::from_str(&text).ok());
        if let Some(answer) = answer.filter(|answer| answer["asked"] == question.as_str()) {
            break answer;
        }
        if Instant::now() > end {
            let _ = remove(dir, ASKED_FILE);
            return Err("no telemetry export has answered that it reads the air gap as on".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = remove(dir, ASKED_FILE);
    match &answer["off"] {
        Value::Null => Ok(true),
        why => Err(why.as_str().unwrap_or("the answer cannot be read").into()),
    }
}

/// Answers `ended`, once for each question.
fn answer(files: &Files, answered: &mut String) {
    let Ok(question) = std::fs::read_to_string(files.dir.join(ASKED_FILE)) else {
        return;
    };
    if question != *answered {
        let answer = json!({ "asked": question, "off": files.air_gap_is_off() });
        if settings::replace(&files.dir, ANSWER_FILE, &answer.to_string()).is_ok() {
            *answered = question;
        }
    }
}

/// Gives the answer that `ended` could not wait for, before this export may connect: "off" becomes a
/// refusal, which outlives this process. Under the lock, so that `ended` does not ask at the same time.
fn settle(files: &Files) {
    let dir = &files.dir;
    if !settings::unanswered(dir) {
        return;
    }
    let Ok(lock) = settings::running(dir) else {
        return;
    };
    // Asked again under the lock: `ended` may have had its answer from another export.
    if lock.try_lock().is_err() || !settings::unanswered(dir) {
        return;
    }
    // If anything here fails, the question stays, and it holds the export too.
    if files.set_off_since_asked() {
        // Nobody waits for an answer, and an "off" that the files say is no refusal.
        let _ = not_asked_any_more(files);
        return;
    }
    if let Some(why) = files.air_gap_is_off() {
        if settings::replace(dir, NOT_CONFIRMED_FILE, &why).is_err() {
            return;
        }
        if !settings::unanswered(dir) {
            // The admin set the air gap off just now, and `lifted` may have been here before the refusal.
            let _ = remove(dir, NOT_CONFIRMED_FILE);
        }
    }
    let _ = remove(dir, UNANSWERED_FILE);
}

/// The exporter's lock, once nobody holds it: no export runs, and none begins while it is kept.
/// `None` where there never was one.
fn stopped(dir: &Path) -> Result<Option<File>, String> {
    if !dir.exists() {
        return Ok(None);
    }
    let running = settings::running(dir).map_err(|e| e.to_string())?;
    let end = Instant::now() + ENDED;
    while running.try_lock().is_err() {
        if Instant::now() > end {
            return Err("the export has not ended".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(Some(running))
}

/// How long `ended` waits for the next export's answer: the supervisor starts it within 5 seconds.
const ANSWERED: Duration = Duration::from_secs(15);

/// Waits for the permission, then exports until it ends. Leaving is what closes the rest: a lookup
/// that hangs, a connection that is being made.
fn run(files: Files) -> Result<(), String> {
    if let Err(Closed::Off(why)) = files.read() {
        return Err(why);
    }
    // Records that arrive while export is held are thrown away here, not kept for later.
    let (line, lines) = std::sync::mpsc::sync_channel::<Arc<Generation>>(1);
    std::thread::spawn(move || read(&lines));
    let mut said = String::new();
    // Held while an export may connect. Opened once there are settings, and so a folder for it.
    let mut running = None;
    let mut answered = String::new();
    let (settings, stamp) = loop {
        answer(&files, &mut answered);
        settle(&files);
        // Asked again under the lock: see `ended`.
        let permission = files.read().and_then(|_| {
            let off = |e: std::io::Error| Closed::Off(e.to_string());
            let lock = settings::running(&files.dir).map_err(off)?;
            match lock.try_lock() {
                Ok(()) => running = Some(lock),
                // Another export ends, or `ended` waits for this one's answer.
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(e)) => return Err(off(e)),
            }
            files.read().map(Some)
        });
        match permission {
            Ok(Some(permission)) => break permission,
            Ok(None) => {}
            Err(Closed::Off(why)) => return Err(why),
            // `ended` keeps the lock and is given its answer above.
            Err(Closed::Held(why)) if why == NO_ANSWER_YET => running = None,
            Err(held) => {
                running = None;
                let held = format!("held: {held}");
                if said != held {
                    note(&files.dir, &held, None);
                    said = held;
                }
            }
        }
        std::thread::sleep(WATCH);
    };
    let generation = Generation::begin(settings, stamp);
    let _ = line.send(generation.clone());
    note(&files.dir, "ready", None);
    let files = Arc::new(files);
    {
        let (generation, files) = (generation.clone(), files.clone());
        std::thread::spawn(move || {
            let say = |text: &str| note(&files.dir, text, Some(&generation));
            generation.send(&System, &*files, GATHER, &say);
        });
    }
    generation.watch(&*files);
    let why = generation.ended().unwrap_or_default();
    // Said when it is true: the socket is reset and the queue is gone. The process ends with it.
    note(&files.dir, &format!("ended: {why}"), Some(&generation));
    std::process::exit(0);
}

/// Throws lines away until a generation is there, then gives them to it. Whether it is there is asked
/// after a line was read: that may take hours, and the generation decides by the record's own time.
fn read(generation: &std::sync::mpsc::Receiver<Arc<Generation>>) {
    let mut from = BufReader::new(std::io::stdin().lock());
    loop {
        let line = next_line(&mut from);
        match (generation.try_recv(), line) {
            (Ok(generation), Some(line)) => {
                generation.take(&line);
                return generation.read_from(from);
            }
            (Ok(generation), None) => return generation.cut("the telemetry writer ended"),
            (Err(_), Some(_)) => {}
            // Nothing was taken, and nothing can come any more.
            (Err(_), None) => std::process::exit(0),
        }
    }
}

/// Leaves the state for `status` and tells the supervisor.
fn note(dir: &Path, state: &str, generation: Option<&Generation>) {
    let counts = generation.map(Generation::counts).unwrap_or_default();
    let text = json!({
        "state": state,
        "at_ns": now_ns(),
        "sent": counts.sent,
        "dropped": counts.dropped,
        "not_admitted": counts.not_admitted,
    });
    // Only beside settings that are still there, so that `disable` leaves nothing behind.
    if dir.join(FILE).exists() {
        let _ = settings::replace(dir, STATUS_FILE, &text.to_string());
    }
    let _ = writeln!(std::io::stdout(), "{state}");
}
