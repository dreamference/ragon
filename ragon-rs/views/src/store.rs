//! The commands of a view, and what each changes.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;
use serde_json::json;

use crate::APPROVAL_MS;
use crate::ERASE_MS;
use crate::HOME;
use crate::HOME_NAME;
use crate::files;
use crate::index::Approval;
use crate::index::Index;
use crate::index::Note;
use crate::index::Running;
use crate::index::Session;
use crate::index::VERSION;
use crate::index::ViewState;

const LISTED: usize = 10;
const HISTORY_DEFAULT: u64 = 5;
const HISTORY_MOST: u64 = 20;
const FOUND_MOST: usize = 20;
const NAME_CHARS: usize = 60;
/// How much of a found message is shown on each side of the words.
const FOUND_AROUND: usize = 80;

/// One private chat of one messenger, and the topic of it when it has topics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub messenger: String,
    pub identity: String,
    pub topic: Option<String>,
}

impl View {
    fn base(&self) -> String {
        json!([self.messenger, self.identity]).to_string()
    }

    fn key(&self) -> String {
        match &self.topic {
            Some(topic) => json!([self.messenger, self.identity, topic]).to_string(),
            None => self.base(),
        }
    }

    /// Whether what it shows leaves the user's machines: every messenger but Matrix.
    fn leaves(&self) -> bool {
        self.messenger != "matrix"
    }
}

/// What a command is held to beside the view that sent it.
pub struct Context<'a> {
    /// Now, in milliseconds.
    pub now: u64,
    /// A view silent for this long goes back to Coordinatr; None: never.
    pub home_after: Option<u64>,
    /// Whether the air gap is on for a thread (None: one not started yet), or cannot be told.
    pub sealed: &'a dyn Fn(Option<&str>) -> bool,
}

/// Why a command did nothing.
#[derive(Debug)]
pub enum Refusal {
    /// No command of that name.
    Unknown,
    /// The request is not one the command takes; the text is for a developer.
    Bad(&'static str),
    /// Nothing by that number, or nothing this view may be told of. The two are not told apart.
    NotFound,
    /// A turn runs in the session, or it is being erased.
    Busy,
    /// The word that confirms an erasure was not typed.
    Unconfirmed,
    /// Coordinatr can be neither renamed nor deleted.
    Permanent,
    /// A topic keeps its session.
    Topic,
    Storage(io::Error),
}

impl Refusal {
    /// Its name for a program.
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::Unknown => "unknown_command",
            Refusal::Bad(_) => "bad_request",
            Refusal::NotFound => "not_found",
            Refusal::Busy => "busy",
            Refusal::Unconfirmed => "unconfirmed",
            Refusal::Permanent => "permanent",
            Refusal::Topic => "topic",
            Refusal::Storage(_) => "storage",
        }
    }
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Refusal::Storage(error)
    }
}

/// An erasure under way: the session takes no message until [`Store::erase_end`].
#[derive(Debug)]
pub struct Erase {
    pub session: u32,
    /// The app-server's thread, which holds the same words and goes first.
    pub thread: Option<String>,
    by: String,
}

/// One account's conversations. Nothing is kept in memory: another `ragon web` of the same home, one
/// that an update left running, may have written since.
pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// Opens the store in `dir`, with an empty Coordinatr when there is none yet.
    pub fn open(dir: &Path) -> io::Result<Store> {
        files::private_dir(dir)?;
        files::private_dir(&dir.join("history"))?;
        let store = Store { dir: dir.to_path_buf() };
        let _held = store.hold()?;
        store.drop_erased(&store.load()?)?;
        Ok(store)
    }

    /// Runs `command` for `view`. Its answer holds states, not sentences: each messenger writes its own.
    pub fn command(&self, view: &View, command: &str, args: &Value, context: &Context) -> Result<Value, Refusal> {
        match command {
            "open" => self.open_view(view, context),
            "close" => self.close(view, context),
            "say" => self.say(view, args, context),
            "bind" => self.bind(view, args, context),
            "finish" => self.finish(view, args, context),
            "stop" => self.stop(view, context),
            "home" => self.select(view, context, |_| Ok(HOME)),
            "new" => self.select(view, context, |index| Ok(create(index, context.now, &view.messenger))),
            "use" => {
                let number = number(args, "n")?;
                self.select(view, context, |index| visible(index, view, number, context).map(|_| number))
            }
            "threads" => self.threads(view, context),
            "history" => self.history(view, args, context),
            "find" => self.find(view, args, context),
            "file" => self.file(view, args, context),
            "name" => self.name(view, args, context),
            "status" => self.status(view, context),
            "ask" => self.ask(view, args, context),
            "answer" => self.answer(view, args, context),
            "decision" => self.decision(view, args, context),
            "notices" => self.notices(view, context),
            "seen" => self.seen(view, args, context),
            _ => Err(Refusal::Unknown),
        }
    }

    /// Held while a command reads and writes: this store's files are changed by one at a time, in this
    /// process or another.
    fn hold(&self) -> io::Result<std::fs::File> {
        let file = files::open_private(&self.dir.join("lock"))?;
        file.lock()?;
        Ok(file)
    }

    /// The index as it is on the disk; an empty Coordinatr when there is none yet.
    fn load(&self) -> io::Result<Index> {
        let damaged = |what: String| io::Error::new(io::ErrorKind::InvalidData, what);
        let index = match std::fs::read_to_string(self.dir.join("index.json")) {
            Ok(text) => serde_json::from_str::<Index>(&text).map_err(|error| damaged(error.to_string()))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Index {
                version: VERSION,
                next: 1,
                sessions: BTreeMap::from([(HOME, Session { name: HOME_NAME.to_string(), ..Session::default() })]),
                views: BTreeMap::new(),
                approvals: Vec::new(),
                next_turn: 1,
                notes: Vec::new(),
                next_note: 1,
                next_event: 1,
                cursors: BTreeMap::new(),
            },
            Err(error) => return Err(error),
        };
        if index.version != VERSION || !index.sessions.contains_key(&HOME) {
            return Err(damaged("an index of another version".to_string()));
        }
        Ok(index)
    }

    /// Changes the index and saves it. A change that is refused, or cannot be saved, did not happen.
    fn change<T>(&self, context: &Context, change: impl FnOnce(&mut Index) -> Result<T, Refusal>) -> Result<T, Refusal> {
        let _held = self.hold()?;
        self.change_locked(context, change)
    }

    /// Changes the index while the caller holds the store lock.
    fn change_locked<T>(&self, context: &Context, change: impl FnOnce(&mut Index) -> Result<T, Refusal>) -> Result<T, Refusal> {
        let before = self.load()?;
        let mut index = before.clone();
        expire(&mut index, context.now);
        let answer = change(&mut index)?;
        if index != before {
            self.save(&index)?;
        }
        Ok(answer)
    }

    fn save(&self, index: &Index) -> io::Result<()> {
        files::replace(&self.dir.join("index.json"), &serde_json::to_string(index)?)
    }

    fn history_file(&self, session: u32) -> PathBuf {
        self.dir.join("history").join(format!("{session}.jsonl"))
    }

    /// Removes the history files whose session is gone or empty: an erasure cut short left them.
    fn drop_erased(&self, index: &Index) -> io::Result<()> {
        for entry in std::fs::read_dir(self.dir.join("history"))? {
            let path = entry?.path();
            let number = path.file_stem().and_then(|stem| stem.to_str()).and_then(|stem| stem.parse::<u32>().ok());
            if number.is_some_and(|number| index.sessions.get(&number).is_none_or(|session| session.bytes == 0)) {
                files::remove(&path)?;
            }
        }
        Ok(())
    }

    fn record(&self, index: &mut Index, number: u32, line: &Value) -> Result<(), Refusal> {
        let session = index.sessions.get_mut(&number).ok_or(Refusal::NotFound)?;
        session.bytes = files::append(&self.history_file(number), session.bytes, &line.to_string())?;
        if line["role"] != "note" {
            session.messages += 1;
        }
        Ok(())
    }

    fn lines(&self, index: &Index, number: u32) -> Result<Vec<Value>, Refusal> {
        let session = index.sessions.get(&number).ok_or(Refusal::NotFound)?;
        let text = files::read(&self.history_file(number), session.bytes)?;
        text.lines().map(|line| serde_json::from_str(line).map_err(|error| Refusal::Storage(error.into()))).collect()
    }

    fn open_view(&self, view: &View, context: &Context) -> Result<Value, Refusal> {
        self.change(context, |index| {
            let first = !index.views.contains_key(&view.key());
            let (selected, returned) = enter(index, view, context);
            let mut answer = json!({ "first": first, "session": selected, "returned": returned });
            if let Some(number) = selected
                && let Ok(session) = visible(index, view, number, context)
            {
                answer["name"] = json!(session.name);
                answer["messages"] = json!(session.messages);
            }
            Ok(answer)
        })
    }

    /// Unpairing: the view goes with its topics, and every session stays.
    fn close(&self, view: &View, context: &Context) -> Result<Value, Refusal> {
        self.change(context, |index| {
            match view.topic {
                Some(_) => index.views.retain(|key, _| *key != view.key()),
                None => index.views.retain(|_, state| state.base != view.base()),
            }
            Ok(json!({}))
        })
    }

    fn say(&self, view: &View, args: &Value, context: &Context) -> Result<Value, Refusal> {
        let words = args["text"].as_str().unwrap_or_default();
        let names = names(args)?;
        if words.trim().is_empty() && names.is_empty() {
            return Err(Refusal::Bad("text"));
        }
        self.change(context, |index| {
            let (selected, returned) = enter(index, view, context);
            let thread = selected.and_then(|number| index.sessions.get(&number)?.thread.clone());
            if view.leaves() && (context.sealed)(thread.as_deref()) {
                // Coordinatr waits for the gap. Any other session is left, and the next message starts one.
                if selected.is_none_or(|number| number == HOME) {
                    return Ok(json!({ "do": "held", "session": selected, "returned": returned }));
                }
                state_of(index, view).selected = None;
                return Ok(json!({ "do": "left", "returned": returned }));
            }
            let number = match selected {
                Some(number) => number,
                None => create(index, context.now, &view.messenger),
            };
            state_of(index, view).selected = Some(number);
            let session = index.sessions.get(&number).ok_or(Refusal::NotFound)?;
            if session.erased_at(context.now) {
                return Err(Refusal::Busy);
            }
            if let Some(running) = &session.running {
                return Ok(while_running(number, running, returned));
            }
            let seen = index.views[&view.key()].read.get(&number).copied().unwrap_or(session.messages);
            let elsewhere = session.messages.saturating_sub(seen);
            let first_file = session.files.len() + 1;
            let key = index.next_turn;
            index.next_turn += 1;
            self.record(index, number, &message("user", words, &names, first_file, &view.messenger, context.now))?;
            let session = index.sessions.get_mut(&number).ok_or(Refusal::NotFound)?;
            if session.name.is_empty() {
                session.name = short_name(words);
            }
            session.used = context.now;
            session.used_by = view.messenger.clone();
            session.files.extend(names.iter().cloned());
            session.running = Some(Running { key, view: view.key(), messenger: view.messenger.clone(), turn: None });
            let (thread, messages) = (session.thread.clone(), session.messages);
            state_of(index, view).read.insert(number, messages);
            Ok(json!({ "do": "start", "session": number, "thread": thread, "turn": key, "elsewhere": elsewhere, "returned": returned }))
        })
    }

    /// Tells the store the app-server's ids of a turn that `say` let start. The first thread of a
    /// session stays its thread; the answer names the one that counts.
    fn bind(&self, view: &View, args: &Value, context: &Context) -> Result<Value, Refusal> {
        let key = args["turn"].as_u64().ok_or(Refusal::Bad("turn"))?;
        let thread = id(args, "thread")?;
        let turn = if args["turnId"].is_null() { None } else { Some(id(args, "turnId")?) };
        self.change(context, |index| {
            let Some(number) = running_of(index, view, key) else { return Ok(json!({ "stopped": true })) };
            if index.sessions.iter().any(|(other, session)| *other != number && session.thread.as_deref() == Some(&thread)) {
                return Err(Refusal::Bad("thread"));
            }
            let session = index.sessions.get_mut(&number).ok_or(Refusal::NotFound)?;
            let kept = session.thread.get_or_insert(thread).clone();
            if let Some(running) = &mut session.running {
                running.turn = turn.or(running.turn.take());
            }
            Ok(json!({ "stopped": false, "session": number, "thread": kept }))
        })
    }

    /// The end of a turn, with its answer. Only the view that asked has it; the others read it in the history.
    fn finish(&self, view: &View, args: &Value, context: &Context) -> Result<Value, Refusal> {
        let key = args["turn"].as_u64().ok_or(Refusal::Bad("turn"))?;
        let words = args["text"].as_str().unwrap_or_default();
        let names = names(args)?;
        self.change(context, |index| {
            let Some(number) = running_of(index, view, key) else { return Ok(json!({ "stopped": true })) };
            let first_file = index.sessions[&number].files.len() + 1;
            if !words.is_empty() || !names.is_empty() {
                self.record(index, number, &message("agent", words, &names, first_file, &view.messenger, context.now))?;
            }
            end_turn(index, number);
            let session = index.sessions.get_mut(&number).ok_or(Refusal::NotFound)?;
            session.used = context.now;
            session.files.extend(names.iter().cloned());
            let messages = session.messages;
            // The view may have been unpaired while its turn ran.
            if let Some(state) = index.views.get_mut(&view.key()) {
                state.read.insert(number, messages);
            }
            Ok(json!({ "stopped": false, "session": number, "files": numbered(&names, first_file) }))
        })
    }

    /// Ends the turn of the session this view shows, whichever view asked for it. The caller interrupts
    /// it at the app-server by the ids it gets.
    fn stop(&self, view: &View, context: &Context) -> Result<Value, Refusal> {
        self.change(context, |index| {
            let (selected, returned) = enter(index, view, context);
            let Some(number) = selected.filter(|number| visible(index, view, *number, context).is_ok()) else {
                return Ok(json!({ "stopped": false, "returned": returned }));
            };
            let thread = index.sessions[&number].thread.clone();
            let Some(running) = end_turn(index, number) else {
                return Ok(json!({ "stopped": false, "session": number, "returned": returned }));
            };
            if running.view != view.key() {
                tell(index, &running.view, json!({ "kind": "stopped", "session": number, "by": view.messenger, "at": context.now }));
            }
            Ok(json!({ "stopped": true, "session": number, "asked": running.messenger, "thread": thread, "turnId": running.turn, "returned": returned }))
        })
    }

    fn select(&self, view: &View, context: &Context, which: impl FnOnce(&mut Index) -> Result<u32, Refusal>) -> Result<Value, Refusal> {
        if view.topic.is_some() {
            return Err(Refusal::Topic);
        }
        self.change(context, |index| {
            enter(index, view, context);
            let number = which(index)?;
            let session = index.sessions.get(&number).filter(|session| !session.erased_at(context.now)).ok_or(Refusal::NotFound)?;
            let messages = session.messages;
            let state = state_of(index, view);
            state.selected = Some(number);
            state.read.entry(number).or_insert(messages);
            let mut answer = json!({ "session": number });
            if let Ok(session) = visible(index, view, number, context) {
                answer["name"] = json!(session.name);
            }
            Ok(answer)
        })
    }

    fn threads(&self, view: &View, context: &Context) -> Result<Value, Refusal> {
        self.change(context, |index| {
            let (_, returned) = enter(index, view, context);
            let mut listed: Vec<(&u32, &Session)> = index.sessions.iter().filter(|(number, _)| visible(index, view, **number, context).is_ok()).collect();
            listed.sort_by_key(|(number, session)| (std::cmp::Reverse(session.used), **number));
            let listed: Vec<Value> = listed
                .into_iter()
                .take(LISTED)
                .map(|(number, session)| json!({ "session": number, "name": session.name, "used": session.used, "by": session.used_by }))
                .collect();
            Ok(json!({ "threads": listed, "returned": returned }))
        })
    }

    fn history(&self, view: &View, args: &Value, context: &Context) -> Result<Value, Refusal> {
        let count = match &args["n"] {
            Value::Null => HISTORY_DEFAULT,
            count => count.as_u64().filter(|count| *count > 0).ok_or(Refusal::Bad("n"))?.min(HISTORY_MOST),
        };
        self.change(context, |index| {
            let (selected, returned) = enter(index, view, context);
            let Some(number) = selected else { return Ok(json!({ "session": null, "messages": [], "returned": returned })) };
            visible(index, view, number, context)?;
            let mut messages = self.lines(index, number)?;
            messages.drain(..messages.len().saturating_sub(count as usize));
            Ok(json!({ "session": number, "messages": messages, "returned": returned }))
        })
    }

    fn find(&self, view: &View, args: &Value, context: &Context) -> Result<Value, Refusal> {
        let words = args["text"].as_str().map(str::trim).filter(|words| !words.is_empty()).ok_or(Refusal::Bad("text"))?.to_lowercase();
        self.change(context, |index| {
            let (_, returned) = enter(index, view, context);
            let mut found = Vec::new();
            for number in index.sessions.keys() {
                let Ok(session) = visible(index, view, *number, context) else { continue };
                for line in self.lines(index, *number)? {
                    if let Some(part) = around(line["text"].as_str().unwrap_or_default(), &words) {
                        found.push(json!({ "session": number, "name": session.name, "at": line["at"], "by": line["by"], "role": line["role"], "text": part }));
                    }
                }
            }
            found.sort_by_key(|hit| std::cmp::Reverse(hit["at"].as_u64()));
            found.truncate(FOUND_MOST);
            Ok(json!({ "found": found, "returned": returned }))
        })
    }

    /// Where a numbered file of this view's session is; the caller reads it.
    fn file(&self, view: &View, args: &Value, context: &Context) -> Result<Value, Refusal> {
        let wanted = number(args, "n")? as usize;
        self.change(context, |index| {
            let (selected, _) = enter(index, view, context);
            let session = visible(index, view, selected.ok_or(Refusal::NotFound)?, context)?;
            let name = wanted.checked_sub(1).and_then(|at| session.files.get(at)).ok_or(Refusal::NotFound)?;
            Ok(json!({ "session": selected, "thread": session.thread, "name": name }))
        })
    }

    fn name(&self, view: &View, args: &Value, context: &Context) -> Result<Value, Refusal> {
        let name = short_name(args["text"].as_str().unwrap_or_default());
        if name.is_empty() {
            return Err(Refusal::Bad("text"));
        }
        self.change(context, |index| {
            let (selected, _) = enter(index, view, context);
            let number = selected.ok_or(Refusal::NotFound)?;
            if number == HOME {
                return Err(Refusal::Permanent);
            }
            visible(index, view, number, context)?;
            index.sessions.get_mut(&number).ok_or(Refusal::NotFound)?.name = name.clone();
            Ok(json!({ "session": number, "name": name }))
        })
    }

    fn status(&self, view: &View, context: &Context) -> Result<Value, Refusal> {
        self.change(context, |index| {
            let (selected, returned) = enter(index, view, context);
            let thread = selected.and_then(|number| index.sessions.get(&number)?.thread.as_deref());
            let mut answer = json!({ "airgapped": (context.sealed)(thread), "returned": returned });
            if let Some(number) = selected
                && let Ok(session) = visible(index, view, number, context)
            {
                answer["session"] = json!(number);
                answer["name"] = json!(session.name);
                answer["running"] = json!(session.running.as_ref().map(|running| &running.messenger));
            }
            Ok(answer)
        })
    }

    /// An approval the running turn waits for. Only the view that asked shows it. A question whose
    /// answer is free text, a password among them, is not taken here.
    fn ask(&self, view: &View, args: &Value, context: &Context) -> Result<Value, Refusal> {
        let key = args["turn"].as_u64().ok_or(Refusal::Bad("turn"))?;
        let id = format!("{key}-{}", id(args, "id")?);
        let text = args["text"].as_str().ok_or(Refusal::Bad("text"))?.to_string();
        let choices: Vec<String> = serde_json::from_value(args["choices"].clone()).map_err(|_| Refusal::Bad("choices"))?;
        if choices.is_empty() {
            return Err(Refusal::Bad("choices"));
        }
        self.change(context, |index| {
            let Some(session) = running_of(index, view, key) else { return Ok(json!({ "stopped": true })) };
            if index.approvals.iter().any(|approval| approval.id == id) {
                return Err(Refusal::Bad("id"));
            }
            index.approvals.push(Approval { id: id.clone(), session, turn: key, view: view.key(), text, choices, at: context.now, answer: None, expired: false });
            Ok(json!({ "stopped": false, "approval": id, "until": context.now + APPROVAL_MS }))
        })
    }

    /// The first answer counts, from whichever view of the account.
    fn answer(&self, view: &View, args: &Value, context: &Context) -> Result<Value, Refusal> {
        let id = id(args, "approval")?;
        let choice = args["choice"].as_str().ok_or(Refusal::Bad("choice"))?.to_string();
        self.change(context, |index| {
            enter(index, view, context);
            let at = index.approvals.iter().position(|approval| approval.id == id).ok_or(Refusal::NotFound)?;
            visible(index, view, index.approvals[at].session, context)?;
            let approval = &mut index.approvals[at];
            if approval.expired || approval.answer.is_some() {
                return Ok(json!({ "accepted": false, "expired": approval.expired, "by": approval.answer.as_ref().map(|(_, by)| by) }));
            }
            if !approval.choices.contains(&choice) {
                return Err(Refusal::Bad("choice"));
            }
            approval.answer = Some((choice, view.messenger.clone()));
            Ok(json!({ "accepted": true }))
        })
    }

    /// What became of an approval, for the bridge that holds the app-server's request.
    fn decision(&self, view: &View, args: &Value, context: &Context) -> Result<Value, Refusal> {
        let id = id(args, "approval")?;
        self.change(context, |index| {
            let approval = index.approvals.iter().find(|approval| approval.id == id && approval.view == view.key()).ok_or(Refusal::NotFound)?;
            Ok(match &approval.answer {
                Some((choice, by)) => json!({ "state": "answered", "choice": choice, "by": by }),
                None if approval.expired => json!({ "state": "expired" }),
                None => json!({ "state": "waiting" }),
            })
        })
    }

    /// What a view was not told yet. Nothing here counts as its person writing.
    fn notices(&self, view: &View, context: &Context) -> Result<Value, Refusal> {
        self.change(context, |index| {
            let state = index.views.get(&view.key()).ok_or(Refusal::NotFound)?;
            let told = |number: u32| !index.sessions.contains_key(&number) || visible(index, view, number, context).is_ok();
            let events: Vec<&Value> = state.events.iter().filter(|event| event["session"].as_u64().is_none_or(|number| told(number as u32))).collect();
            // A topic is no messenger of its own: its chat gets the notes.
            let notes: Vec<Value> = if view.topic.is_none() && told(HOME) {
                index.notes.iter().filter(|(n, _)| *n > state.noted).map(|(n, note)| json!({ "n": n, "id": note.id, "text": note.text, "at": note.at })).collect()
            } else {
                Vec::new()
            };
            Ok(json!({ "events": events, "notes": notes }))
        })
    }

    /// What the view was given: the last note, and the events by their numbers.
    fn seen(&self, view: &View, args: &Value, context: &Context) -> Result<Value, Refusal> {
        let events: Vec<u64> = serde_json::from_value(args["events"].clone()).unwrap_or_default();
        self.change(context, |index| {
            let newest = index.next_note - 1;
            let state = index.views.get_mut(&view.key()).ok_or(Refusal::NotFound)?;
            state.noted = state.noted.max(args["note"].as_u64().unwrap_or(0).min(newest));
            state.events.retain(|event| event["n"].as_u64().is_none_or(|n| !events.contains(&n)));
            let told = index.views.values().filter(|state| !state.topic).map(|state| state.noted).min().unwrap_or(newest);
            index.notes.retain(|(n, _)| *n > told);
            Ok(json!({}))
        })
    }

    /// How far `source` was read; None when it never was.
    pub fn cursor(&self, source: &str) -> io::Result<Option<String>> {
        let _held = self.hold()?;
        Ok(self.load()?.cursors.get(source).cloned())
    }

    /// Records the results of `source` up to `cursor` in Coordinatr and for every private messenger.
    /// They start no turn and move no view. Does nothing when another caller read past `from` first.
    pub fn add_notes(&self, source: &str, from: Option<&str>, cursor: &str, notes: Vec<Note>, context: &Context) -> Result<(), Refusal> {
        self.change(context, |index| {
            if index.cursors.get(source).map(String::as_str) != from {
                return Ok(());
            }
            for note in notes {
                self.record(index, HOME, &json!({ "role": "note", "text": note.text, "at": note.at, "by": source }))?;
                index.notes.push((index.next_note, note));
                index.next_note += 1;
            }
            index.cursors.insert(source.to_string(), cursor.to_string());
            Ok(())
        })
    }

    /// Begins `/forget` (`number` None, only from a view that shows Coordinatr) or `/delete number`.
    pub fn erase_begin(&self, view: &View, number: Option<u32>, confirmed: &str, context: &Context) -> Result<Erase, Refusal> {
        if number == Some(HOME) {
            return Err(Refusal::Permanent);
        }
        self.change(context, |index| {
            let (selected, _) = enter(index, view, context);
            if number.is_none() && selected != Some(HOME) {
                return Err(Refusal::Bad("only from Coordinatr"));
            }
            let number = number.unwrap_or(HOME);
            visible(index, view, number, context)?;
            if confirmed != if number == HOME { "FORGET" } else { "DELETE" } {
                return Err(Refusal::Unconfirmed);
            }
            let session = index.sessions.get_mut(&number).ok_or(Refusal::NotFound)?;
            if session.running.is_some() || session.erased_at(context.now) {
                return Err(Refusal::Busy);
            }
            session.erasing = Some(context.now);
            Ok(Erase { session: number, thread: session.thread.clone(), by: view.key() })
        })
    }

    /// Ends an erasure. `done` false, when the app-server kept the thread: everything stays.
    pub fn erase_end(&self, erase: Erase, done: bool, context: &Context) -> Result<Value, Refusal> {
        self.erase_end_before_cleanup(erase, done, context, || {})
    }

    fn erase_end_before_cleanup(
        &self,
        erase: Erase,
        done: bool,
        context: &Context,
        before_cleanup: impl FnOnce(),
    ) -> Result<Value, Refusal> {
        let number = erase.session;
        let _held = self.hold()?;
        self.change_locked(context, |index| {
            if done {
                return erase_session(index, number, &erase.by, context.now);
            }
            if let Some(session) = index.sessions.get_mut(&number) {
                session.erasing = None;
            }
            Ok(())
        })?;
        if done {
            before_cleanup();
            // Keep the lock through removal so a new Home message cannot be written here.
            // If removal fails, the index no longer refers to the old history.
            files::remove(&self.history_file(number))?;
        }
        Ok(json!({ "erased": done, "session": number }))
    }
}

/// What a message gets while a turn runs. The one place for the queue between views and for steering
/// (#6314, O4: the owner's answer is awaited): until then it is not taken, and the view is told so.
fn while_running(session: u32, running: &Running, returned: bool) -> Value {
    json!({ "do": "busy", "session": session, "by": running.messenger, "returned": returned })
}

/// Makes the view known, brings it home after a long silence and counts this as its person writing.
/// Answers the session it shows and whether the silence moved it.
fn enter(index: &mut Index, view: &View, context: &Context) -> (Option<u32>, bool) {
    let key = view.key();
    if !index.views.contains_key(&key) {
        // A new topic is a new session. A new messenger shows Coordinatr and is told no old result.
        let selected = if view.topic.is_some() { create(index, context.now, &view.messenger) } else { HOME };
        let messages = index.sessions.get(&selected).map_or(0, |session| session.messages);
        let state = ViewState {
            base: view.base(),
            messenger: view.messenger.clone(),
            topic: view.topic.is_some(),
            selected: Some(selected),
            active: context.now,
            read: BTreeMap::from([(selected, messages)]),
            noted: index.next_note - 1,
            events: Vec::new(),
        };
        index.views.insert(key, state);
        return (Some(selected), false);
    }
    let waits = index.sessions.values().any(|session| session.running.as_ref().is_some_and(|running| running.view == key));
    let state = state_of(index, view);
    let silent = context.home_after.is_some_and(|after| context.now.saturating_sub(state.active) >= after);
    let returned = silent && !waits && !state.topic && state.selected != Some(HOME);
    if returned {
        state.selected = Some(HOME);
    }
    state.active = context.now;
    (state.selected, returned)
}

fn state_of<'a>(index: &'a mut Index, view: &View) -> &'a mut ViewState {
    index.views.entry(view.key()).or_default()
}

/// The session `number`, unless it is not there or its words may not reach this view.
fn visible<'a>(index: &'a Index, view: &View, number: u32, context: &Context) -> Result<&'a Session, Refusal> {
    let session = index.sessions.get(&number).ok_or(Refusal::NotFound)?;
    if view.leaves() && (context.sealed)(session.thread.as_deref()) {
        return Err(Refusal::NotFound);
    }
    Ok(session)
}

fn create(index: &mut Index, now: u64, messenger: &str) -> u32 {
    let number = index.next;
    index.next += 1;
    index.sessions.insert(number, Session { used: now, used_by: messenger.to_string(), ..Session::default() });
    number
}

/// The session whose turn `key` runs for `view`.
fn running_of(index: &Index, view: &View, key: u64) -> Option<u32> {
    let asked = view.key();
    index.sessions.iter().find(|(_, session)| session.running.as_ref().is_some_and(|running| running.key == key && running.view == asked)).map(|(number, _)| *number)
}

fn end_turn(index: &mut Index, number: u32) -> Option<Running> {
    let running = index.sessions.get_mut(&number)?.running.take()?;
    index.approvals.retain(|approval| approval.turn != running.key);
    Some(running)
}

/// Leaves `event` for a view until its bridge takes it.
fn tell(index: &mut Index, view: &str, mut event: Value) {
    let n = index.next_event;
    if let Some(state) = index.views.get_mut(view) {
        event["n"] = json!(n);
        state.events.push(event);
        index.next_event += 1;
    }
}

/// Declines the approvals nobody answered in time, and says so where they were asked.
fn expire(index: &mut Index, now: u64) {
    let mut late = Vec::new();
    for approval in &mut index.approvals {
        if approval.answer.is_none() && !approval.expired && now.saturating_sub(approval.at) >= APPROVAL_MS {
            approval.expired = true;
            late.push((approval.view.clone(), json!({ "kind": "expired", "approval": approval.id, "session": approval.session, "at": now })));
        }
    }
    for (view, event) in late {
        tell(index, &view, event);
    }
}

fn erase_session(index: &mut Index, number: u32, by: &str, now: u64) -> Result<(), Refusal> {
    if number == HOME {
        index.sessions.insert(HOME, Session { name: HOME_NAME.to_string(), used: now, ..Session::default() });
        index.notes.clear();
        for state in index.views.values_mut() {
            state.read.insert(HOME, 0);
        }
        return Ok(());
    }
    index.sessions.remove(&number).ok_or(Refusal::NotFound)?;
    let messages = index.sessions[&HOME].messages;
    let mut moved = Vec::new();
    for (key, state) in &mut index.views {
        state.read.remove(&number);
        if state.selected == Some(number) {
            state.selected = Some(HOME);
            state.read.entry(HOME).or_insert(messages);
            moved.push(key.clone());
        }
    }
    for key in moved.iter().filter(|key| *key != by) {
        tell(index, key, json!({ "kind": "deleted", "session": number, "at": now }));
    }
    Ok(())
}

fn message(role: &str, text: &str, names: &[String], first_file: usize, by: &str, at: u64) -> Value {
    json!({ "role": role, "text": text, "at": at, "by": by, "files": numbered(names, first_file) })
}

fn numbered(names: &[String], first: usize) -> Vec<Value> {
    names.iter().enumerate().map(|(at, name)| json!({ "n": first + at, "name": name })).collect()
}

fn number(args: &Value, key: &'static str) -> Result<u32, Refusal> {
    args[key].as_u64().and_then(|number| u32::try_from(number).ok()).ok_or(Refusal::Bad(key))
}

/// An id of the app-server's, as text: short and plain.
fn id(args: &Value, key: &'static str) -> Result<String, Refusal> {
    let id = args[key].as_str().unwrap_or_default();
    let plain = id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if id.is_empty() || id.len() > 128 || !plain { Err(Refusal::Bad(key)) } else { Ok(id.to_string()) }
}

/// The names in `files`: paths inside the session's folder.
fn names(args: &Value) -> Result<Vec<String>, Refusal> {
    let names: Vec<String> = match &args["files"] {
        Value::Null => Vec::new(),
        names => serde_json::from_value(names.clone()).map_err(|_| Refusal::Bad("files"))?,
    };
    let inside = |name: &String| !name.contains(['\\', '\0']) && name.split('/').all(|part| !matches!(part, "" | "." | ".."));
    if names.iter().all(inside) { Ok(names) } else { Err(Refusal::Bad("files")) }
}

/// A name of one short line.
fn short_name(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or_default().trim();
    match line.char_indices().nth(NAME_CHARS) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line.to_string(),
    }
}

/// The part of `text` around `words` (in lower case), or None when they are not in it.
fn around(text: &str, words: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let at = lower[..lower.find(words)?].chars().count();
    let start = at.saturating_sub(FOUND_AROUND);
    Some(text.chars().skip(start).take(at - start + words.chars().count() + FOUND_AROUND).collect())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgetting_home_preserves_the_next_messages_history() {
        let dir = tempfile::tempdir().unwrap();
        let eraser = Store::open(dir.path()).unwrap();
        let writer = Store::open(dir.path()).unwrap();
        let context = Context { now: 1, home_after: None, sealed: &|_| false };
        let matrix = View { messenger: "matrix".into(), identity: "owner".into(), topic: None };
        let signal = View { messenger: "signal".into(), identity: "owner".into(), topic: None };

        eraser.add_notes(
            "fixture",
            None,
            "1",
            vec![Note { id: "1".into(), text: "old history".into(), at: 0 }],
            &context,
        ).unwrap();
        let erase = eraser.erase_begin(&matrix, None, "FORGET", &context).unwrap();
        let write = || {
            let reply = writer.command(&signal, "say", &json!({ "text": "first new message" }), &context).unwrap();
            assert_eq!(reply["do"], "start");
        };
        let mut wrote = false;
        eraser.erase_end_before_cleanup(erase, true, &context, || {
            let lock = files::open_private(&dir.path().join("lock")).unwrap();
            match lock.try_lock() {
                Ok(()) => {
                    drop(lock);
                    write();
                    wrote = true;
                }
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(error) => panic!("checking the competing store lock: {error}"),
            }
        }).unwrap();
        if !wrote {
            write();
        }

        let history = writer.command(&signal, "history", &json!({}), &context)
            .expect("forgetting Home deleted the first new message's history file");
        let messages = history["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["text"], "first new message");
    }
}
