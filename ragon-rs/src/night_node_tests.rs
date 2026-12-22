//! The Windows node's half of Night Shift hand-overs, as the sender (`NightShiftRemote.hand_off`,
//! `collect`, `_bring_back`) uses it: against a job store with a pushed repository, and a fake
//! `ragon` for the run.

use super::*;
use std::process::Command;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-night-node-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap_or_default();
    dir
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

const SLUG: &str = "demo-1a2b3c4d5e";

/// A node's state folder with its job store, and a sender's repository whose one commit was pushed
/// to `jobs/repos/<SLUG>.git` (as `git push` through the forced command leaves it). Returns the
/// places and the base commit.
fn node(name: &str) -> (Places, String) {
    let root = scratch(name);
    let jobs = root.join("state").join("jobs");
    let sender = root.join("sender");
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
    (Places::for_jobs(&jobs), base)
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

const ID: &str = "20261214-0900-abc";

#[test]
fn a_submit_is_dropped_for_the_service_and_imported_as_the_linux_node_records_it() {
    let (places, base) = node("submit");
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
    let (places, base) = node("refused");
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
    let (places, base) = node("tampered");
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
    let (places, base) = node("cancel");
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
    let (places, base) = node("window");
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
    let (places, base) = node("timer");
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
echo "$* | home=$CODEX_HOME | host=$DREAMFERENCE_VLLM_HOST" >> "$root/calls"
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
fn a_remote_run_works_the_task_in_the_sandboxes_folder_and_leaves_the_branch_the_sender_fetches() {
    let (places, base) = node("run");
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
    options.remote = Some(remote(&places, "http://127.0.0.1:8000"));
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
    let test = calls.lines().find(|line| line.contains(" sandbox -c sandbox_mode")).unwrap_or_default();
    assert!(test.starts_with("-c windows.sandbox=\"unelevated\" sandbox"), "{calls}");
    assert!(home.is_dir());
    // The worktree is gone, and nothing was written in the queue's own worktrees folder.
    assert!(!places.worktrees.join(format!("{ID}-a1")).exists());
    assert!(!places.queue.join("worktrees").exists());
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
    let (places, base) = node("stdin");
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
    let queue = root.join("night");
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
    let _ = std::fs::remove_dir_all(&root);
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
    let queue = root.join("night");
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
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn decode_takes_padded_and_unpadded_url_safe_base64_and_names_what_is_wrong() {
    let value = json!({"id": ID, "task": "t"});
    let raw = value.to_string();
    let padded = base64::engine::general_purpose::URL_SAFE.encode(&raw);
    let unpadded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&raw);
    assert_eq!(decode(&padded), Ok(value.clone()));
    assert_eq!(decode(&unpadded), Ok(value.clone()));
    // Surrounding whitespace (a trailing newline from a shell) is trimmed.
    assert_eq!(decode(&format!("  {unpadded}\n")), Ok(value));
    assert_eq!(decode("%%%"), Err("the request is not base64".to_string()));
    // Standard-alphabet characters are not URL-safe base64.
    assert_eq!(decode("+/+/"), Err("the request is not base64".to_string()));
    let text = base64::engine::general_purpose::URL_SAFE.encode("not json");
    assert_eq!(decode(&text), Err("the request is not JSON".to_string()));
}

#[test]
fn a_cancel_leaves_only_a_task_that_has_not_finished_changed() {
    assert_eq!(cancelled("queued"), "cancelled");
    assert_eq!(cancelled("interrupted"), "cancelled");
    assert_eq!(cancelled("running"), "cancel-requested");
    for finished in ["done", "failed", "cancelled", "cancel-requested", ""] {
        assert_eq!(cancelled(finished), finished);
    }
}

#[test]
fn a_task_sent_again_is_matched_on_base_task_and_sender_and_answered_with_its_status() {
    let base = "a".repeat(40);
    let sent = |sender: &str, task: &str, base: &str| {
        json!({"id": ID, "base": base, "task": task, "remote": {"sender": sender}, "status": "running"})
    };
    let existing = sent("node-a", "do it", &base);
    assert_eq!(held(&existing, &sent("node-a", "do it", &base)), Ok(json!({"status": "running", "note": "this node already holds it"})));
    // A record with no status answers "queued".
    let mut bare = existing.clone();
    bare["status"] = json!("");
    assert_eq!(held(&bare, &sent("node-a", "do it", &base)).map(|reply| reply["status"].clone()), Ok(json!("queued")));
    bare.as_object_mut().map(|map| map.remove("status"));
    assert_eq!(held(&bare, &sent("node-a", "do it", &base)).map(|reply| reply["status"].clone()), Ok(json!("queued")));
    // Each of the three keys alone makes it another task under the same id.
    for other in [sent("node-b", "do it", &base), sent("node-a", "other", &base), sent("node-a", "do it", &"b".repeat(40))] {
        let error = held(&existing, &other).expect_err("another task under the same id");
        assert!(error.contains(&format!("a task {ID} already exists on this node")), "{error}");
    }
}

#[test]
fn the_submit_note_says_whether_the_node_starts_it_now_or_in_its_next_window() {
    let (places, _) = node("note");
    let (start, end, text) = window(&places);
    let in_note = window_note(&places, start);
    assert!(in_note.starts_with("this node's night run starts it within a minute"), "{in_note}");
    assert!(in_note.contains(&text), "{in_note}");
    // One minute before the start is outside (the end is exclusive, the window is half-open).
    let before = start - chrono::TimeDelta::minutes(1);
    if !inside(before, start, end) {
        let out_note = window_note(&places, before);
        assert!(out_note.starts_with("outside this node's window"), "{out_note}");
        assert!(out_note.contains(&text), "{out_note}");
    }
    assert!(!inside(end, start, end) || start > end, "the end of a window is not inside it");
}

#[test]
fn check_fills_defaults_and_clips_what_the_sender_wrote() {
    let (places, base) = node("defaults");
    // No author, no sender name, an empty test command: the node's defaults and a null test.
    let mut bare = request(ID, &base, "task text");
    bare["author"] = json!({});
    bare["sender_name"] = json!("");
    bare["test"] = json!("");
    let record = check(&places, &bare).expect("accepted");
    assert_eq!(record["author"], json!({"name": "Ragon Night Shift", "email": "ragon-night@localhost"}));
    assert_eq!(record["history"][0]["note"], "from ?");
    assert!(record["test"].is_null(), "{record}");
    assert_eq!(record["status"], "queued");
    assert_eq!(record["attempts"], 0);
    assert_eq!(record["nudges"], 0);
    // A request without an `author` object at all is the same.
    let mut none = request(ID, &base, "task text");
    none.as_object_mut().map(|map| map.remove("author"));
    assert_eq!(check(&places, &none).expect("accepted")["author"]["name"], "Ragon Night Shift");

    // Long names are clipped by characters (not bytes), a test command is kept.
    let mut long = request(ID, &base, "task text");
    long["author"] = json!({"name": "é".repeat(150), "email": "e".repeat(300)});
    long["sender"] = json!("s".repeat(150));
    long["sender_name"] = json!("n".repeat(150));
    long["test"] = json!("cargo test");
    let record = check(&places, &long).expect("accepted");
    assert_eq!(record["author"]["name"].as_str().map(|s| s.chars().count()), Some(100));
    assert_eq!(record["author"]["email"].as_str().map(str::len), Some(200));
    assert_eq!(record["remote"]["sender"].as_str().map(str::len), Some(100));
    assert_eq!(record["remote"]["sender_name"].as_str().map(str::len), Some(100));
    assert_eq!(record["history"][0]["note"].as_str().map(str::len), Some("from ".len() + 80));
    assert_eq!(record["test"], "cargo test");
    // An air-gap level that is exactly "off" passes; a missing one passes too.
    let mut missing = request(ID, &base, "task text");
    missing.as_object_mut().map(|map| map.remove("airgapped"));
    assert!(check(&places, &missing).is_ok());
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
    let (places, _base) = node("window-fallback");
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
    let (places, _base) = node("window-note");
    std::fs::write(&places.config, "[night]\nwindow = \"22:00-06:00\"\n").unwrap_or_default();
    let at = |text: &str| NaiveTime::parse_from_str(text, "%H:%M").unwrap_or_default();
    assert_eq!(window_note(&places, at("23:00")), "this node's night run starts it within a minute (its window is 22:00-06:00)");
    assert_eq!(window_note(&places, at("12:00")), "outside this node's window (22:00-06:00); the task is worked in its next night run");
    // The end of the window is outside it.
    assert!(window_note(&places, at("06:00")).starts_with("outside"));
}
