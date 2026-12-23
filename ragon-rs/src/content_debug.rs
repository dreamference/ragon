//! `ragon content-debug`, and what is recorded while it is on (specs/DREAMFERENCE_OBSERVABILITY.md O4,
//! §2.4): the text of each turn of this account's own sessions, for the user who wants to see what was
//! asked and answered.
//!
//! The record of a turn has the input that started it and each finished part of the model's answer, a
//! tool call with its arguments included. What a tool returned is not in it. It is taken where Codex
//! hands both to its extensions, in the process that runs the turn: the terminal app, `ragon exec`
//! and the app-server behind the desktop app and `ragon web`. The store (ragon-log,
//! `content_debug.rs`) is off by default, private to the account and never sent; the log and the
//! traces keep sizes only.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use codex_extension_api::{
    ContextualUserFragment, ExtensionData, ExtensionFuture, ExtensionMetrics, ExtensionRegistryBuilder,
    ModelRequestContributor, ModelRequestInput, ModelRequestKind, ModelResponseInterceptor,
    ModelResponseStream, ResponseEvent, TurnInputContext, TurnInputContributor,
};
use futures::StreamExt;
use ragon_log::content_debug::{Record, Store};
use serde::Serialize;

/// Threads with a record at once; the oldest is let go beyond it.
const OPEN_MAX: usize = 256;
const START_WARNING: &str =
    "A turn could not be recorded. Check the content-debug directory, then run `ragon content-debug on` to retry.";

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn store() -> Option<Store> {
    let home = codex_utils_home_dir::find_codex_home().ok()?;
    Some(Store::new(home.as_path()))
}

struct Capture {
    store: Option<Store>,
    /// The record of each thread's latest turn.
    open: Mutex<VecDeque<(String, Record)>>,
}

impl std::fmt::Debug for Capture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Capture")
    }
}

fn add(record: &Record, kind: &str, content: &impl Serialize) {
    if let Ok(content) = serde_json::to_value(content) {
        record.add(now_ms(), kind, &content);
    }
}

impl Capture {
    fn begins(&self, thread: &str, input: &impl Serialize) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        open.retain(|(of, _)| of != thread);
        let Some(record) = self.store.as_ref().and_then(|store| store.begin(now_ms())) else { return };
        add(&record, "input", input);
        if open.len() == OPEN_MAX {
            open.pop_front();
        }
        open.push_back((thread.to_string(), record));
    }

    fn record(&self, thread: &str) -> Option<Record> {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        open.iter().find(|(of, _)| of == thread).map(|(_, record)| record.clone())
    }
}

/// Registered in every thread; it adds nothing to a turn and changes nothing in an answer.
pub(crate) fn install<C: Sync>(registry: &mut ExtensionRegistryBuilder<C>) {
    install_in(registry, store());
}

fn install_in<C: Sync>(registry: &mut ExtensionRegistryBuilder<C>, store: Option<Store>) {
    let capture = Arc::new(Capture { store, open: Mutex::default() });
    registry.turn_input_contributor(capture.clone());
    registry.model_request_contributor(capture);
}

impl TurnInputContributor for Capture {
    fn contribute<'a>(
        &'a self,
        input: TurnInputContext<'a>,
        _metrics: Option<Arc<dyn ExtensionMetrics>>,
        _session_store: &'a ExtensionData,
        thread_store: &'a ExtensionData,
        _turn_store: &'a ExtensionData,
    ) -> ExtensionFuture<'a, Vec<Box<dyn ContextualUserFragment + Send>>> {
        self.begins(thread_store.level_id(), &input.user_input);
        Box::pin(std::future::ready(Vec::new()))
    }
}

struct Answer(Record);

impl ModelResponseInterceptor for Answer {
    fn intercept(self: Box<Self>, stream: ModelResponseStream) -> ModelResponseStream {
        Box::pin(stream.inspect(move |event| {
            if let Ok(ResponseEvent::OutputItemDone(item)) = event {
                add(&self.0, "answer", item);
            }
        }))
    }
}

impl ModelRequestContributor for Capture {
    fn request(&self, input: ModelRequestInput<'_>) -> Option<Box<dyn ModelResponseInterceptor>> {
        if input.kind != ModelRequestKind::Generation {
            return None;
        }
        Some(Box::new(Answer(self.record(input.thread_id)?)))
    }
}

/// What a session says at its start while the texts are recorded.
pub(crate) fn startup_line() -> Option<String> {
    line(&store()?)
}

fn line(store: &Store) -> Option<String> {
    if !store.is_on() {
        return None;
    }
    let full = match store.refused() {
        0 => String::new(),
        n => format!(" It is full: {n} texts were not kept."),
    };
    let warning = if store.start_failed() { format!(" {START_WARNING}") } else { String::new() };
    Some(format!(
        "content-debug: on. What you ask and the answers are kept on this machine until you delete them.{full}{warning} \
         `ragon content-debug` lists them, `ragon content-debug off` stops it."
    ))
}

const USAGE: &str = "\
Usage: ragon content-debug [list]            the switch, and each record with its size
       ragon content-debug on | off          keep the text of your turns on this machine, or stop
       ragon content-debug delete <id>...    delete records
       ragon content-debug delete --all      delete every record

Off unless you switch it on. Records stay in your Ragon home until you delete them. They are never
sent, and are not in the logs, the traces or a support bundle, unless you name a record for a bundle.";

pub fn run_cli(args: &[String]) -> i32 {
    let Some(store) = store() else {
        eprintln!("ragon content-debug: no Ragon home");
        return 1;
    };
    run_in(&store, args, &mut std::io::stdout())
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KiB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MiB", bytes as f64 / 1_048_576.0),
    }
}

fn run_in(store: &Store, args: &[String], out: &mut dyn Write) -> i32 {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match words.as_slice() {
        [] | ["list"] => list(store, out),
        ["on"] => store.switch(true).and_then(|()| {
            writeln!(
                out,
                "On from your next turn. What you ask and the answers, commands and file contents in them \
                 included, are kept in\n{}\nuntil you delete them, up to {}.",
                store.dir().display(),
                size(store.quota())
            )
        }),
        ["off"] => store.switch(false).and_then(|()| {
            writeln!(out, "Off. {} records are still here; `ragon content-debug delete --all` deletes them.", store.list().len())
        }),
        ["delete", "--all"] => {
            let ids: Vec<String> = store.list().into_iter().map(|entry| entry.id).collect();
            return delete(store, &ids.iter().map(String::as_str).collect::<Vec<_>>(), out);
        }
        ["delete", ids @ ..] if !ids.is_empty() && ids.iter().all(|id| !id.starts_with('-')) => {
            return delete(store, ids, out);
        }
        ["help" | "--help" | "-h"] => writeln!(out, "{USAGE}"),
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    match done {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("ragon content-debug: {e}");
            1
        }
    }
}

fn list(store: &Store, out: &mut dyn Write) -> std::io::Result<()> {
    let records = store.list();
    let used: u64 = records.iter().map(|entry| entry.bytes).sum();
    writeln!(out, "content-debug is {}.", if store.is_on() { "on" } else { "off" })?;
    if store.start_failed() {
        writeln!(out, "{START_WARNING}")?;
    }
    if store.refused() > 0 {
        writeln!(out, "Full: {} texts were not kept. Delete records to make room.", store.refused())?;
    }
    if records.is_empty() {
        return writeln!(out, "No records.");
    }
    writeln!(out, "{} records, {} of {}, in {}", records.len(), size(used), size(store.quota()), store.dir().display())?;
    for entry in &records {
        let started = chrono::DateTime::from_timestamp_millis(entry.started_ms as i64)
            .map(|at| at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default();
        writeln!(out, "{}  {started}  {:>10}", entry.id, size(entry.bytes))?;
    }
    writeln!(out, "Delete one with `ragon content-debug delete <id>`.")
}

fn delete(store: &Store, ids: &[&str], out: &mut dyn Write) -> i32 {
    let mut code = 0;
    let mut deleted = 0;
    for id in ids {
        match store.delete(id) {
            Ok(true) => deleted += 1,
            Ok(false) => {
                eprintln!("ragon content-debug: no record {id}");
                code = 1;
            }
            Err(e) => {
                eprintln!("ragon content-debug: {id}: {e}");
                code = 1;
            }
        }
    }
    let _ = writeln!(out, "Deleted {deleted} of {}.", ids.len());
    code
}

#[cfg(test)]
#[path = "content_debug_tests.rs"]
mod tests;
