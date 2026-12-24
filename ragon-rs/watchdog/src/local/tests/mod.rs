use super::*;
use std::thread;

#[test]
fn a_disk_is_full_below_fifteen_gibibytes_or_a_twentieth_of_a_small_one() {
    assert!(is_full(1000 * GIB, 15 * GIB - 1));
    assert!(!is_full(1000 * GIB, 15 * GIB));
    assert!(is_full(100, 4));
    assert!(!is_full(100, 5));
}

#[test]
fn a_model_is_wedged_only_while_work_waits_and_no_token_comes() {
    let said = |tokens: u32, running: u32, queued: u32| {
        format!(
            "# HELP x\nragon:generation_tokens_total{{a=\"1\"}} {tokens}\n\
             ragon:num_running_reqs {running}\nragon:num_queue_reqs {queued}\n"
        )
    };
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut model = Model::default();
    assert_eq!(model.note(&said(5, 1, 0), at(0)), Readiness::Passing);
    assert_eq!(model.note(&said(5, 1, 0), at(59)), Readiness::Passing);
    assert_eq!(model.note(&said(5, 0, 1), at(60)), Readiness::Failed);
    assert_eq!(model.note(&said(6, 0, 1), at(61)), Readiness::Passing);
    // Idle is well, however long it lasts, and the time before the next request does not count.
    assert_eq!(model.note(&said(6, 0, 0), at(500)), Readiness::Passing);
    assert_eq!(model.note(&said(6, 1, 0), at(505)), Readiness::Passing);
    assert_eq!(
        model.note("ragon:num_running_reqs 1\n", at(900)),
        Readiness::Unknown
    );
}

#[test]
fn a_system_service_gets_one_try_after_a_wait_and_another_after_ten_good_minutes() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut tries = Tries::default();
    tries.note(Unit::Dead, at(0));
    assert_eq!(tries.turn(at(14)), Turn::Later);
    assert_eq!(tries.turn(at(15)), Turn::Free);
    tries.tried = true;
    tries.note(Unit::Passing, at(20));
    tries.note(Unit::Dead, at(619));
    assert_eq!(tries.turn(at(700)), Turn::Spent);
    tries.note(Unit::Passing, at(700));
    tries.note(Unit::Passing, at(1300));
    tries.note(Unit::Dead, at(1301));
    assert_eq!(tries.turn(at(1316)), Turn::Free);
}

#[cfg(unix)]
#[test]
fn a_child_has_a_deadline_and_a_bounded_answer() {
    let shell = |script: &str, limit| {
        let line = ["/bin/sh", "-c", script].map(str::to_owned);
        child::run(&line, Duration::from_millis(limit))
    };
    assert_eq!(
        shell("echo yes; exit 3", 5000),
        Some((3, "yes\n".to_owned()))
    );
    assert_eq!(shell("kill -9 $$", 5000), None);
    assert_eq!(shell("head -c 70000 /dev/zero", 5000), None);
    let start = Instant::now();
    // A program left behind holds the pipe, and one that never ends holds everything.
    assert_eq!(
        shell("sleep 20 & echo yes", 5000),
        Some((0, "yes\n".to_owned()))
    );
    assert_eq!(shell("sleep 20; echo late", 200), None);
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_silent_port_is_told_from_a_closed_one_and_from_any_answer() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let ask = |port| {
        child::get(
            port,
            "/healthz",
            1,
            Duration::from_millis(if cfg!(windows) { 3000 } else { 300 }),
        )
    };
    // Never accepted, as from a process that stands still.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    assert_eq!(ask(silent.local_addr().unwrap().port()), Answer::Silent);
    let closed = silent.local_addr().unwrap().port();
    drop(silent);
    assert_eq!(ask(closed), Answer::Closed);
    for answer in ["HTTP/1.1 500 Internal Server Error\r\n\r\n", ""] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 1024]);
            let _ = stream.write_all(answer.as_bytes());
        });
        assert!(matches!(ask(port), Answer::Said(_)), "{answer:?}");
        server.join().unwrap();
    }
}

#[test]
fn a_web_server_hangs_only_after_a_minute_of_silence_without_an_answer() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut web = Web::default();
    assert_eq!(web.note(Some(&Answer::Silent), at(0)), Unit::Starting);
    assert_eq!(web.note(Some(&Answer::Silent), at(59)), Unit::Starting);
    assert_eq!(web.note(Some(&Answer::Silent), at(60)), Unit::Hung);
    assert_eq!(web.note(Some(&Answer::Said(vec![])), at(61)), Unit::Passing);
    for proves_nothing in [None, Some(&Answer::Closed)] {
        assert_eq!(web.note(Some(&Answer::Silent), at(100)), Unit::Starting);
        assert_eq!(web.note(proves_nothing, at(161)), Unit::Unknown);
    }
}
