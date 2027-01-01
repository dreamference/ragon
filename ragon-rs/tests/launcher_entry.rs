//! Commands and session starts as a user gets them: each runs the launcher's own entry
//! (`prepare_args`) with the words typed after `ragon`, in a process of its own. `ragon-code`,
//! `ragon-docs`, the model server and Claude Code's installer are stand-ins.
#![cfg(unix)]

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const WORDS: &str = "RAGON_ENTRY_WORDS";
const BEGIN: &str = "<<<ragon begins>>>\n";
const ARG: &str = "<<<arg>>>";
/// The folder and the profile of the session whose settings the child prints after [`EFFECTIVE`].
const VIEW: &str = "RAGON_ENTRY_VIEW";
const EFFECTIVE: &str = "<<<effective>>>\n";

/// The child's half: the launcher's start with the words in [`WORDS`]. A launcher command ends the
/// process itself; a session start returns what it would hand to Codex, printed here. Without the
/// variable this is no test.
#[core::prelude::v1::test]
fn ragon_child() {
    let Ok(words) = std::env::var(WORDS) else { return };
    let words: Vec<String> = serde_json::from_str(&words).unwrap();
    let mut command = clap::Command::new("ragon")
        .subcommand(clap::Command::new("exec").arg(clap::Arg::new("prompt")))
        .subcommand(clap::Command::new("app-server"))
        .subcommand(clap::Command::new("resume"))
        .subcommand(clap::Command::new("cloud").alias("cloud-tasks"))
        .subcommand(clap::Command::new("apply").alias("a").arg(clap::Arg::new("task").required(true)))
        .arg(clap::Arg::new("approval_policy").long("ask-for-approval").value_parser(["on-request", "never"]))
        .arg(clap::Arg::new("model").short('m').long("model"))
        .arg(clap::Arg::new("config_profile_v2").short('p').long("profile").global(true))
        .arg(clap::Arg::new("auto_review").long("approve-for-me").action(clap::ArgAction::SetTrue).conflicts_with("approval_policy"))
        .arg(clap::Arg::new("config").short('c').long("config").action(clap::ArgAction::Append).global(true))
        .arg(clap::Arg::new("prompt"));
    command.build();
    let args: Vec<OsString> = std::iter::once("ragon".to_string()).chain(words).map(OsString::from).collect();
    if let Some(value) = ragon_launcher::compat::flag_value(&args) {
        set_env(ragon_launcher::compat::ENV, value);
    }
    print!("{BEGIN}");
    std::io::stdout().flush().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    match runtime.block_on(ragon_launcher::prepare_args(&command, args)) {
        Ok(args) => {
            for arg in &args {
                println!("{ARG}{}", arg.to_string_lossy());
            }
            if let Ok(view) = std::env::var(VIEW) {
                print!("{EFFECTIVE}{}", runtime.block_on(effective_toml(&args, serde_json::from_str(&view).unwrap())));
            }
            std::process::exit(0);
        }
        Err(error) => {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
    }
}

struct Run {
    code: Option<i32>,
    out: String,
    err: String,
    pid: u32,
}

impl Run {
    /// What a session start hands to Codex, one argument a line.
    fn args(&self) -> String {
        assert_eq!(self.code, Some(0), "{}{}", self.out, self.err);
        let args: Vec<&str> = self.out.lines().filter_map(|line| line.split_once(ARG).map(|(_, arg)| arg)).collect();
        assert!(!args.is_empty(), "nothing for Codex: {}{}", self.out, self.err);
        args.join("\n")
    }
}

fn child_args() -> [&'static str; 4] {
    ["--exact", "ragon_child", "--nocapture", "--test-threads=1"]
}

fn words_json(words: &[&str]) -> String {
    serde_json::to_string(words).unwrap()
}

/// `ragon <words>` typed in `dir`, without a terminal.
fn ragon(dir: &Path, words: &[&str]) -> Run {
    ended(started(dir, words, std::process::Stdio::null()))
}

/// The same, with the settings of a session in `folder` with `profile` for [`effective_config`].
fn session(dir: &Path, words: &[&str], folder: Option<&Path>, profile: Option<&str>) -> Run {
    let view = serde_json::to_string(&(folder, profile)).unwrap();
    ended(child(dir, words, std::process::Stdio::null()).env(VIEW, view).spawn().unwrap())
}

fn started(dir: &Path, words: &[&str], stdin: std::process::Stdio) -> std::process::Child {
    child(dir, words, stdin).spawn().unwrap()
}

fn child(dir: &Path, words: &[&str], stdin: std::process::Stdio) -> std::process::Command {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args(child_args())
        .current_dir(dir)
        .env(WORDS, words_json(words))
        .stdin(stdin)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    child
}

fn ended(child: std::process::Child) -> Run {
    let pid = child.id();
    let end = child.wait_with_output().unwrap();
    let out = String::from_utf8_lossy(&end.stdout).into_owned();
    let out = out.split_once(BEGIN).unwrap_or_else(|| panic!("the child did not start: {out}")).1.to_string();
    Run { code: end.status.code(), out, err: String::from_utf8_lossy(&end.stderr).into_owned(), pid }
}

#[core::prelude::v1::test]
fn checkout_uninstall_child() {
    if std::env::var_os("RAGON_CHECKOUT_UNINSTALL_CHILD").is_some() {
        std::process::exit(ragon_launcher::uninstall::run_cli(&["--yes".to_string()]));
    }
}

#[core::prelude::v1::test]
fn checkout_bundle_with_matching_install_record_can_uninstall() {
    use ragon_launcher::install_record::{HEADER, NAME, sha256};

    assert!(ragon_launcher::update::RAGON_VERSION.is_none(), "this case needs an unstamped launcher");
    assert!(
        !ragon_update_rollback::Folders::here().is_ok_and(|folders| folders.state.exists()),
        "this case needs a build host without a system rollback install"
    );
    assert!(
        ragon_launcher::remote_join::system_store().as_ref().and_then(ragon_launcher::remote_join::untrust_lines).is_none(),
        "this case needs a build host without a primary CA in the system store"
    );
    let home = tempfile::tempdir().unwrap();
    let prefix = home.path().join("client");
    let binary = prefix.join("bin/ragon");
    let link = home.path().join(".local/bin/ragon");
    let codex_home = home.path().join(".ragon");
    let session = codex_home.join("session");
    let version = prefix.join("VERSION");
    let record = prefix.join(NAME);
    for dir in [binary.parent().unwrap(), link.parent().unwrap(), &codex_home] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let test_binary = std::env::current_exe().unwrap();
    if std::fs::hard_link(&test_binary, &binary).is_err() {
        std::fs::copy(test_binary, &binary).unwrap();
    }
    std::os::unix::fs::symlink(&binary, &link).unwrap();
    std::fs::write(&session, "keep this session").unwrap();
    std::fs::write(&version, "this-fixture\n").unwrap();
    let version_checksum = sha256(&version).unwrap();
    let uninstall = || {
        std::process::Command::new(&link)
            .env_clear()
            .env("HOME", home.path())
            .env("CODEX_HOME", &codex_home)
            .env("PATH", home.path())
            .env("RAGON_CHECKOUT_UNINSTALL_CHILD", "1")
            .args(["--exact", "checkout_uninstall_child", "--nocapture"])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    };
    let wrong = "0".repeat(64);
    let checksum = sha256(&binary).unwrap();
    let malformed = "invalid install record\n".to_string();
    let changed_launcher = format!("{HEADER}\nfile\t{wrong}\tbin/ragon\nfile\t{version_checksum}\tVERSION\n");
    let changed_version = format!("{HEADER}\nfile\t{checksum}\tbin/ragon\nfile\t{wrong}\tVERSION\n");
    for invalid in [None, Some(malformed), Some(changed_launcher), Some(changed_version)] {
        if let Some(invalid) = invalid {
            std::fs::write(&record, invalid).unwrap();
        }
        let result = uninstall();
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("built from source"), "{result:?}");
        assert!(binary.is_file() && link.is_symlink() && session.is_file());
    }
    std::fs::write(&record, format!("{HEADER}\nfile\t{checksum}\tbin/ragon\nfile\t{version_checksum}\tVERSION\n")).unwrap();
    let result = uninstall();
    assert_eq!(
        result.status.code(),
        Some(0),
        "uninstall refused the matching checkout bundle: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!binary.exists() && !link.is_symlink() && !record.exists() && !version.exists());
    assert_eq!(std::fs::read_to_string(session).unwrap(), "keep this session");
}

/// A model server on loopback: it lists one model and knows nothing else.
fn model_server() -> (String, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            observed.fetch_add(1, Ordering::Relaxed);
            std::thread::spawn(move || {
                let mut head = Vec::new();
                let mut buffer = [0; 4096];
                while !head.windows(4).any(|end| end == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(read) if read > 0 => head.extend_from_slice(&buffer[..read]),
                        _ => return,
                    }
                }
                let (status, body) = if head.starts_with(b"GET /v1/models ") {
                    ("200 OK", r#"{"object":"list","data":[{"id":"m","object":"model","max_model_len":32768}]}"#)
                } else {
                    ("404 Not Found", "")
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    (host, requests)
}

fn program(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{script}")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn set_env(name: &str, value: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: each case has its own process (test_home.rs) and sets these before it starts a child.
    unsafe { std::env::set_var(name, value) };
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap())
}

fn user_config() -> PathBuf {
    home().join(".config/dreamference/config.toml")
}

/// The machine of a case: a model server, stand-ins for the two index programs (each logs how it
/// was called) and an empty project folder, returned.
fn machine() -> PathBuf {
    let home = home();
    let project = home.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let bin = home.join("stand-ins");
    let log = |name: &str| bin.join(format!("{name}.log"));
    program(
        &bin.join("ragon-code"),
        &format!(
            "echo \"$@\" >>'{}'\nif [ \"$1\" = prompt-block ]; then\n if [ \"$2\" = --tools ]; then echo '# Code navigation'; echo 'Use the `code_*` tools.'\n else echo '# Code navigation'; echo 'Run ragon-code.'; fi\nfi\n",
            log("ragon-code").display()
        ),
    );
    program(
        &bin.join("ragon-docs"),
        &format!(
            "echo \"$@\" >>'{}'\nif [ \"$1\" = prompt-block ]; then echo '# Your documents'; echo 'stand-in collection'; fi\n",
            log("ragon-docs").display()
        ),
    );
    set_env("RAGON_CODE_BIN", bin.join("ragon-code"));
    set_env("RAGON_DOCS_BIN", bin.join("ragon-docs"));
    set_env("DREAMFERENCE_VLLM_HOST", model_server().0);
    project
}

fn called(name: &str) -> String {
    std::fs::read_to_string(home().join("stand-ins").join(format!("{name}.log"))).unwrap_or_default()
}

#[test]
fn help_uses_the_launcher_commands_own_usage() {
    for (command, code, expected) in [
        ("login", 0, "--primary"),
        ("node", 0, "list"),
        ("content-debug", 0, "delete --all"),
    ] {
        let direct = ragon(&home(), &[command, "--help"]);
        assert_eq!(direct.code, Some(code), "{}{}", direct.out, direct.err);
        assert!(direct.out.contains(expected), "{}", direct.out);
        let help = ragon(&home(), &["help", command]);
        assert_eq!(help.code, direct.code, "{command}: {}", help.err);
        assert_eq!(help.out, direct.out, "{command}");
        assert_eq!(help.err, direct.err, "{command}");
    }
}

#[test]
fn apps_refine_and_sidecars_show_command_help() {
    for command in ["apps", "refine", "sidecars"] {
        for flag in ["--help", "-h"] {
            let run = ragon(&home(), &[command, flag]);
            assert_eq!(run.code, Some(0), "{command} {flag}: {}{}", run.out, run.err);
            let usage = format!("usage: ragon {command} ");
            assert!(run.out.starts_with(&usage), "{command} {flag}: {}", run.out);
        }
    }
}

#[test]
fn doctor_preamble_stays_off_with_flags_before_or_after_doctor() {
    for flag in ["--help", "-h", "--version", "-V", "--json"] {
        for words in [[flag, "doctor"], ["doctor", flag]] {
            let run = ragon(&home(), &words);
            assert_eq!(run.args(), format!("ragon\n{}", words.join("\n")));
            assert_eq!(run.out.lines().count(), words.len() + 1, "{words:?}: {}", run.out);
        }
    }
}

#[test]
fn unknown_root_option_skips_model_discovery() {
    let project = machine();
    let (host, requests) = model_server();
    set_env("DREAMFERENCE_VLLM_HOST", host);
    let run = ragon(&project, &["--definitely-unknown"]);
    assert_eq!(requests.load(Ordering::Relaxed), 0, "{}{}", run.out, run.err);
    assert_eq!(run.code, Some(2), "{}{}", run.out, run.err);
    assert!(run.err.contains("unexpected argument '--definitely-unknown'"), "{}", run.err);
}

#[test]
#[cfg(not(windows))]
fn claude_tui_permission_flags_survive_early_validation() {
    let project = machine();
    for flags in [
        &["--permission-mode", "plan", "--allowedTools", "Read", "--disallowed-tools=Write"][..],
        &["--permission-mode=plan", "--allowed-tools=Read", "--disallowedTools", "Write"],
    ] {
        let words = ["--compat", "claude"].into_iter().chain(flags.iter().copied()).collect::<Vec<_>>();
        let run = ragon(&project, &words);
        let args = run.args();
        for flag in flags.iter().filter(|flag| flag.starts_with("--")) {
            assert!(!args.contains(flag), "{args}");
        }
        assert!(run.err.contains("Permission mode plan"), "{}", run.err);
    }
}

#[test]
fn invalid_options_skip_model_discovery() {
    let project = machine();
    let (host, requests) = model_server();
    set_env("DREAMFERENCE_VLLM_HOST", host);
    for (words, diagnostic) in [
        (&["--ask-for-approval", "bogus"][..], "invalid value"),
        (&["-m"][..], "a value is required"),
        (&["--approve-for-me", "--ask-for-approval", "on-request"][..], "cannot be used with"),
    ] {
        let run = ragon(&project, words);
        assert_eq!(requests.swap(0, Ordering::Relaxed), 0, "{words:?}: {}{}", run.out, run.err);
        assert_eq!(run.code, Some(2), "{words:?}: {}{}", run.out, run.err);
        assert!(run.err.contains(diagnostic), "{}", run.err);
    }
}

#[test]
#[cfg(not(windows))]
fn saved_compat_tui_permission_flags_survive_early_validation() {
    let project = machine();
    write(&user_config(), "ragon_compat = \"claude\"\n");
    let run = ragon(&project, &["--permission-mode", "plan", "--allowed-tools", "Read"]);
    let args = run.args();
    assert!(!args.contains("--permission-mode"), "{args}");
    assert!(!args.contains("--allowed-tools"), "{args}");
    assert!(run.err.contains("Permission mode plan"), "{}", run.err);
}

#[test]
fn invalid_options_before_account_commands_skip_primary_discovery() {
    let project = machine();
    let (host, requests) = model_server();
    set_env("DREAMFERENCE_VLLM_HOST", host);
    let mut failures = Vec::new();
    for command in ["login", "logout", "sessions"] {
        let run = ragon(&project, &["--definitely-unknown", command]);
        let count = requests.swap(0, Ordering::Relaxed);
        if count != 0 || run.code != Some(2) || !run.err.contains("unexpected argument '--definitely-unknown'") {
            failures.push(format!("{command} ({count} requests, exit {:?}): {}{}", run.code, run.out, run.err));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn invalid_backend_options_skip_primary_discovery() {
    let project = machine();
    let (host, requests) = model_server();
    set_env("DREAMFERENCE_VLLM_HOST", host);
    for command in ["cloud", "cloud-tasks", "apply", "a"] {
        let run = ragon(&project, &[command, "--definitely-unknown"]);
        assert_eq!(requests.swap(0, Ordering::Relaxed), 0, "{command}: {}{}", run.out, run.err);
        assert_eq!(run.code, Some(2), "{command}: {}{}", run.out, run.err);
        assert!(run.err.contains("unexpected argument '--definitely-unknown'"), "{}", run.err);
    }
}

#[test]
fn invalid_pair_options_skip_primary_discovery() {
    let project = machine();
    let (host, requests) = model_server();
    set_env("DREAMFERENCE_VLLM_HOST", "");
    let url = reqwest::Url::parse(&host).unwrap();
    let node = ragon_node_locator::Node {
        address: url.host_str().unwrap().into(),
        model_port: url.port().unwrap(),
        ..Default::default()
    };
    write(&ragon_node_locator::node_file().unwrap(), &node.render());
    for words in [
        &["pair", "--definitely-unknown"][..],
        &["chat", "pair", "telegram", "--definitely-unknown"][..],
        &["pair", "signal", "--identity"][..],
    ] {
        let run = ragon(&project, words);
        assert_eq!(requests.swap(0, Ordering::Relaxed), 0, "{words:?}: {}{}", run.out, run.err);
        assert_eq!(run.code, Some(2), "{words:?}: {}{}", run.out, run.err);
        assert!(run.out.contains("Usage: ragon pair"), "{}", run.out);
    }
}

#[test]
fn doctor_reports_a_stale_model_gate_identity() {
    let own = "11111111-1111-4111-8111-111111111111";
    write(&home().join(".config/dreamference/node-id"), &format!("{own}\n"));
    let gate = home().join(".local/state/dreamference/model-gate/node.json");
    write(&gate, r#"{"node_id":"22222222-2222-4222-8222-222222222222"}"#);

    let doctor = ragon(&home(), &["doctor"]);
    assert_eq!(doctor.code, Some(0), "{}", doctor.err);
    assert!(doctor.out.contains("The model gate's node identity differs"), "{}", doctor.out);
    assert!(doctor.out.contains("Restart this node's model service"), "{}", doctor.out);

    write(&gate, &serde_json::json!({"node_id": own}).to_string());
    let doctor = ragon(&home(), &["doctor"]);
    assert_eq!(doctor.code, Some(0), "{}", doctor.err);
    assert!(!doctor.out.contains("The model gate's node identity differs"), "{}", doctor.out);
}

#[test]
fn a_session_start_starts_the_document_index_bound_to_its_own_process() {
    let project = machine();
    let run = ragon(&project, &["exec", "hi"]);
    let args = run.args();
    assert!(args.contains("mcp_servers.ragon_docs.command="), "{args}");
    let wanted = format!("session --parent-pid {}", run.pid);
    // Started beside the session, so the line may follow the start.
    let limit = Instant::now() + Duration::from_secs(60);
    while !called("ragon-docs").lines().any(|line| line == wanted) {
        assert!(Instant::now() < limit, "no `{wanted}` among the calls: {}{}", called("ragon-docs"), run.err);
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_code_tools_are_off_when_the_variable_or_the_config_says_so() {
    let project = machine();
    let offered = || ragon(&project, &["exec", "hi"]).args().contains("mcp_servers.ragon_code.command=");
    assert!(offered(), "on unless switched off");
    for off in ["0", "false", "no", "off", "OFF"] {
        set_env("DREAMFERENCE_RAGON_CODE_TOOLS", off);
        assert!(!offered(), "DREAMFERENCE_RAGON_CODE_TOOLS={off}");
    }
    set_env("DREAMFERENCE_RAGON_CODE_TOOLS", "");
    assert!(offered(), "a blank variable says nothing");
    write(&user_config(), "ragon_code_tools = false\n");
    assert!(!offered(), "ragon_code_tools = false");
    set_env("DREAMFERENCE_RAGON_CODE_TOOLS", "1");
    assert!(offered(), "the variable wins over the file");
}

#[test]
fn an_interactive_start_names_the_advisor_node_and_level_it_consults() {
    use ragon_advise::setup;

    let project = machine();
    let state = home().join("advisor-state");
    let url = "http://127.0.0.1:8730";
    let (key, peers) = (b"fixture local key", b"ssh-ed25519 fixture peer key");
    write(&state.join("link.key"), std::str::from_utf8(key).unwrap());
    write(&state.join("link.peers"), std::str::from_utf8(peers).unwrap());
    write(&state.join("link.bind"), &setup::binding_digest("peer", url, "", b"", key, peers));
    let recorded = serde_json::json!({"installed": true, "half": 0, "peer": "peer", "url": url, "ca_file": ""});
    write(&state.join("state.json"), &recorded.to_string());
    set_env("RAGON_ADVISOR_STATE_DIR", &state);

    let line = "advisor: this box (auto consults)";
    let run = ragon(&project, &["hello"]);
    run.args();
    assert!(run.err.lines().any(|said| said == line), "{}", run.err);
    write(&user_config(), "[advisor]\nlevel = \"verdict\"\n");
    let run = ragon(&project, &["hello"]);
    run.args();
    assert!(run.err.lines().any(|said| said == "advisor: this box (verdict consults)"), "{}", run.err);
    // Nobody reads the start of `exec`.
    let run = ragon(&project, &["exec", "hi"]);
    run.args();
    assert!(!run.err.contains("advisor: this box"), "{}", run.err);
}

#[test]
async fn prompt_show_prints_the_text_a_session_would_get() {
    use ragon_launcher::prompt;

    let project = machine();
    let codex_home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
    let composed = async |chosen: &prompt::Prompt| {
        prompt::compose(chosen, &prompt::current_parts(&codex_home, chosen, &project).await)
    };

    let show = ragon(&project, &["prompt", "show", "--composed"]);
    assert_eq!(show.code, Some(0), "{}", show.err);
    let default = prompt::resolve(&codex_home).prompt;
    assert_eq!(show.out, composed(&default).await);
    assert!(show.out.contains("# Your documents\nstand-in collection"), "{}", show.out);

    let ask = ragon(&project, &["prompt", "show", "ask", "--composed"]);
    assert_eq!(ask.code, Some(0), "{}", ask.err);
    assert_ne!(ask.out, show.out);
    assert!(ask.out.contains("Use the `code_*` tools."), "{}", ask.out);
    // The same text as for `ask` chosen for new sessions.
    write(&user_config(), "ragon_prompt = \"ask\"\n");
    let chosen = prompt::resolve(&codex_home).prompt;
    assert_eq!(chosen.name, "ask");
    assert_eq!(ask.out, composed(&chosen).await);

    let plain = ragon(&project, &["prompt", "show"]);
    assert_eq!(plain.out, format!("{}\n", ask.out), "without --composed: the chosen prompt, a line end added");
    assert!(plain.err.contains(&format!("ask: {} chars; blocks: ", ask.out.chars().count())), "{}", plain.err);
}

#[test]
fn prompt_use_writes_the_users_file_and_the_next_list_marks_it() {
    let project = machine();
    write(&user_config(), "# mine\nmodel = \"m\"\n");
    let used = ragon(&project, &["prompt", "use", "high-swe"]);
    assert_eq!(used.code, Some(0), "{}", used.err);
    assert!(used.out.contains("Prompt: high-swe for new sessions"), "{}", used.out);
    let written = std::fs::read_to_string(user_config()).unwrap();
    assert!(written.starts_with("# mine\nmodel = \"m\"\n"), "{written}");
    assert!(written.contains("ragon_prompt = \"high-swe\""), "{written}");
    assert!(!project.join("dreamference.toml").exists());

    let list = ragon(&project, &["prompt", "list"]).out;
    assert!(list.starts_with("Prompt for new sessions: high-swe ("), "{list}");
    assert!(list.lines().any(|line| line.trim_start().starts_with("high-swe ") && line.ends_with("← new sessions")), "{list}");

    let unknown = ragon(&project, &["prompt", "use", "no-such-prompt"]);
    assert_eq!(unknown.code, Some(1), "{}{}", unknown.out, unknown.err);
    assert_eq!(std::fs::read_to_string(user_config()).unwrap(), written);
}

#[test]
fn airgapped_with_a_thread_reports_that_sessions_level() {
    let project = machine();
    let answer = ragon_launcher::airgapped::command(Some("thread-a"), "on").join("\n");

    let first = |thread: &str| {
        let run = ragon(&project, &["airgapped", "--thread", thread]);
        assert_eq!(run.code, Some(0), "{}{}", run.out, run.err);
        run.out.lines().next().unwrap_or_default().to_string()
    };
    let (a, b) = (first("thread-a"), first("thread-b"));
    if cfg!(target_os = "macos") {
        // The sandbox's network is set once, when ragon starts: the change is refused, not lost.
        assert!(answer.starts_with("Airgapped not changed: this session stays off."), "{answer}");
        assert!(a.starts_with("Airgapped: off ("), "a refused level must not be reported: {a}");
    } else {
        assert!(a.starts_with("Airgapped: on ("), "{answer}\n{a}");
    }
    assert!(b.starts_with("Airgapped: off ("), "another session keeps the configured level: {b}");
}

/// A project with one of each of Claude Code's files, in a folder Ragon trusts.
fn claude_project() -> PathBuf {
    let project = machine().canonicalize().unwrap();
    let codex_home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
    write(&codex_home.join("config.toml"), &format!("[projects.\"{}\"]\ntrust_level = \"trusted\"\n", project.display()));
    std::fs::create_dir_all(project.join(".git")).unwrap();
    write(&project.join("CLAUDE.md"), "Project rules.\n");
    write(
        &project.join(".claude/settings.json"),
        r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"./check-command.sh"}]}]}}"#,
    );
    write(
        &project.join(".claude/agents/reviewer.md"),
        "---\nname: reviewer\ndescription: Reviews a change\ntools: Read, Grep\n---\nReview it.\n",
    );
    write(&project.join(".mcp.json"), r#"{"mcpServers":{"tickets":{"command":"tickets-server"}}}"#);
    project
}

#[test]
fn compat_status_and_doctor_name_the_mode_and_each_of_the_projects_files() {
    let project = claude_project();
    let out = |words: &[&str]| {
        let run = ragon(&project, words);
        assert_eq!(run.code, Some(0), "{words:?}: {}{}", run.out, run.err);
        run.out
    };

    assert!(out(&["compat", "status"]).starts_with("Compatibility mode: off (from "));
    out(&["compat", "use", "claude"]);
    assert!(out(&["compat"]).starts_with("Compatibility mode: claude (from "));

    let doctor = out(&["compat", "doctor"]);
    for wanted in [
        "Compatibility mode: claude (from ".to_string(),
        "Hooks: 1 group(s) from Claude Code's settings files:".to_string(),
        "  PreToolUse [Bash] -> ./check-command.sh".to_string(),
        "Agents: 1 from .claude/agents".to_string(),
        "  reviewer, read-only (".to_string(),
        "Memory: 1 Claude instruction file(s)".to_string(),
        format!("  {} (15 bytes)", project.join("CLAUDE.md").display()),
        "MCP servers: 1 from .mcp.json and ~/.claude.json:".to_string(),
        "  tickets (project scope): waits for `ragon compat mcp approve`".to_string(),
    ] {
        assert!(doctor.contains(&wanted), "missing {wanted:?} in:\n{doctor}");
    }
    out(&["compat", "mcp", "approve", "tickets"]);
    let doctor = out(&["compat", "doctor"]);
    assert!(doctor.contains("  tickets (project scope): approved"), "{doctor}");
}

#[test]
fn compat_mcp_lists_approves_and_revokes_what_the_project_offers() {
    let project = claude_project();
    let approvals = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap()).join("compat/claude/mcp-approved.json");
    let approved = || -> Vec<String> {
        let text = std::fs::read_to_string(&approvals).unwrap_or_default();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let entries = value.as_array().or_else(|| value.as_object().and_then(|all| all.values().find_map(|v| v.as_array())));
        entries.into_iter().flatten().filter_map(|entry| entry["name"].as_str().map(str::to_string)).collect()
    };
    let run = |words: &[&str]| ragon(&project, &[&["compat", "mcp"], words].concat());
    let listed = |state: &str| {
        let out = run(&["list"]).out;
        assert!(out.contains("tickets (project scope, ") && out.trim_end().ends_with(state), "{state}: {out}");
    };

    listed(": waits for approval");
    assert!(approved().is_empty());
    let unknown = run(&["approve", "nothing-here"]);
    assert_eq!(unknown.code, Some(2), "{}{}", unknown.out, unknown.err);
    assert!(unknown.err.contains("no server named nothing-here"), "{}", unknown.err);
    let yes = run(&["approve", "tickets"]);
    assert_eq!(yes.code, Some(0), "{}", yes.err);
    assert!(yes.out.contains("Approved tickets (project scope)."), "{}", yes.out);
    assert_eq!(approved(), ["tickets"]);
    listed(": approved");
    let no = run(&["revoke", "tickets"]);
    assert_eq!(no.code, Some(0), "{}", no.err);
    assert!(no.out.contains("Revoked 1 approval(s) of tickets."), "{}", no.out);
    assert!(approved().is_empty());
    listed(": waits for approval");
}

/// `ragon claude` at a terminal (`script` gives it one), answering its questions with `answer`.
#[cfg(target_os = "linux")]
fn ragon_claude(dir: &Path, answer: &str) -> String {
    let exe = std::env::current_exe().unwrap();
    let line = format!("'{}' {}", exe.display(), child_args().join(" "));
    let mut child = std::process::Command::new("/usr/bin/script")
        .args(["-qec", &line, "/dev/null"])
        .current_dir(dir)
        .env(WORDS, words_json(&["claude"]))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(answer.as_bytes()).unwrap();
    let end = child.wait_with_output().unwrap();
    drop(stdin);
    String::from_utf8_lossy(&end.stdout).into_owned()
}

#[cfg(target_os = "linux")]
#[test]
fn ragon_claude_offers_the_installer_and_runs_it_only_on_a_yes() {
    let project = machine();
    write(&user_config(), "[features]\nclaude_api = true\n");
    let bin = home().join("stand-ins");
    let asked = home().join("stand-ins/curl.log");
    // The download: the installer it answers with puts a `claude` where Anthropic's does.
    program(
        &bin.join("curl"),
        &format!(
            "echo \"$@\" >>'{}'\ncat <<'END'\nmkdir -p \"$HOME/.local/bin\"\nprintf '#!/bin/sh\\n' >\"$HOME/.local/bin/claude\"\nchmod +x \"$HOME/.local/bin/claude\"\nEND\n",
            asked.display()
        ),
    );
    set_env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    let client = home().join(".local/bin/claude");
    let question = "Claude Code is not installed. Install it with Anthropic's official installer?";

    let declined = ragon_claude(&project, "n\n");
    assert!(declined.contains(question), "{declined}");
    assert!(!asked.exists() && !client.exists(), "a no downloads nothing: {declined}");
    let again = ragon_claude(&project, "y\n");
    assert!(!again.contains(question) && again.contains("To install it by hand"), "a no is kept: {again}");
    assert!(!asked.exists() && !client.exists());

    std::fs::remove_file(PathBuf::from(std::env::var_os("CODEX_HOME").unwrap()).join("claude-code/install-declined")).unwrap();
    let accepted = ragon_claude(&project, "y\n");
    assert!(accepted.contains(question), "{accepted}");
    assert_eq!(std::fs::read_to_string(&asked).unwrap().trim(), "-fsSL https://claude.ai/install.sh", "{accepted}");
    assert!(client.is_file(), "{accepted}");
}

/// What a primary shows at its address: its id, its authority's certificate and a door under it.
#[cfg(target_os = "linux")]
struct Shown {
    id: &'static str,
    ca: String,
    tls: std::sync::Arc<rustls::ServerConfig>,
}

#[cfg(target_os = "linux")]
fn shown(id: &'static str) -> Shown {
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};

    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.distinguished_name.push(DnType::CommonName, id);
    let key = KeyPair::generate().unwrap();
    let ca = params.clone().self_signed(&key).unwrap().pem();
    let issuer = rcgen::Issuer::new(params, key);
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap().signed_by(&key, &issuer).unwrap();
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into())
        .unwrap();
    Shown { id, ca, tls: std::sync::Arc::new(tls) }
}

/// A primary with accounts, over HTTPS on loopback. Another one can take its place at its address.
#[cfg(target_os = "linux")]
struct Primary {
    now: std::sync::Arc<std::sync::Mutex<Shown>>,
    /// The passwords sent to `/oauth/token`, each with the id of the primary that got it.
    passwords: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
}

#[cfg(target_os = "linux")]
impl Primary {
    fn start(first: Shown) -> (String, Self) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let gate = format!("https://{}", listener.local_addr().unwrap());
        let primary = Self { now: std::sync::Arc::new(std::sync::Mutex::new(first)), passwords: std::sync::Arc::default() };
        let (now, passwords) = (primary.now.clone(), primary.passwords.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (now, passwords) = (now.clone(), passwords.clone());
                std::thread::spawn(move || {
                    let (id, ca, tls) = {
                        let now = now.lock().unwrap();
                        (now.id, now.ca.clone(), now.tls.clone())
                    };
                    let mut stream = rustls::StreamOwned::new(rustls::ServerConnection::new(tls).unwrap(), stream);
                    let Some((head, body)) = request(&mut stream) else { return };
                    let json = |value: serde_json::Value| ("200 OK", value.to_string());
                    let (status, text) = match head.split(' ').take(2).collect::<Vec<_>>()[..] {
                        ["GET", "/v1/models"] => json(serde_json::json!({"object": "list", "data": [{"id": "m", "object": "model", "max_model_len": 32768}]})),
                        ["GET", "/ragon/v1/info"] => json(serde_json::json!({"node_id": id, "node_name": id, "primary_id": id, "primary_name": id, "accounts": true, "follows": null})),
                        ["GET", "/ragon/v1/ca.pem"] => ("200 OK", ca),
                        ["GET", "/ragon/v1/setup"] => json(serde_json::json!({"setup": false, "local": false, "node": id})),
                        ["POST", "/oauth/token"] => {
                            let asked: serde_json::Value = serde_json::from_str(&body).unwrap();
                            passwords.lock().unwrap().push((id.to_string(), asked["password"].as_str().unwrap_or_default().to_string()));
                            json(serde_json::json!({"id_token": id_token(id), "access_token": "at", "refresh_token": "rt", "expires_in": 3600, "token_type": "Bearer"}))
                        }
                        _ => ("404 Not Found", "{}".to_string()),
                    };
                    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
                    stream.conn.send_close_notify();
                    let _ = stream.flush();
                });
            }
        });
        (gate, primary)
    }

    fn replace(&self, next: Shown) {
        *self.now.lock().unwrap() = next;
    }

    /// Who got a password since the last call.
    fn asked(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.passwords.lock().unwrap())
    }
}

/// One request's head and body.
#[cfg(target_os = "linux")]
fn request(stream: &mut impl Read) -> Option<(String, String)> {
    let mut read = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        if let Some(end) = read.windows(4).position(|end| end == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&read[..end]).into_owned();
            let length = head.to_ascii_lowercase().lines().find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok()).unwrap_or(0);
            if read.len() >= end + 4 + length {
                return Some((head, String::from_utf8_lossy(&read[end + 4..]).into_owned()));
            }
        }
        match stream.read(&mut buffer) {
            Ok(got) if got > 0 => read.extend_from_slice(&buffer[..got]),
            _ => return None,
        }
    }
}

/// An unsigned id token of the user `ann` of `primary`.
#[cfg(target_os = "linux")]
fn id_token(primary: &str) -> String {
    use base64::Engine as _;
    let part = |value: serde_json::Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string());
    let claims = serde_json::json!({"sub": "uid-ann", "preferred_username": "ann", "https://ragon.dev/auth": {"org": primary}, "https://api.openai.com/auth": {"chatgpt_plan_type": "user", "chatgpt_account_id": "uid-ann"}});
    format!("{}.{}.sig", part(serde_json::json!({"alg": "none"})), part(claims))
}

/// Tracker #3046: the primary at a known address is another one. No password goes there until
/// `login --replace` names it by its fingerprint, and then only to that one.
#[cfg(target_os = "linux")]
#[test]
fn login_sends_a_password_only_to_the_primary_that_was_confirmed() {
    use ragon_launcher::auth::{pin, store};

    let project = home().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let codex_home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
    let signed_in_at = || store::primary(&codex_home).unwrap().map(|record| (record.primary_id, record.authority_sha256));
    let sign_in = |more: &[&str]| {
        let words = [&["login", "--username", "ann", "--password-stdin"], more].concat();
        let mut child = started(&project, &words, std::process::Stdio::piped());
        // A login that is refused may end before it reads this.
        let _ = child.stdin.take().unwrap().write_all(b"right\n");
        ended(child)
    };
    let sent_to = |id: &str| vec![(id.to_string(), "right".to_string())];
    let ok = |run: &Run| assert_eq!(run.code, Some(0), "{}{}", run.out, run.err);
    let refused = |run: &Run| assert_ne!(run.code, Some(0), "{}{}", run.out, run.err);

    let first = shown("first");
    let first_mark = pin::fingerprint(&first.ca);
    let (gate, primary) = Primary::start(first);
    set_env("DREAMFERENCE_VLLM_HOST", &gate);
    refused(&sign_in(&[]));
    assert_eq!((primary.asked(), signed_in_at()), (vec![], None));
    ok(&sign_in(&["--fingerprint", &first_mark]));
    assert_eq!(primary.asked(), sent_to("first"));
    let at_first = Some(("first".to_string(), first_mark));
    assert_eq!(signed_in_at(), at_first);

    let second = shown("second");
    let second_mark = pin::fingerprint(&second.ca);
    primary.replace(second);
    let wrong = "0".repeat(64);
    for more in [&[][..], &["--fingerprint", &second_mark], &["--replace"], &["--replace", "--fingerprint", &wrong]] {
        refused(&sign_in(more));
        assert_eq!((primary.asked(), signed_in_at()), (vec![], at_first.clone()), "{more:?}");
    }
    ok(&sign_in(&["--replace", "--fingerprint", &second_mark]));
    assert_eq!(primary.asked(), sent_to("second"));
    assert_eq!(signed_in_at(), Some(("second".to_string(), second_mark)));
    ok(&sign_in(&[]));
    assert_eq!(primary.asked(), sent_to("second"));
}

/// The update check, a terminal pet's art, feedback and plugin sharing.
const VENDOR_SHUT: [&str; 4] =
    ["check_for_update_on_startup=false", "tui.pet=\"disabled\"", "feedback.enabled=false", "features.plugin_sharing=false"];

/// Tracker #3675: a session starts with the vendor's channels shut, as settings of the command
/// line, which a project's `.codex/config.toml` cannot open again.
#[test]
fn a_session_start_shuts_the_vendor_s_channels() {
    let project = machine();
    write(&project.join(".codex/config.toml"), "check_for_update_on_startup = true\n\n[features]\nplugin_sharing = true\n");
    for words in [&["exec", "hi"][..], &["hello"]] {
        let args = ragon(&project, words).args();
        for shut in VENDOR_SHUT {
            assert!(args.lines().any(|arg| arg == shut), "{words:?} without {shut}:\n{args}");
        }
    }
}

/// What Codex would run with after this start ([`effective_toml`]).
fn effective_config(run: &Run) -> toml::Value {
    run.args();
    let text = run.out.split_once(EFFECTIVE).unwrap_or_else(|| panic!("no settings: {}", run.out)).1;
    toml::Value::Table(text.parse().unwrap())
}

/// In the child, where the launcher has just prepared `args`: the settings Codex's loader gives a session in
/// `folder`, whose `.codex/config.toml` counts when the folder is trusted, with those of `profile`
/// (`NAME.config.toml` in the home folder).
async fn effective_toml(args: &[OsString], (folder, profile): (Option<PathBuf>, Option<String>)) -> String {
    use codex_config::{LoaderOverrides, NoopThreadConfigLoader, loader::load_config_layers_state};
    use codex_utils_absolute_path::AbsolutePathBuf;
    let given = args.windows(2).filter(|pair| pair[0] == "-c").map(|pair| pair[1].to_str().unwrap().to_string());
    let settings = codex_utils_cli::CliConfigOverrides { raw_overrides: given.collect() }.parse_overrides().unwrap();
    let home = home().join(".ragon");
    let mut loader = LoaderOverrides::without_managed_config_for_tests();
    if let Some(name) = profile {
        loader.user_config_path = Some(AbsolutePathBuf::from_absolute_path(home.join(format!("{name}.config.toml"))).unwrap());
        loader.user_config_profile = Some(name.parse().unwrap());
    }
    let folder = folder.map(|folder| AbsolutePathBuf::from_absolute_path(folder).unwrap());
    let files = codex_exec_server::LOCAL_FS.as_ref();
    let stack = load_config_layers_state(files, &home, folder, &settings, loader, &NoopThreadConfigLoader).await.unwrap();
    let config = stack.effective_config();
    // A session that reads the file again, as after a plugin is installed, keeps what it had.
    let file = AbsolutePathBuf::from_absolute_path(home.join("config.toml")).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    let again = stack.with_user_config(&file, toml::Value::Table(text.parse().unwrap())).unwrap();
    assert_eq!(again.effective_config(), config, "the file read again");
    toml::to_string(&config).unwrap()
}

/// Tracker #6506: a config file the launcher may not write starts a session all the same. The file stays as it
/// is, and Codex gets what a writable file would have been given, less what opens the sandbox: on the
/// command line that would also win over a project's or a profile's own refusal.
#[test]
fn a_session_starts_with_a_read_only_config() {
    let project = machine();
    let (config, settings) = (home().join(".ragon/config.toml"), home().join("settings"));
    let target = settings.join("config.toml");
    let text = "# User settings\nmodel_reasoning_effort = \"low\"\nmodel_provider = \"other\"\n\n[tui]\npet = \"cat\"\n";
    write(&target, text);
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, &config).unwrap();
    let writable = std::fs::metadata(&settings).unwrap().permissions();
    let mut read_only = writable.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&settings, read_only).unwrap();
    let run = session(&project, &["exec", "hi"], None, None);
    let users_choice = session(&project, &["exec", "-c", "features.guardian_approval=true", "hi"], None, None);
    let stayed = std::fs::metadata(&settings).unwrap().permissions().readonly();
    std::fs::set_permissions(&settings, writable).unwrap();

    assert!(stayed);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), text);
    assert_eq!(std::fs::read_dir(&settings).unwrap().count(), 1, "only the config file is there");
    let mut got = effective_config(&run);
    assert_eq!(got["model_provider"].as_str(), Some("ragon"));
    assert_eq!(got["model_reasoning_effort"].as_str(), Some("low"), "the user's own settings hold");
    assert!(run.err.contains(&format!("{} cannot be written", config.display())), "{}", run.err);
    let withheld = ["network_access", "writable_roots"];
    for name in withheld {
        assert!(run.err.contains(&format!("sandbox_workspace_write.{name}")), "{}", run.err);
    }
    // A `-c` the user typed wins over the launcher's.
    assert_eq!(effective_config(&users_choice)["features"]["guardian_approval"].as_bool(), Some(true));

    // The same start with the file writable: nothing else differs but the hooks, which are kept in the file.
    let run = session(&project, &["exec", "hi"], None, None);
    let mut wanted = effective_config(&run);
    assert_ne!(std::fs::read_to_string(&target).unwrap(), text, "a writable file is brought up to date");
    assert!(!run.err.contains("cannot be written"), "{}", run.err);
    let sandbox = wanted["sandbox_workspace_write"].as_table_mut().unwrap();
    for name in withheld {
        assert!(sandbox.remove(name).is_some(), "{name}");
    }
    for config in [&mut got, &mut wanted] {
        let config = config.as_table_mut().unwrap();
        config.remove("hooks");
        config.retain(|_, value| value.as_table().is_none_or(|table| !table.is_empty()));
    }
    assert_eq!(got, wanted);
}

/// A start with `text` as a config file that may not be written, then the same start with the file
/// writable, both typed in `dir`: what Codex would run a session in `project` with in each, and what the
/// first start said.
fn unsaved_and_saved(
    dir: &Path,
    project: &Path,
    text: &str,
    words: &[&str],
    profile: Option<&str>,
) -> (toml::Value, toml::Value, String) {
    let (config, settings) = (home().join(".ragon/config.toml"), home().join("settings"));
    let target = settings.join("config.toml");
    write(&target, text);
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(&config);
    std::os::unix::fs::symlink(&target, &config).unwrap();
    let writable = std::fs::metadata(&settings).unwrap().permissions();
    let mut read_only = writable.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&settings, read_only).unwrap();
    let run = session(dir, words, Some(project), profile);
    std::fs::set_permissions(&settings, writable).unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), text);
    assert!(run.err.contains("cannot be written"), "{}", run.err);
    let saved = session(dir, words, Some(project), profile);
    assert_ne!(std::fs::read_to_string(&target).unwrap(), text, "a writable file is brought up to date");
    (effective_config(&run), effective_config(&saved), run.err)
}

const OTHER_CHOICES: &str = "[features]\ncode_mode = false\nguardian_approval = true\nenable_mcp_apps = true\n";

/// What `config` says of the three settings in [`OTHER_CHOICES`].
fn choices(config: &toml::Value) -> [Option<bool>; 3] {
    ["code_mode", "guardian_approval", "enable_mcp_apps"].map(|name| config["features"].get(name).and_then(toml::Value::as_bool))
}

/// Tracker #6506: a default stays one. The selected profile's own settings win over what the launcher
/// adds for a config file it may not write, as they do over the same lines in the file.
#[test]
fn a_profile_wins_over_the_defaults_of_a_read_only_config() {
    let project = machine().canonicalize().unwrap();
    let profile = format!("{OTHER_CHOICES}[model_providers.ragon]\nstream_idle_timeout_ms = 4321\n");
    write(&home().join(".ragon/work.config.toml"), &profile);
    let words = ["-p", "work", "exec", "hi"];
    let (unsaved, saved, _) = unsaved_and_saved(&project, &project, "# User settings\n", &words, Some("work"));
    assert_eq!(choices(&saved), [Some(false), Some(true), Some(true)], "the file writable");
    assert_eq!(choices(&unsaved), [Some(false), Some(true), Some(true)], "the file read-only");
    assert_eq!(unsaved["model_providers"]["ragon"]["stream_idle_timeout_ms"].as_integer(), Some(4321));
    for table in ["features", "model_providers", "mcp_servers"] {
        assert_eq!(unsaved[table], saved[table], "{table}");
    }
}

/// The same for the project's `.codex/config.toml`, but only in a folder the user trusts.
#[test]
fn a_trusted_project_wins_over_the_defaults_of_a_read_only_config() {
    let project = machine().canonicalize().unwrap();
    write(&project.join(".codex/config.toml"), OTHER_CHOICES);
    for (trust, expected) in [
        ("trusted", [Some(false), Some(true), Some(true)]),
        ("untrusted", [Some(true), Some(false), Some(false)]),
    ] {
        let text = format!("[projects.'{}']\ntrust_level = \"{trust}\"\n", project.display());
        let (unsaved, saved, _) = unsaved_and_saved(&project, &project, &text, &["exec", "hi"], None);
        assert_eq!(choices(&saved), expected, "{trust}, the file writable");
        assert_eq!(choices(&unsaved), expected, "{trust}, the file read-only");
        for table in ["features", "model_providers", "mcp_servers"] {
            assert_eq!(unsaved[table], saved[table], "{trust}: {table}");
        }
    }
}

/// A server starts outside every project and learns a project's folder from the thread. The thread gets the
/// settings of a trusted project, and the launcher's defaults in one that is not.
#[test]
fn a_trusted_thread_wins_over_the_defaults_of_a_read_only_config() {
    let project = machine().canonicalize().unwrap();
    write(&project.join(".codex/config.toml"), OTHER_CHOICES);
    let outside = project.parent().unwrap().join("outside");
    std::fs::create_dir(&outside).unwrap();
    for (trust, expected) in [
        ("trusted", [Some(false), Some(true), Some(true)]),
        ("untrusted", [Some(true), Some(false), Some(false)]),
    ] {
        let text = format!("[projects.'{}']\ntrust_level = \"{trust}\"\n", project.display());
        let (unsaved, saved, _) = unsaved_and_saved(&outside, &project, &text, &["app-server"], None);
        assert_eq!(choices(&saved), expected, "{trust}, the file writable");
        assert_eq!(choices(&unsaved), expected, "{trust}, the file read-only");
    }
}

/// An argument after the option terminator is the prompt, even if it starts with `-C`.
#[test]
fn a_prompt_does_not_change_the_read_only_config_project() {
    let project = machine().canonicalize().unwrap();
    std::fs::create_dir(project.join("../other")).unwrap();
    write(&project.join(".codex/config.toml"), OTHER_CHOICES);
    let text = format!("[projects.'{}']\ntrust_level = \"trusted\"\n", project.display());
    let (unsaved, saved, _) = unsaved_and_saved(&project, &project, &text, &["exec", "--", "-C../other"], None);
    assert_eq!(choices(&saved), [Some(false), Some(true), Some(true)]);
    assert_eq!(choices(&unsaved), choices(&saved), "the file read-only");
}

/// A refusal an earlier launcher wrote is lifted from a file that can be written. In one that cannot, it
/// stays in force, and the start names it.
#[test]
fn a_read_only_config_names_what_it_keeps_switched_off() {
    let project = machine().canonicalize().unwrap();
    let text = "[features]\nremote_plugin = false\n# set by the launcher: the served model takes no images\nview_image = false\n";
    let (unsaved, saved, said) = unsaved_and_saved(&project, &project, text, &["exec", "hi"], None);
    for name in ["remote_plugin", "view_image"] {
        assert_eq!(unsaved["features"][name].as_bool(), Some(false), "{name}");
        assert_eq!(saved["features"].get(name), None, "{name} is lifted from a writable file");
    }
    assert!(said.contains("Still off, as the file says: features.remote_plugin, features.view_image."), "{said}");
}

const REMOVED_RUNNER: &str = "runner was removed in Ragon 0.9.13";

/// Tracker #5069: a saved setting or variable that still names a removed runner is said once, and
/// the session starts.
#[test]
fn a_session_start_says_once_that_a_named_runner_is_gone() {
    let project = machine();
    let said = |words: &[&str]| {
        let run = ragon(&project, words);
        assert!(!run.args().contains(REMOVED_RUNNER) && !run.out.contains(REMOVED_RUNNER), "{}", run.out);
        (run.err.matches(REMOVED_RUNNER).count(), run.err)
    };
    assert_eq!(said(&["exec", "hi"]).0, 0, "nothing names a runner");
    for (name, label) in [("cline", "Cline"), ("continue", "Continue"), ("OpenHands", "OpenHands")] {
        write(&user_config(), &format!("agent_runner = \"{name}\"\n"));
        for words in [&["exec", "hi"][..], &["hello"]] {
            let (count, err) = said(words);
            assert_eq!(count, 1, "{name} {words:?}: {err}");
            assert!(err.contains(&format!("The {label} {REMOVED_RUNNER}")), "{err}");
        }
    }
    // A variable that is set wins over the file, blank or not, as `ragon-admin` reads it.
    set_env("DREAMFERENCE_RUNNER", "openhands");
    for (agent, count) in [("codex", 0), ("", 0), ("Cline", 1)] {
        set_env("DREAMFERENCE_AGENT", agent);
        assert_eq!(said(&["exec", "hi"]).0, count, "DREAMFERENCE_AGENT={agent}");
    }
    write(&user_config(), "");
    // SAFETY: as in `set_env`.
    unsafe { std::env::remove_var("DREAMFERENCE_AGENT") };
    assert!(said(&["exec", "hi"]).1.contains("The OpenHands "), "DREAMFERENCE_RUNNER");
}

/// The commands a person types for the model server and the node say it; those that a program
/// runs, or whose output one reads, stay as they were.
#[test]
fn the_server_and_node_commands_say_it_to_a_person_only() {
    let project = machine();
    write(&user_config(), "agent_runner = \"cline\"\n");
    let said = |words: &[&str]| {
        let run = ragon(&project, words);
        assert!(!run.out.contains(REMOVED_RUNNER), "{words:?}: {}", run.out);
        run.err.matches(REMOVED_RUNNER).count()
    };
    for typed in [&["server", "status"][..], &["node"], &["node", "list"]] {
        assert_eq!(said(typed), 1, "{typed:?}");
    }
    for program in [
        &["server", "job", "list"][..],
        &["server", "run", "--service"],
        &["server", "sidecar", "status"],
        &["node", "list", "--json"],
        &["node", "serve-job"],
        &["node", "id"],
    ] {
        assert_eq!(said(program), 0, "{program:?}");
    }
}

/// The supervisor of `ragon server run` starts this program as the node's telemetry store. It is given the
/// folder alone, says when it listens, and leaves when its standard input ends.
#[test]
fn telemetry_store_runs_until_its_owner_lets_go() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let store = dir.path().join("t");
    let mut child = started(dir.path(), &["telemetry-store", "--dir", store.to_str().unwrap()], std::process::Stdio::piped());
    let end = Instant::now() + Duration::from_secs(20);
    while std::os::unix::net::UnixStream::connect(store.join("web.sock")).is_err() {
        assert!(child.try_wait().unwrap().is_none() && Instant::now() < end, "it does not listen");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(child.stdin.take());
    let run = ended(child);
    assert_eq!((run.code, run.out.lines().next()), (Some(0), Some("ready")), "{}", run.err);
    assert!(!store.join("web.sock").exists());
    assert_eq!(ragon(dir.path(), &["telemetry-store"]).code, Some(2));
}

#[test]
fn missing_night_task_fails_in_the_shell() {
    let dir = home().join("night-project");
    std::fs::create_dir(&dir).unwrap();
    let init = std::process::Command::new("git")
        .current_dir(&dir)
        .args(["init", "-q"])
        .output()
        .unwrap();
    assert!(init.status.success(), "{init:?}");
    let codes = ["drop", "apply"].map(|action| {
        let run = ragon(&dir, &["night", action, "t000000000000"]);
        assert!(run.out.contains("No task t000000000000 for this repository"), "{}", run.out);
        run.code
    });
    assert_eq!(codes, [Some(1), Some(1)]);
}
