use super::*;

/// A boundary that is a list: each entry is what one look at it finds, the last one stays.
struct Fake {
    looks: Vec<io::Result<Vec<String>>>,
    /// The program itself has ended.
    ended: bool,
    asked: Vec<bool>,
    refused: bool,
    /// This system has no request to end.
    no_request: bool,
}

impl Fake {
    fn new(looks: Vec<io::Result<Vec<String>>>) -> Self {
        Self { looks, ended: true, asked: Vec::new(), refused: false, no_request: false }
    }
}

impl Boundary for Fake {
    const EMPTY: Outcome = Outcome::Ended;

    fn signal(&mut self, hard: bool) -> io::Result<bool> {
        if !hard && self.no_request {
            return Ok(false);
        }
        self.asked.push(hard);
        if self.refused { Err(io::Error::other("Operation not permitted")) } else { Ok(true) }
    }
    fn ended(&mut self) -> Option<i32> {
        self.ended.then_some(0)
    }
    fn left(&mut self) -> io::Result<Vec<String>> {
        if self.looks.len() > 1 {
            return self.looks.remove(0);
        }
        match &self.looks[0] {
            Ok(left) => Ok(left.clone()),
            Err(err) => Err(io::Error::other(err.to_string())),
        }
    }
}

fn unread() -> io::Result<Vec<String>> {
    Err(io::Error::other("no list"))
}

fn stopped(fake: &mut Fake) -> Result<Outcome, String> {
    stop(fake, Duration::from_millis(60))
}

#[test]
fn what_ends_when_it_is_asked_to_is_not_killed() {
    let mut fake = Fake::new(vec![Ok(vec!["process 11".into()]), Ok(Vec::new())]);
    assert_eq!(stopped(&mut fake), Ok(Outcome::Ended));
    assert_eq!(fake.asked, [false]);
    // Windows has no such request, and does not wait for an answer to it.
    let mut fake = Fake { no_request: true, ..Fake::new(vec![Ok(Vec::new())]) };
    assert_eq!(stopped(&mut fake), Ok(Outcome::Ended));
    assert_eq!(fake.asked, [true]);
}

/// Another account's, or one that cannot end.
#[test]
fn what_still_runs_is_named() {
    let mut fake = Fake { refused: true, ..Fake::new(vec![Ok(vec!["process 11 of another account".into()])]) };
    assert_eq!(stopped(&mut fake), Ok(Outcome::Left("process 11 of another account (Operation not permitted)".into())));
    assert!(fake.asked.contains(&true));
}

#[test]
fn a_list_that_cannot_be_read_is_not_an_empty_one() {
    assert_eq!(stopped(&mut Fake::new(vec![unread()])), Ok(Outcome::Unknown("no list".into())));
    // Read again it may be complete.
    assert_eq!(stopped(&mut Fake::new(vec![unread(), Ok(Vec::new())])), Ok(Outcome::Ended));
}

#[test]
fn a_program_that_still_runs_is_never_called_ended() {
    for look in [unread(), Ok(Vec::new()), Ok(vec!["process 10".into()])] {
        let mut fake = Fake { ended: false, ..Fake::new(vec![look]) };
        assert_eq!(stopped(&mut fake), Err("it did not end in time".into()));
    }
}

fn job() -> (tempfile::TempDir, impl Fn() -> Files) {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_path_buf();
    (dir, move || Files::new(folder.clone(), "j"))
}

/// A cancel makes the lock files too: they do not say that a runner was there.
#[test]
fn a_job_without_a_runner_stays_unproven_when_it_is_cancelled_again() {
    let (_dir, files) = job();
    for _ in 0..2 {
        assert_eq!(end(files()).ok().unwrap().outcome, Outcome::Unproven);
    }
}

/// A runner that ends without an answer: whether it stopped anything is not known.
#[test]
fn a_runner_that_ends_without_an_answer_leaves_it_unknown() {
    let (_dir, files) = job();
    let mut run = files().open("run").unwrap();
    run.lock().unwrap();
    run.write_all(b"1").unwrap();
    let asked = files();
    let runner = std::thread::spawn(move || {
        while !asked.path("stop").exists() {
            std::thread::sleep(LOOK);
        }
        asked.remove("stop");
        drop(run);
    });
    let outcome = end(files()).ok().unwrap().outcome;
    runner.join().unwrap();
    assert!(matches!(outcome, Outcome::Unknown(_)), "{outcome:?}");
}

#[test]
#[ignore = "bug #5131: cancellation checks the answer after a known runner has already ended"]
fn a_known_runner_that_ends_during_cancel_reports_gone() {
    let (_dir, files) = job();
    let mut run = files().open("run").unwrap();
    run.lock().unwrap();
    run.write_all(b"1").unwrap();
    let asked = files();
    let runner = std::thread::spawn(move || {
        while !asked.path("stop").exists() {
            std::thread::sleep(LOOK);
        }
        drop(run);
    });
    let outcome = end(files()).ok().unwrap().outcome;
    runner.join().unwrap();
    assert_eq!(outcome, Outcome::Gone);
}

/// The runner says that the program still runs: that is the answer, not an ended job.
#[test]
fn a_runner_that_could_not_stop_the_job_is_believed() {
    let (_dir, files) = job();
    let run = files().open("run").unwrap();
    run.lock().unwrap();
    let asked = files();
    let runner = std::thread::spawn(move || {
        while !asked.path("stop").exists() {
            std::thread::sleep(LOOK);
        }
        asked.write("stopped", &serde_json::to_vec(&Err::<Outcome, _>("it did not end in time")).unwrap()).unwrap();
        run
    });
    let why = end(files()).err().unwrap();
    let _run = runner.join().unwrap();
    assert!(why.contains("still runs") && why.contains("it did not end in time"), "{why}");
}

#[test]
fn an_unreadable_reply_from_a_live_runner_refuses_cancel() {
    let (_dir, files) = job();
    let run = files().open("run").unwrap();
    let work = files().open("work").unwrap();
    run.lock().unwrap();
    work.lock().unwrap();
    files().write("stopped", b"{").unwrap();
    let why = end(files()).err().expect("an unreadable reply cannot confirm exit");
    assert!(why.contains("may still run"), "{why}");
}

#[cfg(unix)]
#[test]
fn a_group_lookup_only_ignores_a_process_that_disappeared() {
    let members = |error| unix::members_of(vec![1, 2, 3], 8, |pid| match pid {
        1 => Ok(8),
        2 => Ok(9),
        _ => Err(io::Error::from_raw_os_error(error)),
    });
    assert_eq!(members(libc::ESRCH).unwrap(), [1]);
    assert_eq!(members(libc::EPERM).unwrap_err().raw_os_error(), Some(libc::EPERM));
}

#[test]
fn an_unreadable_reply_after_exit_preserves_what_is_known() {
    let (_dir, files) = job();
    files().open("run").unwrap().write_all(b"1").unwrap();
    files().write("stopped", b"{").unwrap();
    let outcome = end(files()).ok().unwrap().outcome;
    assert!(matches!(outcome, Outcome::Unknown(_)), "{outcome:?}");
}
