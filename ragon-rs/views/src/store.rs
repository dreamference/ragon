//! The commands of a view. Signatures only: the tests are written first.

use std::io;
use std::path::Path;

use serde_json::Value;

use crate::index::Note;

/// One private chat of one messenger, and the topic of it when it has topics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub messenger: String,
    pub identity: String,
    pub topic: Option<String>,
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
}

/// One account's conversations.
pub struct Store;

impl Store {
    pub fn open(_dir: &Path) -> io::Result<Store> {
        Ok(Store)
    }

    pub fn command(&self, _view: &View, _command: &str, _args: &Value, _context: &Context) -> Result<Value, Refusal> {
        Err(Refusal::Unknown)
    }

    pub fn cursor(&self, _source: &str) -> Option<String> {
        None
    }

    pub fn add_notes(&self, _source: &str, _from: Option<&str>, _cursor: &str, _notes: Vec<Note>, _context: &Context) -> Result<(), Refusal> {
        Ok(())
    }

    pub fn erase_begin(&self, _view: &View, _number: Option<u32>, _confirmed: &str, _context: &Context) -> Result<Erase, Refusal> {
        Err(Refusal::Unknown)
    }

    pub fn erase_end(&self, _erase: Erase, _done: bool, _context: &Context) -> Result<Value, Refusal> {
        Err(Refusal::Unknown)
    }
}
