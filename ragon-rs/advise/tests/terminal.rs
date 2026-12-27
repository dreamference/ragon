//! The terminal of a by-hand question gets every byte once, also when it has no room for a while or
//! takes a part of a character (tracker #1810), and a text that fits is written without a question about
//! room (tracker #1829). A pipe stands in for it, as blocking and as nonblocking stdout.
use ragon_advise::{Env, terminal::Terminal};
use std::io::{self, ErrorKind, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(20);

fn env(home: &std::path::Path, wait: Duration) -> Env {
    let mut env = Env::new(home);
    env.wait = wait;
    env
}

/// Takes `piece` bytes at a time, and at the calls between them has no room or is interrupted.
#[derive(Clone, Default)]
struct Narrow {
    piece: usize,
    got: Arc<Mutex<Vec<u8>>>,
    calls: usize,
}

impl Write for Narrow {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.calls += 1;
        match self.calls % 3 {
            1 => Err(ErrorKind::WouldBlock.into()),
            2 => Err(ErrorKind::Interrupted.into()),
            _ => self.got.lock().unwrap().write(&data[..data.len().min(self.piece)]),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_terminal_that_takes_a_part_of_a_character_gets_the_rest_of_it() {
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path(), LONG);
    for piece in [1, 2, 3, 5] {
        let out = Narrow { piece, ..Narrow::default() };
        let terminal = Terminal::new(&env, out.clone());
        terminal.put("aé€").unwrap();
        terminal.put("😀b\n").unwrap();
        let got = out.got.lock().unwrap().clone();
        assert_eq!(String::from_utf8(got).unwrap(), "aé€😀b\n", "{piece} bytes at a time");
    }
}

#[test]
fn a_terminal_that_takes_nothing_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path(), LONG);
    assert_eq!(Terminal::new(&env, Narrow::default()).put("a").unwrap_err().kind(), ErrorKind::WriteZero);
}

#[test]
fn a_flush_that_fails_is_an_error() {
    struct Lost;
    impl Write for Lost {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(ErrorKind::BrokenPipe.into())
        }
    }
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path(), LONG);
    assert_eq!(Terminal::new(&env, Lost).put("a").unwrap_err().kind(), ErrorKind::BrokenPipe);
}

/// At its first call takes one byte, or none and is interrupted, but only once the test lets it go on.
struct Stuck {
    first: io::Result<usize>,
    go_on: std::sync::mpsc::Receiver<()>,
    calls: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl Write for Stuck {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.calls.lock().unwrap().push(data.to_vec());
        let _ = self.go_on.recv();
        std::mem::replace(&mut self.first, Ok(data.len()))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn after_a_skip_the_rest_of_a_text_is_not_offered_again() {
    for first in [Ok(1), Err(ErrorKind::Interrupted.into())] {
        let home = tempfile::tempdir().unwrap();
        let env = env(home.path(), LONG);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (go_on, wait) = std::sync::mpsc::channel();
        let terminal = Terminal::new(&env, Stuck { first, go_on: wait, calls: calls.clone() });
        std::thread::scope(|scope| {
            let put = scope.spawn(|| terminal.put("first"));
            while calls.lock().unwrap().is_empty() {
                std::thread::sleep(Duration::from_millis(1));
            }
            std::fs::write(&env.skip_file, "").unwrap();
            assert_eq!(put.join().unwrap().unwrap_err().to_string(), "skipped by the user");
        });
        drop(go_on);
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(*calls.lock().unwrap(), [b"first"]);
    }
}

#[test]
fn a_text_that_comes_after_the_skip_or_the_time_limit_is_not_started() {
    let home = tempfile::tempdir().unwrap();
    let mut limited = env(home.path(), LONG);
    limited.set_time_limit(&"features.advisor_time_limit = true".parse().unwrap(), Instant::now() - LONG);
    // It would take the text at its first call.
    let out = Narrow { piece: 9, calls: 2, ..Narrow::default() };
    assert_eq!(Terminal::new(&limited, out.clone()).put("late").unwrap_err().kind(), ErrorKind::TimedOut);
    let env = env(home.path(), LONG);
    std::fs::write(&env.skip_file, "").unwrap();
    assert_eq!(Terminal::new(&env, out.clone()).put("late").unwrap_err().to_string(), "skipped by the user");
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(*out.got.lock().unwrap(), b"");
}

/// Takes each text whole, after it did `before` with the number of the call.
struct Before<F>(F, Arc<Mutex<Vec<u8>>>, usize);

impl<F: FnMut(usize)> Write for Before<F> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.2 += 1;
        (self.0)(self.2);
        self.1.lock().unwrap().write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_write_that_ends_after_the_skip_is_an_error_and_one_that_ended_before_counts() {
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path(), LONG);
    let skip = env.skip_file.clone();
    let got = Arc::new(Mutex::new(Vec::new()));
    let press = move |call| if call == 2 { std::fs::write(&skip, "").unwrap() };
    let terminal = Terminal::new(&env, Before(press, got.clone(), 0));
    terminal.put("first").unwrap();
    assert_eq!(terminal.put(" second").unwrap_err().to_string(), "skipped by the user");
    assert_eq!(*got.lock().unwrap(), b"first second");
    // The skip also comes before what the system says about the write.
    let skip = env.skip_file.clone();
    std::fs::remove_file(&skip).unwrap();
    struct Lost(std::path::PathBuf);
    impl Write for Lost {
        fn write(&mut self, _data: &[u8]) -> io::Result<usize> {
            std::fs::write(&self.0, "").unwrap();
            Err(ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    assert_eq!(Terminal::new(&env, Lost(skip)).put("a").unwrap_err().to_string(), "skipped by the user");
}

#[test]
fn a_write_that_ends_after_the_time_limit_of_the_user_is_an_error() {
    for limited in [true, false] {
        let home = tempfile::tempdir().unwrap();
        // Later than the start of the write, and before the first look at the clock during it.
        let end = Instant::now() + Duration::from_millis(5);
        let mut env = env(home.path(), LONG);
        env.wait = Duration::from_millis(5);
        env.set_time_limit(&format!("features.advisor_time_limit = {limited}").parse().unwrap(), end - env.wait);
        let late = move |_| while Instant::now() < end + Duration::from_millis(1) { std::hint::spin_loop() };
        let result = Terminal::new(&env, Before(late, Arc::default(), 0)).put("whole");
        // Without that limit, `wait` only ends the wait for room: an answer that is written counts.
        assert_eq!(result.err().map(|error| error.kind()), limited.then_some(ErrorKind::TimedOut));
    }
}

#[test]
fn the_line_is_open_only_behind_a_text_that_was_written_whole() {
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path(), LONG);
    let skip = env.skip_file.clone();
    let press = move |call| if call == 2 { std::fs::write(&skip, "").unwrap() };
    let got = Arc::new(Mutex::new(Vec::new()));
    let terminal = Terminal::new(&env, Before(press, got.clone(), 0));
    assert!(!terminal.line_is_open());
    terminal.put("first").unwrap();
    assert!(terminal.line_is_open());
    // Written, although too late; the next one is not started.
    assert!(terminal.put(" second").is_err());
    assert!(terminal.put(" third").is_err());
    assert!(terminal.line_is_open());
    terminal.last("\n");
    assert_eq!(*got.lock().unwrap(), b"first second\n");
    std::fs::remove_file(&env.skip_file).unwrap();
    let terminal = Terminal::new(&env, Narrow::default());
    assert!(terminal.put("cut").is_err());
    assert!(!terminal.line_is_open());
}

#[cfg(unix)]
mod pipe {
    use super::*;
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::{AsFd, FromRawFd};

    /// A pipe filled up, whose writing end waits for room or says `WouldBlock`.
    fn full(waits: bool) -> (File, File, usize) {
        let mut ends = [0; 2];
        // SAFETY: `ends` has room for the two descriptors, and each gets one owner.
        let (read, mut write) = unsafe {
            assert_eq!(libc::pipe(ends.as_mut_ptr()), 0);
            (File::from_raw_fd(ends[0]), File::from_raw_fd(ends[1]))
        };
        // SAFETY: a flag of a descriptor that is open here.
        let set = |flags: libc::c_int| assert_eq!(unsafe { libc::fcntl(ends[1], libc::F_SETFL, flags) }, 0);
        set(libc::O_NONBLOCK);
        let mut filled = 0;
        for piece in [4096, 1] {
            while let Ok(count) = write.write(&vec![b'X'; piece]) {
                filled += count;
            }
        }
        if waits {
            set(0);
        }
        (read, write, filled)
    }

    /// Everything behind the filling, once the writing end is closed.
    fn after(mut read: File, filled: usize) -> String {
        let mut bytes = Vec::new();
        read.read_to_end(&mut bytes).unwrap();
        assert!(bytes[..filled].iter().all(|&byte| byte == b'X'));
        String::from_utf8(bytes.split_off(filled)).unwrap()
    }

    #[test]
    fn a_text_that_fits_is_written_although_nobody_reads() {
        for waits in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let env = env(home.path(), LONG);
            let (mut read, out, filled) = full(waits);
            // All but the last 24 bytes stay unread: less room than poll asks for.
            read.read_exact(&mut vec![0; filled]).unwrap();
            let mut held = File::from(out.as_fd().try_clone_to_owned().unwrap());
            held.write_all(&vec![b'X'; filled - 24]).unwrap();
            drop(held);
            let terminal = Terminal::new(&env, out);
            for text in ["first", " second", " and third", "!\n"] {
                terminal.put(text).unwrap();
            }
            drop(terminal);
            assert_eq!(after(read, filled - 24), "first second and third!\n");
        }
    }

    #[test]
    fn a_full_pipe_that_empties_after_a_while_gets_every_word_once() {
        for waits in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let env = env(home.path(), LONG);
            let (read, out, filled) = full(waits);
            let reader = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                after(read, filled)
            });
            let long = format!("a{}", "é".repeat(100_000));
            let terminal = Terminal::new(&env, out);
            for text in ["first", " second", &long, "\n"] {
                terminal.put(text).unwrap();
            }
            drop(terminal);
            assert_eq!(reader.join().unwrap(), format!("first second{long}\n"));
        }
    }

    #[test]
    fn a_pipe_that_stays_full_ends_with_the_time_limit() {
        for waits in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let env = env(home.path(), Duration::from_millis(300));
            let (_read, out, _) = full(waits);
            let start = Instant::now();
            let error = Terminal::new(&env, out).put("first").unwrap_err();
            assert_eq!(error.kind(), ErrorKind::TimedOut);
            assert!((Duration::from_millis(300)..LONG / 4).contains(&start.elapsed()), "{:?}", start.elapsed());
        }
    }

    #[test]
    fn a_pipe_that_empties_after_the_failure_was_reported_gets_nothing_more() {
        let home = tempfile::tempdir().unwrap();
        let env = env(home.path(), Duration::ZERO);
        let (read, out, filled) = full(false);
        let terminal = Terminal::new(&env, out);
        assert_eq!(terminal.put("first").unwrap_err().kind(), ErrorKind::TimedOut);
        drop(terminal);
        // Several looks of the writer at the full pipe.
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(after(read, filled), "");
    }

    #[test]
    fn a_skip_ends_the_wait_for_a_full_pipe() {
        for waits in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let env = env(home.path(), LONG);
            let (_read, out, _) = full(waits);
            let skip = env.skip_file.clone();
            let user = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                std::fs::write(skip, "").unwrap();
            });
            let start = Instant::now();
            let error = Terminal::new(&env, out).put("first").unwrap_err();
            user.join().unwrap();
            assert_eq!(error.to_string(), "skipped by the user");
            assert!(start.elapsed() < LONG / 4, "{:?}", start.elapsed());
        }
    }

    #[test]
    fn a_second_text_is_not_started_after_a_skip_although_the_pipe_empties_at_once() {
        for waits in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let env = env(home.path(), LONG);
            let (read, out, filled) = full(waits);
            let terminal = Terminal::new(&env, out);
            std::thread::scope(|scope| {
                let put = scope.spawn(|| terminal.put("first"));
                std::thread::sleep(Duration::from_millis(100));
                std::fs::write(&env.skip_file, "").unwrap();
                assert_eq!(put.join().unwrap().unwrap_err().to_string(), "skipped by the user");
            });
            // The command removes the file of a skip that it has taken.
            std::fs::remove_file(&env.skip_file).unwrap();
            let reader = std::thread::spawn(move || after(read, filled));
            assert!(terminal.put(" second").is_err());
            drop(terminal);
            // A write that waits in the system cannot be taken back: the one text still arrives.
            assert_eq!(reader.join().unwrap(), if waits { "first" } else { "" });
        }
    }

    #[test]
    fn the_last_text_is_written_after_a_skip_and_waits_only_shortly_for_room() {
        for waits in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let env = env(home.path(), LONG);
            std::fs::write(&env.skip_file, "").unwrap();
            let out = Narrow { piece: 1, ..Narrow::default() };
            Terminal::new(&env, out.clone()).last("\n");
            assert_eq!(*out.got.lock().unwrap(), b"\n");

            let (read, out, filled) = full(waits);
            let start = Instant::now();
            Terminal::new(&env, out).last("\n");
            assert!(start.elapsed() < LONG / 4, "{:?}", start.elapsed());
            if !waits {
                std::thread::sleep(Duration::from_millis(250));
                assert_eq!(after(read, filled), "");
            }
        }
    }

    #[test]
    fn a_full_pipe_that_is_closed_is_an_error_at_once() {
        for waits in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let env = env(home.path(), LONG);
            let (read, out, _) = full(waits);
            let reader = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(read);
            });
            let start = Instant::now();
            assert_eq!(Terminal::new(&env, out).put("first").unwrap_err().kind(), ErrorKind::BrokenPipe);
            reader.join().unwrap();
            assert!(start.elapsed() < LONG / 4, "{:?}", start.elapsed());
        }
    }
}
