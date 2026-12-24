//! The terminal of `ragon advise "<question>"`. A text is handed over once: while the terminal has no
//! room, its writer waits and goes on from the byte it has reached, until the question's skip or limit.
use crate::hook::Env;
use std::io::{self, Write};
use std::time::{Duration, Instant};

/// How often a terminal without room, and the skip, are looked at.
const TICK: Duration = Duration::from_millis(25);
/// At most this much is written at once. Every POSIX pipe that reports room takes 512 bytes without waiting.
const PIECE: usize = 512;

pub struct Terminal<'a, W> {
    env: &'a Env,
    out: &'a mut W,
    until: Instant,
}

impl<'a, W: Write> Terminal<'a, W> {
    /// For a question that starts now.
    pub fn new(env: &'a Env, out: &'a mut W) -> Self {
        Terminal { env, out, until: env.deadline.unwrap_or_else(|| Instant::now() + env.wait) }
    }

    /// Writes all of `text`, or says why its end is missing. The error is never `WouldBlock`, which
    /// would ask for the whole text again.
    pub fn put(&mut self, text: &str) -> io::Result<()> {
        let mut rest = text.as_bytes();
        let mut unflushed = false;
        while unflushed || !rest.is_empty() {
            // A buffered writer has taken what it still holds: only its flush is repeated.
            let step = if unflushed {
                self.out.flush().map(|()| unflushed = false)
            } else {
                match self.out.write(&rest[..rest.len().min(PIECE)]) {
                    Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                    taken => taken.map(|count| {
                        rest = &rest[count..];
                        unflushed = true;
                    }),
                }
            };
            match step {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if self.env.skip_pressed() {
                        return Err(io::Error::other("skipped by the user"));
                    }
                    if Instant::now() >= self.until {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "the terminal did not take the text in time"));
                    }
                    std::thread::sleep(TICK);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                result => result?,
            }
        }
        Ok(())
    }

    /// Ends the line of a question that gave no answer, if there is room for it now.
    pub fn end_line(mut self) {
        self.until = Instant::now();
        let _ = self.put("\n");
    }
}

/// The process's stdout. On Unix it says `WouldBlock` instead of waiting for room, so that the skip and
/// the limit also end a question whose terminal is stopped, and it has no buffer: what it took is out,
/// and a flush does not ask for room again. Windows cannot be asked for room: there a write waits.
pub struct Stdout;

#[cfg(unix)]
impl Write for Stdout {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        use std::os::fd::FromRawFd;
        let mut room = libc::pollfd { fd: libc::STDOUT_FILENO, events: libc::POLLOUT, revents: 0 };
        // SAFETY: one valid descriptor record, and no waiting. Any other result is left to the write to report.
        if unsafe { libc::poll(&mut room, 1, 0) } == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        // SAFETY: stdout stays open for the whole process, and this handle never closes it.
        let mut stdout = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(libc::STDOUT_FILENO) });
        stdout.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(not(unix))]
impl Write for Stdout {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        io::stdout().write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().flush()
    }
}
