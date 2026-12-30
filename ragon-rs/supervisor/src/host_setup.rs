//! `ragon server setup`: everything a node needs of its own computer, in one report with one question
//! (tracker #4442). This file compares, asks, keeps the order and writes the old values down; it runs
//! on every system. `host_setup_mac.rs` and `host_setup_windows.rs` say what a node needs there, read
//! it and change it.
//!
//! Nothing is changed before the yes. Every old value is in the record before the first change, and a
//! value that differs from the one the question named stops the change. The graphics memory and the page
//! file of a Windows PC ([`crate::memory_setup`]) are in the same report and come last: they restart it.

use std::any::Any;
use std::io::{IsTerminal, Write};

use crate::json::{self, Value};
use crate::memory_setup::{self, Computer, DONE, Decision, FAILED, NOT_YET, REFUSED};

pub const USAGE: &str = "usage: server setup [--plan [--readings FILE] | --yes]\n       server setup --restore [--plan | --yes]";

/// One thing the node needs, as it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setting {
    /// Names it in the record.
    pub id: String,
    /// Names it for the person.
    pub name: String,
    pub now: String,
    pub state: State,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Right,
    /// The value it gets after a yes.
    Change(String),
    /// Not as it must be, and why Ragon does not change it.
    Missing(String),
    /// Only said.
    Note,
}

/// One change in the record: the way back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub before: String,
    pub after: String,
    /// Written down, and not yet seen to hold.
    pub pending: bool,
}

/// The computer, as [`run`] uses it.
pub trait Node {
    /// Every setting, read anew. What cannot be read is [`State::Missing`] and is never changed.
    fn look(&mut self) -> Vec<Setting>;
    /// The value now; `None` when it is not there (a network that is gone).
    fn read(&mut self, id: &str) -> Result<Option<String>, String>;
    fn write(&mut self, id: &str, value: &str) -> Result<(), String>;
    fn record(&mut self) -> Result<Vec<Row>, String>;
    /// Replaces the record; no rows, no record.
    fn keep(&mut self, rows: &[Row]) -> Result<(), String>;
    /// Held while the settings are changed, against another run of this.
    fn lock(&mut self) -> Result<Box<dyn Any>, String> {
        Ok(Box::new(()))
    }
    /// Whether this setting would change others again: it goes back first, and as long as it cannot,
    /// nothing else does.
    fn guards(&self, _id: &str) -> bool {
        false
    }
    /// Why this run may not change anything; `None` when it may.
    fn no_rights(&mut self) -> Option<String>;
    /// Why an unreadable restore record requires elevation, when the platform can tell.
    fn restore_needs_elevation(&self) -> Option<String> {
        None
    }
    /// The graphics memory and the page file, where Ragon sets them.
    fn memory(&mut self) -> Option<&mut dyn Computer> {
        None
    }
    /// What to type to run this again.
    fn command(&self) -> String;
}

pub trait Console {
    /// The answer to the question; `None` where nobody can be asked.
    fn ask(&mut self, question: &str) -> Option<String>;
    fn say(&mut self, line: &str);
}

/// This program's own terminal.
pub struct Terminal;

impl Console for Terminal {
    fn ask(&mut self, question: &str) -> Option<String> {
        if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            return None;
        }
        print!("{question}");
        std::io::stdout().flush().ok()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer).ok()?;
        Some(answer)
    }

    fn say(&mut self, line: &str) {
        println!("{line}");
    }
}

/// How `server setup` was called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Form {
    Ask,
    /// The report alone.
    Plan(Option<std::path::PathBuf>),
    /// The unattended form: its name is the yes, to a restart too.
    Yes,
}

pub fn parse(words: &[String]) -> Result<Form, String> {
    match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => Ok(Form::Ask),
        ["--plan"] => Ok(Form::Plan(None)),
        ["--plan", "--readings", file] => Ok(Form::Plan(Some(file.into()))),
        ["--yes"] => Ok(Form::Yes),
        ref words if words.contains(&"--readings") => Err(format!("--readings needs --plan, which changes nothing\n{USAGE}")),
        _ => Err(USAGE.to_string()),
    }
}

/// `server setup`, and `server setup --restore` for `true`.
pub fn parse_all(words: &[String]) -> Result<(bool, Form), String> {
    match words {
        [first, rest @ ..] if first == "--restore" => match parse(rest)? {
            Form::Plan(Some(_)) => Err(format!("--readings is not for --restore\n{USAGE}")),
            form => Ok((true, form)),
        },
        _ => Ok((false, parse(words)?)),
    }
}

/// The settings that change, each with its value now and its value after.
pub(crate) fn changes(settings: &[Setting]) -> Vec<(&Setting, &str)> {
    settings.iter().filter_map(|setting| if let State::Change(wanted) = &setting.state { Some((setting, wanted.as_str())) } else { None }).collect()
}

fn line(setting: &Setting) -> String {
    let Setting { name, now, .. } = setting;
    match &setting.state {
        State::Right => format!("  right    {name}: {now}"),
        State::Change(wanted) => format!("  change   {name}: {now} now, {wanted} after"),
        State::Missing(why) => format!("  missing  {name}: {why}"),
        State::Note => format!("  note     {name}: {now}"),
    }
}

/// `ragon server setup` on `node`; the exit code (those of [`memory_setup`]).
pub fn run(form: &Form, node: &mut dyn Node, console: &mut dyn Console) -> i32 {
    let settings = node.look();
    let memory = node.memory().map(memory_setup::look);
    console.say("What this node needs of its computer:");
    for setting in &settings {
        console.say(&line(setting));
    }
    let mut missing = settings.iter().any(|setting| matches!(setting.state, State::Missing(_)));
    let mut restart = false;
    match memory.as_ref().map(|seen| &seen.decision) {
        None => {}
        Some(Decision::Right) => console.say("  right    graphics memory and page file for the Advisor"),
        Some(Decision::Refused(why)) => {
            missing = true;
            console.say("  missing  graphics memory and page file for the Advisor (the node works without them):");
            why.iter().for_each(|why| console.say(&format!("             {why}.")));
        }
        Some(Decision::Change(change)) => {
            let unattended = if *form == Form::Yes { memory_setup::not_unattended(change) } else { None };
            restart = unattended.is_none();
            missing |= !restart;
            console.say("  change   the memory for the Advisor:");
            memory_setup::question(change)[1..].iter().for_each(|line| console.say(&format!("           {line}")));
            if let Some(why) = unattended {
                console.say(&format!("           Not in this run: {why}."));
            }
        }
    }
    let wanted = changes(&settings);
    let ended = |missing: bool| if missing { REFUSED } else { DONE };
    if wanted.is_empty() && !restart {
        console.say(if missing { "Nothing was changed: Ragon cannot set what is missing." } else { "Everything is right. Nothing to do." });
        return ended(missing);
    }
    console.say("Every old value is written down before it is changed. Removing the node puts back what you have not changed since.");
    let again = format!("To set it later, run {}.", node.command());
    if let Form::Plan(_) = form {
        console.say("Nothing was changed.");
        console.say(&again);
        return NOT_YET;
    }
    if let Some(why) = node.no_rights() {
        console.say(&format!("Nothing was changed: {why}."));
        return REFUSED;
    }
    let question = if restart { "Type yes to change this now and restart: " } else { "Type yes to change this now: " };
    let yes = *form == Form::Yes || console.ask(question).is_some_and(|answer| answer.trim().eq_ignore_ascii_case("yes"));
    if !yes {
        console.say("Nothing was changed.");
        console.say(&again);
        return NOT_YET;
    }

    let _held = match node.lock() {
        Ok(held) => held,
        Err(why) => {
            console.say(&format!("Nothing was changed: {why}."));
            return FAILED;
        }
    };
    // The question may have stood for hours.
    let now = node.look();
    if changes(&now) != wanted {
        console.say("Nothing was changed: the settings have changed since the question. Run this again.");
        return FAILED;
    }
    if !wanted.is_empty() && restart
        && let (Some(seen), Some(pc)) = (&memory, node.memory())
        && let Err(why) = memory_setup::check_before_host_changes(seen, pc)
    {
        for reason in why {
            console.say(&format!("Nothing was changed: {reason}."));
        }
        return FAILED;
    }
    if !wanted.is_empty() && !change(&wanted, node, console) {
        // The computer is not restarted over a set-up that needs a look.
        return FAILED;
    }
    if restart && let (Some(seen), Some(pc)) = (memory, node.memory()) {
        let code = memory_setup::finish(&seen, pc, !wanted.is_empty());
        if code != DONE {
            return code;
        }
    }
    ended(missing)
}

/// Writes the old values down, then changes each setting and reads it back. A row is pending until its
/// value was read there. Whether all are as wanted.
pub(crate) fn change(wanted: &[(&Setting, &str)], node: &mut dyn Node, console: &mut dyn Console) -> bool {
    let kept = node.record().and_then(|mut rows| {
        for (setting, after) in wanted {
            keep_before(&mut rows, setting, after);
        }
        node.keep(&rows)?;
        // A Mac's record has no mark: its settings are read anew each time.
        let values = |rows: &[Row]| rows.iter().map(|row| Row { pending: false, ..row.clone() }).collect::<Vec<_>>();
        if values(&node.record()?) == values(&rows) { Ok(rows) } else { Err("they were not there afterwards".into()) }
    });
    let mut rows = match kept {
        Ok(rows) => rows,
        Err(why) => {
            console.say(&format!("Nothing was changed: the old values could not be written down: {why}."));
            return false;
        }
    };
    let mut all = true;
    for (setting, after) in wanted {
        let written = node.write(&setting.id, after);
        match (node.read(&setting.id), written) {
            (Ok(Some(now)), _) if now == *after => {
                rows.iter_mut().filter(|row| row.id == setting.id).for_each(|row| row.pending = false);
                console.say(&format!("  done     {}: {after}", setting.name));
            }
            (read, written) => {
                all = false;
                let why = written.err().or(read.err()).unwrap_or_else(|| "it is not so after it was written".into());
                console.say(&format!("  not done {}: {why}", setting.name));
            }
        }
    }
    if let Err(why) = node.keep(&rows) {
        console.say(&format!("The record of the old values could not be brought up to date: {why}."));
        return false;
    }
    all
}

/// The value from before the first change stays as long as Ragon's own is there; a value that somebody
/// set since is the one to go back to.
fn keep_before(rows: &mut Vec<Row>, setting: &Setting, after: &str) {
    let fresh = Row { id: setting.id.clone(), name: setting.name.clone(), before: setting.now.clone(), after: after.into(), pending: true };
    match rows.iter_mut().find(|row| row.id == setting.id) {
        Some(row) if row.after == setting.now => (row.after, row.pending) = (after.into(), true),
        Some(row) => *row = fresh,
        None => rows.push(fresh),
    }
}

/// What a row of the record finds.
enum Found {
    /// Ragon's value is still there.
    Ours,
    /// The old value is there already.
    Old,
    /// Somebody has changed it since: it stays.
    Changed(String),
    /// What it was a setting of is gone.
    Gone,
    Unread(String),
}

fn find(row: &Row, node: &mut dyn Node) -> Found {
    match node.read(&row.id) {
        Ok(None) => Found::Gone,
        Ok(Some(now)) if now == row.after => Found::Ours,
        Ok(Some(now)) if now == row.before => Found::Old,
        Ok(Some(now)) => Found::Changed(now),
        Err(why) => Found::Unread(why),
    }
}

/// The rows in the order in which they go back: the last change first, but a setting that would change
/// others again before all.
fn way_back(node: &mut dyn Node) -> Result<Vec<Row>, String> {
    let mut rows = node.record()?;
    rows.reverse();
    rows.sort_by_key(|row| !node.guards(&row.id));
    Ok(rows)
}

fn found_line(row: &Row, found: &Found) -> String {
    let Row { name, before, .. } = row;
    match found {
        Found::Ours => format!("  back     {name}: {} now, {before} after", row.after),
        Found::Old => format!("  right    {name}: {before}, as before Ragon"),
        Found::Changed(now) => format!("  stays    {name}: {now}; it was changed since, and was {before} before Ragon"),
        Found::Gone => format!("  gone     {name}"),
        Found::Unread(why) => format!("  missing  {name}: could not be read: {why}"),
    }
}

/// Puts back every recorded setting that still has Ragon's value, without a question: whoever calls this
/// has the yes. The memory of a Windows PC, which needs a restart, is not in it. A row leaves the record
/// once nothing of Ragon's is left of it. Whether all of them did.
pub fn put_back(node: &mut dyn Node, console: &mut dyn Console) -> bool {
    let _held = match node.lock() {
        Ok(held) => held,
        Err(why) => {
            console.say(&format!("Nothing was put back: {why}."));
            return false;
        }
    };
    let rows = match way_back(node) {
        Ok(rows) => rows,
        Err(why) => {
            console.say(&format!("Nothing was put back: the old values cannot be read: {why}."));
            return false;
        }
    };
    let (mut left, mut stopped) = (Vec::new(), false);
    for row in rows {
        if stopped {
            left.push(row);
            continue;
        }
        // Looked at again: the question may have stood for hours.
        let found = find(&row, node);
        let failed = match &found {
            Found::Ours => {
                let written = node.write(&row.id, &row.before);
                match (node.read(&row.id), written) {
                    (Ok(Some(now)), _) if now == row.before => None,
                    (read, written) => Some(written.err().or(read.err()).unwrap_or_else(|| "it is not so after it was written".into())),
                }
            }
            Found::Unread(why) => Some(why.clone()),
            _ => None,
        };
        match failed {
            None if matches!(found, Found::Ours) => console.say(&format!("  put back {}: {}", row.name, row.before)),
            None => console.say(&found_line(&row, &found)),
            Some(why) => {
                console.say(&format!("  not back {}: {why}. It was {} before Ragon", row.name, row.before));
                stopped = node.guards(&row.id);
                left.push(row);
            }
        }
    }
    let all = left.is_empty();
    left.reverse();
    if let Err(why) = node.keep(&left) {
        console.say(&format!("The record of the old values could not be brought up to date: {why}."));
        return false;
    }
    all
}

/// `ragon server setup --restore` on `node`; the exit code.
pub fn restore(form: &Form, node: &mut dyn Node, console: &mut dyn Console) -> i32 {
    let unread = |console: &mut dyn Console, why: &str| {
        console.say(&format!("Nothing was put back: the old values cannot be read: {why}."));
        FAILED
    };
    let rows = match way_back(node) {
        Ok(rows) => rows,
        Err(why) => {
            if let Some(reason) = node.restore_needs_elevation() {
                console.say(&format!("Nothing was put back: {reason}."));
                return REFUSED;
            }
            return unread(console, &why);
        }
    };
    let memory = match node.memory().map_or(Ok(None), memory_setup::look_back) {
        Ok(memory) => memory,
        Err(why) => return unread(console, &why),
    };
    if rows.is_empty() && memory.is_none() {
        console.say("Ragon has changed no setting of this computer.");
        return DONE;
    }
    console.say("What Ragon changed on this computer:");
    let mut missing = false;
    let mut back = false;
    for row in &rows {
        let found = find(row, node);
        missing |= matches!(found, Found::Unread(_));
        back |= matches!(found, Found::Ours);
        console.say(&found_line(row, &found));
    }
    let mut memory_goes = false;
    if let Some(memory) = &memory {
        memory.lines().iter().for_each(|line| console.say(line));
        let waits = *form == Form::Yes && memory.restarts() && memory.windows_waits;
        if waits {
            console.say("           Not in this run: Windows waits for a restart of its own. Restart this PC first.");
        }
        memory_goes = memory.changes() && memory.hindered.is_empty() && !waits;
        missing |= !memory.hindered.is_empty() || waits;
    }
    let again = format!("To put it back later, run {} with --restore.", node.command());
    if let Form::Plan(_) = form {
        console.say("Nothing was changed.");
        if back || memory_goes {
            console.say(&again);
            return NOT_YET;
        }
        return if missing { REFUSED } else { DONE };
    }
    if let Some(why) = node.no_rights() {
        console.say(&format!("Nothing was changed: {why}."));
        return REFUSED;
    }
    if back || memory_goes {
        let restarts = memory_goes && memory.as_ref().is_some_and(memory_setup::Back::restarts);
        let question = if restarts { "Type yes to put this back now and restart: " } else { "Type yes to put this back now: " };
        if *form != Form::Yes && !console.ask(question).is_some_and(|answer| answer.trim().eq_ignore_ascii_case("yes")) {
            console.say("Nothing was changed.");
            console.say(&again);
            return NOT_YET;
        }
    }
    if !rows.is_empty() && !put_back(node, console) {
        // The computer is not restarted over something that needs a look.
        return FAILED;
    }
    if let (Some(memory), Some(pc)) = (memory, node.memory())
        && (memory_goes || !memory.changes() && memory.hindered.is_empty())
    {
        let code = memory_setup::carry_back(&memory, pc);
        if code != DONE {
            return code;
        }
    }
    if missing { REFUSED } else { DONE }
}

/// The record as text, and back.
pub fn record_text(rows: &[Row]) -> String {
    let row = |row: &Row| {
        let field = |key: &str, value: &str| (key.to_string(), Value::str(value));
        let mut fields = vec![field("id", &row.id), field("name", &row.name), field("before", &row.before), field("after", &row.after)];
        if row.pending {
            fields.push(("pending".into(), Value::Bool(true)));
        }
        Value::Object(fields)
    };
    Value::Object(vec![("changes".into(), Value::Array(rows.iter().map(row).collect()))]).to_json_pretty()
}

/// A row without the mark counts as done: then nothing the person has changed since is changed again.
///
/// # Errors
/// It is not a whole record: nothing in it is taken for an old value.
pub fn read_record(text: &str) -> Result<Vec<Row>, String> {
    let all = json::parse(text)?;
    let rows = all.get("changes").and_then(Value::as_array).ok_or("it holds no changes")?;
    rows.iter()
        .map(|row| {
            let field = |key: &str| row.get(key).and_then(Value::as_str).map(String::from).ok_or(format!("a change in it has no {key}"));
            let pending = row.get("pending").is_some_and(Value::truthy);
            Ok(Row { id: field("id")?, name: field("name")?, before: field("before")?, after: field("after")?, pending })
        })
        .collect()
}

/// `server setup`, from the command line.
pub fn run_cli(words: &[String]) -> i32 {
    // Not in the usage: the scheduled task's words, for a network that has just been connected.
    #[cfg(windows)]
    if words == [crate::host_setup_windows::CONNECTED] {
        return crate::host_setup_windows::connected(&mut crate::host_setup_windows::this_pc(), &mut Terminal);
    }
    let (back, form) = match parse_all(words) {
        Ok(read) => read,
        Err(message) => {
            eprintln!("{message}");
            return 2;
        }
    };
    if let Form::Plan(Some(file)) = &form {
        let readings = std::fs::read_to_string(file).map_err(|e| e.to_string()).and_then(|text| json::parse(&text));
        return match readings.and_then(|all| from_file(&all)) {
            Ok(mut node) => run(&form, node.as_mut(), &mut Terminal),
            Err(why) => {
                eprintln!("{}: {why}", file.display());
                2
            }
        };
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        #[cfg(windows)]
        let mut node = crate::host_setup_windows::this_pc();
        #[cfg(target_os = "macos")]
        let mut node = crate::host_setup_mac::this_mac();
        let act = if back { restore } else { run };
        act(&form, &mut node, &mut Terminal)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = back;
        eprintln!("`server setup` is for Mac and Windows nodes (here: `ragon-admin host setup`); only --plan --readings FILE runs here.");
        2
    }
}

/// The node a readings file describes. Nothing in it can be changed.
fn from_file(all: &Value) -> Result<Box<dyn Node>, String> {
    match all.get("system").and_then(Value::as_str) {
        #[cfg(unix)]
        Some("mac") => Ok(Box::new(crate::host_setup_mac::from_file(all))),
        Some("windows") => Ok(Box::new(crate::host_setup_windows::from_file(all)?)),
        _ => Err("it does not say which system it is of".into()),
    }
}
