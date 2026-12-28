//! Lines for whoever reads a standard stream. It may read slowly or never, and that holds nobody here: a
//! thread of its own writes, and what does not fit is dropped.

use std::io::Write;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How long the last lines may take.
const LAST_TOLD: Duration = Duration::from_millis(250);

pub(crate) struct Teller {
    lines: Sender<Box<str>>,
    held: Arc<Held>,
    max_bytes: usize,
}

/// The bytes of the lines that are not written yet, the one that is being written among them.
#[derive(Default)]
struct Held {
    bytes: Mutex<usize>,
    written: Condvar,
}

impl Held {
    fn bytes(&self) -> MutexGuard<'_, usize> {
        self.bytes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Teller {
    pub(crate) fn new(mut to: impl Write + Send + 'static, max_bytes: usize) -> Teller {
        let (lines, told) = channel::<Box<str>>();
        let held = Arc::<Held>::default();
        let writer = held.clone();
        std::thread::spawn(move || {
            for line in told {
                // The reader may be gone, and then nobody misses the line.
                let _ = writeln!(to, "{line}");
                let bytes = line.len();
                drop(line);
                *writer.bytes() -= bytes;
                writer.written.notify_all();
            }
        });
        Teller {
            lines,
            held,
            max_bytes,
        }
    }

    pub(crate) fn tell(&self, line: String) {
        let mut held = self.held.bytes();
        if *held + line.len() <= self.max_bytes {
            *held += line.len();
            // Boxed, it takes no more memory than was counted.
            let _ = self.lines.send(line.into_boxed_str());
        }
    }

    /// Gives the lines that still wait a moment to be written.
    pub(crate) fn finish(&self) {
        let held = self.held.bytes();
        let _ = self
            .held
            .written
            .wait_timeout_while(held, LAST_TOLD, |bytes| *bytes > 0);
    }
}
