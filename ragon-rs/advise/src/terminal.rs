//! The terminal of `ragon advise "<question>"`. One thread writes each text once and goes on from the
//! byte the terminal took. The question waits until the text is written, but never past the user's skip
//! or the time limit: a terminal that takes nothing holds up the thread, not the command.
//!
//! After the skip or the time limit no text of the answer is started; the one text that the system
//! already had may still appear, whole or cut off by the end of the process.
use crate::hook::Env;
use std::io::{self, ErrorKind, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::time::{Duration, Instant};

/// How often a terminal without room, and the skip, are looked at.
const TICK: Duration = Duration::from_millis(25);
/// How long the last text of a command without an answer may hold up its end: enough for a busy
/// machine to run the thread once.
const LAST_TEXT: Duration = Duration::from_millis(300);

/// A text, and where the thread says that it is written.
type Text = (String, SyncSender<io::Result<()>>);

pub struct Terminal<'a> {
    env: &'a Env,
    texts: Sender<Text>,
    given_up: Arc<AtomicBool>,
    until: Instant,
}

impl<'a> Terminal<'a> {
    /// For a question that starts now. `out` has no buffer, or one that its flush empties.
    pub fn new(env: &'a Env, mut out: impl Write + Send + 'static) -> Self {
        let (texts, queue) = mpsc::channel::<Text>();
        let given_up = Arc::new(AtomicBool::new(false));
        let stop = given_up.clone();
        std::thread::spawn(move || {
            for (text, written) in queue {
                let _ = written.send(write_once(&mut out, text.as_bytes(), &stop));
            }
        });
        Terminal { env, texts, given_up, until: env.deadline.unwrap_or_else(|| Instant::now() + env.wait) }
    }

    fn hand_over(&self, text: &str) -> Receiver<io::Result<()>> {
        let (written, result) = mpsc::sync_channel(1);
        // Without its thread, the terminal drops `written`, and the receiver reports that.
        let _ = self.texts.send((text.to_owned(), written));
        result
    }

    /// Why no text may be started or waited for any more: the user's skip, or `until` has passed.
    fn over(&self, until: Option<Instant>) -> Option<io::Error> {
        if self.env.skip_pressed() {
            return Some(io::Error::other("skipped by the user"));
        }
        let late = until.is_some_and(|until| Instant::now() >= until);
        late.then(|| io::Error::new(ErrorKind::TimedOut, "the terminal did not take the text in time"))
    }

    /// Writes all of `text`, or says why its end is missing. The error is never `WouldBlock`, which
    /// would ask for the whole text again. After an error nothing more is started.
    pub fn put(&self, text: &str) -> io::Result<()> {
        // Without a time limit of the user, an answer that came in time is still written.
        if let Some(error) = self.over(self.env.deadline) {
            self.given_up.store(true, Ordering::Relaxed);
            return Err(error);
        }
        let result = self.hand_over(text);
        let error = loop {
            match result.recv_timeout(TICK) {
                Ok(written) => return written,
                Err(RecvTimeoutError::Disconnected) => break io::Error::other("the terminal's writer has stopped"),
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(error) = self.over(Some(self.until)) {
                        break error;
                    }
                }
            }
        };
        self.given_up.store(true, Ordering::Relaxed);
        Err(error)
    }

    /// Writes a text that belongs to no answer, such as a line end or the reason for the failure, also
    /// after a skip. It waits only shortly for room, and is not offered again after that.
    pub fn last(self, text: &str) {
        let _ = self.hand_over(text).recv_timeout(LAST_TEXT);
        self.given_up.store(true, Ordering::Relaxed);
    }
}

/// Writes `rest`. A terminal that does not wait says `WouldBlock` while it has no room: the same bytes
/// are offered again until it takes them. Nothing is offered once the question has given up.
fn write_once(out: &mut impl Write, mut rest: &[u8], given_up: &AtomicBool) -> io::Result<()> {
    while !rest.is_empty() {
        if given_up.load(Ordering::Relaxed) {
            return Err(io::Error::other("the question has given up"));
        }
        match out.write(rest) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(count) => rest = &rest[count..],
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => std::thread::sleep(TICK),
            Err(error) => return Err(error),
        }
    }
    out.flush()
}

/// The process's stdout without the buffer of `std`, which can hold a text back and still say that it
/// took it.
#[cfg(not(windows))]
pub fn stdout() -> io::Result<std::fs::File> {
    use std::os::fd::AsFd;
    Ok(io::stdout().as_fd().try_clone_to_owned()?.into())
}

/// The process's stdout. Only `std` writes a console's text as UTF-16, and Windows has no stdout that
/// says `WouldBlock`, so the flush after each text empties the buffer.
#[cfg(windows)]
pub fn stdout() -> io::Result<io::Stdout> {
    Ok(io::stdout())
}
