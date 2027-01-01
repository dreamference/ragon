//! `ragon night run` against a fake `ragon` (as `tests/test_night_shift.py` does): a shell script
//! that plays one scripted turn per `exec` call and runs `sandbox -- cmd` as given.

use super::*;
#[cfg(unix)]
use crate::night::Request;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-night-run-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap_or_default();
    dir
}

/// A repository with one commit and an identity of its own, the queue directory, and a fake
/// `ragon` whose `exec` calls play `modes` in order (one line per call, nudges included):
/// `change` writes hello.txt, `broken` also writes BROKEN, `nothing` answers and changes nothing,
/// `stall` promises the change and makes none.
#[cfg(unix)]
fn setup(name: &str, modes: &[&str]) -> (PathBuf, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt as _;
    let root = scratch(name);
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap_or_default();
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "t@t"],
        vec!["config", "user.name", "t"],
        vec!["commit", "-q", "--allow-empty", "-m", "init"],
    ] {
        let _ = Command::new("git").arg("-C").arg(&repo).args(&args).output();
    }
    let repo = night::native_path(repo.canonicalize().unwrap_or(repo));
    std::fs::write(root.join("modes"), modes.join("\n") + "\n").unwrap_or_default();
    let fake = root.join("ragon");
    let script = r#"#!/bin/sh
root='ROOT'
echo "$*" >> "$root/calls"
echo "$1 $DREAMFERENCE_RAGON_CLASS $DREAMFERENCE_VLLM_HOST" >> "$root/env"
if [ "$1" = sandbox ]; then
  while [ "$1" != "--" ]; do shift; done
  shift
  exec "$@"
fi
n=$(grep -c '^exec' "$root/calls")
mode=$(sed -n "${n}p" "$root/modes")
last=''; wt=''
while [ $# -gt 0 ]; do
  case "$1" in
    -o) last=$2; shift 2 ;;
    -C) wt=$2; shift 2 ;;
    *) shift ;;
  esac
done
echo "{\"type\":\"thread.started\",\"thread_id\":\"thread-$n\"}"
case "$mode" in
  change) echo "call $n" > "$wt/hello.txt"; msg='Changed hello.txt.' ;;
  broken) echo "call $n" > "$wt/hello.txt"; touch "$wt/BROKEN"; msg='Changed hello.txt.' ;;
  unstaged)
    echo "call $n" > "$wt/hello.txt"
    mkdir "$wt/nested" && git -C "$wt/nested" init -q || exit 1
    msg='Changed hello.txt.'
    ;;
  stall) msg="I'll make the change now." ;;
  unrecorded) echo "call $n" > "$wt/hello.txt"; for f in "$root"/night/tasks/*.lock; do rm "$f"; mkdir "$f"; done; msg='Changed hello.txt.' ;;
  held) mkdir "$wt/held"; echo x > "$wt/held/file"; echo held/ >> "$root/repo/.git/info/exclude"; chmod 500 "$wt/held"; msg='Nothing needed changing.' ;;

  commit)
    echo "call $n" > "$wt/hello.txt"
    git -C "$wt" add hello.txt && git -C "$wt" commit -q -m own && git -C "$wt" rev-parse HEAD > "$root/own" || exit 1
    msg='Nothing needed changing.'
    ;;
  held) mkdir "$wt/held"; echo x > "$wt/held/file"; echo held/ >> "$root/repo/.git/info/exclude"; chmod 500 "$wt/held"; msg='Nothing needed changing.' ;;
  *) msg='Nothing needed changing.' ;;
esac
printf '%s' "$msg" > "$last"
echo '{"type":"turn.completed"}'
"#
    .replace("ROOT", &root.to_string_lossy());
    std::fs::write(&fake, script).unwrap_or_default();
    let _ = std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755));
    (repo, root.join("night"), fake)
}

#[cfg(unix)]
fn queue(dir: &Path, repo: &Path, test: Option<&str>, task: &str) -> String {
    let request = Request::Add { test: test.map(str::to_string), on: None, best_of: None, task: task.to_string() };
    let lines = night::run(dir, request, repo);
    lines[0].split_whitespace().nth(1).unwrap_or_default().to_string()
}

#[cfg(unix)]
fn options(fake: &Path) -> Options {
    let mut options = Options::new(fake.to_path_buf());
    options.task_timeout = Duration::from_secs(60);
    options.test_timeout = Duration::from_secs(60);
    options
}

#[cfg(unix)]
fn task(dir: &Path, id: &str) -> Value {
    night::read_task(&dir.join("tasks").join(format!("{id}.json"))).unwrap_or_default()
}

#[cfg(unix)]
fn branches(repo: &Path) -> String {
    git(repo, &["branch", "--list", "night/*"]).unwrap_or_default()
}

/// ragon-tracker #1111: no attempt looks for the model server itself, and its requests are of the
/// background class.
#[cfg(unix)]
#[test]
fn every_attempt_uses_the_primarys_address_in_the_background_class() {
    let (repo, dir, fake) = setup("class", &["stall", "change", "change", "change"]);
    let id = queue(&dir, &repo, Some("test ! -f BROKEN"), "Add hello.txt");
    let mut options = options(&fake);
    options.host = Some("http://192.0.2.7:8000".to_string());
    assert_eq!(run(&dir, &options).lines[0], format!("{id}: done"));
    let env = read(&dir.parent().unwrap_or(&dir).join("env"));
    assert_eq!(env.lines().filter(|line| line.starts_with("exec ")).count(), 4, "three attempts and a nudge: {env}");
    assert!(env.lines().all(|line| line.ends_with(" background http://192.0.2.7:8000")), "{env}");
}

#[cfg(unix)]
#[test]
fn three_attempts_the_regression_filter_keeps_the_one_whose_tests_pass() {
    let (repo, dir, fake) = setup("filter", &["broken", "change", "broken"]);
    let id = queue(&dir, &repo, Some("test ! -f BROKEN"), "Add hello.txt");
    let outcome = run(&dir, &options(&fake));
    assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
    assert_eq!(outcome.lines[0], format!("{id}: done"));
    let record = task(&dir, &id);
    let best = &record["result"]["best_of"];
    assert_eq!(best["ran"], 3);
    assert_eq!(best["chosen"], 2);
    assert_eq!(best["stage"], "regression filter");
    assert_eq!(best["survivors"], json!(["a2"]));
    assert_eq!(best["attempts"][0]["test_result"], "failed (exit 1)");
    assert_eq!(best["attempts"][1]["test_result"], "passed");
    assert_eq!(record["result"]["branch"], format!("night/{id}"));
    assert_eq!(record["result"]["test_result"], "passed");
    // One branch is left, holding attempt 2's change, committed; the attempts' worktrees are gone.
    assert_eq!(branches(&repo).trim(), format!("night/{id}"));
    let shown = git(&repo, &["show", &format!("night/{id}:hello.txt")]).unwrap_or_default();
    assert_eq!(shown, "call 2");
    let subject = git(&repo, &["log", "-1", "--format=%s", &format!("night/{id}")]).unwrap_or_default();
    assert_eq!(subject, "night: Add hello.txt");
    assert!(std::fs::read_dir(dir.join("worktrees")).map(|d| d.count()).unwrap_or(0) == 0);
    // The discarded attempts' diffs are kept for `apply --attempt N`.
    assert!(read(&dir.join("logs").join(format!("{id}-a1.diff"))).contains("BROKEN"));
    // The readers of the Python runner's records read this one.
    let report = read(outcome.report.as_deref().unwrap_or(Path::new("/nonexistent")));
    assert!(report.starts_with("# Night Shift — "), "{report}");
    assert!(report.contains(&format!("- {id} (ready to apply): Add hello.txt — finished, its changes are on a branch")), "{report}");
    assert!(report.contains("- Best of 3: 3 of 3 attempts ran; chose attempt 2 by regression filter"), "{report}");
    assert!(report.contains("(deciding stage: the tests removed every other attempt)"), "{report}");
    assert!(report.contains("  - Attempt 1: candidate, 2 files changed, 1 insertion(+), tests failed (exit 1)"), "{report}");
    let shown = night::run(&dir, Request::Report, &repo);
    assert!(shown.iter().any(|line| *line == format!("### {id} — done")), "{shown:?}");
    let applied = night::run(&dir, Request::Apply(id.clone()), &repo);
    assert!(applied.iter().any(|line| line.contains("hello.txt")), "{applied:?}");
    assert_eq!(read(&repo.join("hello.txt")).trim(), "call 2");
    // The fake saw three execs and three sandboxed test runs.
    let calls = read(&dir.parent().unwrap_or(&dir).join("calls"));
    assert_eq!(calls.lines().filter(|l| l.starts_with("exec")).count(), 3);
    assert_eq!(calls.lines().filter(|l| l.starts_with("sandbox")).count(), 3);
}

#[cfg(unix)]
#[test]
fn a_failed_status_write_is_not_reported_as_done() {
    let (repo, dir, fake) = setup("unrecorded", &["unrecorded"]);
    let id = queue(&dir, &repo, None, "Add hello.txt");
    let outcome = run(&dir, &options(&fake));
    assert_eq!(task(&dir, &id)["status"], "running", "the fixture did not make the final write fail");
    assert!(!outcome.lines.contains(&format!("{id}: done")), "{:?}", outcome.lines);
    let said = format!("{id}: could not record done: ");
    assert!(outcome.lines.iter().any(|line| line.starts_with(&said)), "{:?}", outcome.lines);
    let report = read(outcome.report.as_deref().unwrap_or(Path::new("/nonexistent")));
    assert!(report.contains("1 not recorded"), "{report}");
    assert!(report.contains(&format!("- {id} (needs a look): Add hello.txt — ")), "{report}");
    assert!(report.contains("could not record done: could not lock"), "{report}");
    assert!(!report.contains("finished, its changes are on a branch") && !report.contains("ready to apply"), "{report}");
    assert!(!report.contains(&format!("ragon night apply {id}` brings it")), "{report}");
    // The committed change stays findable.
    assert!(report.contains(&format!("- Branch: `night/{id}`")), "{report}");
}

#[cfg(unix)]
#[test]
fn an_attempt_whose_staging_fails_is_not_a_candidate_and_names_the_error() {
    let (repo, dir, fake) = setup("staging-fails", &["unstaged", "change"]);
    let id = queue(&dir, &repo, Some("test -f hello.txt"), "Add hello.txt");
    let mut options = options(&fake);
    options.best_of = 2;
    let outcome = run(&dir, &options);
    let record = task(&dir, &id);
    let best = &record["result"]["best_of"];
    assert_eq!(best["attempts"][0]["status"], "failed", "{best}");
    let hint = best["attempts"][0]["hint"].as_str().unwrap_or_default();
    assert!(hint.contains("git add") && hint.contains("nested"), "{hint}");
    assert_eq!(outcome.lines[0], format!("{id}: done"));
    assert_eq!(best["chosen"], 2);
    let shown = git(&repo, &["show", &format!("night/{id}:hello.txt")]).unwrap_or_default();
    assert_eq!(shown, "call 2");
}

#[cfg(unix)]
#[test]
fn with_no_test_command_the_judge_decides_between_the_attempts() {
    let (repo, dir, fake) = setup("judge", &["change", "change", "change"]);
    let id = queue(&dir, &repo, None, "Add hello.txt");
    let mut options = options(&fake);
    // Prefers the patch that writes "call 3".
    options.judge = Some(Box::new(|_issue: &str, a: &str, b: &str| {
        let rate = |patch: &str| if patch.contains("+call 3") { 9.0 } else { 3.0 };
        Some((rate(a), rate(b)))
    }));
    let outcome = run(&dir, &options);
    assert_eq!(outcome.lines[0], format!("{id}: done"));
    let best = &task(&dir, &id)["result"]["best_of"];
    assert_eq!(best["stage"], "judge");
    assert_eq!(best["chosen"], 3);
    assert!(best["judge_calls"].as_u64().unwrap_or(0) >= 3, "{best}");
    assert!(best["reason"].as_str().unwrap_or_default().starts_with("no test command, so the judge alone decided"));
    assert_eq!(git(&repo, &["show", &format!("night/{id}:hello.txt")]).unwrap_or_default(), "call 3");
}

#[cfg(unix)]
#[test]
fn a_stalled_attempt_is_nudged_and_the_only_change_needs_no_comparison() {
    // Attempt 1 stalls and acts on the nudge; attempts 2 and 3 change nothing.
    let (repo, dir, fake) = setup("only", &["stall", "change", "nothing", "nothing"]);
    let id = queue(&dir, &repo, None, "Add hello.txt");
    let outcome = run(&dir, &options(&fake));
    assert_eq!(outcome.lines[0], format!("{id}: done"));
    let record = task(&dir, &id);
    assert_eq!(record["result"]["best_of"]["stage"], "only candidate");
    assert_eq!(record["result"]["best_of"]["chosen"], 1);
    assert_eq!(record["result"]["nudges"], 1);
    let calls = read(&dir.parent().unwrap_or(&dir).join("calls"));
    assert!(calls.contains(&format!("resume thread-1 {NUDGE}")), "{calls}");
}

/// #5404: a night removes its own worktrees only. A worktree of the user whose folder is elsewhere for
/// now keeps its git data, and with it the commits no branch has.
#[cfg(unix)]
#[test]
fn a_night_keeps_the_git_data_of_a_moved_worktree() {
    let (repo, dir, fake) = setup("moved", &["change", "nothing", "nothing"]);
    let (own, away) = (repo.with_file_name("own"), repo.with_file_name("away"));
    git_checked(&repo, &["worktree", "add", "-q", "--detach", &own.to_string_lossy()]).unwrap();
    git_checked(&own, &["commit", "-q", "--allow-empty", "-m", "only here"]).unwrap();
    let commit = git(&own, &["rev-parse", "HEAD"]).unwrap();
    std::fs::rename(&own, &away).unwrap();

    let id = queue(&dir, &repo, None, "Add hello.txt");
    assert_eq!(run(&dir, &options(&fake)).lines[0], format!("{id}: done"));

    // The attempts' own entries are gone, and only those.
    assert_eq!(branches(&repo).trim(), format!("night/{id}"));
    let listed = git(&repo, &["worktree", "list", "--porcelain"]).unwrap_or_default();
    assert!(!listed.contains(&format!("{id}-a")), "{listed}");
    std::fs::rename(&away, &own).unwrap();
    assert_eq!(git(&own, &["rev-parse", "HEAD"]), Some(commit), "the moved worktree lost its git data");
}

#[cfg(unix)]
#[test]
fn attempts_that_change_nothing_leave_no_branch() {
    let (repo, dir, fake) = setup("nothing", &["nothing", "stall", "nothing"]);
    let id = queue(&dir, &repo, None, "Add hello.txt");
    let mut options = options(&fake);
    options.nudges = 0;
    let outcome = run(&dir, &options);
    assert_eq!(outcome.lines[0], format!("{id}: stalled"));
    assert!(branches(&repo).trim().is_empty());
    let report = read(outcome.report.as_deref().unwrap_or(Path::new("/nonexistent")));
    assert!(report.contains("- Best of 3: 3 of 3 attempts ran; none chosen"), "{report}");
    assert!(report.contains("- Last message: Nothing needed changing."), "{report}");
}

#[cfg(unix)]
#[test]
fn an_attempt_that_committed_itself_keeps_its_commit_under_a_ref() {
    let (repo, dir, fake) = setup("own-commit", &["commit"]);
    let id = queue(&dir, &repo, None, "Add hello.txt");
    let mut options = options(&fake);
    options.best_of = 1;
    options.nudges = 0;
    let outcome = run(&dir, &options);
    let root = repo.parent().unwrap_or(&repo);
    let own = read(&root.join("own")).trim().to_string();
    assert!(!own.is_empty(), "the stand-in made no commit: {:?}", outcome.lines);
    let refs = git(&repo, &["for-each-ref", "--format=%(refname)", "--contains", &own]).unwrap_or_default();
    let name = refs.lines().next().unwrap_or_default();
    assert!(!name.is_empty(), "the agent's own commit went with its branch: {:?}", outcome.lines);
    assert!(task(&dir, &id)["history"].to_string().contains(name), "no note names {name}: {}", task(&dir, &id));
}

#[test]
fn a_held_runner_lock_stops_a_second_run() {
    let dir = scratch("lock").join("night");
    std::fs::create_dir_all(&dir).unwrap_or_default();
    let held = runner_lock(&dir).ok().flatten();
    assert!(held.is_some());
    let outcome = run(&dir, &Options::new(PathBuf::from("ragon")));
    assert_eq!((outcome.lines, outcome.code), (vec![HELD.to_string()], 1));
    if let Some(held) = held {
        // Unlocked, not only closed: a test forking beside this one may hold a copy of the descriptor.
        let _ = held.unlock();
    }
    // Read once it is let go: on Windows a held lock keeps other handles from reading the file.
    assert_eq!(read(&dir.join("runner.lock")), HOLDER);
    let outcome = run(&dir, &Options::new(PathBuf::from("ragon")));
    assert_eq!(outcome.lines, vec!["Nothing queued.".to_string()]);
    assert_eq!(read(&dir.join("runner.lock")), HOLDER);
}

#[test]
fn the_tournament_gives_every_candidate_two_comparisons_and_reads_ratings() {
    let mut rng = StdRng::seed_from_u64(seed("t"));
    let mut seen = Vec::new();
    let points = tournament(5, &mut rng, |a, b| {
        seen.push((a.min(b), a.max(b)));
        Some((a as f64, b as f64))
    });
    let mut sorted = seen.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), seen.len(), "a pair was played twice: {seen:?}");
    for i in 0..5 {
        assert!(seen.iter().filter(|(a, b)| *a == i || *b == i).count() >= 2, "{seen:?}");
    }
    assert!(points[4] > points[0], "{points:?}");
    assert_eq!(ratings("ok\nRATING_A: **7\nRATING_B: 12"), Some((7.0, 10.0)));
    assert_eq!(ratings("RATING_A: 3"), None);
}

#[test]
fn durations_and_sizes_read_as_the_night_table_writes_them() {
    assert_eq!(duration("90m"), Some(Duration::from_secs(5400)));
    assert_eq!(duration("2h"), Some(Duration::from_secs(7200)));
    assert_eq!(duration("x"), None);
    assert_eq!(bytes("8G"), Some(8 << 30));
    assert_eq!(bytes("512M"), Some(512 << 20));
}

#[test]
fn runnable_puts_ranked_tasks_first_in_rank_order() {
    let dir = scratch("rank");
    let tasks = dir.join("tasks");
    std::fs::create_dir_all(&tasks).unwrap_or_default();
    for (id, rank) in [("a", None), ("b", Some(1)), ("c", Some(0)), ("d", None)] {
        let mut task = json!({"id": id, "status": "queued"});
        if let Some(rank) = rank {
            task["rank"] = json!(rank);
        }
        std::fs::write(tasks.join(format!("{id}.json")), task.to_string()).unwrap_or_default();
    }
    let ids: Vec<String> = runnable(&dir, None, None).iter().map(|task| night::text(task, "id")).collect();
    assert_eq!(ids, ["c", "b", "a", "d"]);
}

/// A one-shot HTTP stub of a Model Gate with accounts: 401 without `Authorization: Bearer key`,
/// else a completion saying `RATING_A: 3`. Padded replies use connection-close framing.
fn gate_stub(key: &'static str, requests: usize, reply_size: Option<usize>) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        for _ in 0..requests {
            let (mut stream, _) = listener.accept().unwrap();
            let mut seen = Vec::new();
            let mut buf = [0u8; 4096];
            while !String::from_utf8_lossy(&seen).contains("}\n") && !seen.ends_with(b"}") {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                seen.extend_from_slice(&buf[..n]);
            }
            let text = String::from_utf8_lossy(&seen).to_lowercase();
            let reply = if text.contains(&format!("authorization: bearer {key}")) {
                let body = r#"{"choices":[{"message":{"content":"RATING_A: 3\nRATING_B: 8"}}]}"#;
                match reply_size {
                    Some(size) => {
                        let padding = " ".repeat(size - body.len());
                        format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{body}{padding}")
                    }
                    None => format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()),
                }
            } else {
                let body = r#"{"error":"auth refused"}"#;
                format!("HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
            };
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    (url, handle)
}

#[test]
fn the_judge_request_carries_the_service_key_a_gate_with_accounts_demands() {
    let (url, handle) = gate_stub("sk-ragon-test", 2, None);
    let body = json!({"model": "m", "messages": []});
    assert_eq!(ask_judge(url.clone(), None, body.clone()), None, "no key: the gate refuses");
    let answer = ask_judge(url, Some("sk-ragon-test".into()), body).expect("the key is accepted");
    assert_eq!(ratings(&answer), Some((3.0, 8.0)));
    handle.join().unwrap();
}

#[test]
fn the_judge_only_attaches_the_key_to_https_or_direct_loopback() {
    use reqwest::header::AUTHORIZATION;

    let body = json!({"model": "m", "messages": []});
    for (url, key, signed) in [
        ("http://model.invalid", Some("fixture-key"), false),
        ("http://localhost.model.invalid", Some("fixture-key"), false),
        ("https://model.invalid", Some("fixture-key"), true),
        ("http://localhost", Some("fixture-key"), true),
        ("http://127.0.0.1", Some("fixture-key"), true),
        ("http://[::1]", Some("fixture-key"), true),
        ("https://model.invalid", None, false),
    ] {
        let (_, request) = judge_request(url, key.map(str::to_string), &body).unwrap();
        assert_eq!(request.headers().get("X-Ragon-Class").unwrap(), "background");
        assert_eq!(
            request.headers().get(AUTHORIZATION).and_then(|value| value.to_str().ok()),
            signed.then_some("Bearer fixture-key"),
            "{url}"
        );
    }
}

fn check_judge_reply_limit(size: usize, expected: Option<(f64, f64)>, bearer: &str) {
    let (url, handle) = gate_stub("sk-ragon-test", 1, Some(size));
    let started = Instant::now();
    let reply = ask_judge(url.clone(), Some(bearer.into()), json!({"model": "m"}));
    handle.join().unwrap();
    assert_eq!(
        reply.as_deref().and_then(ratings),
        expected,
        "body size {size}, judge stub {url}, request took {:?}",
        started.elapsed()
    );
}

#[test]
fn judge_reply_byte_limit_applies_without_a_content_length() {
    let limit = 1024 * 1024;
    for (size, expected) in [(limit, Some((3.0, 8.0))), (limit + 1, None)] {
        check_judge_reply_limit(size, expected, "sk-ragon-test");
    }
}

/// A model server that lists `served` (behind an adapter of it) in a body of `listing_size` bytes,
/// framed by connection close, then rates two solutions. Returns the model each rating was asked of.
fn model_server_stub(listing_size: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let mut asked = Vec::new();
        loop {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            // A TLS greeting is no request of a client that speaks plain HTTP.
            if reader.read_line(&mut request).is_err() {
                continue;
            }
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some(value) = header.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut sent = vec![0; length];
            reader.read_exact(&mut sent).unwrap();
            let reply = if request.starts_with("GET /v1/models ") {
                let listing = r#"{"data":[{"id":"adapter","parent":"served"},{"id":"served"}]}"#;
                format!("{listing}{}", " ".repeat(listing_size - listing.len()))
            } else if request.starts_with("POST /v1/chat/completions ") {
                let sent: Value = serde_json::from_slice(&sent).unwrap();
                asked.push(sent["model"].as_str().unwrap_or_default().to_string());
                r#"{"choices":[{"message":{"content":"RATING_A: 3\nRATING_B: 8"}}]}"#.to_string()
            } else {
                return asked;
            };
            // A reader that stops at its limit closes the connection early.
            let _ = write!(reader.get_mut(), "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{reply}");
        }
    });
    (host, handle)
}

fn check_model_list_limit(size: usize, expected: Option<(f64, f64)>, logs: &Path) {
    use std::io::Write as _;
    let (host, handle) = model_server_stub(size);
    let started = Instant::now();
    let judge = server_judge(&host, logs, None);
    let discovery = started.elapsed();
    let present = judge.is_some();
    let rated = judge.and_then(|judge| judge("issue", "a", "b"));
    let mut stop = std::net::TcpStream::connect(host.trim_start_matches("http://")).unwrap();
    stop.write_all(b"GET /stop HTTP/1.1\r\n\r\n").unwrap();
    let asked = handle.join().unwrap();
    let evidence = format!(
        "model list of {size} bytes, stub {host}/v1/models, discovery took {discovery:?}, \
         models asked: {asked:?}, judge log: {}",
        logs.join("judge.jsonl").display()
    );
    assert_eq!(present, expected.is_some(), "{evidence}");
    assert_eq!(rated, expected, "{evidence}");
    assert_eq!(
        asked,
        expected.map(|_| "served".to_string()).into_iter().collect::<Vec<_>>(),
        "{evidence}"
    );
}

#[test]
fn a_model_list_over_the_byte_limit_gives_no_judge() {
    let limit = 1024 * 1024;
    let logs = scratch("model-list-limit");
    for (size, expected) in [(limit, Some((3.0, 8.0))), (limit + 1, None)] {
        check_model_list_limit(size, expected, &logs);
    }
    std::fs::remove_dir_all(logs).unwrap();
}

#[test]
fn judge_byte_limit_failures_report_the_stub_and_judge_log() {
    let limit = 1024 * 1024;
    let expected = Some((3.0, 8.0));
    // The real judge call rejects an unauthorized request and an oversized model listing.
    let reply = std::panic::catch_unwind(|| check_judge_reply_limit(limit, expected, "rejected"))
        .unwrap_err();
    let logs = scratch("model-list-limit-failure");
    let listing = std::panic::catch_unwind(|| check_model_list_limit(limit + 1, expected, &logs))
        .unwrap_err();
    std::fs::remove_dir_all(&logs).unwrap();
    let reply = reply.downcast_ref::<String>().unwrap();
    let listing = listing.downcast_ref::<String>().unwrap();
    assert!(reply.contains("/v1/chat/completions"), "missing judge stub in: {reply}");
    assert!(listing.contains("/v1/models"), "missing model stub in: {listing}");
    assert!(
        listing.contains(logs.join("judge.jsonl").to_str().unwrap()),
        "missing judge log location in: {listing}"
    );
}

#[test]
fn with_a_sign_in_only_its_proven_primary_is_asked_to_judge() {
    use std::io::Write as _;
    let logs = scratch("judge-bound");
    let home = crate::auth::ragon_home().unwrap();
    let record = crate::auth::store::Primary {
        primary_id: "p1".into(), primary_name: "p1".into(), authority_sha256: "ab".repeat(32),
        machine_sha256: None, kind: None, generation: None, key_mark: None,
    };
    crate::auth::store::bind(&home, None, record, false).unwrap();
    let (host, handle) = model_server_stub(4096);
    let judge = server_judge(&host, &logs, None).unwrap();
    assert_eq!(judge("issue", "a", "b"), None);
    let mut stop = std::net::TcpStream::connect(host.trim_start_matches("http://")).unwrap();
    stop.write_all(b"GET /stop HTTP/1.1\r\n\r\n").unwrap();
    assert!(handle.join().unwrap().is_empty(), "nothing was sent to a server that proved nothing");
}

#[test]
fn private_ca_primary_judges_without_preloaded_trust() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let server = runtime.block_on(async {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"id": "served"}]
            })))
            .mount(&server)
            .await;
        server
    });
    let info = json!({"node_id": "p1", "primary_id": "p1", "accounts": false, "follows": null});
    let gate = crate::test_tls_gate::TlsGate::with_info(&server.uri(), Some(info.to_string()));
    let home = crate::auth::ragon_home().unwrap();
    crate::auth::test_sign_in::sign_in(&home, "p1", &gate.ca_pem, None);

    let logs = tempfile::tempdir().unwrap();
    assert!(
        server_judge(&gate.gate, logs.path(), None).is_some(),
        "the stored primary binding should allow model discovery in a fresh process"
    );
}

#[test]
fn the_primary_signed_in_to_judges_and_gets_its_own_bearer() {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let server = runtime.block_on(async {
        let server = MockServer::start().await;
        let models = json!({"data": [{"id": "served"}]});
        Mock::given(method("GET")).and(path("/v1/models")).respond_with(ResponseTemplate::new(200).set_body_json(models)).mount(&server).await;
        let rated = json!({"choices": [{"message": {"content": "RATING_A: 3\nRATING_B: 8"}}]});
        Mock::given(method("POST")).and(path("/v1/chat/completions")).and(header("authorization", "Bearer night-account"))
            .respond_with(ResponseTemplate::new(200).set_body_json(rated)).mount(&server).await;
        server
    });
    let info = json!({"node_id": "p1", "primary_id": "p1", "accounts": true, "follows": null});
    let gate = crate::test_tls_gate::TlsGate::with_info(&server.uri(), Some(info.to_string()));
    let home = crate::auth::ragon_home().unwrap();
    let entry = crate::auth::test_sign_in::account_entry("p1", "night-account", "refresh");
    crate::auth::test_sign_in::sign_in(&home, "p1", &gate.ca_pem, Some(&entry));
    crate::proxy::trust_node_ca(gate.ca_pem.as_bytes(), Some("p1"), &gate.gate);
    let logs = scratch("judge-proven");
    let judge = server_judge(&gate.gate, &logs, None).unwrap();
    assert_eq!(judge("issue", "a", "b"), Some((3.0, 8.0)));

    // A key of the run binds as a sign-in does: a server that proves nothing gets no question.
    let signed_in = crate::auth::store::primary(&home).unwrap().unwrap();
    assert!(crate::auth::store::sign_out(&home, &signed_in).unwrap());
    // SAFETY: every test here runs in a process of its own.
    unsafe { std::env::set_var("RAGON_API_KEY", "sk-ragon-night") };
    let asked = runtime.block_on(server.received_requests()).unwrap().len();
    assert_eq!(judge("issue", "a", "b"), None);
    assert_eq!(runtime.block_on(server.received_requests()).unwrap().len(), asked);
}

/// The `[night]` timeouts read as `NightShiftSettings.parse_duration` reads them. `apply_config`
/// reads the config file the environment names, so it runs in a child process of its own.
#[test]
fn apply_config_matches_python_duration_rules() {
    const CHILD: &str = "RAGON_TEST_NIGHT_DURATIONS";
    if let Ok(expected) = std::env::var(CHILD) {
        let mut options = Options::new(PathBuf::from("ragon"));
        apply_config(&mut options);
        assert_eq!(format!("{} {}", options.task_timeout.as_secs(), options.test_timeout.as_secs()), expected);
        return;
    }
    let dir = tempfile::tempdir().expect("scratch");
    let config = dir.path().join("config.toml");
    let name = concat!(module_path!(), "::apply_config_matches_python_duration_rules");
    let name = name.split_once("::").map_or(name, |(_, name)| name);
    let defaults = format!("{} {}", DEFAULT_TASK_TIMEOUT.as_secs(), DEFAULT_TEST_TIMEOUT.as_secs());
    for (table, expected) in [
        ("task_timeout = 30\ntest_timeout = \"1.5h\"", "1800 5400"),
        ("task_timeout = \"30\"\ntest_timeout = 10.5", "1800 630"),
        ("task_timeout = \" 45 s\"\ntest_timeout = \"2m\"", "45 120"),
        ("task_timeout = -1\ntest_timeout = nan", defaults.as_str()),
        ("task_timeout = \"soon\"\ntest_timeout = inf", defaults.as_str()),
    ] {
        std::fs::write(&config, format!("[night]\n{table}\n")).expect("config");
        let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", name, "--include-ignored", "--test-threads=1"])
            .env("DREAMFERENCE_CONFIG_PATH", &config)
            .env(CHILD, expected)
            .output()
            .expect("the child test");
        let log = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && log.contains("1 passed"), "{table}: {log}");
    }
}

/// A checkout that cannot be removed (on Windows, one with a file held open; here, a folder
/// without write access) is named in the report; the attempt's own outcome stands.
#[cfg(unix)]
#[test]
fn reports_pending_cleanup_for_a_checkout_that_stays() {
    use std::os::unix::fs::PermissionsExt as _;
    let (repo, dir, fake) = setup("held", &["held", "nothing"]);
    let id = queue(&dir, &repo, None, "Add hello.txt");
    let mut options = options(&fake);
    options.best_of = 2;
    options.nudges = 0;
    let outcome = run(&dir, &options);
    let left = worktrees(&dir, None).join(format!("{id}-a1"));
    let held = left.join("held");
    let stayed = held.join("file").exists();
    let report = read(outcome.report.as_deref().unwrap_or(Path::new("/nonexistent")));
    let _ = std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o700));
    assert!(stayed, "the fixture did not hold the checkout (run as root?)");
    assert_eq!(outcome.lines[0], format!("{id}: no-change"));
    assert!(branches(&repo).trim().is_empty());
    assert_eq!(report.matches("could not be removed").count(), 1, "{report}");
    assert!(report.contains(&format!("its checkout `{}` could not be removed", left.display())), "{report}");
}

#[cfg(unix)]
#[test]
fn missing_local_git_identity_refuses_before_attempts() {
    let (repo, dir, fake) = setup("no-identity", &["change", "change"]);
    let id = queue(&dir, &repo, None, "Add hello.txt");
    // An empty name of the repository's own wins over whatever the machine has configured.
    let _ = Command::new("git").arg("-C").arg(&repo).args(["config", "user.name", ""]).output();
    let mut options = options(&fake);
    options.best_of = 2;
    let outcome = run(&dir, &options);
    assert_eq!(outcome.lines[0], format!("{id}: failed"));
    assert!(!fake.with_file_name("calls").exists(), "an attempt ran");
    let message = task(&dir, &id)["result"]["last_message"].as_str().unwrap_or_default().to_string();
    assert!(message.contains("user.name and user.email"), "{message}");
}
