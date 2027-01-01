use super::*;
use ragon_advise::stub::{Mode, Stub};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

#[derive(Clone, Copy)]
enum Case {
    Complete,
    CancelLate,
    CancelSilent,
    Timeout,
    Break,
    WrongForm,
}

fn request(socket: &mut TcpStream) -> Vec<u8> {
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    let mut length = 0;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    body
}

/// Waits for the next request of `client`, for as long as that is there: before the first one it runs
/// git, whose first start on a machine can take many seconds (tracker #4069).
fn accept(listener: &TcpListener, client: &Weak<()>) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    loop {
        // Looked at first: what the client sent before it ended is still accepted.
        let ended = client.strong_count() == 0;
        match listener.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                return socket;
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock && !ended =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("missing advisor request: {e}"),
        }
    }
}

fn pair(listener: TcpListener, case: Case, first_word: Receiver<()>, client: Weak<()>) {
    let mut probe = accept(&listener, &client);
    request(&mut probe);
    let models = r#"{"data":[{"id":"fixture","state":"ready"}]}"#;
    write!(
        probe,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{models}",
        models.len()
    )
    .unwrap();
    drop(probe);
    let mut socket = accept(&listener, &client);
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let body: Value = serde_json::from_slice(&request(&mut socket)).unwrap();
    assert_eq!(body["stream"], true);
    socket
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        )
        .unwrap();
    fn send(socket: &mut TcpStream, word: &str) {
        let data = json!({"choices":[{"delta":{"content": word}}]});
        write!(socket, "data: {data}\r\n\r\n").unwrap();
        socket.flush().unwrap();
    }
    if matches!(case, Case::Complete) {
        send(&mut socket, "\r\n ");
        send(&mut socket, "\n\t first");
    } else {
        send(&mut socket, "first");
    }
    first_word
        .recv_timeout(Duration::from_secs(3))
        .expect("terminal flush must precede the rest of the answer");
    match case {
        Case::Complete => {
            send(
                &mut socket,
                " word\n{\"verdict\":\"accept\",\"findings\":[],\"next_step\":\"\"}",
            );
            socket.write_all(b"data: [DONE]\n\n").unwrap();
        }
        Case::CancelLate | Case::CancelSilent | Case::Timeout => {
            if matches!(case, Case::CancelLate) {
                // A late frame races the skip; the terminal must suppress it.
                let _ = socket
                    .write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"late\"}}]}\n\n");
            }
            let mut byte = [0];
            match socket.read(&mut byte) {
                Ok(0) => {}
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                other => panic!("the pair never received the stop: {other:?}"),
            }
        }
        Case::Break => {} // EOF before the completion marker.
        Case::WrongForm => {
            send(&mut socket, "\n{}");
            socket.write_all(b"data: [DONE]\n\n").unwrap();
            let mut socket = accept(&listener, &client);
            request(&mut socket);
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").unwrap();
            send(&mut socket, "second\n{\"verdict\":\"accept\",\"findings\":[],\"next_step\":\"\"}");
            socket.write_all(b"data: [DONE]\n\n").unwrap();
        }
    }
}

/// What the terminal shows. The question's writer owns the terminal, so the test keeps a second handle.
#[derive(Clone, Default)]
struct Screen(Arc<Mutex<Vec<u8>>>);

impl Screen {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

impl Write for Screen {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(data)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Terminal {
    screen: Screen,
    flushed: Option<Sender<()>>,
    skip: Option<std::path::PathBuf>,
}

impl Write for Terminal {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.screen.write(data)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(signal) = self.flushed.take() {
            assert_eq!(self.screen.text(), "first");
            if let Some(skip) = &self.skip {
                std::fs::write(skip, [])?;
            }
            signal.send(()).unwrap();
        }
        Ok(())
    }
}

fn settings(enabled: bool) {
    let path = std::path::PathBuf::from(std::env::var_os("RAGON_TEST_CONFIG_FILE").unwrap());
    // The test-home macro runs each case in a fresh process.
    std::env::set_current_dir(std::env::var_os("HOME").unwrap()).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("[features]\nadvisor_stream = {enabled}\n")).unwrap();
}

fn streamed(case: Case) -> (String, Result<(), String>) {
    settings(true);
    let home = tempfile::tempdir().unwrap();
    let mut env = ragon_advise::Env::new(home.path());
    env.stream = stream_enabled();
    assert!(env.stream);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    env.url = Some(format!("http://{}", listener.local_addr().unwrap()));
    env.wait = Duration::from_secs(4);
    let (tx, rx) = mpsc::channel();
    let skip = matches!(case, Case::CancelLate | Case::CancelSilent).then(|| env.skip_file.clone());
    let screen = Screen::default();
    let terminal = Terminal {
        screen: screen.clone(),
        flushed: Some(tx),
        skip,
    };
    let client = Arc::new(());
    let there = Arc::downgrade(&client);
    let worker = std::thread::spawn(move || pair(listener, case, rx, there));
    let result = manual(&env, "fixture", home.path(), terminal);
    drop(client);
    worker.join().unwrap();
    (screen.text(), result)
}

#[test]
fn displays_the_first_word_before_the_pair_finishes() {
    assert_eq!(streamed(Case::Complete), ("first word\n".into(), Ok(())));
}

#[test]
fn cancel_disconnects_the_pair_and_discards_late_text() {
    assert_eq!(
        streamed(Case::CancelLate),
        ("first\n".into(), Err("skipped by the user".into()))
    );
}

#[test]
fn cancel_disconnects_a_silent_pair() {
    assert_eq!(
        streamed(Case::CancelSilent),
        ("first\n".into(), Err("skipped by the user".into()))
    );
}

/// Has no room for a while after the first words, and then takes three bytes at a time.
struct Full {
    out: Terminal,
    no_room: usize,
}

impl Write for Full {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.out.flushed.is_some() {
            return self.out.write(data);
        }
        if self.no_room > 0 {
            self.no_room -= 1;
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        self.out.write(&data[..data.len().min(3)])
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

#[test]
fn a_terminal_without_room_for_a_while_gets_every_word_once() {
    let home = tempfile::tempdir().unwrap();
    let mut env = ragon_advise::Env::new(home.path());
    env.stream = true;
    env.wait = Duration::from_secs(4);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    env.url = Some(format!("http://{}", listener.local_addr().unwrap()));
    let (tx, rx) = mpsc::channel();
    let screen = Screen::default();
    let out = Terminal { screen: screen.clone(), flushed: Some(tx), skip: None };
    let client = Arc::new(());
    let there = Arc::downgrade(&client);
    let worker = std::thread::spawn(move || pair(listener, Case::Complete, rx, there));
    let result = manual(&env, "fixture", home.path(), Full { out, no_room: 3 });
    drop(client);
    worker.join().unwrap();
    assert_eq!((screen.text(), result), ("first word\n".into(), Ok(())));
}

#[test]
fn broken_stream_reports_the_no_answer_fallback() {
    assert_eq!(
        streamed(Case::Break),
        ("first\n".into(), Err("the advisor did not answer".into()))
    );
}

#[test]
fn an_answer_in_the_wrong_form_is_asked_for_again_and_shown_once_on_a_new_line() {
    assert_eq!(streamed(Case::WrongForm), ("first\nsecond\n".into(), Ok(())));
}

#[test]
fn stream_disabled_preserves_the_complete_terminal_answer() {
    assert!(!stream_enabled());
    settings(false);
    let stub = Stub::start(
        Mode::Normal,
        vec![json!({"verdict":"accept","findings":[],"next_step":"whole answer"}).to_string()],
    );
    let home = tempfile::tempdir().unwrap();
    let mut env = ragon_advise::Env::new(home.path());
    env.stream = stream_enabled();
    env.url = Some(stub.url());
    let screen = Screen::default();
    manual(&env, "fixture", home.path(), screen.clone()).unwrap();
    assert_eq!(screen.text(), "Next step: whole answer\n");
    let requests = stub.requests();
    let body: Value = serde_json::from_str(&requests.last().unwrap().body).unwrap();
    assert_eq!(body["stream"], false);
}

fn hook_input(home: &std::path::Path) -> String {
    let path = home.join("fixture.jsonl");
    let mut items = Vec::new();
    for round in 0..3 {
        let id = round.to_string();
        items.push(json!({"type":"function_call","call_id":id,"name":"exec_command","arguments":"{\"cmd\":\"make check\"}"}));
        items.push(json!({"type":"function_call_output","call_id":id,"output":"Process exited with code 1\nOutput:\nfailed"}));
        if round < 2 {
            items.push(json!({"type":"custom_tool_call","name":"apply_patch","input":"*** Begin Patch\n*** Update File: fixture\n@@\n-a\n+b\n*** End Patch"}));
        }
    }
    let rollout = items
        .into_iter()
        .map(|payload| json!({"type":"response_item","payload":payload}).to_string())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, rollout).unwrap();
    json!({"session_id":"fixture","transcript_path":path,"cwd":home,"tool_use_id":"2"}).to_string()
}

#[test]
fn the_terminal_reads_only_its_active_hooks_words_before_the_final_json() {
    settings(true);
    let home = std::path::PathBuf::from(std::env::var_os("CODEX_HOME").unwrap()).join("advisor");
    std::fs::create_dir_all(&home).unwrap();
    let mut env = ragon_advise::Env::new(&home);
    env.stream = stream_enabled();
    env.wait = Duration::from_secs(4);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    env.url = Some(format!("http://{}", listener.local_addr().unwrap()));

    let input = hook_input(&home);
    let (release, rx) = mpsc::channel();
    let client = Arc::new(());
    let there = Arc::downgrade(&client);
    let server = std::thread::spawn(move || pair(listener, Case::Complete, rx, there));
    let hook = std::thread::spawn(move || {
        let _client = client;
        ragon_advise::run_hook(ragon_advise::Event::PostToolUse, &input, &env, &|_, _| {
            String::new()
        })
    });

    // The pair holds the rest of the answer back for three seconds; without the release the hook ends.
    while hook_preview(Some("fixture")).as_deref() != Some("first") {
        assert!(
            !hook.is_finished(),
            "the terminal never saw the first word"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(hook_preview(Some("another-session")).is_none());
    release.send(()).unwrap();
    let result: Value = serde_json::from_str(&hook.join().unwrap().unwrap()).unwrap();
    assert!(
        result["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("first word")
    );
    assert!(hook_preview(Some("fixture")).is_none());
    server.join().unwrap();
}

fn interrupted_hook(case: Case, total_limit: bool) -> (Value, String, Value) {
    let home = tempfile::tempdir().unwrap();
    let mut env = ragon_advise::Env::new(home.path());
    env.stream = true;
    env.wait = Duration::from_secs(1);
    if total_limit {
        // Git counts against this limit, and its start alone can take the second that is left. There is
        // no repository here for it to read, so the case runs without git: the question is always asked.
        // SAFETY: the test-home macro runs each case in a fresh process, with no other thread yet.
        unsafe { std::env::set_var("PATH", home.path()) };
        env.wait = Duration::from_secs(60);
        let started = std::time::Instant::now() - Duration::from_secs(59);
        env.set_time_limit(&"[features]\nadvisor_time_limit = true".parse().unwrap(), started);
        // Model the test losing time to host scheduling after the deadline has started.
        std::thread::sleep(Duration::from_millis(1_250));
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    env.url = Some(format!("http://{}", listener.local_addr().unwrap()));
    let (release, rx) = mpsc::channel();
    release.send(()).unwrap();
    let client = Arc::new(());
    let there = Arc::downgrade(&client);
    let server = std::thread::spawn(move || pair(listener, case, rx, there));
    let input = hook_input(home.path());
    let result = ragon_advise::run_hook(ragon_advise::Event::PostToolUse, &input, &env, &|_, _| {
        String::new()
    });
    drop(client);
    server.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    let log = std::fs::read_to_string(home.path().join("fixture.log")).unwrap();
    let calls = std::fs::read_to_string(home.path().join("calls.jsonl")).unwrap();
    assert_eq!(calls.lines().count(), 1);
    (
        serde_json::from_str(&result.unwrap()).unwrap(),
        log,
        serde_json::from_str(&calls).unwrap(),
    )
}

#[test]
fn broken_hook_stream_emits_the_fallback_notice() {
    let (output, log, record) = interrupted_hook(Case::Break, false);
    assert_eq!(
        output,
        json!({"systemMessage": "the advisor did not answer"})
    );
    assert!(
        log.contains("stuck error the advisor did not answer"),
        "{log}"
    );
    assert_eq!(record["outcome"], "error");
}

#[test]
fn hook_deadline_records_a_timeout_and_disconnects() {
    let (output, log, record) = interrupted_hook(Case::Timeout, false);
    assert_eq!(
        output,
        json!({"systemMessage": "the advisor did not answer"})
    );
    assert!(
        log.contains("stuck timeout the advisor did not answer"),
        "{log}"
    );
    assert_eq!(record["outcome"], "timeout");
}

/// Strictly expects the fixture's missing request. Launcher tests run their body in a subprocess,
/// so libtest's should_panic would also require the outer test wrapper to panic.
fn expect_missing_advisor_request(test: impl FnOnce() + std::panic::UnwindSafe) {
    let panic = std::panic::catch_unwind(test).expect_err("bug #6651 unexpectedly passed");
    let message = panic.downcast_ref::<String>().map(String::as_str).unwrap_or_default();
    assert!(message.contains("missing advisor request"), "unexpected failure: {message}");
}

#[test]
fn streaming_uses_the_deadline_started_before_discovery() {
    expect_missing_advisor_request(|| {
        let (output, _, record) = interrupted_hook(Case::Timeout, true);
        assert_eq!(output, json!({"systemMessage": "The advisor did not answer. Continuing without advice."}));
        assert_eq!(record["outcome"], "timeout");
    });
}

/// Puts a git first on the PATH that takes two seconds at each start, as one can on a machine that has
/// not run it yet.
#[cfg(unix)]
fn slow_git() {
    use std::os::unix::fs::PermissionsExt;
    let folder = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("slow-git");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("git"), "#!/bin/sh\nsleep 2\nexit 128\n").unwrap();
    std::fs::set_permissions(folder.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let path = std::env::join_paths(std::iter::once(folder).chain(std::env::split_paths(&path))).unwrap();
    // SAFETY: the test-home macro runs each case in a fresh process, with no other thread yet.
    unsafe { std::env::set_var("PATH", path) };
}

/// Tracker #4069.
#[cfg(unix)]
#[test]
fn a_question_after_a_slow_git_still_reaches_the_pair() {
    slow_git();
    assert_eq!(streamed(Case::Complete), ("first word\n".into(), Ok(())));
}

/// Tracker #4069.
#[cfg(unix)]
#[test]
fn a_hook_after_a_slow_git_still_reaches_the_pair() {
    slow_git();
    assert_eq!(interrupted_hook(Case::Break, false).2["outcome"], "error");
}

/// Tracker #4069.
#[cfg(unix)]
#[test]
fn a_slow_git_takes_nothing_of_the_second_before_the_deadline() {
    expect_missing_advisor_request(|| {
        slow_git();
        assert_eq!(interrupted_hook(Case::Timeout, true).2["outcome"], "timeout");
    });
}

fn hook_run(cwd: &Path) -> codex_protocol::protocol::HookRunSummary {
    use codex_protocol::protocol::*;
    HookRunSummary {
        builtin: false,
        id: "run".into(),
        event_name: HookEventName::Stop,
        handler_type: HookHandlerType::Command,
        execution_mode: HookExecutionMode::Sync,
        scope: HookScope::Turn,
        source_path: cwd.join("hooks.json").try_into().unwrap(),
        source: HookSource::Project,
        display_order: 0,
        status: HookRunStatus::Running,
        status_message: Some("Advisor on fixture is reviewing".into()),
        started_at: 0,
        completed_at: None,
        duration_ms: None,
        entries: vec![],
    }
}

#[test]
fn preview_switch_follows_workspace_and_changes_between_hooks() {
    use codex_protocol::protocol::{EventMsg, HookStartedEvent};

    let one = tempfile::tempdir().unwrap();
    let two = tempfile::tempdir().unwrap();
    let path = one.path().join("dreamference.toml");
    let global = std::path::PathBuf::from(std::env::var_os("RAGON_TEST_CONFIG_FILE").unwrap());
    let start = EventMsg::HookStarted(HookStartedEvent {
        turn_id: Some("turn".into()),
        run: hook_run(one.path()),
    });
    let enabled = "[features]\nadvisor_stream = true\n";
    let disabled = "[features]\nadvisor_stream = false\n";
    let mut preview = None;

    track_hook_preview(&mut preview, &start, one.path());
    assert!(preview.is_none(), "streaming is off by default");
    std::fs::write(&path, enabled).unwrap();
    track_hook_preview(&mut preview, &start, one.path());
    assert!(preview.is_some(), "workspace enables streaming");
    track_hook_preview(&mut preview, &start, two.path());
    assert!(preview.is_none(), "another workspace keeps its own default");
    std::fs::create_dir_all(global.parent().unwrap()).unwrap();
    std::fs::write(&global, enabled).unwrap();
    track_hook_preview(&mut preview, &start, two.path());
    assert!(preview.is_some(), "workspace without a file falls back to user config");
    std::fs::write(&path, disabled).unwrap();
    track_hook_preview(&mut preview, &start, one.path());
    assert!(preview.is_none(), "a live workspace edit overrides user config");
    let override_path = two.path().join("override.toml");
    std::fs::write(&override_path, enabled).unwrap();
    // This test runs in its own subprocess.
    unsafe { std::env::set_var("DREAMFERENCE_CONFIG_PATH", override_path) };
    track_hook_preview(&mut preview, &start, one.path());
    assert!(preview.is_some(), "an explicit config path has highest precedence");
}

#[test]
fn preview_emits_changed_snapshots_and_stops_on_completion_or_abort() {
    use codex_protocol::protocol::*;

    let cwd = tempfile::tempdir().unwrap();
    std::fs::write(cwd.path().join("dreamference.toml"), "[features]\nadvisor_stream = true").unwrap();
    let mut run = hook_run(cwd.path());
    let mut preview = None;
    let started = |run| EventMsg::HookStarted(HookStartedEvent { turn_id: Some("turn".into()), run });
    let completed = |run| EventMsg::HookCompleted(HookCompletedEvent { turn_id: Some("turn".into()), run });
    run.status_message = Some("Other hook".into());
    track_hook_preview(&mut preview, &started(run.clone()), cwd.path());
    assert!(preview.is_none());

    let run = hook_run(cwd.path());
    track_hook_preview(&mut preview, &started(run.clone()), cwd.path());
    let store = ragon_advise::store::Store::new(cwd.path());
    let next = |preview: &mut HookPreview| preview.next_from(&store, "thread");
    let active = preview.as_mut().unwrap();
    assert_eq!(next(active), None);
    let mut writer = store.preview("thread").unwrap();
    writer.append("   ").unwrap();
    assert_eq!(next(active), None);
    writer.append("first").unwrap();
    assert_eq!(next(active), Some(("turn".into(), "run".into(), "   first".into())));
    assert_eq!(next(active), None);
    writer.append(" words").unwrap();
    assert_eq!(next(active).unwrap().2, "   first words");

    let mut unrelated = run.clone();
    unrelated.id = "unrelated".into();
    track_hook_preview(&mut preview, &completed(unrelated), cwd.path());
    assert!(preview.is_some());
    track_hook_preview(&mut preview, &completed(run.clone()), cwd.path());
    assert!(preview.is_none());

    track_hook_preview(&mut preview, &started(run), cwd.path());
    let abort = EventMsg::TurnAborted(TurnAbortedEvent {
        turn_id: Some("turn".into()),
        reason: TurnAbortReason::Interrupted,
        started_at: None,
        completed_at: None,
        duration_ms: None,
    });
    track_hook_preview(&mut preview, &abort, cwd.path());
    writer.append(" queued").unwrap();
    assert!(preview.is_none());
}
