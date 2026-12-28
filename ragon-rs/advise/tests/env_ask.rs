//! The process environment the launcher hands the hook, and the manual `ragon advise "<question>"`
//! consult: the paths no hook test reaches.
use ragon_advise::stub::{Mode, Stub};
use ragon_advise::{Env, Level, ask};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const ADVICE: &str = r#"{"verdict":"revise","findings":[{"file":"src/a.rs","line":3,"text":"the index is off by one"}],"next_step":"use len() - 1"}"#;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-advise-env-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const VARS: [&str; 14] = [
    "RAGON_ADVISOR_HOME", "CODEX_HOME", "HOME", "USERPROFILE", "RAGON_ADVISOR_URL", "RAGON_ADVISOR_TOKEN", "RAGON_ADVISOR_CA", "RAGON_ADVISOR_PAIR",
    "RAGON_ADVISOR_LEVEL", "DREAMFERENCE_RAGON_CLASS", "RAGON_NIGHT_RUN", "RAGON_AUTOMATION_ID", "RAGON_ADVISOR_WAIT_MS", "RAGON_ADVISOR_QUEUE_WAIT_MS",
];

fn clear() {
    for name in VARS.iter().chain(["RAGON_ADVISOR_SKIP_FILE"].iter()) {
        unsafe { std::env::remove_var(name) };
    }
}
fn set(name: &str, value: &str) {
    unsafe { std::env::set_var(name, value) };
}

/// One test owns the process environment (the tests of a file share it).
#[test]
fn from_process_reads_each_variable_and_ignores_empty_or_unparsable_ones() {
    clear();
    // Nothing set: a node-less env under the default folder, auto level, three minutes.
    set("HOME", "/h");
    let env = Env::from_process();
    assert_eq!(env.home, PathBuf::from("/h/.codex/advisor"));
    assert!(env.url.is_none() && env.token.is_none() && env.ca_file.is_none() && !env.paired);
    assert_eq!(env.level, Level::Auto);
    assert_eq!(env.wait, Duration::from_secs(180));
    assert_eq!(env.skip_file, PathBuf::from("/h/.codex/advisor/skip"));
    // CODEX_HOME beats HOME; an empty RAGON_ADVISOR_HOME is as good as unset; a set one wins.
    set("CODEX_HOME", "/c");
    set("RAGON_ADVISOR_HOME", "");
    assert_eq!(Env::from_process().home, PathBuf::from("/c/advisor"));
    set("RAGON_ADVISOR_HOME", "/a");
    assert_eq!(Env::from_process().home, PathBuf::from("/a"));
    // Node, token, level words (anything else is auto). CA and pairing are never taken from the
    // environment: the launcher derives them from its record of the paired node.
    set("RAGON_ADVISOR_URL", "http://127.0.0.1:1");
    set("RAGON_ADVISOR_TOKEN", "tok");
    set("RAGON_ADVISOR_CA", "/ca.pem");
    set("RAGON_ADVISOR_PAIR", "1");
    let env = Env::from_process();
    assert_eq!((env.url.as_deref(), env.token.as_deref()), (Some("http://127.0.0.1:1"), Some("tok")));
    assert_eq!(env.ca_file, None);
    assert!(!env.paired);
    for (word, level) in [("off", Level::Off), ("verdict", Level::Verdict), ("auto", Level::Auto), ("OFF", Level::Off), (" ", Level::Auto), ("", Level::Auto)] {
        set("RAGON_ADVISOR_LEVEL", word);
        assert_eq!(Env::from_process().level, level, "level word {word:?}");
    }
    // A background task waits twenty minutes; the millisecond override beats it; junk is ignored.
    set("DREAMFERENCE_RAGON_CLASS", "background");
    set("RAGON_NIGHT_RUN", "1");
    assert_eq!(Env::from_process().wait, Duration::from_secs(1200));
    assert_eq!(Env::from_process().hook_timeout_secs(), 1230);
    set("RAGON_ADVISOR_WAIT_MS", "2500");
    set("RAGON_ADVISOR_QUEUE_WAIT_MS", "700");
    let env = Env::from_process();
    assert_eq!((env.wait, env.queue_wait), (Duration::from_millis(2500), Duration::from_millis(700)));
    set("RAGON_ADVISOR_WAIT_MS", "soon");
    set("RAGON_ADVISOR_QUEUE_WAIT_MS", "-5");
    let env = Env::from_process();
    assert_eq!((env.wait, env.queue_wait), (Duration::from_secs(1200), Duration::from_secs(60)));
    set("RAGON_NIGHT_RUN", "0");
    assert_eq!(Env::from_process().wait, Duration::from_secs(180));
    // The skip file can be moved.
    set("RAGON_ADVISOR_SKIP_FILE", "/tmp/skip-me");
    assert_eq!(Env::from_process().skip_file, PathBuf::from("/tmp/skip-me"));
    // A skip pressed after the process started, while it still reads its settings and input, counts.
    let dir = scratch("early-skip");
    let stub = Stub::start(Mode::Never, vec![]);
    let skip = dir.join("skip");
    set("RAGON_ADVISOR_HOME", dir.to_str().unwrap());
    set("RAGON_ADVISOR_SKIP_FILE", skip.to_str().unwrap());
    set("RAGON_ADVISOR_URL", &stub.url());
    set("RAGON_ADVISOR_WAIT_MS", "5000");
    let mut env = Env::from_process();
    env.set_up = true; // no pairing is recorded in this environment, and only a set-up advisor is consulted
    std::fs::write(&skip, "").unwrap();
    assert_eq!(ask(&env, "q", &dir), Err("skipped by the user".to_string()));
    assert!(stub.requests().is_empty());
    // No HOME and no CODEX_HOME: the relative default.
    clear();
    assert_eq!(Env::from_process().home, PathBuf::from(".codex/advisor"));
    // #2973: where HOME and the profile folder differ, both folders are in the one that every part of Ragon takes:
    // the profile on Windows (Git Bash sets a HOME of its own), HOME elsewhere. Without it, or with it empty, the other.
    let (first, second) = if cfg!(windows) { ("USERPROFILE", "HOME") } else { ("HOME", "USERPROFILE") };
    let kept = std::env::var_os("RAGON_ADVISOR_STATE_DIR");
    unsafe { std::env::remove_var("RAGON_ADVISOR_STATE_DIR") };
    set(second, "/second");
    for (value, home) in [(Some("/first"), "/first"), (Some(""), "/second"), (None, "/second")] {
        match value {
            Some(value) => set(first, value),
            None => unsafe { std::env::remove_var(first) },
        }
        assert_eq!(Env::from_process().home, PathBuf::from(home).join(".codex").join("advisor"), "{first}={value:?}");
        let state = PathBuf::from(home).join(".local/share/dreamference/advisor");
        assert_eq!(ragon_advise::setup::state_dir(), Some(state), "{first}={value:?}");
    }
    if let Some(kept) = kept {
        unsafe { std::env::set_var("RAGON_ADVISOR_STATE_DIR", kept) };
    }
    clear();
}

#[test]
fn a_manual_consult_returns_the_advice_and_records_the_call_without_content() {
    let stub = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    let dir = scratch("ask-ok");
    let mut env = Env::new(&dir.join("advisor"));
    env.url = Some(stub.url());
    env.wait = Duration::from_millis(900);
    env.probe_timeout = Duration::from_millis(400);
    let advice = ask(&env, "is the index right?", &dir).unwrap();
    assert_eq!(advice, "- src/a.rs:3: the index is off by one\nNext step: use len() - 1");
    let calls = std::fs::read_to_string(dir.join("advisor/calls.jsonl")).unwrap();
    let line: serde_json::Value = serde_json::from_str(calls.lines().next().unwrap()).unwrap();
    assert_eq!((line["session"].as_str(), line["kind"].as_str(), line["outcome"].as_str(), line["round"].as_u64()), (Some("manual"), Some("manual"), Some("answered"), Some(1)));
    assert!(!calls.contains("off by one") && !calls.contains("index right"));
    // The question is in the request the advisor saw.
    assert!(stub.requests().iter().any(|r| r.body.contains("is the index right?")));
    assert!(!dir.join("advisor/manual.log").exists(), "an answered consult writes no log line");
}

#[test]
fn a_manual_packet_over_budget_records_the_skip_without_contacting_the_node() {
    manual_over_budget("ask-over-budget", "");
}

#[test]
fn advisor_time_limit_manual_packet_over_budget_returns_the_size_reason() {
    manual_over_budget("ask-over-budget-limit", "[features]\nadvisor_time_limit = true");
}

fn manual_over_budget(tag: &str, setting: &str) {
    let stub = Stub::start(Mode::Normal, vec![]);
    let dir = scratch(tag);
    let mut env = Env::new(&dir.join("advisor"));
    env.set_time_limit(&setting.parse().unwrap(), Instant::now());
    env.url = Some(stub.url());
    env.cap_chars = 512;
    assert_eq!(ask(&env, &"é".repeat(1_000), &dir), Err("advisor packet exceeds the size limit".to_string()));

    let log = std::fs::read_to_string(env.home.join("manual.log")).unwrap();
    assert_eq!(log.lines().count(), 1);
    assert!(log.trim_end().ends_with("manual skipped advisor packet exceeds the size limit"));
    let calls = std::fs::read_to_string(env.home.join("calls.jsonl")).unwrap();
    assert_eq!(calls.lines().count(), 1);
    let record: serde_json::Value = serde_json::from_str(calls.trim_end()).unwrap();
    assert_eq!(record["session"], "manual");
    assert_eq!(record["kind"], "manual");
    assert_eq!(record["outcome"], "skipped");
    assert_eq!(record["round"], 1);
    assert!(stub.requests().is_empty());
}

#[test]
fn a_manual_consult_that_gets_no_answer_returns_the_reason_and_logs_it() {
    let dir = scratch("ask-fail");
    let mut env = Env::new(&dir.join("advisor"));
    // No node: the reason is returned, one log line, one call record.
    assert_eq!(ask(&env, "q", &dir), Err("no advisor node".to_string()));
    let log = std::fs::read_to_string(dir.join("advisor/manual.log")).unwrap();
    assert!(log.trim_end().ends_with("manual skipped no advisor node"), "{log}");
    // A dead node and an invalid answer twice.
    let stub = Stub::start(Mode::Dead, vec![]);
    env.url = Some(stub.url());
    env.probe_timeout = Duration::from_millis(400);
    let why = ask(&env, "q", &dir).unwrap_err();
    assert!(why.contains("not answering the probe"), "{why}");
    let stub = Stub::start(Mode::Normal, vec!["nope".into(), "still nope".into()]);
    env.url = Some(stub.url());
    env.wait = Duration::from_millis(900);
    let why = ask(&env, "q", &dir).unwrap_err();
    assert!(why.starts_with("invalid answer after one retry"), "{why}");
    let calls = std::fs::read_to_string(dir.join("advisor/calls.jsonl")).unwrap();
    let outcomes: Vec<String> = calls.lines().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["outcome"].as_str().unwrap().to_string()).collect();
    assert_eq!(outcomes, ["skipped", "skipped", "invalid"]);
    // Air-gap on and the node not the paired one: refused before any request.
    let counting = Stub::start(Mode::Normal, vec![ADVICE.into()]);
    env.url = Some(counting.url());
    env.airgap = true;
    env.paired = false;
    assert!(ask(&env, "q", &dir).unwrap_err().contains("air-gap is on"));
    assert_eq!(counting.completions(), 0);
}

#[test]
fn the_background_wait_requires_the_night_or_automation_environment() {
    // The local and remote Night Shift children and the standalone automation
    // app-server carry the request class together with their runner marker.
    for (class, night, automation, legacy, seconds) in [
        (None, None, None, None, 180),
        (None, None, None, Some("1"), 180),
        (Some("background"), None, None, None, 180),
        (Some("interactive"), Some("1"), Some("scheduled"), None, 180),
        (Some("background"), Some("1"), None, None, 1200),
        (Some("background"), None, Some("scheduled"), None, 1200),
    ] {
        let env = Env::from_vars(None, &|key| match key {
            "DREAMFERENCE_RAGON_CLASS" => class,
            "RAGON_NIGHT_RUN" => night,
            "RAGON_AUTOMATION_ID" => automation,
            "RAGON_ADVISOR_BACKGROUND" => legacy,
            _ => None,
        }.map(str::to_owned));
        assert_eq!(env.wait, Duration::from_secs(seconds), "{class:?} {night:?} {automation:?}");
        assert_eq!(env.hook_timeout_secs(), seconds + 30);
    }
}
