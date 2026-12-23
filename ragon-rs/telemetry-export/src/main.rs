//! `ragon-telemetry-export run`: records on standard input, to the collector in the settings.
//! `enable` takes the settings as JSON on standard input, `disable` removes them, `status` shows
//! where export stands, and `ended` returns once no export runs any more. The admin actions run these
//! four; nobody has to start `run` by hand.

use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ragon_log::telemetry::TraceContext;
use ragon_telemetry_export::export::{GATHER, Generation, WATCH, next_line, now_ns};
use ragon_telemetry_export::net::System;
use ragon_telemetry_export::policy::{Closed, Files, Policy};
use ragon_telemetry_export::settings::{self, FILE, MOVED_FILE, STATUS_FILE, Settings};
use ragon_telemetry_export::addresses;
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
        (Some("ended"), None) => ended(&files.dir),
        _ => Err("usage: ragon-telemetry-export <run|enable|disable|status|ended>".into()),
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
    // What the name stands for now is what the owner approves with it (O7).
    settings.approved = addresses(&System, &settings.collector).map_err(|e| e.to_string())?;
    let approval = TraceContext::root().map_err(|e| e.to_string())?;
    settings.approval = approval.trace_id();
    settings.write(&files.dir).map_err(|e| e.to_string())?;
    println!("{}", settings.collector.authority());
    Ok(())
}

/// Returns when the settings are gone and no export runs any more.
fn disable(dir: &Path) -> Result<(), String> {
    // First the settings: without them the export that runs ends, and no other one begins.
    remove(dir, FILE)?;
    let _stopped = stopped(dir)?;
    // What it said last goes after it.
    remove(dir, STATUS_FILE)?;
    remove(dir, MOVED_FILE)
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
    let shown = json!({
        "allowed": permission.is_ok(),
        "why_not": permission.as_ref().err().map(Closed::to_string),
        "collector": settings.as_ref().map(|s| s.collector.authority()),
        "approved": settings.map(|s| s.approved),
        "last": last,
    });
    println!("{shown}");
    Ok(())
}

/// Waits until the export that ran has ended, sockets and queue included. One that starts later reads
/// the policy again while it holds the lock, so it sees what was written before this was asked.
fn ended(dir: &Path) -> Result<(), String> {
    stopped(dir).map(|_| ())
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
    let (settings, stamp) = loop {
        // Asked again under the lock: see `ended`.
        let permission = files.read().and_then(|_| {
            let off = |e: std::io::Error| Closed::Off(e.to_string());
            let lock = settings::running(&files.dir).map_err(off)?;
            lock.lock().map_err(off)?;
            running = Some(lock);
            files.read()
        });
        match permission {
            Ok(permission) => break permission,
            Err(Closed::Off(why)) => return Err(why),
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
