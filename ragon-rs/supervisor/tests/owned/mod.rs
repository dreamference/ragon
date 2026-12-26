//! What a drill makes on a machine: each account, folder, service, task or rule has one owner here. It
//! refuses what is there already, is noted before the drill goes on, and at the end it is taken away and
//! looked for again. Nothing else is taken away, and whatever stays is told. No Windows in here, so that
//! every system's tests cover it (`owned_things.rs`).

use std::cell::RefCell;

type Asked<T> = Box<dyn Fn() -> Result<T, String>>;

struct Thing {
    what: String,
    there: Asked<bool>,
    away: Asked<Away>,
}

/// What became of a thing that was to be taken away.
#[derive(Clone, Debug, PartialEq)]
pub enum Away {
    Gone,
    /// Windows holds it until a restart; this takes it away then.
    AfterRestart(String),
}

/// The things of one drill. Dropped before [`Owned::end`], as by a failed assertion, it takes them away too.
#[derive(Default)]
pub struct Owned {
    things: RefCell<Vec<Thing>>,
    left: RefCell<Vec<String>>,
}

impl Owned {
    /// Has `make` make a thing and owns it from then on.
    ///
    /// # Errors
    /// It is there already, that cannot be told, or `make` failed. What `make` left half-way is told as
    /// left and not touched: it may be somebody else's, made in the same moment.
    pub fn make<T>(
        &self,
        what: impl Into<String>,
        there: impl Fn() -> Result<bool, String> + 'static,
        make: impl FnOnce() -> Result<T, String>,
        away: impl Fn() -> Result<Away, String> + 'static,
    ) -> Result<T, String> {
        let what = what.into();
        self.is_free(&what, &there)?;
        match make() {
            Ok(made) => {
                self.note(what, there, away);
                Ok(made)
            }
            Err(why) => {
                match there() {
                    Ok(false) => {}
                    Ok(true) => self.stays(
                        &what,
                        &format!("it is there although making it failed: {why}"),
                    ),
                    Err(unknown) => self.stays(
                        &what,
                        &format!("whether it is there is not known: {unknown}"),
                    ),
                }
                Err(format!("{what}: {why}"))
            }
        }
    }

    /// Owns what the next step of the drill may make by itself, all of it or a part: a program that installs
    /// a service. Its name has to be free, and one that nobody else would take.
    ///
    /// # Errors
    /// It is there already, or that cannot be told.
    pub fn expect(
        &self,
        what: impl Into<String>,
        there: impl Fn() -> Result<bool, String> + 'static,
        away: impl Fn() -> Result<Away, String> + 'static,
    ) -> Result<(), String> {
        let what = what.into();
        self.is_free(&what, &there)?;
        self.note(what, there, away);
        Ok(())
    }

    fn is_free(&self, what: &str, there: &impl Fn() -> Result<bool, String>) -> Result<(), String> {
        match there() {
            Ok(false) => Ok(()),
            Ok(true) => Err(format!("{what} is there already and is not this drill's")),
            Err(why) => Err(format!("whether {what} is there is not known: {why}")),
        }
    }

    fn note(
        &self,
        what: String,
        there: impl Fn() -> Result<bool, String> + 'static,
        away: impl Fn() -> Result<Away, String> + 'static,
    ) {
        self.things.borrow_mut().push(Thing {
            what,
            there: Box::new(there),
            away: Box::new(away),
        });
    }

    fn stays(&self, what: &str, why: &str) {
        let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
        println!("\nLEFT {what}: {why}");
        self.left.borrow_mut().push(what.into());
    }

    /// Takes one thing away and looks for it: what a removal says of itself decides nothing.
    fn take(&self, thing: Thing) {
        let Thing { what, there, away } = thing;
        match there() {
            Ok(false) => return,
            Ok(true) => {}
            Err(why) => {
                return self.stays(&what, &format!("whether it is there is not known: {why}"));
            }
        }
        let done = away();
        match (there(), done) {
            (Ok(false), _) => println!("\ntaken away: {what}"),
            (Ok(true), Ok(Away::AfterRestart(how))) => println!("\nAFTER A RESTART {what}: {how}"),
            (Ok(true), Ok(Away::Gone)) => self.stays(&what, "it is still there"),
            (Ok(true), Err(why)) => self.stays(&what, &why),
            (Err(why), _) => self.stays(&what, &format!("whether it is gone is not known: {why}")),
        }
    }

    /// Takes away everything, the last made first, and tells what is left. A failure stops nothing.
    pub fn end(&self) -> Vec<String> {
        loop {
            // Not held while a thing is taken away.
            let next = self.things.borrow_mut().pop();
            match next {
                Some(thing) => self.take(thing),
                None => return self.left.borrow().clone(),
            }
        }
    }

    /// Takes away the thing `what` before the others, when the drill is through with it.
    pub fn give_up(&self, what: &str) {
        let mut things = self.things.borrow_mut();
        let at = things.iter().position(|thing| thing.what == what);
        let thing = at.map(|at| things.remove(at));
        drop(things);
        self.take(thing.unwrap_or_else(|| panic!("{what} is not this drill's")));
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        let unasked = !self.things.borrow().is_empty();
        let left = self.end();
        if unasked && !left.is_empty() && !std::thread::panicking() {
            panic!("left behind: {left:?}");
        }
    }
}

/// Windows' answer to somebody who may not: ERROR_ACCESS_DENIED.
pub const ACCESS_DENIED: i32 = 5;

/// Whether somebody may do what they just tried. Only a denial says that they may not: anything else (it is
/// not there, another program has it open, the disk is full) says nothing about their rights.
///
/// # Errors
/// It failed for another reason.
pub fn may<T>(tried: std::io::Result<T>) -> Result<bool, String> {
    match tried {
        Ok(_) => Ok(true),
        Err(why) if why.raw_os_error() == Some(ACCESS_DENIED) => Ok(false),
        Err(why) => Err(format!("this says nothing about the rights: {why}")),
    }
}
