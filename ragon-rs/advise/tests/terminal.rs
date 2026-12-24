//! The terminal of a by-hand question gets every byte once, also when it has no room for a while or
//! takes a part of a character (tracker #1810). A pipe without room and a buffered writer stand in for it.
use ragon_advise::{Env, terminal::Terminal};
use std::io::{self, ErrorKind, LineWriter, Write};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(20);

fn env(home: &std::path::Path, wait: Duration) -> Env {
    let mut env = Env::new(home);
    env.wait = wait;
    env
}

/// Takes `piece` bytes at a time and has no room at every other call, for a write as for a flush.
#[derive(Default)]
struct Narrow {
    piece: usize,
    got: Vec<u8>,
    held: Vec<u8>,
    calls: usize,
}

impl Narrow {
    fn room(&mut self) -> io::Result<()> {
        self.calls += 1;
        if self.calls % 2 == 1 { Err(ErrorKind::WouldBlock.into()) } else { Ok(()) }
    }
}

impl Write for Narrow {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.room()?;
        let count = data.len().min(self.piece);
        self.held.extend_from_slice(&data[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.room()?;
        self.got.append(&mut self.held);
        Ok(())
    }
}

#[test]
fn a_terminal_that_takes_a_part_of_a_character_gets_the_rest_of_it() {
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path(), LONG);
    for piece in [1, 2, 3, 5] {
        let mut out = Narrow { piece, ..Narrow::default() };
        let mut terminal = Terminal::new(&env, &mut out);
        terminal.put("aé€").unwrap();
        terminal.put("😀b\n").unwrap();
        assert_eq!(String::from_utf8(out.got).unwrap(), "aé€😀b\n", "{piece} bytes at a time");
    }
}

#[test]
fn a_terminal_that_takes_nothing_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path(), LONG);
    let mut out = Narrow::default();
    assert_eq!(Terminal::new(&env, &mut out).put("a").unwrap_err().kind(), ErrorKind::WriteZero);
}

#[cfg(unix)]
mod pipe {
    use super::*;
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd};

    /// A pipe whose writing end does not wait, filled up. It is buffered as the process's stdout is.
    fn full() -> (File, LineWriter<File>, usize) {
        let mut ends = [0; 2];
        // SAFETY: `ends` has room for the two descriptors, and each gets one owner.
        let (read, mut write) = unsafe {
            assert_eq!(libc::pipe(ends.as_mut_ptr()), 0);
            (File::from_raw_fd(ends[0]), File::from_raw_fd(ends[1]))
        };
        // SAFETY: a flag of a descriptor that is open here.
        assert_eq!(unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) }, 0);
        let mut filled = 0;
        for piece in [4096, 1] {
            while let Ok(count) = write.write(&vec![b'X'; piece]) {
                filled += count;
            }
        }
        (read, LineWriter::new(write), filled)
    }

    fn after(mut read: File, filled: usize) -> String {
        let mut bytes = Vec::new();
        read.read_to_end(&mut bytes).unwrap();
        assert!(bytes[..filled].iter().all(|&byte| byte == b'X'));
        String::from_utf8(bytes.split_off(filled)).unwrap()
    }

    #[test]
    fn a_full_pipe_that_empties_after_a_while_gets_every_word_once() {
        let home = tempfile::tempdir().unwrap();
        let env = env(home.path(), LONG);
        let (read, mut out, filled) = full();
        let reader = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            after(read, filled)
        });
        let long = format!("a{}", "é".repeat(3000));
        let mut terminal = Terminal::new(&env, &mut out);
        for text in ["first", " second", &long, "\n"] {
            terminal.put(text).unwrap();
        }
        drop(out);
        assert_eq!(reader.join().unwrap(), format!("first second{long}\n"));
    }

    #[test]
    fn a_pipe_that_stays_full_ends_with_the_time_limit() {
        let home = tempfile::tempdir().unwrap();
        let env = env(home.path(), Duration::from_millis(300));
        let (_read, mut out, _) = full();
        let start = Instant::now();
        let error = Terminal::new(&env, &mut out).put("first").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!((Duration::from_millis(300)..LONG / 4).contains(&start.elapsed()), "{:?}", start.elapsed());
    }

    #[test]
    fn a_skip_ends_the_wait_for_a_full_pipe() {
        let home = tempfile::tempdir().unwrap();
        let env = env(home.path(), LONG);
        let (_read, mut out, _) = full();
        let skip = env.skip_file.clone();
        let user = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            std::fs::write(skip, "").unwrap();
        });
        let start = Instant::now();
        let error = Terminal::new(&env, &mut out).put("first").unwrap_err();
        user.join().unwrap();
        assert_eq!(error.to_string(), "skipped by the user");
        assert!(start.elapsed() < LONG / 4, "{:?}", start.elapsed());
    }

    #[test]
    fn a_closed_pipe_is_an_error_at_once() {
        let home = tempfile::tempdir().unwrap();
        let env = env(home.path(), LONG);
        let (read, mut out, _) = full();
        drop(read);
        assert_eq!(Terminal::new(&env, &mut out).put("first").unwrap_err().kind(), ErrorKind::BrokenPipe);
    }
}
