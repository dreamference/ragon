//! The terminal of `ragon advise "<question>"`. One thread writes each text once and goes on from the
//! byte the terminal took. The question waits until the text is written, but never past the user's skip
//! or the time limit: a terminal that takes nothing holds up the thread, not the command.
use crate::hook::Env;
use std::io::{self, ErrorKind, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::time::{Duration, Instant};

/// How often a terminal without room, and the skip, are looked at.
const TICK: Duration = Duration::from_millis(25);
/// How long the line end of a question without an answer may hold up the end of the command.
const LINE_END: Duration = Duration::from_millis(200);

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

    /// Writes all of `text`, or says why its end is missing. The error is never `WouldBlock`, which
    /// would ask for the whole text again.
    pub fn put(&self, text: &str) -> io::Result<()> {
        let result = self.hand_over(text);
        let error = loop {
            match result.recv_timeout(TICK) {
                Ok(written) => return written,
                Err(RecvTimeoutError::Disconnected) => break io::Error::other("the terminal's writer has stopped"),
                Err(RecvTimeoutError::Timeout) if self.env.skip_pressed() => break io::Error::other("skipped by the user"),
                Err(RecvTimeoutError::Timeout) if Instant::now() >= self.until => {
                    break io::Error::new(ErrorKind::TimedOut, "the terminal did not take the text in time");
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        };
        self.given_up.store(true, Ordering::Relaxed);
        Err(error)
    }

    /// Ends the line of a question that gave no answer, if the terminal takes it at once.
    pub fn end_line(self) {
        let _ = self.hand_over("\n").recv_timeout(LINE_END);
    }
}

/// Writes `rest`. A terminal that does not wait says `WouldBlock` while it has no room: the same bytes
/// are offered again until it takes them or the question has given up.
fn write_once(out: &mut impl Write, mut rest: &[u8], given_up: &AtomicBool) -> io::Result<()> {
    while !rest.is_empty() {
        match out.write(rest) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(count) => rest = &rest[count..],
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock && !given_up.load(Ordering::Relaxed) => std::thread::sleep(TICK),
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
