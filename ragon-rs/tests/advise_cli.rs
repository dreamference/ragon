//! `ragon advise` argument handling (src/advise.rs `run_cli`): a hook needs a known event, and anything
//! that is neither a hook, `--status` nor a question is a usage error (exit 2), never a consult.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use ragon_launcher::advise::run_cli;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn no_arguments_is_a_usage_error() {
    assert_eq!(run_cli(&[]), 2);
}

#[test]
fn a_hook_without_an_event_is_a_usage_error() {
    assert_eq!(run_cli(&args(&["--hook"])), 2);
}

#[test]
fn a_hook_with_an_unknown_event_is_a_usage_error() {
    assert_eq!(run_cli(&args(&["--hook", "PreToolUse"])), 2);
    assert_eq!(run_cli(&args(&["--hook", ""])), 2);
}

#[test]
fn an_unknown_flag_is_a_usage_error_not_a_question() {
    assert_eq!(run_cli(&args(&["--bogus"])), 2);
    assert_eq!(run_cli(&args(&["--bogus", "is this a question?"])), 2);
}

mod bound_record {
    use ragon_advise::Env;
    use ragon_advise::setup::{self, Setup};
    use ragon_advise::stub::{Mode, Stub};
    use ragon_launcher::advise::{Discovery, PairedAdvisor, bind_record, export_setup_env_for, register, status};
    use ragon_launcher::node::{Advert, Node};
    use std::path::{Path, PathBuf};

    fn advert(name: &str, address: &str) -> Advert {
        Advert {
            node: Node { node: name.into(), name: name.into(), address: address.into(), model_port: 8000, ..Node::default() },
            advisor: true,
            ..Advert::default()
        }
    }

    fn installed(url: &str, ca: &str) -> Setup {
        Setup { installed: true, url: url.into(), ca_file: ca.into(), pair: Some("pair-1".into()), chain: false }
    }

    fn env() -> ragon_advise::Env {
        let home = std::env::temp_dir().join("ragon-advise-bound-record-test");
        ragon_advise::Env::new(&home)
    }

    #[test]
    fn the_resolved_record_must_be_the_recorded_setup() {
        let pin = PathBuf::from("/pins/box-a/ca.pem");
        let found = || Discovery { paired: vec![PairedAdvisor { advert: advert("box-a", "box-a.test"), pin: pin.clone() }], unpaired: Vec::new() };
        let mut same = env();
        bind_record(&mut same, &installed("https://box-a.test:8000", "/pins/box-a/ca.pem"), None, found);
        assert!(same.set_up && same.paired && same.url.as_deref() == Some("https://box-a.test:8000"));
        assert_eq!(same.ca_file, Some(pin.clone()));
        // A legitimately paired discovery result for another address or CA is not what the setup recorded.
        let mut other_address = env();
        bind_record(&mut other_address, &installed("https://box-z.test:8000", "/pins/box-a/ca.pem"), None, found);
        assert!(other_address.url.is_none() && !other_address.paired);
        let mut other_ca = env();
        bind_record(&mut other_ca, &installed("https://box-a.test:8000", "/pins/box-b/ca.pem"), None, found);
        assert!(other_ca.url.is_none() && other_ca.ca_file.is_none());
        // Nothing resolves: the handed address stays unverified.
        let mut none = env();
        bind_record(&mut none, &installed("https://box-a.test:8000", "/pins/box-a/ca.pem"), None, || Discovery { paired: Vec::new(), unpaired: Vec::new() });
        assert!(none.set_up && none.url.is_none() && !none.paired, "set up, but nothing to call");
    }

    #[test]
    fn a_verified_loopback_setup_needs_no_advertisement() {
        let local = installed("http://127.0.0.1:8730", "");
        let mut current = env();
        bind_record(&mut current, &local, None, || panic!("a local advisor does not browse"));
        assert!(current.set_up && current.paired && current.ca_file.is_none());
        assert_eq!(current.url.as_deref(), Some(local.url.as_str()));

        let mut unverified = env();
        let unverified_setup = Setup { pair: None, ..local };
        bind_record(&mut unverified, &unverified_setup, None, || panic!("an unverified setup does not browse"));
        assert!(!unverified.set_up && !unverified.paired && unverified.url.is_none());
    }

    fn install_loopback(dir: &Path, url: &str) {
        install_with_peer(dir, url, b"ssh-ed25519 fixture peer key");
    }

    fn install_with_peer(dir: &Path, url: &str, peer_key: &[u8]) {
        install_with_ca(dir, url, "", peer_key);
    }

    fn install_with_ca(dir: &Path, url: &str, ca_file: &str, peer_key: &[u8]) {
        let key = b"fixture local key";
        let ca = if ca_file.is_empty() { Vec::new() } else { std::fs::read(ca_file).unwrap() };
        std::fs::write(dir.join("link.key"), key).unwrap();
        std::fs::write(dir.join("link.peers"), peer_key).unwrap();
        let digest = setup::binding_digest("peer", url, ca_file, &ca, key, peer_key);
        std::fs::write(dir.join("link.bind"), digest).unwrap();
        let state = serde_json::json!({"installed": true, "half": 0, "peer": "peer", "url": url, "ca_file": ca_file});
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    }

    /// The setup of an advisor on another machine, whose pin `codex` holds: only a search finds that machine.
    fn install_remote(dir: &Path, codex: &Path) {
        let pin = ragon_launcher::auth::pin::path(codex, "device-a");
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::write(&pin, "pem").unwrap();
        install_with_ca(dir, "https://one.invalid:9443", pin.to_str().unwrap(), b"ssh-ed25519 fixture peer key");
    }

    /// `config` with every hook command that Windows gets in base64 written out.
    fn readable(config: &str) -> String {
        use base64::Engine as _;

        let mut parts = config.split("FromBase64String('");
        let mut text = parts.next().unwrap().to_string();
        for part in parts {
            let (encoded, rest) = part.split_once('\'').unwrap();
            let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
            let words: Vec<u16> = bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
            text.push_str(&String::from_utf16(&words).unwrap());
            text.push_str(rest);
        }
        text
    }

    #[test]
    fn a_session_registers_its_hooks_only_for_the_setup_of_this_box() {
        let (state, codex) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // SAFETY: this test runs in its own process and has no worker threads.
        unsafe {
            std::env::set_var("RAGON_ADVISOR_STATE_DIR", state.path());
            std::env::set_var("RAGON_ADVISOR_HOME", codex.path().join("advisor"));
        }
        // A session of an earlier release remembered a node that advertises an advisor.
        ragon_advise::resolve::remember(&codex.path().join("advisor"), "advisor-box");
        let config = codex.path().join("config.toml");
        std::fs::write(&config, "model = \"m\"\n").unwrap();
        let start = || {
            export_setup_env_for(Some("exec"));
            register(codex.path(), false);
            readable(&std::fs::read_to_string(&config).unwrap())
        };

        let none = start();
        assert!(!none.contains("advise --hook"), "nothing is set up on this box: {none}");

        install_loopback(state.path(), "http://127.0.0.1:8730");
        let on = start();
        assert!(on.contains("advise --hook PostToolUse") && on.contains("advise --hook Stop"), "{on}");
        assert!(on.contains("Advisor on this box is reviewing"), "{on}");
        assert!(std::env::var_os("RAGON_ADVISOR_NODE").is_none(), "this box is not a node name");

        // Half 1 only listens for the link; its sessions have nobody to ask.
        install_loopback(state.path(), "");
        let half_1 = start();
        assert!(!half_1.contains("advise --hook") && half_1.contains("model = \"m\""), "{half_1}");

        install_loopback(state.path(), "http://127.0.0.1:8730");
        assert!(start().contains("advise --hook Stop"));
        std::fs::remove_file(state.path().join("state.json")).unwrap();
        let removed = start();
        assert!(!removed.contains("advise --hook"), "the hooks of an earlier session go: {removed}");
    }

    /// Names the file in which a process started by [`searches_of`] reports how often it searched the network.
    const REPORT: &str = "RAGON_TEST_ADVISE_REPORT";

    /// Runs `test` of this executable again, in a process of its own with `input` on its stdin, and returns how
    /// many searches of the network that process began. One that reports no number fails the test.
    fn searches_of(test: &str, dir: &Path, input: &str) -> usize {
        use std::io::Write as _;
        let report = dir.join("searches");
        let _ = std::fs::remove_file(&report);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("bound_record::{test}"), "--nocapture"])
            .env(REPORT, &report)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        std::fs::read_to_string(&report).unwrap().parse().unwrap()
    }

    /// True in a process that [`searches_of`] started, once `run` has run and its searches are reported.
    fn ran_as_the_child(run: impl FnOnce()) -> bool {
        let Some(report) = std::env::var_os(REPORT) else { return false };
        run();
        std::fs::write(report, ragon_launcher::node::searches().to_string()).unwrap();
        true
    }

    /// Tracker #1202: a start took up to 2 s for a search, with an advisor or without one.
    #[test]
    fn a_session_start_waits_for_no_search_of_the_network() {
        if ran_as_the_child(|| {
            export_setup_env_for(Some("exec"));
            register(&ragon_airgapped::codex_home().unwrap(), false);
        }) {
            return;
        }
        let test = "a_session_start_waits_for_no_search_of_the_network";
        let (state, codex) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // SAFETY: this test runs in its own process and has no worker threads.
        unsafe {
            std::env::set_var("RAGON_ADVISOR_STATE_DIR", state.path());
            std::env::set_var("CODEX_HOME", codex.path());
        }
        let config = codex.path().join("config.toml");
        let users = "[[hooks.Stop]]\n\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = \"formatter --hook Stop\"\n";
        std::fs::write(&config, users).unwrap();
        let hooks = || readable(&std::fs::read_to_string(&config).unwrap()).matches("advise --hook").count();

        // The first start and a later one, each a process of its own and each counted.
        for start in [1, 2] {
            assert_eq!(searches_of(test, codex.path(), ""), 0, "start {start} without an advisor");
            assert_eq!(hooks(), 0);
        }
        install_remote(state.path(), codex.path());
        for start in [1, 2] {
            assert_eq!(searches_of(test, codex.path(), ""), 0, "start {start} with the advisor of another machine");
            assert_eq!(hooks(), 4);
        }
        assert!(std::fs::read_to_string(&config).unwrap().starts_with(users.trim_end()), "the user's own hook stays");
    }

    /// `ragon advise --hook PostToolUse` as Codex runs it, in a process of its own that reads the event of the
    /// last of `failures` failures of one command. Returns how often it searched the network.
    fn hook_after(failures: usize, test: &str, dir: &Path) -> usize {
        let mut lines = Vec::new();
        for run in 1..=failures {
            let id = format!("c{run}");
            let call = serde_json::json!({"type": "function_call", "name": "exec_command", "call_id": id, "arguments": "{\"cmd\":\"pytest\"}"});
            let ended = serde_json::json!({"type": "CommandExecution", "id": id, "exit_code": 1, "aggregated_output": "FAILED"});
            lines.push(serde_json::json!({"type": "response_item", "payload": call}).to_string());
            lines.push(serde_json::json!({"type": "event_msg", "payload": {"type": "item_completed", "item": ended}}).to_string());
        }
        let rollout = dir.join("rollout.jsonl");
        std::fs::write(&rollout, lines.join("\n")).unwrap();
        let event = serde_json::json!({"session_id": "s1", "transcript_path": rollout, "cwd": dir, "tool_use_id": format!("c{failures}")});
        searches_of(test, dir, &event.to_string())
    }

    /// True in the process that [`hook_after`] started, once the hook has run.
    fn ran_as_the_hook() -> bool {
        ran_as_the_child(|| assert_eq!(super::run_cli(&super::args(&["--hook", "PostToolUse"])), 0))
    }

    /// Tracker #1202: with an advisor registered, each tool call took 1.5 to 2 s longer.
    #[test]
    fn a_tool_call_waits_for_a_search_only_when_a_consult_is_due() {
        if ran_as_the_hook() {
            return;
        }
        let test = "a_tool_call_waits_for_a_search_only_when_a_consult_is_due";
        let (state, codex) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // SAFETY: this test runs in its own process and has no worker threads.
        unsafe {
            std::env::set_var("RAGON_ADVISOR_STATE_DIR", state.path());
            std::env::set_var("CODEX_HOME", codex.path());
            std::env::set_var("RAGON_ADVISOR_HOME", codex.path().join("advisor"));
        }
        install_remote(state.path(), codex.path());
        export_setup_env_for(Some("exec"));

        // The third failure asks, and the one search it makes shows that the counter counts.
        for (failures, searches) in [(1, 0), (2, 0), (3, 1)] {
            assert_eq!(hook_after(failures, test, codex.path()), searches, "failure {failures}");
        }
    }

    /// Tracker #1202: `[advisor] level = "off"` in the user's file did nothing.
    #[test]
    fn the_level_of_the_users_file_reaches_a_session_start_and_its_hooks() {
        if ran_as_the_hook() {
            return;
        }
        let test = "the_level_of_the_users_file_reaches_a_session_start_and_its_hooks";
        let (state, codex) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // SAFETY: this test runs in its own process, and sets the variables before starting the stub.
        unsafe {
            std::env::set_var("RAGON_ADVISOR_STATE_DIR", state.path());
            std::env::set_var("CODEX_HOME", codex.path());
            std::env::set_var("RAGON_ADVISOR_HOME", codex.path().join("advisor"));
        }
        let stub = Stub::start(Mode::Normal, Vec::new());
        install_loopback(state.path(), &stub.url());
        let file = ragon_airgapped::user_config_file().unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let config = codex.path().join("config.toml");
        for (level, hooks, consults) in [("off", 0, 0), ("verdict", 4, 0), ("auto", 4, 1)] {
            std::fs::write(&file, format!("[advisor]\nlevel = \"{level}\"\n")).unwrap();
            export_setup_env_for(Some("exec"));
            register(codex.path(), false);
            let text = readable(&std::fs::read_to_string(&config).unwrap_or_default());
            assert_eq!(text.matches("advise --hook").count(), hooks, "{level}: {text}");
            // Also a hook that an earlier start registered asks nobody at `off`.
            hook_after(3, test, codex.path());
            assert_eq!(stub.completions(), consults, "{level}");
        }
    }

    #[test]
    fn a_standalone_question_uses_the_verified_local_setup() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: this test runs in its own process, and sets the state directory before starting the stub.
        unsafe { std::env::set_var("RAGON_ADVISOR_STATE_DIR", dir.path()) };
        let stub = Stub::start(Mode::Normal, Vec::new());
        install_loopback(dir.path(), &stub.url());
        assert!(std::env::var_os("RAGON_ADVISOR_URL").is_none());

        assert_eq!(super::run_cli(&super::args(&["What changed?"])), 0);
        assert_eq!(stub.completions(), 1);

        // Air-gap keeps the advisor of this box, bound to the paired peer, and nothing unverified.
        unsafe { std::env::set_var(ragon_airgapped::ENV_VAR, "on") };
        assert!(ragon_launcher::advise::air_gap_on());
        assert_eq!(super::run_cli(&super::args(&["What changed?"])), 0);
        assert_eq!(stub.completions(), 2);
        std::fs::remove_file(dir.path().join("link.bind")).unwrap();
        assert_eq!(super::run_cli(&super::args(&["What changed?"])), 1);
        assert_eq!(stub.completions(), 2, "a setup that does not verify is never called");
    }

    /// `features.advisor_short_context` in the user's file reaches `ragon advise`: the advisor is
    /// sent the short instructions, and without the switch the full ones.
    #[test]
    fn the_short_context_switch_of_the_config_file_reaches_a_question() {
        use ragon_advise::packet;

        let dir = tempfile::tempdir().unwrap();
        // SAFETY: this test runs in its own process, and sets the state directory before starting the stub.
        unsafe { std::env::set_var("RAGON_ADVISOR_STATE_DIR", dir.path()) };
        let stub = Stub::start(Mode::Normal, Vec::new());
        install_loopback(dir.path(), &stub.url());
        let config = ragon_airgapped::user_config_file().unwrap();
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let sent = |switch: &str| {
            std::fs::write(&config, switch).unwrap();
            assert_eq!(super::run_cli(&super::args(&["What changed?"])), 0);
            let request = stub.requests().into_iter().rfind(|request| request.path == "/v1/chat/completions").unwrap();
            let body: serde_json::Value = serde_json::from_str(&request.body).unwrap();
            body["messages"][0]["content"].as_str().unwrap().to_string()
        };

        assert_eq!(sent("[features]\nadvisor_short_context = true\n"), packet::SHORT_SYSTEM_PROMPT);
        assert_eq!(sent("[features]\nadvisor_short_context = false\n"), packet::SYSTEM_PROMPT);
    }

    #[test]
    fn status_names_the_advisor_set_up_on_this_box() {
        let local = installed("http://127.0.0.1:8730", "");
        for airgap in [false, true] {
            let mut env = env();
            env.airgap = airgap;
            let text = status(&env, &local, None, || panic!("the advisor of this box is not browsed for"));
            assert!(text.contains("advisor node: this box") && text.contains("ragon-admin advisor setup"), "{text}");
            assert!(text.contains("a session consults it"), "{text}");
        }
    }

    #[test]
    fn status_without_a_setup_does_not_promise_that_a_session_consults_a_node() {
        let dir = tempfile::tempdir().unwrap();
        let mut off = Env::new(dir.path());
        off.set_up = false;
        let found = || Discovery { paired: vec![PairedAdvisor { advert: advert("box-a", "box-a.test"), pin: PathBuf::from("/pins/box-a/ca.pem") }], unpaired: Vec::new() };
        let text = status(&off, &Setup::default(), None, found);
        assert!(text.contains("advisor node: box-a"), "{text}");
        assert!(text.contains("a session does not consult it") && text.contains("ragon-admin advisor setup"), "{text}");
        assert!(!text.contains("a session consults it"), "{text}");
    }

    #[test]
    fn the_advise_child_rejects_another_peer_set_up_at_the_same_address() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: this test runs in its own process and has no worker threads.
        unsafe { std::env::set_var("RAGON_ADVISOR_STATE_DIR", dir.path()) };
        let url = "http://127.0.0.1:8730";
        install_loopback(dir.path(), url);
        export_setup_env_for(Some("exec"));
        assert!(Env::from_process().set_up);

        install_with_peer(dir.path(), url, b"ssh-ed25519 another peer key");
        export_setup_env_for(Some("advise"));
        assert!(!Env::from_process().set_up, "the session was started under the earlier pairing");

        export_setup_env_for(Some("exec"));
        assert!(Env::from_process().set_up, "a new session takes the new pairing");
    }

    #[test]
    fn the_advise_child_rejects_a_setup_changed_after_parent_export() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: this test runs in its own process and has no worker threads.
        unsafe { std::env::set_var("RAGON_ADVISOR_STATE_DIR", dir.path()) };
        let original = "http://127.0.0.1:8730";
        install_loopback(dir.path(), original);
        export_setup_env_for(Some("exec"));
        assert!(Env::from_process().set_up);

        let updated = "http://127.0.0.1:8731";
        install_loopback(dir.path(), updated);
        export_setup_env_for(Some("advise"));
        let inherited = Env::from_process();
        assert_eq!(inherited.url.as_deref(), Some(original));
        assert!(!inherited.set_up);

        export_setup_env_for(Some("exec"));
        let refreshed = Env::from_process();
        assert_eq!(refreshed.url.as_deref(), Some(updated));
        assert!(refreshed.set_up);
    }

    /// Puts values of another setup in this process's environment, as a parent process would leave them.
    fn inherit(state: &Path, names: &[&str]) {
        // SAFETY: each test runs in its own process and has no worker threads.
        unsafe {
            std::env::set_var("RAGON_ADVISOR_STATE_DIR", state);
            for name in names {
                std::env::set_var(name, "inherited");
            }
        }
    }

    fn handed(name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn remove(dir: &Path) {
        std::fs::write(dir.join("state.json"), r#"{"installed": false, "half": null, "peer": "peer", "url": "", "ca_file": ""}"#).unwrap();
    }

    const SESSION: [&str; 3] = ["RAGON_ADVISOR_URL", "RAGON_ADVISOR_CA", "RAGON_ADVISOR_PAIR"];

    #[test]
    fn a_session_is_handed_the_recorded_setup_and_no_inherited_value() {
        let dir = tempfile::tempdir().unwrap();
        let start = || {
            inherit(dir.path(), &SESSION);
            export_setup_env_for(Some("exec"));
            SESSION.map(handed)
        };
        assert_eq!(start(), [None, None, None], "never set up");

        let url = "http://127.0.0.1:8730";
        install_loopback(dir.path(), url);
        let pair = std::fs::read_to_string(dir.path().join("link.bind")).unwrap();
        assert_eq!(start(), [Some(url.to_string()), None, Some(pair)], "set up without a CA");
        assert!(Env::from_process().set_up);

        remove(dir.path());
        assert_eq!(start(), [None, None, None], "removed");
    }

    #[test]
    fn an_inherited_paired_flag_reaches_no_session() {
        let dir = tempfile::tempdir().unwrap();
        let start = || {
            inherit(dir.path(), &["RAGON_ADVISOR_PAIRED"]);
            export_setup_env_for(Some("exec"));
            handed("RAGON_ADVISOR_PAIRED")
        };
        assert_eq!(start(), None, "never set up");
        install_loopback(dir.path(), "http://127.0.0.1:8730");
        assert_eq!(start(), None, "set up");
        remove(dir.path());
        assert_eq!(start(), None, "removed");
    }

    /// The launcher's own start, up to where it hands a command that needs no model to Codex.
    #[cfg(unix)]
    #[test]
    async fn the_launchers_start_replaces_inherited_values() {
        let dir = tempfile::tempdir().unwrap();
        install_loopback(dir.path(), "http://127.0.0.1:8730");
        inherit(dir.path(), &setup::ALL);
        let codex = clap::Command::new("ragon").subcommand(clap::Command::new("exec"));
        let args = ["ragon", "exec", "--version"].map(std::ffi::OsString::from).to_vec();
        ragon_launcher::prepare_args(&codex, args).await.unwrap();
        assert_eq!(handed("RAGON_ADVISOR_URL").as_deref(), Some("http://127.0.0.1:8730"));
        assert_eq!((handed("RAGON_ADVISOR_CA"), handed("RAGON_ADVISOR_PAIRED")), (None, None));
    }

    /// A primary's gate that says whether its cluster has an advisor, and answers for it.
    async fn primary(advisor: bool) -> wiremock::MockServer {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let gate = MockServer::start().await;
        let info = if advisor { serde_json::json!({"advisor": true}) } else { serde_json::json!({}) };
        let models = serde_json::json!({"data": [{"id": "advisor-model", "state": "ready"}]});
        let advice = r#"{"verdict":"revise","findings":[],"next_step":"return early"}"#;
        let answer = serde_json::json!({"choices": [{"message": {"content": advice}}]});
        for (verb, at, body) in [
            ("GET", "/ragon/v1/info", info),
            ("GET", "/ragon/v1/advisor/v1/models", models),
            ("POST", "/ragon/v1/advisor/v1/chat/completions", answer),
        ] {
            Mock::given(method(verb)).and(path(at)).respond_with(ResponseTemplate::new(200).set_body_json(body)).mount(&gate).await;
        }
        gate
    }

    async fn paths(gate: &wiremock::MockServer) -> Vec<String> {
        gate.received_requests().await.unwrap().iter().map(|request| request.url.path().to_string()).collect()
    }

    /// The same gate over HTTPS, as another machine reaches it; its address and its authority.
    async fn https(gate: &wiremock::MockServer) -> (String, String) {
        let signed = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
        let key = rustls::pki_types::PrivateKeyDer::try_from(signed.signing_key.serialize_der()).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![signed.cert.der().clone()], key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("https://{}", listener.local_addr().unwrap());
        let behind = *gate.address();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(stream).await else { return };
                    let mut plain = tokio::net::TcpStream::connect(behind).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut tls, &mut plain).await;
                });
            }
        });
        (address, signed.cert.pem())
    }

    /// Another machine than the primary: the pin of the primary, its id and the account decide.
    #[test]
    async fn a_client_asks_over_https_with_the_primarys_pin_and_its_own_account() {
        use ragon_launcher::{advise::meet, auth::pin, proxy::trust_node_ca};
        const ID: &str = "0f8b5a52-3f0e-4d0c-9a51-6f7c1f2d3e4a";
        let (state, codex) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // SAFETY: this test runs in its own process; nothing reads the environment meanwhile.
        unsafe {
            std::env::set_var("RAGON_ADVISOR_STATE_DIR", state.path());
            std::env::set_var("CODEX_HOME", codex.path());
            std::env::set_var("RAGON_API_KEY", "sk-ragon-account-key");
        }
        let gate = primary(true).await;
        let (address, authority) = https(&gate).await;
        // A primary with accounts that shows its authority: the key goes to the one named in the environment only.
        let info = serde_json::json!({"node_id": ID, "primary_id": ID, "accounts": true, "advisor": true});
        for (at, answer) in [
            ("/ragon/v1/info", wiremock::ResponseTemplate::new(200).set_body_json(info)),
            ("/ragon/v1/ca.pem", wiremock::ResponseTemplate::new(200).set_body_string(authority.clone())),
        ] {
            wiremock::Mock::given(wiremock::matchers::path(at)).respond_with(answer).with_priority(1).mount(&gate).await;
        }

        // Nobody whom this process trusts answers there: it learns of no advisor.
        meet(&address).await;
        assert_eq!(handed(setup::DOOR), None);
        trust_node_ca(authority.as_bytes(), Some(ID), &address);
        meet(&address).await;
        assert_eq!(handed(setup::DOOR), None, "a consult would have no pin to check the primary by");

        let file = pin::path(codex.path(), ID);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, &authority).unwrap();
        meet(&address).await;
        assert_eq!((handed(setup::DOOR), handed(setup::DOOR_NODE)), (Some(address), Some(ID.to_string())));
        // SAFETY: as above.
        unsafe { std::env::set_var("RAGON_CLUSTER_FINGERPRINT", pin::fingerprint(&authority)) };
        assert_eq!(tokio::task::spawn_blocking(|| super::run_cli(&super::args(&["What changed?"]))).await.unwrap(), 0);
        let requests = gate.received_requests().await.unwrap();
        let asked: Vec<_> = requests.iter().filter(|one| one.url.path().starts_with("/ragon/v1/advisor/")).collect();
        assert_eq!(asked.len(), 2);
        assert!(asked.iter().all(|one| one.headers["authorization"] == "Bearer sk-ragon-account-key"));
    }

    /// FRONTDOOR R34, tracker #1122.
    #[test]
    async fn a_session_asks_the_clusters_advisor_through_the_primary() {
        let (state, codex) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // SAFETY: this test runs in its own process and has no worker threads that read the environment.
        unsafe {
            std::env::set_var("RAGON_ADVISOR_STATE_DIR", state.path());
            std::env::set_var("CODEX_HOME", codex.path());
        }
        let config = codex.path().join("config.toml");
        let start = async |gate: &wiremock::MockServer| {
            inherit(state.path(), &setup::ALL);
            export_setup_env_for(Some("exec"));
            ragon_launcher::advise::meet(&gate.uri()).await;
            register(codex.path(), false);
            readable(&std::fs::read_to_string(&config).unwrap_or_default())
        };

        let gate = primary(true).await;
        let on = start(&gate).await;
        assert!(on.contains("advise --hook PostToolUse") && on.contains("advise --hook Stop"), "{on}");
        assert!(on.contains("Advisor on the cluster is reviewing"), "{on}");
        assert_eq!(handed(setup::DOOR), Some(gate.uri()));
        assert_eq!(tokio::task::spawn_blocking(|| super::run_cli(&super::args(&["What changed?"]))).await.unwrap(), 0);
        let asked = ["/ragon/v1/info", "/ragon/v1/advisor/v1/models", "/ragon/v1/advisor/v1/chat/completions"];
        assert_eq!(paths(&gate).await, asked);

        // No advisor in the cluster: a session as before, and the hooks of the earlier one go.
        let without = primary(false).await;
        let none = start(&without).await;
        assert!(!none.contains("advise --hook") && handed(setup::DOOR).is_none(), "{none}");
        assert_eq!(paths(&without).await, ["/ragon/v1/info"]);

        // A box with an advisor of its own asks that one, and `off` asks nobody: the gate hears nothing.
        let gate = primary(true).await;
        install_loopback(state.path(), "http://127.0.0.1:8730");
        assert!(start(&gate).await.contains("Advisor on this box is reviewing"));
        remove(state.path());
        unsafe { std::env::set_var("RAGON_ADVISOR_LEVEL", "off") };
        assert!(!start(&gate).await.contains("advise --hook") && handed(setup::DOOR).is_none());
        assert!(paths(&gate).await.is_empty());
    }

    /// Tracker #214: a chain of Macs recorded here is no advisor of this box while its switch is off.
    #[test]
    async fn a_chain_that_is_switched_off_does_not_hide_the_clusters_advisor() {
        let (state, codex) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let settings = codex.path().join("dreamference.toml");
        // SAFETY: this test runs in its own process and has no worker threads that read the environment.
        unsafe {
            std::env::set_var("RAGON_ADVISOR_STATE_DIR", state.path());
            std::env::set_var("CODEX_HOME", codex.path());
            std::env::set_var("DREAMFERENCE_CONFIG_PATH", &settings);
        }
        install_loopback(state.path(), "http://127.0.0.1:8730");
        let file = state.path().join("state.json");
        let mut recorded: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        recorded["machines"] = serde_json::json!([{"name": "mini-a", "node": "", "key": ""}]);
        std::fs::write(&file, recorded.to_string()).unwrap();
        let start = async |switch: &str, gate: &wiremock::MockServer| {
            std::fs::write(&settings, switch).unwrap();
            export_setup_env_for(Some("exec"));
            ragon_launcher::advise::meet(&gate.uri()).await;
            register(codex.path(), false);
            readable(&std::fs::read_to_string(codex.path().join("config.toml")).unwrap_or_default())
        };

        let gate = primary(true).await;
        let off = start("", &gate).await;
        assert!(off.contains("Advisor on the cluster is reviewing"), "{off}");
        assert_eq!((handed(setup::DOOR), handed("RAGON_ADVISOR_URL")), (Some(gate.uri()), None));
        assert_eq!(tokio::task::spawn_blocking(|| super::run_cli(&super::args(&["What changed?"]))).await.unwrap(), 0);
        assert!(paths(&gate).await.contains(&"/ragon/v1/advisor/v1/chat/completions".to_string()));

        // Switched on, this box has an advisor of its own again, and the gate hears nothing.
        let gate = primary(true).await;
        let on = start("[features]\nadvisor_mac_chain = true\n", &gate).await;
        assert!(!on.contains("on the cluster") && on.contains("is reviewing"), "{on}");
        assert_eq!(handed("RAGON_ADVISOR_URL").as_deref(), Some("http://127.0.0.1:8730"));
        assert!(paths(&gate).await.is_empty());
    }
}
