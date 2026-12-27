//! The Windows node's half of Night Shift hand-overs, as the sender (`NightShiftRemote.hand_off`,
//! `collect`, `_bring_back`) uses it: against a job store with a pushed repository, and a fake
//! `ragon` for the run.

use super::*;
use std::process::Command;

fn scratch(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("ragon-night-node-{name}-"))
        .tempdir()
        .expect("private fixture directory")
}

#[test]
fn same_named_fixtures_are_isolated_and_cleaned_up() {
    let first = scratch("isolation");
    let second = scratch("isolation");
    assert_ne!(first.path(), second.path());

    let first_path = first.path().to_path_buf();
    drop(first);
    assert!(!first_path.exists());
    assert!(second.path().is_dir());
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

const SLUG: &str = "demo-1a2b3c4d5e";

/// A node's state folder with its job store, and a sender's repository whose one commit was pushed
/// to `jobs/repos/<SLUG>.git` (as `git push` through the forced command leaves it). Returns the
/// fixture directory guard, places and base commit.
fn node(name: &str) -> (tempfile::TempDir, Places, String) {
    let root = scratch(name);
    let jobs = root.path().join("state").join("jobs");
    let sender = root.path().join("sender");
    std::fs::create_dir_all(&sender).unwrap_or_default();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@t"],
        &["config", "user.name", "t"],
        &["commit", "-q", "--allow-empty", "-m", "base"],
    ] {
        git(&sender, args);
    }
    let base = git(&sender, &["rev-parse", "HEAD"]);
    let bare = jobs.join("repos").join(format!("{SLUG}.git"));
    std::fs::create_dir_all(&bare).unwrap_or_default();
    git(&bare, &["init", "-q", "--bare"]);
    git(&sender, &["push", "-q", &bare.to_string_lossy(), &format!("HEAD:refs/night/x")]);
    (root, Places::for_jobs(&jobs), base)
}

fn request(id: &str, base: &str, task: &str) -> Value {
    json!({
        "id": id, "repo": SLUG, "base": base, "task": task, "test": null, "airgapped": "off",
        "author": {"name": "Sender", "email": "sender@example.invalid"},
        "sender": "node-id-of-the-sender", "sender_name": "sender-box",
    })
}

fn encoded(request: &Value) -> String {
    base64::engine::general_purpose::URL_SAFE.encode(request.to_string())
}

fn ask(places: &Places, op: &str, arg: &str) -> (i32, Value) {
    serve(places, op, &[arg.to_string()], Local::now()).expect("served")
}

/// One look at the inbox by a worker that has just started.
fn import(places: &Places) -> Vec<String> {
    super::import(places, &mut BTreeSet::new())
}

const ID: &str = "20261214-0900-abc";

#[test]
fn a_submit_is_dropped_for_the_service_and_imported_as_the_linux_node_records_it() {
    let (_root, places, base) = node("submit");
    let (code, reply) = ask(&places, "night-submit", &encoded(&request(ID, &base, "Add a line to hello.txt")));
    assert_eq!(code, 0, "{reply}");
    assert_eq!(reply["status"], "queued");
    assert!(night::text(&reply, "note").contains("window"), "{reply}");
    // The job account wrote only the inbox.
    assert!(places.inbox.join(format!("{ID}.submit.json")).exists());
    assert!(!places.queue.join("tasks").join(format!("{ID}.json")).exists());
    assert_eq!(ask(&places, "night-status", ID), (0, json!({"status": "queued", "result": null, "attempts": 0})));

    assert_eq!(import(&places), [format!("{ID}: queued")]);
    assert!(!places.inbox.join(format!("{ID}.submit.json")).exists());
    let task = night::read_task(&places.queue.join("tasks").join(format!("{ID}.json"))).expect("record");
    assert_eq!(task["status"], "queued");
    assert_eq!(task["branch"], format!("night/{ID}"));
    assert_eq!(task["base"], base.as_str());
    assert_eq!(PathBuf::from(night::text(&task, "repo")), places.jobs.join("repos").join(format!("{SLUG}.git")));
    assert_eq!(task["remote"], json!({"sender": "node-id-of-the-sender", "sender_name": "sender-box"}));
    assert_eq!(task["author"], json!({"name": "Sender", "email": "sender@example.invalid"}));
    assert_eq!(task["airgapped"], "off");
    assert_eq!(task["history"][0]["note"], "from sender-box");

    // The same task sent again (its answer was lost) is answered; another one under its id is not.
    let (code, reply) = ask(&places, "night-submit", &encoded(&request(ID, &base, "Add a line to hello.txt")));
    assert_eq!((code, night::text(&reply, "note")), (0, "this node already holds it".to_string()));
    let (code, reply) = ask(&places, "night-submit", &encoded(&request(ID, &base, "Something else")));
    assert_eq!(code, 2);
    assert!(night::text(&reply, "error").contains("already exists on this node"), "{reply}");
}

#[test]
fn bad_requests_are_refused_with_the_reason_the_sender_records() {
    let (_root, places, base) = node("refused");
    let refused = |request: Value| {
        let (code, reply) = ask(&places, "night-submit", &encoded(&request));
        assert_eq!(code, 2, "{reply}");
        night::text(&reply, "error")
    };
    let mut air = request(ID, &base, "t");
    air["airgapped"] = json!("on");
    assert_eq!(refused(air), AIRGAP_REFUSAL);
    assert_eq!(refused(request(ID, &"0".repeat(40), "t")), "the base commit was not pushed to this node before the task was sent");
    assert_eq!(refused(request(ID, "abc", "t")), "a task names its base commit as a full hash");
    assert_eq!(refused(request("x", &base, "t")), "not a task id");
    assert!(refused(request(ID, &base, &"x".repeat(MAX_TASK_CHARS + 1))).contains("at most"));
    assert!(refused(request(ID, &base, "  ")).contains("at most"));
    let mut elsewhere = request(ID, &base, "t");
    elsewhere["repo"] = json!("../../outside");
    assert!(refused(elsewhere).contains("not a repository name"));
    let mut test = request(ID, &base, "t");
    test["test"] = json!(["not", "text"]);
    assert_eq!(refused(test), "the test command is a string");
    assert_eq!(ask(&places, "night-submit", "%%%").0, 2);
    assert_eq!(ask(&places, "night-submit", &base64::engine::general_purpose::URL_SAFE.encode("[1]")).1["error"], "a task is a JSON object");
    // Nothing reached the inbox.
    assert!(std::fs::read_dir(&places.inbox).map_or(true, |mut entries| entries.next().is_none()));
    // An unknown task, a malformed id, and what is not a night request at all.
    assert_eq!(ask(&places, "night-status", ID), (1, json!({"error": "no such task from another node"})));
    assert_eq!(ask(&places, "night-cancel", "../x").0, 1);
    assert_eq!(serve(&places, "night-run", &[ID.to_string()], Local::now()), None);
    assert_eq!(serve(&places, "night-status", &[], Local::now()), None);
}

#[test]
fn a_drop_the_service_refuses_on_import_becomes_a_failed_task_that_says_why() {
    let (_root, places, base) = node("tampered");
    assert_eq!(ask(&places, "night-submit", &encoded(&request(ID, &base, "t"))).0, 0);
    // Something rewrote the drop between the answer and the import.
    let path = places.inbox.join(format!("{ID}.submit.json"));
    std::fs::write(&path, request(ID, &"1".repeat(40), "t").to_string()).unwrap_or_default();
    std::fs::write(places.inbox.join("junk.txt"), "x").unwrap_or_default();
    let lines = import(&places);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("refused"), "{lines:?}");
    assert!(!places.inbox.join("junk.txt").exists());
    let (code, status) = ask(&places, "night-status", ID);
    assert_eq!((code, night::text(&status, "status")), (0, "failed".to_string()));
    assert!(night::text(&status["result"], "last_message").starts_with("this node refused the task: the base commit"));
    // The runner never picks it up.
    assert!(night_run::runnable(&places.queue, None, Some(&remote(&places, ""))).is_empty());
}

#[test]
fn cancel_fetched_recover_and_prune() {
    let (_root, places, base) = node("cancel");
    let second = "20261214-0901-def";
    for id in [ID, second] {
        assert_eq!(ask(&places, "night-submit", &encoded(&request(id, &base, "t"))).0, 0);
    }
    // Cancelled before the service imported it.
    assert_eq!(ask(&places, "night-cancel", ID), (0, json!({"status": "cancelled"})));
    import(&places);
    assert_eq!(ask(&places, "night-status", ID).1["status"], "cancelled");
    // A running task is asked to stop; a service that stopped under it leaves it to the next run.
    let set = |id: &str, status: &str| {
        night::update_task(&places.queue, id, |task| {
            night::set_status(task, status, None);
            Ok(())
        })
        .expect("update");
    };
    set(second, "running");
    assert_eq!(ask(&places, "night-cancel", second), (0, json!({"status": "cancel-requested"})));
    import(&places);
    assert_eq!(ask(&places, "night-status", second).1["status"], "cancel-requested");
    set(second, "running");
    assert_eq!(recover(&places).len(), 1);
    assert_eq!(ask(&places, "night-status", second).1["status"], "interrupted");
    assert_eq!(night_run::runnable(&places.queue, None, Some(&remote(&places, ""))).len(), 1);
    // The user's own runner never takes a task from another machine.
    assert!(night_run::runnable(&places.queue, None, None).is_empty());

    // Fetched, then kept a day.
    set(second, "done");
    let repo = places.jobs.join("repos").join(format!("{SLUG}.git"));
    git(&repo, &["update-ref", &format!("refs/heads/night/{second}"), &base]);
    assert_eq!(ask(&places, "night-fetched", second), (0, json!({"status": "done"})));
    import(&places);
    let fetched = night::read_task(&places.queue.join("tasks").join(format!("{second}.json"))).expect("record");
    assert!(fetched["fetched"].is_string());
    assert!(prune(&places, Local::now()).is_empty());
    let later = Local::now() + chrono::TimeDelta::days(2);
    let mut removed = prune(&places, later);
    removed.sort();
    // The cancelled one was never fetched: it stays its fourteen days.
    assert_eq!(removed, [second]);
    assert!(git(&repo, &["for-each-ref", &format!("refs/heads/night/{second}")]).is_empty());
    assert_eq!(ask(&places, "night-status", second).0, 1);
    assert_eq!(prune(&places, Local::now() + chrono::TimeDelta::days(15)), [ID]);
}

#[test]
fn the_window_comes_from_the_nodes_config_and_may_cross_midnight() {
    let (_root, places, base) = node("window");
    let at = |text: &str| NaiveTime::parse_from_str(text, "%H:%M").unwrap_or_default();
    let (start, end, text) = window(&places);
    assert_eq!(text, "01:00-07:00");
    assert!(inside(at("01:00"), start, end) && inside(at("06:59"), start, end));
    assert!(!inside(at("07:00"), start, end) && !inside(at("12:00"), start, end));
    let (start, end) = parse_window("22:00-06:00").unwrap_or_default();
    assert!(inside(at("23:30"), start, end) && inside(at("05:00"), start, end) && !inside(at("12:00"), start, end));
    assert_eq!(parse_window("soon"), None);

    std::fs::write(&places.config, "[night]\nwindow = \"09:00-17:00\"\n").unwrap_or_default();
    assert_eq!(window(&places).2, "09:00-17:00");
    assert!(!due(&places, at("10:00")), "nothing queued");
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    import(&places);
    assert!(due(&places, at("10:00")));
    assert!(!due(&places, at("18:00")));
    assert!(night::text(&serve(&places, "night-status", &[ID.into()], Local::now()).expect("served").1, "status") == "queued");
}

#[test]
fn the_scheduled_worker_consumes_one_live_tick_inside_the_current_window() {
    let (_root, places, base) = node("timer");
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    import(&places);
    let timer = places.queue.join(TIMER);
    std::fs::create_dir(&timer).unwrap();
    let now = Local::now();
    let current = now.format("%H:%M");
    let end = (now + chrono::TimeDelta::minutes(2)).format("%H:%M").to_string();
    std::fs::write(&places.config, format!("[night]\nwindow = \"{current}-{end}\"\n")).unwrap();
    assert!(!timer_due(&places, now).unwrap());
    scheduled_tick(&places).unwrap();
    scheduled_tick(&places).unwrap();
    assert!(timer_due(&places, Local::now()).unwrap());
    assert!(!timer_due(&places, Local::now()).unwrap());
    scheduled_tick(&places).unwrap();
    assert!(!timer_due(&places, now + chrono::TimeDelta::days(1)).unwrap());
    scheduled_tick(&places).unwrap();
    std::fs::write(&places.config, "[night]\nwindow = \"00:00-00:00\"\n").unwrap();
    assert!(!timer_due(&places, Local::now()).unwrap());
}

/// A fake `ragon` that records its arguments and `CODEX_HOME`, writes hello.txt on `exec`, and runs
/// `sandbox -- cmd` (after any `-c`).
#[cfg(unix)]
fn fake_ragon(root: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let fake = root.join("ragon");
    let script = r#"#!/bin/sh
root='ROOT'
echo "$* | home=$CODEX_HOME | host=$DREAMFERENCE_VLLM_HOST level=$DREAMFERENCE_RAGON_AIRGAPPED;" >> "$root/calls"
while [ "$1" = -c ]; do shift 2; done
if [ "$1" = sandbox ]; then
  while [ "$1" != "--" ]; do shift; done
  shift
  exec "$@"
fi
last=''; wt=''
while [ $# -gt 0 ]; do
  case "$1" in
    -o) last=$2; shift 2 ;;
    -C) wt=$2; shift 2 ;;
    *) shift ;;
  esac
done
echo '{"type":"thread.started","thread_id":"thread-1"}'
echo "from the node" > "$wt/hello.txt"
printf 'Changed hello.txt.' > "$last"
echo '{"type":"turn.completed"}'
"#
    .replace("ROOT", &root.to_string_lossy());
    std::fs::write(&fake, script).unwrap_or_default();
    let _ = std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755));
    fake
}

#[cfg(unix)]
#[test]
fn without_a_level_answer_the_first_night_task_stays_queued() {
    let (root, places, base) = node("unknown-task-level");
    assert_eq!(ask(&places, "night-submit", &encoded(&request(ID, &base, "wait"))).0, 0);
    import(&places);
    let mut options = night_run::Options::new(fake_ragon(root.path()));
    options.remote = Some(remote(&places, "localhost"));
    let outcome = night_run::run_with_level(&places.queue, &options, &|| Err("pipe unavailable".into()));
    assert!(outcome.lines.iter().any(|line| line.contains("pipe unavailable")));
    assert_eq!(ask(&places, "night-status", ID).1["status"], "queued");
    assert!(!root.path().join("calls").exists());
}

#[cfg(unix)]
#[test]
fn the_second_night_task_waits_when_the_node_switches_on() {
    let (root, places, base) = node("level-between-tasks");
    let second = "20261214-0901-def";
    for id in [ID, second] {
        assert_eq!(ask(&places, "night-submit", &encoded(&request(id, &base, id))).0, 0);
    }
    import(&places);
    let mut options = night_run::Options::new(fake_ragon(root.path()));
    options.best_of = 1;
    options.remote = Some(remote(&places, "localhost"));
    let first_has_run = || Ok(root.path().join("calls").exists());
    let outcome = night_run::run_with_level(&places.queue, &options, &first_has_run);
    assert_eq!(ask(&places, "night-status", ID).1["status"], "done", "{:?}", outcome.lines);
    assert_eq!(ask(&places, "night-status", second).1["status"], "queued", "{:?}", outcome.lines);
}

#[cfg(unix)]
#[test]
fn a_remote_run_works_the_task_in_the_sandboxes_folder_and_leaves_the_branch_the_sender_fetches() {
    let (_root, places, base) = node("run");
    let mut sent = request(ID, &base, "Add a line to hello.txt");
    sent["test"] = json!("test -f hello.txt");
    assert_eq!(ask(&places, "night-submit", &encoded(&sent)).0, 0);
    import(&places);
    let root = places.jobs.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
    let fake = fake_ragon(&root);
    let mut options = night_run::Options::new(fake);
    options.best_of = 1;
    options.task_timeout = Duration::from_secs(60);
    options.test_timeout = Duration::from_secs(60);
    options.remote = Some(night_run::Remote { airgapped: true, ..remote(&places, "http://127.0.0.1:8000") });
    let outcome = night_run::run(&places.queue, &options);
    assert_eq!(outcome.code, 0, "{:?}", outcome.lines);

    // What the sender's collect reads, and the branch its fetch asks for.
    let (code, status) = ask(&places, "night-status", ID);
    assert_eq!((code, night::text(&status, "status")), (0, "done".to_string()), "{status}");
    assert_eq!(status["result"]["branch"], format!("night/{ID}"));
    assert_eq!(status["attempts"], 1);
    let repo = places.jobs.join("repos").join(format!("{SLUG}.git"));
    let tip = git(&repo, &["rev-parse", &format!("refs/heads/night/{ID}")]);
    assert_eq!(git(&repo, &["rev-parse", &format!("{tip}^")]), base);
    assert_eq!(git(&repo, &["log", "-1", "--format=%an <%ae>|%s", &tip]), "Sender <sender@example.invalid>|night: Add a line to hello.txt");
    assert_eq!(git(&repo, &["show", &format!("{tip}:hello.txt")]), "from the node");

    // The attempt ran in the sandbox's folder, unelevated, with the task's own home and the node's server.
    let calls = std::fs::read_to_string(root.join("calls")).unwrap_or_default();
    let home = night_run::task_home(&places.queue, ID);
    let exec = calls.lines().find(|line| line.starts_with("exec")).unwrap_or_default();
    assert!(exec.starts_with("exec -c windows.sandbox=\"unelevated\" -c features.memories=false"), "{exec}");
    assert!(exec.contains(&format!("-C {}", places.worktrees.join(format!("{ID}-a1")).display())), "{exec}");
    // The prompt spans lines: the environment closes the record.
    assert!(calls.contains(&format!("home={} | host=http://127.0.0.1:8000", home.display())), "{calls}");
    // The node's air gap reaches the agent and the task's tests: their account reads no setting of the node's.
    assert_eq!(calls.matches(" level=on;").count(), 2, "{calls}");
    let test = calls.lines().find(|line| line.contains(" sandbox -c sandbox_mode")).unwrap_or_default();
    assert!(test.starts_with("-c windows.sandbox=\"unelevated\" sandbox"), "{calls}");
    assert!(home.is_dir());
    // The worktree is gone, and nothing was written in the queue's own worktrees folder.
    assert!(!places.worktrees.join(format!("{ID}-a1")).exists());
    assert!(!places.queue.join("worktrees").exists());
}

/// Tracker #3699: Windows cannot cut the network of a task's commands, so an air-gapped node starts none.
#[cfg(unix)]
#[test]
fn an_air_gapped_node_starts_no_task_and_works_it_once_the_gap_is_off() {
    let (_root, places, base) = node("airgap");
    assert_eq!(ask(&places, "night-submit", &encoded(&request(ID, &base, "Add a line to hello.txt"))).0, 0);
    import(&places);
    let root = places.jobs.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
    let fake = fake_ragon(&root);
    // The node's model server: it lists its model.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in server.incoming().flatten() {
            let _ = std::io::Read::read(&mut stream, &mut [0; 4096]);
            let body = r#"{"object":"list","data":[{"id":"m"}]}"#;
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let calls = || std::fs::read_to_string(root.join("calls")).unwrap_or_default();
    let status = || night::text(&ask(&places, "night-status", ID).1, "status");

    let said = run_once(&places, &fake, &Handed { host: host.clone(), airgapped: true }, &|| Ok(true));
    assert_eq!(calls(), "", "a task's program ran on an air-gapped node");
    assert_eq!(status(), "queued", "{said:?}");
    assert!(said.concat().contains("air-gapped"), "{said:?}");

    run_once(&places, &fake, &Handed { host, airgapped: false }, &|| Ok(false));
    assert!(calls().contains("exec -c"), "{}", calls());
}

/// JSON as Python's `json.dumps` writes it: every non-ASCII character as `\uXXXX`.
fn ascii_json(value: &Value) -> String {
    let mut out = String::new();
    for c in value.to_string().chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

#[test]
fn a_long_non_ascii_request_comes_on_standard_input() {
    let (_root, places, base) = node("stdin");
    let text = format!("夜間作業: {}", "夜".repeat(MAX_TASK_CHARS - 6));
    assert_eq!(text.chars().count(), MAX_TASK_CHARS);
    let encoded = base64::engine::general_purpose::URL_SAFE.encode(ascii_json(&request(ID, &base, &text)));
    // Past the 131072 bytes Linux allows one argument: the sender's ssh could not carry it.
    assert!(encoded.len() > 131_072, "{}", encoded.len());
    let submit = ["night-submit".to_string(), STDIN_ARGUMENT.to_string()];
    let words = with_input(&submit, &mut std::io::Cursor::new(format!("{encoded}\n"))).expect("read");
    let (code, reply) = ask(&places, &words[0], &words[1]);
    assert_eq!(code, 0, "{reply}");
    assert_eq!(import(&places), [format!("{ID}: queued")]);
    let task = night::read_task(&places.queue.join("tasks").join(format!("{ID}.json"))).expect("record");
    assert_eq!(night::text(&task, "task"), text);

    // At most MAX_REQUEST_CHARS; other requests keep their words.
    let flood = "e".repeat(MAX_REQUEST_CHARS + 1);
    assert!(with_input(&submit, &mut std::io::Cursor::new(flood)).is_err());
    let status = ["night-status".to_string(), ID.to_string()];
    assert_eq!(with_input(&status, &mut std::io::empty()).expect("words"), status);
    let empty = with_input(&submit, &mut std::io::empty()).expect("words");
    assert_eq!(ask(&places, &empty[0], &empty[1]).0, 2);
}

#[test]
fn the_private_folders_are_made_and_closed_by_sid_to_three_accounts() {
    let root = scratch("private");
    let queue = root.path().join("night");
    close_private(&queue, true).expect("close");
    for name in PRIVATE {
        assert!(queue.join(name).is_dir(), "{name}");
    }
    close_private(&queue, false).expect("again");
    let args = close_args(Path::new("Q"), "S-1-5-80-1");
    assert_eq!(
        args,
        [
            "Q",
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)(F)",
            "/grant:r",
            "*S-1-5-32-544:(OI)(CI)(F)",
            "/grant:r",
            "*S-1-5-80-1:(OI)(CI)(F)",
            "/Q"
        ]
    );
}

/// A path's access list as `icacls /save` writes it (SDDL, UTF-16): whether it is protected, and
/// each entry's SID, with Windows' abbreviations spelled out. Independent of the system's language.
#[cfg(windows)]
fn access(path: &Path) -> (bool, Vec<String>) {
    let save = std::env::temp_dir().join(format!("ragon-night-acl-{}.txt", std::process::id()));
    let out = Command::new("icacls").arg(path).arg("/save").arg(&save).arg("/Q").output().expect("icacls");
    assert!(out.status.success(), "icacls /save {}: {}", path.display(), String::from_utf8_lossy(&out.stdout));
    let bytes = std::fs::read(&save).expect("saved");
    let _ = std::fs::remove_file(&save);
    let units: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let text = String::from_utf16_lossy(&units);
    let sddl = text.lines().find(|line| line.contains("D:")).expect("an SDDL line").trim().to_string();
    let dacl = &sddl[sddl.find("D:").expect("D:") + 2..];
    let flags = &dacl[..dacl.find('(').unwrap_or(dacl.len())];
    let me = ragon_supervisor::windows_service::current_user_sid().expect("sid");
    let sids = dacl
        .split('(')
        .skip(1)
        .filter_map(|ace| ace.trim_end_matches(')').split(';').nth(5).map(str::to_string))
        .map(|sid| match sid.as_str() {
            "SY" => "S-1-5-18".to_string(),
            "BA" => "S-1-5-32-544".to_string(),
            "BU" => "S-1-5-32-545".to_string(),
            "AU" => "S-1-5-11".to_string(),
            "WD" => "S-1-1-0".to_string(),
            "LA" if me.ends_with("-500") => me.clone(),
            _ => sid,
        })
        .collect();
    (flags.contains('P'), sids)
}

/// The cut on the real file system: the queue grants Users (the job account's group, standing in
/// for its inherited read) to everything in it; after `close_private` the private folders and what
/// was in them already hold SYSTEM, Administrators and this process's account alone, so the job
/// account is denied, while this account (the service's stand-in) still reads and writes there and
/// `tasks\` keeps the job account's read. The real job account's denial is the box proof's.
#[cfg(windows)]
#[test]
fn on_windows_the_private_folders_stop_inheriting_the_job_accounts_read() {
    let root = scratch("private-acl");
    let queue = root.path().join("night");
    std::fs::create_dir_all(queue.join("homes").join("t1")).expect("homes");
    std::fs::create_dir_all(queue.join("tasks")).expect("tasks");
    std::fs::write(queue.join("homes").join("t1").join("session.jsonl"), "secret").expect("session");
    let out = Command::new("icacls").arg(&queue).args(["/grant", "*S-1-5-32-545:(OI)(CI)(RX)", "/Q"]).output().expect("icacls");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let users = "S-1-5-32-545".to_string();
    let before = access(&queue.join("homes").join("t1").join("session.jsonl"));
    assert!(before.1.contains(&users), "the stand-in did not reach the task's files: {before:?}");

    close_private(&queue, true).expect("close");
    let me = ragon_supervisor::windows_service::current_user_sid().expect("sid");
    let mut three = vec!["S-1-5-18".to_string(), "S-1-5-32-544".to_string(), me.clone()];
    three.sort();
    let held_by = |path: &Path| {
        let (protected, mut sids) = access(path);
        sids.sort();
        sids.dedup();
        (protected, sids)
    };
    for name in PRIVATE {
        assert_eq!(held_by(&queue.join(name)), (true, three.clone()), "{name}");
    }
    for old in [queue.join("homes").join("t1"), queue.join("homes").join("t1").join("session.jsonl")] {
        assert_eq!(held_by(&old).1, three, "{}", old.display());
    }
    assert!(access(&queue.join("tasks")).1.contains(&users), "tasks\\ lost the job account's read");

    // The service's account still reads and writes, also in a folder made after the cut.
    let new = queue.join("homes").join("t2").join("config.toml");
    std::fs::create_dir_all(new.parent().expect("parent")).expect("t2");
    std::fs::write(&new, "x").expect("write after the cut");
    assert_eq!(std::fs::read_to_string(&new).expect("read after the cut"), "x");
    assert_eq!(std::fs::read_to_string(queue.join("homes").join("t1").join("session.jsonl")).expect("read"), "secret");
    assert_eq!(held_by(&new).1, three);

    // A second cut changes nothing, and a folder made since is closed when it is made.
    close_private(&queue, true).expect("again");
    assert_eq!(held_by(&queue.join("homes")), (true, three.clone()));
    std::fs::remove_dir_all(queue.join("reports")).expect("remove reports");
    close_private(&queue, false).expect("remade");
    assert_eq!(held_by(&queue.join("reports")), (true, three));
}

#[test]
fn the_same_task_sent_twice_before_the_service_imports_it_is_answered_and_a_changed_one_is_refused() {
    let (_root, places, base) = node("pending-twice");
    let first = request(ID, &base, "Add a line to hello.txt");
    assert_eq!(ask(&places, "night-submit", &encoded(&first)).0, 0);
    // The service has not imported the drop: the retry finds the pending file, not a queue record.
    assert!(places.inbox.join(format!("{ID}.submit.json")).exists());
    let (code, reply) = ask(&places, "night-submit", &encoded(&first));
    assert_eq!((code, reply["status"].clone(), night::text(&reply, "note")), (0, json!("queued"), "this node already holds it".to_string()), "{reply}");
    // Another task text under the same id, or the same id from another sender, is refused.
    let (code, reply) = ask(&places, "night-submit", &encoded(&request(ID, &base, "Something else")));
    assert_eq!(code, 2);
    assert!(night::text(&reply, "error").contains("already exists on this node"), "{reply}");
    let mut other_sender = first.clone();
    other_sender["sender"] = json!("another-node");
    assert_eq!(ask(&places, "night-submit", &encoded(&other_sender)).0, 2);
    // The pending file still holds the first request, and only it is imported.
    assert_eq!(import(&places), [format!("{ID}: queued")]);
    let task = night::read_task(&places.queue.join("tasks").join(format!("{ID}.json"))).expect("record");
    assert_eq!(night::text(&task, "task"), "Add a line to hello.txt");
}

#[test]
fn a_cancel_leaves_a_finished_task_as_it_is_and_the_submit_note_names_the_window() {
    let (_root, places, base) = node("terminal");
    // A queued task whose drop is not imported yet is answered as queued by status and fetched.
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    assert_eq!(ask(&places, "night-fetched", ID), (0, json!({"status": "queued"})));
    assert!(places.inbox.join(format!("{ID}.fetched")).exists());
    import(&places);
    for status in ["done", "failed"] {
        night::update_task(&places.queue, ID, |task| {
            night::set_status(task, status, None);
            Ok(())
        })
        .expect("update");
        // Nothing to cancel: the status the sender reads stays what the task ended as.
        assert_eq!(ask(&places, "night-cancel", ID), (0, json!({"status": status})), "{status}");
    }
    assert_eq!(cancelled("queued"), "cancelled");
    assert_eq!(cancelled("interrupted"), "cancelled");
    assert_eq!(cancelled("running"), "cancel-requested");

    // The note on a submit says whether the node's night run takes it within a minute.
    use chrono::TimeZone;
    let at = |hour: u32| Local.with_ymd_and_hms(2026, 12, 14, hour, 0, 0).single().expect("local time");
    let note = |places: &Places, id: &str, hour: u32| {
        let (code, reply) = serve(places, "night-submit", &[encoded(&request(id, &base, "t"))], at(hour)).expect("served");
        assert_eq!(code, 0, "{reply}");
        night::text(&reply, "note")
    };
    assert_eq!(window(&places).2, "01:00-07:00");
    assert!(note(&places, "20261214-1200-aaa", 12).contains("outside this node's window (01:00-07:00)"));
    assert!(note(&places, "20261214-0300-bbb", 3).contains("starts it within a minute"));
    assert_eq!(stamp(at(3)).len(), 25, "a second-precision RFC 3339 stamp with an offset");
}

#[test]
fn a_request_is_read_with_or_without_base64_padding_and_url_safe_letters() {
    // A sender that strips the padding (or a shell that mangles `=`) must still be understood.
    let value = json!({"id": ID, "task": "??>>~~ é!"});
    let padded = base64::engine::general_purpose::URL_SAFE.encode(value.to_string());
    let bare = padded.trim_end_matches('=').to_string();
    assert_ne!(padded, bare, "the sample needs padding for the test to mean anything");
    assert_eq!(decode(&padded).expect("padded"), value);
    assert_eq!(decode(&bare).expect("unpadded"), value);
    assert_eq!(decode(&format!("  {bare}\n")).expect("surrounding whitespace"), value);
    // The standard alphabet's `+` and `/` are not the URL-safe ones.
    assert_eq!(decode("+/+/").unwrap_err(), "the request is not base64");
    assert_eq!(decode(&base64::engine::general_purpose::URL_SAFE.encode("not json")).unwrap_err(), "the request is not JSON");
}

#[test]
fn an_unreadable_or_malformed_window_falls_back_to_the_default() {
    let (_root, places, _base) = node("window-fallback");
    for config in ["[night]\nwindow = \"soon\"\n", "[night]\nwindow = 7\n", "not = [toml", "[other]\nwindow = \"09:00-17:00\"\n"] {
        std::fs::write(&places.config, config).unwrap_or_default();
        assert_eq!(window(&places).2, DEFAULT_WINDOW, "config {config:?}");
    }
    std::fs::remove_file(&places.config).unwrap_or_default();
    assert_eq!(window(&places).2, DEFAULT_WINDOW);
    // Spaces around the configured text are dropped from the text the sender is shown.
    std::fs::write(&places.config, "[night]\nwindow = \" 22:00-06:00 \"\n").unwrap_or_default();
    assert_eq!(window(&places).2, "22:00-06:00");
    // `parse_window` rejects an out-of-range or half-given time.
    assert_eq!(parse_window("25:00-06:00"), None);
    assert_eq!(parse_window("22:00-"), None);
    assert_eq!(parse_window("22:00"), None);
}

#[test]
fn the_submit_note_says_whether_the_node_works_it_now_or_in_the_next_night() {
    let (_root, places, _base) = node("window-note");
    std::fs::write(&places.config, "[night]\nwindow = \"22:00-06:00\"\n").unwrap_or_default();
    let at = |text: &str| NaiveTime::parse_from_str(text, "%H:%M").unwrap_or_default();
    assert_eq!(window_note(&places, at("23:00")), "this node's night run starts it within a minute (its window is 22:00-06:00)");
    assert_eq!(window_note(&places, at("12:00")), "outside this node's window (22:00-06:00); the task is worked in its next night run");
    // The end of the window is outside it.
    assert!(window_note(&places, at("06:00")).starts_with("outside"));
}

#[test]
fn submit_reports_decoding_errors_without_queuing_a_task() {
    let root = scratch("submit-decode-errors");
    let places = Places::for_jobs(&root.path().join("jobs"));
    let invalid_json = base64::engine::general_purpose::URL_SAFE.encode("not json");
    for (argument, error) in [("%%%", "the request is not base64"), (invalid_json.as_str(), "the request is not JSON")]
    {
        assert_eq!(ask(&places, "night-submit", argument), (2, json!({"error": error})));
        assert!(!places.inbox.exists());
    }
}

#[test]
fn cancel_import_changes_interrupted_tasks_and_preserves_terminal_records() {
    let (_root, places, base) = node("cancel-import");
    assert_eq!(ask(&places, "night-submit", &encoded(&request(ID, &base, "t"))).0, 0);
    import(&places);
    for (before, after) in [
        ("interrupted", "cancelled"),
        ("done", "done"),
        ("failed", "failed"),
        ("cancelled", "cancelled"),
        ("cancel-requested", "cancel-requested"),
    ] {
        night::update_task(&places.queue, ID, |task| {
            night::set_status(task, before, None);
            Ok(())
        })
        .expect("set fixture status");
        let record = places.remote_task(ID).expect("record before cancellation");
        assert_eq!(ask(&places, "night-cancel", ID), (0, json!({"status": after})));
        import(&places);
        let updated = places.remote_task(ID).expect("record after cancellation");
        assert_eq!(updated["status"], after);
        if before == after {
            assert_eq!(updated, record, "cancel changed a {before} record");
        }
    }
}

#[test]
fn pending_resends_require_the_same_task_and_use_the_queued_status_default() {
    let (_root, places, base) = node("pending-resend");
    let original = request(ID, &base, "original task");
    let submit = |request| ask(&places, "night-submit", &encoded(request));
    assert_eq!(submit(&original).0, 0);
    let note = "this node already holds it";
    assert_eq!(submit(&original), (0, json!({"status": "queued", "note": note})));

    let error = format!("a task {ID} already exists on this node; queue it again for a new id");
    let mut different_sender = original.clone();
    different_sender["sender"] = json!("another-sender");
    assert_eq!(submit(&different_sender), (2, json!({"error": error})));

    let matching = check(&places, &original).expect("normalized request");
    let mut existing = matching.clone();
    for status in [None, Some(""), Some("running")] {
        match status {
            Some(status) => existing["status"] = json!(status),
            None => {
                existing.as_object_mut().expect("record object").remove("status");
            }
        }
        let expected = status.filter(|status| !status.is_empty()).unwrap_or("queued");
        assert_eq!(held(&existing, &matching), Ok(json!({"status": expected, "note": note})));
    }
    let mut different_base = matching.clone();
    different_base["base"] = json!(if base.starts_with('a') { "b".repeat(40) } else { "a".repeat(40) });
    assert_eq!(held(&existing, &different_base), Err(error));
}

#[test]
fn fresh_submissions_return_the_note_for_their_arrival_time() {
    let (_root, places, base) = node("submit-window-notes");
    std::fs::write(&places.config, "[night]\nwindow = \"12:00-18:00\"\n").expect("write fixture window");
    for (id, hour, note) in [
        (ID, 12, "this node's night run starts it within a minute (its window is 12:00-18:00)"),
        ("20261214-0901-def", 18, "outside this node's window (12:00-18:00); the task is worked in its next night run"),
    ] {
        let now =
            chrono::TimeZone::with_ymd_and_hms(&Local, 2026, 1, 15, hour, 0, 0).single().expect("local fixture time");
        let argument = encoded(&request(id, &base, "task text"));
        assert_eq!(
            serve(&places, "night-submit", &[argument], now),
            Some((0, json!({"status": "queued", "note": note})))
        );
    }
}

#[test]
fn submit_record_defaults_and_clips_sender_fields_by_character() {
    let (_root, places, base) = node("request-field-defaults");
    let mut input = request(ID, &base, "task text");
    input.as_object_mut().expect("fixture object").remove("author");
    input["sender_name"] = json!("");
    input["test"] = json!("");
    let record = check(&places, &input).expect("defaulted request");
    assert_eq!(record["author"], json!({"name": "Ragon Night Shift", "email": "ragon-night@localhost"}));
    assert_eq!(record["history"][0]["note"], "from ?");
    assert!(record["test"].is_null());
    assert_eq!(
        (record["status"].as_str(), record["attempts"].as_u64(), record["nudges"].as_u64()),
        (Some("queued"), Some(0), Some(0))
    );

    input["author"] = json!({"name": "é".repeat(101), "email": "é".repeat(201)});
    input["sender"] = json!("é".repeat(101));
    input["sender_name"] = json!("é".repeat(101));
    input["test"] = json!("inspect fixture");
    let record = check(&places, &input).expect("clipped request");
    assert_eq!(record["author"], json!({"name": "é".repeat(100), "email": "é".repeat(200)}));
    assert_eq!(record["remote"], json!({"sender": "é".repeat(100), "sender_name": "é".repeat(100)}));
    assert_eq!(record["history"][0]["note"], format!("from {}", "é".repeat(80)));
    assert_eq!(record["test"], "inspect fixture");
}

#[test]
fn a_node_of_a_primary_takes_no_new_task_and_answers_for_the_ones_it_holds() {
    let (_root, mut places, base) = node("member");
    let held = encoded(&request(ID, &base, "held before the upgrade"));
    assert_eq!(ask(&places, "night-submit", &held).0, 0);

    places.primary = Some("1a2b3c4d-0000-4000-8000-000000000001".into());
    let new = "20261214-0901-abd";
    let refused = ask(&places, "night-submit", &encoded(&request(new, &base, "new")));
    assert_eq!(refused, (2, json!({"error": node_refused("node-1a2b3c4d")})));
    assert!(!places.inbox.join(format!("{new}.submit.json")).exists());

    // The held task: its lost answer is given again, before and after the import, and it stays queued.
    assert_eq!(ask(&places, "night-submit", &held).0, 0);
    assert_eq!(import(&places), [format!("{ID}: queued")]);
    assert_eq!(ask(&places, "night-submit", &held).0, 0);
    assert_eq!(ask(&places, "night-status", ID).1["status"], "queued");
}

// -- whose files the service takes (tracker #4139) -----------------------------------------------

/// What `import` says of a drop it leaves alone.
#[cfg(unix)]
fn left(places: &Places, name: &str) {
    let lines = import(places);
    assert!(places.inbox.join(name).symlink_metadata().is_ok(), "{name} was moved or removed: {lines:?}");
    assert_eq!(lines.len(), 1, "one line for {name}: {lines:?}");
    assert!(lines[0].contains("not taken"), "{lines:?}");
}

/// A link to a file, and a second name for it.
#[cfg(unix)]
const SECOND_NAMES: [fn(&Path, &Path) -> std::io::Result<()>; 2] =
    [|file, name| std::os::unix::fs::symlink(file, name), |file, name| std::fs::hard_link(file, name)];

#[cfg(unix)]
#[test]
fn a_request_that_is_a_link_or_has_two_names_is_left_alone() {
    let (root, places, base) = node("names");
    std::fs::create_dir_all(&places.inbox).unwrap();
    let elsewhere = root.path().join("elsewhere");
    std::fs::write(&elsewhere, request(ID, &base, "t").to_string()).unwrap();
    let submit = format!("{ID}.submit.json");
    for make in SECOND_NAMES {
        make(&elsewhere, &places.inbox.join(&submit)).unwrap();
        left(&places, &submit);
        assert!(places.remote_task(ID).is_none(), "the request was taken");
        std::fs::remove_file(places.inbox.join(&submit)).unwrap();
    }
    // The task itself is taken, and then neither a cancel nor a fetched of that kind changes it.
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    assert_eq!(import(&places), [format!("{ID}: queued")]);
    for kind in ["cancel", "fetched"] {
        let name = format!("{ID}.{kind}");
        for make in SECOND_NAMES {
            make(&elsewhere, &places.inbox.join(&name)).unwrap();
            left(&places, &name);
            std::fs::remove_file(places.inbox.join(&name)).unwrap();
        }
    }
    let task = places.remote_task(ID).unwrap();
    assert_eq!((night::text(&task, "status").as_str(), task["fetched"].is_null()), ("queued", true));
}

/// A folder that leads to `to`: a junction on Windows, which needs no right that a link needs.
fn lead(to: &Path, from: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, from).unwrap();
    #[cfg(windows)]
    assert!(Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).arg(from).arg(to).output().unwrap().status.success());
}

#[test]
fn a_request_folder_that_is_a_link_is_not_read() {
    let (root, places, base) = node("folder");
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    let elsewhere = root.path().join("elsewhere");
    std::fs::rename(&places.inbox, &elsewhere).unwrap();
    lead(&elsewhere, &places.inbox);
    let lines = import(&places);
    assert!(places.remote_task(ID).is_none(), "taken through a link: {lines:?}");
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 1);
}

/// The worker takes nothing from such a folder, so a sender must not be told that its task waits there.
#[test]
fn a_new_task_is_refused_where_the_request_folder_is_a_link() {
    let (root, places, base) = node("folder-submit");
    let elsewhere = root.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    lead(&elsewhere, &places.inbox);
    let (code, answer) = ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    assert_eq!(code, 2, "{answer}");
    assert!(night::text(&answer, "error").contains("could not queue it"), "{answer}");
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0, "it was written through the link");
}

/// A relative jobs path is resolved once, even when the caller moves to another working directory.
#[test]
fn publication_uses_the_open_directory() {
    const CHILD: &str = "RAGON_TEST_RELATIVE_INBOX";
    if std::env::var_os(CHILD).is_none() {
        let root = scratch("relative");
        std::fs::create_dir(root.path().join("elsewhere")).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "night_node::tests::publication_uses_the_open_directory", "--nocapture"])
            .env(CHILD, "1").current_dir(root.path()).status().unwrap();
        assert!(status.success());
        return;
    }
    let root = std::env::current_dir().unwrap();
    let places = Places::for_jobs(Path::new("jobs"));
    write_request(&places, ID, |file| {
        std::env::set_current_dir(root.join("elsewhere"))?;
        file.write_all(b"whole")
    }).unwrap();
    assert_eq!(std::fs::read(root.join(places.drop_path(ID, "submit.json"))).unwrap(), b"whole");
}

#[test]
fn an_unverified_writer_leaves_no_visible_request() {
    let (_root, mut places, base) = node("writer");
    places.writers = Writers::These(Vec::new());
    assert_eq!(ask(&places, "night-submit", &encoded(&request(ID, &base, "t"))).0, 2);
    assert!(!places.drop_path(ID, "submit.json").exists());
}

/// Tracker #4254: the worker looks at any moment, also while a request is being written.
#[test]
fn a_request_has_its_name_only_once_it_is_whole() {
    let (_root, places, base) = node("whole");
    let path = places.drop_path(ID, "submit.json");
    let request = encoded(&request(ID, &base, &"x".repeat(MAX_TASK_CHARS)));
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let looks = scope.spawn(|| {
            let mut partial = 0;
            while !stop.load(Ordering::SeqCst) {
                if let Ok(text) = std::fs::read(&path) {
                    partial += usize::from(serde_json::from_slice::<Value>(&text).is_err());
                }
            }
            partial
        });
        for _ in 0..400 {
            assert_eq!(ask(&places, "night-submit", &request).0, 0);
            std::fs::remove_file(&path).unwrap();
        }
        stop.store(true, Ordering::SeqCst);
        assert_eq!(looks.join().unwrap(), 0, "looks that saw a part of the request");
    });
}

#[cfg(unix)]
#[test]
fn a_tick_that_is_a_link_or_has_two_names_starts_no_run() {
    let (root, places, base) = node("tick");
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    import(&places);
    std::fs::write(&places.config, "[night]\nwindow = \"00:00-23:59\"\n").unwrap();
    let timer = places.queue.join(TIMER);
    std::fs::create_dir(&timer).unwrap();
    let elsewhere = root.path().join("elsewhere");
    for make in SECOND_NAMES {
        std::fs::write(&elsewhere, "kept").unwrap();
        make(&elsewhere, &timer.join(PULSE)).unwrap();
        assert!(!timer_due(&places, Local::now()).is_ok_and(|due| due), "a run was started");
        assert!(timer.join(PULSE).symlink_metadata().is_ok(), "it was removed");
        // The next tick is a file of its own again, and nothing is written through the old one.
        scheduled_tick(&places).unwrap();
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "kept");
        timer_due(&places, Local::now()).unwrap();
        assert!(!timer.join(PULSE).exists());
    }
}

/// The accounts of a node on which another account than this one is the job account.
fn others(account: &str) -> Option<String> {
    assert!([night_inbox::JOB_ACCOUNT, r"NT SERVICE\ragon-node"].contains(&account), "{account}");
    Some("4294967294".to_string())
}

fn nobody(_account: &str) -> Option<String> {
    None
}

/// This account stands for both the job account and the scheduled task's.
fn this_account(_account: &str) -> Option<String> {
    night_inbox::own().ok()?.pop()
}

#[test]
fn a_request_of_another_account_is_left_alone_and_said_once() {
    let (_root, mut places, base) = node("owner");
    for (name, sid) in [("another", others as fn(&str) -> Option<String>), ("unknown", nobody)] {
        places.writers = Writers::ThisAccount;
        assert_eq!(ask(&places, "night-submit", &encoded(&request(ID, &base, "t"))).0, 0);
        let kinds = ["submit.json", "cancel", "fetched", "other"];
        for kind in &kinds[1..] {
            std::fs::write(places.drop_path(ID, kind), "").unwrap();
        }
        places.writers = Writers::Service(sid);
        let mut left = BTreeSet::new();
        let lines = super::import(&places, &mut left);
        assert_eq!(lines, [format!("not taken: 4 in {}, not plain files of the job account", places.inbox.display())], "{name}");
        assert!(super::import(&places, &mut left).is_empty(), "{name}: said again");
        assert!(!places.task_path(ID).exists(), "{name}: it holds the task's id");
        for kind in kinds {
            assert!(places.drop_path(ID, kind).exists(), "{name}: {kind} was removed");
        }
        // The right one is taken, and the others go with it.
        places.writers = Writers::Service(this_account);
        assert_eq!(super::import(&places, &mut left)[0], format!("{ID}: queued"));
        assert_eq!((left.len(), std::fs::read_dir(&places.inbox).unwrap().count()), (0, 0));
        std::fs::remove_file(places.task_path(ID)).unwrap();
    }
}

#[test]
fn the_forced_command_answers_nothing_for_another_accounts_file() {
    let (_root, mut places, base) = node("answers");
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    std::fs::write(places.drop_path(ID, "cancel"), "").unwrap();
    places.writers = Writers::Service(others);
    assert_eq!(ask(&places, "night-status", ID).0, 1);
    assert!(put_drop(&places, ID, "cancel").is_err(), "a cancel that the service will not take was promised");
    let (code, answer) = ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    assert!(code == 2 && night::text(&answer, "error").contains("already exists"), "{answer}");
    places.writers = Writers::ThisAccount;
    assert!(put_drop(&places, ID, "cancel").is_ok());
}

#[test]
fn a_tick_of_another_account_starts_no_run_and_the_next_one_does() {
    let (_root, mut places, base) = node("ticks");
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    import(&places);
    std::fs::write(&places.config, "[night]\nwindow = \"00:00-23:59\"\n").unwrap();
    std::fs::create_dir(places.queue.join(TIMER)).unwrap();
    scheduled_tick(&places).unwrap();
    for sid in [others as fn(&str) -> Option<String>, nobody] {
        places.writers = Writers::Service(sid);
        assert!(timer_due(&places, Local::now()).is_err());
        assert!(places.queue.join(TIMER).join(PULSE).exists());
    }
    places.writers = Writers::Service(this_account);
    scheduled_tick(&places).unwrap();
    assert!(timer_due(&places, Local::now()).unwrap());
}

/// The installed service asks for the job account, whatever the places it is started with say.
#[test]
fn the_service_takes_only_the_job_accounts_requests() {
    let (_root, places, base) = node("service");
    std::fs::create_dir_all(&places.queue).unwrap();
    Handed { host: "http://127.0.0.1:9".into(), airgapped: false }.write(&places.queue).unwrap();
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    let log = || {
        let logs = std::fs::read_dir(places.queue.join("logs")).into_iter().flatten().flatten();
        logs.filter_map(|entry| std::fs::read_to_string(entry.path()).ok()).collect::<String>()
    };
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| serve_queue(places.clone(), others, std::sync::Arc::new(|| Ok(false)), &stop));
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end && !log().contains("not taken") && !log().contains("queued") {
            std::thread::sleep(Duration::from_millis(50));
        }
        stop.store(true, Ordering::SeqCst);
        assert_eq!(worker.join().unwrap(), 0);
    });
    assert!(log().contains("not taken: 1 in"), "{}", log());
    assert!(!places.task_path(ID).exists());
}

/// A part of a request is none, and does not keep its task's id; one that nobody finishes goes.
#[test]
fn a_part_of_a_request_waits_for_its_end_and_not_for_ever() {
    let (_root, places, base) = node("partial");
    std::fs::create_dir_all(&places.inbox).unwrap();
    let partial = places.inbox.join(format!("{ID}{PARTIAL}1"));
    std::fs::write(&partial, "{\"id\"").unwrap();
    assert!(import(&places).is_empty());
    assert!(partial.exists() && !places.task_path(ID).exists());
    assert_eq!(ask(&places, "night-submit", &encoded(&request(ID, &base, "t"))).1["status"], "queued");
    let file = OpenOptions::new().write(true).open(&partial).unwrap();
    file.set_modified(std::time::SystemTime::now() - KEEP_PARTIAL - Duration::from_secs(60)).unwrap();
    drop(file);
    assert_eq!(import(&places), [format!("{ID}: queued")]);
    assert!(!partial.exists());
}

/// A request that the queue does not take is the sender's only copy.
#[test]
fn a_request_stays_until_it_is_in_the_queue() {
    let (_root, places, base) = node("stays");
    assert_eq!(ask(&places, "night-submit", &encoded(&request(ID, &base, "t"))).0, 0);
    std::fs::create_dir_all(&places.queue).unwrap();
    std::fs::write(places.queue.join("tasks"), "no folder").unwrap();
    let mut left = BTreeSet::new();
    let lines = super::import(&places, &mut left);
    assert!(lines.len() == 1 && lines[0].contains("not in the queue yet"), "{lines:?}");
    assert!(super::import(&places, &mut left).is_empty(), "said again");
    std::fs::remove_file(places.queue.join("tasks")).unwrap();
    assert_eq!(super::import(&places, &mut left), [format!("{ID}: queued")]);
}

const SECOND: &str = "20261214-0901-def";

fn job() -> std::io::Result<Option<String>> {
    Ok(this_account(""))
}

/// What install.ps1 does around [`take_requests`]: the folder goes, and the job account is another one.
fn installed_again(places: &Places) -> Places {
    std::fs::remove_dir_all(&places.inbox).unwrap();
    Places { writers: Writers::Service(others), ..places.clone() }
}

#[test]
fn a_request_that_waits_is_worked_after_the_node_is_installed_again() {
    let (_root, places, base) = node("again");
    ask(&places, "night-submit", &encoded(&request(SECOND, &base, "worked before")));
    import(&places);
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    ask(&places, "night-cancel", SECOND);
    let lines = take_requests(&places, job()).unwrap();
    assert_eq!(lines, [format!("{ID}: queued"), format!("{SECOND}: cancelled at the sender's request")]);
    let after = installed_again(&places);
    assert!(import(&after).is_empty());
    assert_eq!(ask(&after, "night-status", ID).1["status"], "queued");
    assert_eq!(ask(&after, "night-status", SECOND).1["status"], "cancelled");
    // Neither a second uninstall nor a node without the folder is an error.
    assert_eq!(take_requests(&after, job()), Ok(vec![]));
}

#[test]
fn a_foreign_request_is_not_taken_with_them() {
    for (name, sid) in [("foreign", others("RagonJob")), ("removed-account", None)] {
        let (_root, places, base) = node(name);
        ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
        let lines = take_requests(&places, Ok(sid)).unwrap();
        assert!(lines.len() == 1 && lines[0].contains("not taken: 1 in"), "{lines:?}");
        let after = installed_again(&places);
        import(&after);
        assert_eq!(ask(&after, "night-status", ID).0, 1);
    }
    // One of the job account's name in a folder that is a link is none either.
    let (root, places, base) = node("foreign-folder");
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    std::fs::rename(&places.inbox, root.path().join("elsewhere")).unwrap();
    lead(&root.path().join("elsewhere"), &places.inbox);
    assert!(take_requests(&places, job()).unwrap()[0].contains("not taken"));
    assert!(!places.task_path(ID).exists());
}

/// Then the caller may not remove the folder: the request would be lost, or nobody's.
#[test]
fn a_request_that_cannot_be_taken_now_is_an_error_and_stays() {
    let (_root, places, base) = node("not-now");
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    let waits = |answer: Result<Vec<String>, String>, why: &str| {
        let error = answer.unwrap_err();
        assert!(error.contains(why), "{error}");
        assert!(places.drop_path(ID, "submit.json").exists() && !places.task_path(ID).exists());
    };
    waits(take_requests(&places, Err(std::io::Error::other("no answer"))), "could not be looked up: no answer");
    std::fs::create_dir_all(&places.queue).unwrap();
    let worker = lock_worker(&places).unwrap();
    waits(take_requests(&places, job()), "still runs");
    drop(worker);
    std::fs::create_dir_all(places.task_path(ID).with_file_name(format!(".{ID}.json.{}.tmp", std::process::id()))).unwrap();
    waits(take_requests(&places, job()), "not in the queue yet");
}

#[test]
fn a_drain_preserves_an_unfinished_request() {
    let (_root, places, _) = node("drain-partial");
    std::fs::create_dir(&places.inbox).unwrap();
    let partial = places.inbox.join(format!("{ID}{PARTIAL}1"));
    std::fs::write(&partial, "unfinished").unwrap();
    assert!(take_requests(&places, job()).is_err());
    assert_eq!(std::fs::read_to_string(partial).unwrap(), "unfinished");
}

/// An administrator takes them, and a repository's configuration, which the jobs may write, names commands.
#[test]
fn taking_the_requests_asks_no_repository() {
    let (_root, places, base) = node("no-git");
    ask(&places, "night-submit", &encoded(&request(ID, &base, "t")));
    std::fs::remove_dir_all(places.jobs.join("repos")).unwrap();
    assert_eq!(take_requests(&places, job()).unwrap(), [format!("{ID}: queued")]);
    // The worker itself still asks.
    ask(&places, "night-submit", &encoded(&request(SECOND, &base, "t")));
    std::fs::write(places.drop_path(SECOND, "submit.json"), request(SECOND, &base, "t").to_string()).unwrap();
    assert!(import(&places)[0].contains("the base commit was not pushed"));
}
