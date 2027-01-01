//! A dedicated number registered from the terminal (specs/DREAMFERENCE_RAGON_SIGNAL.md §4.1): the
//! command line `ragon signal setup --number …`, with typed answers on its stdin, against stand-in
//! system programs and a signal-cli peer (`support/register_tools.py`). Nothing of the machine is
//! touched: the programs come first on PATH and the node's files are read under a scratch root.
//! The restart test also runs the real bridge binary there, started from its unit file.
#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use ragon_signal::cli::{Host, Invocation, run};
use serde_json::Value;

const NUMBER: &str = "+15551234567";
const OTHER_NUMBER: &str = "+15557654321";
const AIRGAP_OFF: &str = r#"{"level":"off"}"#;
const SCRATCH: &str = "REGISTER_PEER_HOME";

/// The other half of `setup`: this test binary again, as the process that runs the command.
#[test]
fn command_under_test() {
    let (Some(home), Ok(args)) = (std::env::var_os(SCRATCH), std::env::var("REGISTER_ARGS")) else {
        return;
    };
    let home = PathBuf::from(home);
    let mut invocation = Invocation::new(Some(home.join("bin/ragon-signal")), false);
    invocation.host = Host { root: home.join("root") };
    let args: Vec<String> = serde_json::from_str(&args).unwrap();
    std::process::exit(run(&args, &invocation));
}

struct Outcome {
    code: Option<i32>,
    output: String,
    calls: Vec<Vec<String>>,
    home: Rc<Home>,
}

/// A scratch node: its programs, its files and, on a live one, its running bridges.
struct Home(PathBuf);

impl Outcome {
    /// What signal-cli was asked, without the program, its data folder and the account.
    fn signal_cli(&self) -> Vec<Vec<String>> {
        self.calls
            .iter()
            .filter(|call| call[0] == "signal-cli")
            .map(|call| {
                assert_eq!(call[1], "/var/lib/ragon-signal/signal-cli", "{call:?}");
                assert_eq!(call[2], NUMBER, "{call:?}");
                call[3..].to_vec()
            })
            .collect()
    }

    fn called(&self, words: &[&str]) -> bool {
        self.calls.iter().any(|call| call.len() >= words.len() && call.iter().zip(words).all(|(a, b)| a == b))
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        for file in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            if file.path().extension().is_some_and(|kind| kind == "pid") {
                let pid = std::fs::read_to_string(file.path()).unwrap_or_default();
                let _ = Command::new("kill").args(["-KILL", &pid]).status();
            }
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `ragon signal setup --number NUMBER [more]`, answering its questions with `typed`.
fn setup(name: &str, more: &[&str], typed: &str) -> Outcome {
    let mut args = vec!["setup", "--number", NUMBER];
    args.extend(more);
    signal(&scratch_node(name), &args, typed, None)
}

fn scratch_node(name: &str) -> Rc<Home> {
    let home = std::env::temp_dir().join(format!("ragon-register-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    for folder in ["bin", "tmp", "root/etc", "root/proc", "root/var/lib"] {
        std::fs::create_dir_all(home.join(folder)).unwrap();
    }
    std::fs::write(home.join("root/proc/meminfo"), "MemAvailable: 67108864 kB\n").unwrap();
    let peer = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/register_tools.py");
    let source = std::fs::read(peer).unwrap();
    for program in ["sudo", "curl", "sha256sum", "tar", "install", "ragon", "hostname", "ragon-signal", "signal-cli"] {
        let path = home.join("bin").join(program);
        std::fs::write(&path, &source).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    Rc::new(Home(home))
}

/// `ragon signal ARGS` on that node, answering its questions with `typed`. `live` is the port of its
/// `ragon web`, given when its bridges really run.
fn signal(node: &Rc<Home>, args: &[&str], typed: &str, live: Option<u16>) -> Outcome {
    let home = &node.0;
    let path = format!("{}:/usr/bin:/bin", home.join("bin").display());
    // Setup waits ten minutes for the owner's code. A test whose code never arrives ends sooner.
    let mut command = Command::new("timeout");
    command.arg("60").arg(std::env::current_exe().unwrap());
    if let Some(port) = live {
        command.env("REGISTER_LIVE_BRIDGE", env!("CARGO_BIN_EXE_ragon-signal")).env("REGISTER_WEB_PORT", port.to_string());
    }
    let mut child = command
        .args(["command_under_test", "--exact", "--nocapture", "--test-threads=1"])
        .env(SCRATCH, home)
        .env("REGISTER_ARGS", serde_json::to_string(&args).unwrap())
        .env("PATH", path)
        .env("HOME", home)
        .env("TMPDIR", home.join("tmp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A command that refuses before it asks ends without reading what was typed.
    if let Err(error) = child.stdin.take().unwrap().write_all(typed.as_bytes()) {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
    }
    let done = child.wait_with_output().unwrap();
    let output = format!("{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
    Outcome { code: done.status.code(), output, calls: calls(home), home: node.clone() }
}

/// Every program call of the node so far.
fn calls(home: &Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(home.join("calls.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<Vec<Value>>(line).unwrap().into_iter().map(|v| v.as_str().unwrap().to_string()).collect())
        .collect()
}

/// Yes, the CAPTCHA link, the code Signal sent.
fn answers(code: &str) -> String {
    format!("y\nsignalcaptcha://signal-hcaptcha.test\n{code}\n")
}

fn registers(name: &str, more: &[&str], register: &[&str]) {
    let done = setup(name, more, &answers("123456"));
    assert_eq!(done.code, Some(0), "{}", done.output);
    let asked = done.signal_cli();
    let pin = asked.get(3).and_then(|call| call.get(1)).cloned().unwrap_or_default();
    assert!(pin.len() == 8 && pin.chars().all(|c| c.is_ascii_digit()), "{asked:?}");
    let mut with_captcha = register.to_vec();
    with_captcha.extend(["--captcha", "signalcaptcha://signal-hcaptcha.test"]);
    let expected: Vec<Vec<&str>> = vec![
        register.to_vec(),
        with_captcha,
        vec!["verify", "123456"],
        vec!["setPin", pin.as_str()],
        vec!["updateProfile", "--given-name", "Ragon"],
        vec!["updateAccount", "--discoverable-by-number", "false"],
    ];
    assert_eq!(asked, expected, "{}", done.output);
    // The registration lock's PIN is kept for the bridge's account.
    assert_eq!(std::fs::read_to_string(done.home.0.join("kept/var/lib/ragon-signal/pin")).unwrap(), pin);
    // Then the bridge is configured for this number (not linked), bound to the signed-in account, and started.
    let init = done.calls.iter().find(|call| call.starts_with(&["bridge".into(), "init".into()])).expect("init");
    assert!(init.windows(2).any(|pair| pair == ["--account", NUMBER]), "{init:?}");
    assert!(init.windows(2).any(|pair| pair == ["--port", "3177"]), "{init:?}");
    assert!(!init.iter().any(|word| word == "--linked"), "{init:?}");
    let bind = ["bridge", "account-bind", "--state", "/var/lib/ragon-signal"];
    let bound = done.calls.iter().find(|call| call.len() == 5 && call[..4] == bind).expect("account-bind");
    let binding: Value = serde_json::from_str(&bound[4]).unwrap();
    assert_eq!((&binding["identity"], &binding["key"]), (&NUMBER.into(), &"sk-ragon-fixture".into()), "{binding}");
    assert!(done.called(&["sudo", "systemctl", "enable", "--now"]), "{:?}", done.calls);
    assert!(done.output.contains("OWNER-CODE-42"), "{}", done.output);
}

#[test]
fn a_number_is_registered_by_sms() {
    registers("sms", &[], &["register"]);
}

#[test]
fn a_number_is_registered_by_voice_call() {
    registers("voice", &["--voice"], &["register", "--voice"]);
}

#[test]
fn a_wrong_code_fails_the_setup_and_removes_what_it_made() {
    let done = setup("wrong-code", &[], &answers("000000"));
    assert_eq!(done.code, Some(1), "{}", done.output);
    assert!(done.output.contains("The code was not accepted"), "{}", done.output);
    assert_eq!(done.signal_cli().last().unwrap(), &["verify", "000000"]);
    assert!(!done.calls.iter().any(|call| call[0] == "bridge"), "{:?}", done.calls);
    assert!(!done.called(&["sudo", "systemctl", "enable"]), "{:?}", done.calls);
    assert!(done.called(&["sudo", "userdel"]), "{:?}", done.calls);
}

/// Where `word` is the verb of the first signal-cli call that has it.
fn first_call(done: &Outcome, word: &str) -> Option<usize> {
    done.signal_cli().iter().position(|args| args.first().is_some_and(|verb| verb == word))
}

#[test]
fn a_refused_account_pair_does_not_leave_a_registration_lock() {
    let node = scratch_node("refused-pair");
    std::fs::write(node.0.join("refuse-pair"), "").unwrap();
    let done = signal(&node, &["setup", "--number", NUMBER], &answers("123456"), None);
    assert_eq!(done.code, Some(1), "{}", done.output);
    assert!(done.output.contains("fixture refused Signal pairing"), "{}", done.output);
    let set = first_call(&done, "setPin").expect("the lock is set");
    let removed = first_call(&done, "removePin").expect("account pairing failed and left the Signal registration lock in place");
    assert!(set < removed);
    assert_eq!(first_call(&done, "unregister"), None, "a failed setup never unregisters");
}

#[test]
fn a_lock_that_cannot_be_lifted_after_a_failed_setup_shows_its_pin() {
    let node = scratch_node("kept-lock");
    std::fs::write(node.0.join("refuse-pair"), "").unwrap();
    std::fs::write(node.0.join("refuse-unlock"), "").unwrap();
    let done = signal(&node, &["setup", "--number", NUMBER], &answers("123456"), None);
    let pin = done.signal_cli().iter().find(|args| args[0] == "setPin").expect("the lock is set")[1].clone();
    assert!(done.output.contains(&format!("registration lock PIN of {NUMBER} is {pin}")), "{}", done.output);
}

#[test]
fn a_setup_that_fails_after_the_binding_ends_the_binding() {
    let node = scratch_node("failed-after-binding");
    std::fs::write(node.0.join("refuse-code"), "").unwrap();
    let done = signal(&node, &["setup", "--number", NUMBER], &answers("123456"), None);
    assert_eq!(done.code, Some(1), "{}", done.output);
    assert!(done.called(&["ragon", "pair", "signal", "--identity", NUMBER, "--out"]), "{:?}", done.calls);
    assert!(done.called(&["ragon", "pair", "signal", "--identity", NUMBER, "--remove"]), "{}", done.output);
    assert!(first_call(&done, "removePin").is_some(), "{}", done.output);
}

/// A dedicated bridge that is set up and then removed, its `ragon web` paired with no device.
fn set_up_then_remove(name: &str, unlock_refused: bool) -> Outcome {
    let web = ragon_web();
    let node = scratch_node(name);
    let made = signal(&node, &["setup", "--number", NUMBER], &answers("123456"), Some(web));
    assert_eq!(made.code, Some(0), "{}", made.output);
    if unlock_refused {
        std::fs::write(node.0.join("refuse-unlock"), "").unwrap();
    }
    signal(&node, &["remove"], "y\n", Some(web))
}

#[test]
fn removing_a_dedicated_bridge_lifts_the_lock_and_ends_the_binding() {
    let done = set_up_then_remove("remove-bound", false);
    let removed = first_call(&done, "removePin").expect("remove deleted the only PIN and left the lock");
    assert!(removed < first_call(&done, "unregister").expect("the number goes off Signal"));
    assert!(done.called(&["ragon", "pair", "signal", "--identity", NUMBER, "--remove"]), "{}", done.output);
    assert_eq!(done.code, Some(0), "{}", done.output);
}

#[test]
fn a_lock_that_cannot_be_lifted_on_remove_shows_its_pin() {
    let done = set_up_then_remove("remove-locked", true);
    let pin = done.signal_cli().iter().find(|args| args[0] == "setPin").expect("the lock is set")[1].clone();
    assert!(done.output.contains(&format!("registration lock PIN of {NUMBER} is {pin}")), "{}", done.output);
    assert_eq!(done.code, Some(1), "{}", done.output);
}

#[test]
fn setup_never_sets_a_pin_it_cannot_save() {
    let node = scratch_node("pin-write");
    std::fs::write(node.0.join("refuse-pin-write"), "").unwrap();
    let done = signal(&node, &["setup", "--number", NUMBER], &answers("123456"), None);
    assert_eq!(first_call(&done, "setPin"), None, "PIN set without recovery");
    assert_eq!(done.code, Some(1), "{}", done.output);
}

fn removal_keeps_recovery(name: &str, faults: &[&str]) {
    let web = ragon_web();
    let node = scratch_node(name);
    let made = signal(&node, &["setup", "--number", NUMBER], &answers("123456"), Some(web));
    assert_eq!(made.code, Some(0), "{}", made.output);
    for fault in faults {
        std::fs::write(node.0.join(fault), "").unwrap();
    }
    let done = signal(&node, &["remove"], "y\n", Some(web));
    let state = node.0.join("root/var/lib/ragon-signal");
    assert!(state.join("bridge.json").is_file(), "settings were deleted");
    assert!(state.join("binding.json").is_file(), "binding was deleted");
    assert!(first_call(&done, "unregister").is_none(), "number was unregistered");
    assert_eq!(done.code, Some(1), "{}", done.output);
}

#[test]
fn removal_keeps_recovery_when_settings_cannot_be_read() {
    removal_keeps_recovery("missing-settings", &["refuse-settings"]);
}

#[test]
fn removal_keeps_recovery_when_unlock_and_pin_read_fail() {
    removal_keeps_recovery("missing-pin", &["refuse-unlock", "refuse-pin-read"]);
}

#[test]
fn removal_keeps_the_binding_for_the_original_account() {
    removal_keeps_recovery("switched-account", &["switched-account"]);
}

#[test]
fn removal_keeps_the_bound_bridge_until_accounts_are_enabled_again() {
    let web = ragon_web();
    let node = scratch_node("accounts-off");
    let made = signal(&node, &["setup", "--number", NUMBER], &answers("123456"), Some(web));
    assert_eq!(made.code, Some(0), "{}", made.output);
    let state = node.0.join("root/var/lib/ragon-signal");
    let off = node.0.join("accounts-off");
    std::fs::write(&off, "").unwrap();

    let refused = signal(&node, &["remove"], "y\n", Some(web));
    assert_eq!(refused.code, Some(1), "{}", refused.output);
    assert!(refused.called(&["ragon", "pair", "signal", "--identity", NUMBER, "--remove", "--owner", "fixture"]));
    assert!(state.join("bridge.json").is_file() && state.join("binding.json").is_file());
    assert!(first_call(&refused, "removePin").is_none());
    assert!(first_call(&refused, "unregister").is_none());
    assert!(!refused.called(&["sudo", "rm", "-rf", "--one-file-system", "/var/lib/ragon-signal"]));

    std::fs::remove_file(off).unwrap();
    let removed = signal(&node, &["remove"], "y\n", Some(web));
    assert_eq!(removed.code, Some(0), "{}", removed.output);
    assert!(first_call(&removed, "unregister").is_some());
    assert!(removed.called(&["sudo", "rm", "-rf", "--one-file-system", "/var/lib/ragon-signal"]));
}

#[test]
fn removal_rejects_an_overlapping_setup_or_remove() {
    let node = scratch_node("held-setup-lock");
    let state_parent = std::fs::File::open(node.0.join("root/var/lib")).unwrap();
    state_parent.lock().unwrap();
    // More than a pipe holds, so the answers always meet the end of the refused setup (bug #7030).
    let typed = answers("123456") + &"\n".repeat(1 << 20);
    let done = signal(&node, &["setup", "--number", NUMBER], &typed, None);
    assert_eq!(done.code, Some(1), "{}", done.output);
    assert!(done.calls.is_empty(), "setup ran commands while locked");
    let done = signal(&node, &["remove"], "y\n", None);
    assert_eq!(done.code, Some(1), "{}", done.output);
    assert!(done.output.contains("another Signal setup or removal"), "{}", done.output);
}

/// A bridge set up on a live node, then `change`d, then removed.
fn set_up_change_remove(name: &str, change: impl Fn(&Path)) -> Outcome {
    let web = ragon_web();
    let node = scratch_node(name);
    let made = signal(&node, &["setup", "--number", NUMBER], &answers("123456"), Some(web));
    assert_eq!(made.code, Some(0), "{}", made.output);
    change(&node.0);
    signal(&node, &["remove"], "y\n", Some(web))
}

/// The installed bridge copy is renewed only by `setup --refresh`: after `ragon update` it can be
/// older than the program that removes it.
#[test]
fn removing_works_with_an_installed_bridge_that_has_no_strict_credential() {
    let done = set_up_change_remove("old-bridge", |home| std::fs::write(home.join("old-bridge"), "").unwrap());
    assert_eq!(done.code, Some(0), "{}", done.output);
    assert!(done.called(&["ragon", "pair", "signal", "--identity", NUMBER, "--remove"]), "{}", done.output);
    assert!(first_call(&done, "removePin").is_some(), "{}", done.output);
    assert!(done.called(&["sudo", "rm", "-rf"]), "{}", done.output);
}

#[test]
fn removing_works_with_an_installed_bridge_that_has_no_credential_command() {
    let done = set_up_change_remove("oldest-bridge", |home| {
        std::fs::write(home.join("oldest-bridge"), "").unwrap();
        // Such a bridge never had an account binding.
        std::fs::remove_file(home.join("root/var/lib/ragon-signal/binding.json")).unwrap();
    });
    assert_eq!(done.code, Some(0), "{}", done.output);
    assert!(first_call(&done, "removePin").is_some(), "{}", done.output);
    assert!(done.called(&["sudo", "rm", "-rf"]), "{}", done.output);
}

#[test]
fn removal_keeps_a_binding_a_bridge_without_a_credential_command_cannot_name() {
    keeps_a_bad_binding("oldest-bound", "oldest-bridge", OTHERS_BINDING);
}

fn keeps_a_bad_binding(name: &str, bridge: &str, binding: &str) {
    let done = set_up_change_remove(name, |home| {
        if !bridge.is_empty() {
            std::fs::write(home.join(bridge), "").unwrap();
        }
        std::fs::write(home.join("root/var/lib/ragon-signal/binding.json"), binding).unwrap();
    });
    assert_eq!(done.code, Some(1), "{}", done.output);
    assert!(first_call(&done, "removePin").is_none(), "{}", done.output);
    assert!(first_call(&done, "unregister").is_none(), "{}", done.output);
    assert!(!done.called(&["sudo", "rm"]), "{}", done.output);
}

const OTHERS_BINDING: &str = r#"{"username":"fixture","key":"sk-ragon-fixture","identity":"+15550000000"}"#;

#[test]
fn removal_keeps_an_unreadable_binding_of_an_old_bridge() {
    keeps_a_bad_binding("old-unreadable", "old-bridge", "{");
}

#[test]
fn removal_keeps_another_numbers_binding_of_an_old_bridge() {
    keeps_a_bad_binding("old-other", "old-bridge", OTHERS_BINDING);
}

#[test]
fn removal_keeps_a_binding_the_current_bridge_refuses() {
    keeps_a_bad_binding("new-unreadable", "", "{");
}

/// What a setup killed during the QR link or the CAPTCHA leaves: a state folder without settings.
fn remove_half_setup(name: &str, files: &[&str]) -> Outcome {
    let node = scratch_node(name);
    let state = node.0.join("root/var/lib/ragon-signal");
    std::fs::create_dir_all(state.join("signal-cli")).unwrap();
    for file in files {
        std::fs::write(state.join(file), "12345678").unwrap();
    }
    signal(&node, &["remove"], "y\n", None)
}

#[test]
fn a_half_setup_without_settings_is_removed() {
    let done = remove_half_setup("half", &[]);
    assert_eq!(done.code, Some(0), "{}", done.output);
    assert!(done.called(&["sudo", "rm", "-rf"]), "{}", done.output);
    assert!(first_call(&done, "unregister").is_none(), "{}", done.output);
}

#[test]
fn a_half_setup_that_holds_a_lock_pin_is_kept() {
    let done = remove_half_setup("half-pin", &["pin"]);
    assert_eq!(done.code, Some(1), "{}", done.output);
    assert!(!done.called(&["sudo", "rm"]), "{}", done.output);
    assert!(done.output.contains("/var/lib/ragon-signal/pin"), "{}", done.output);
}

#[test]
fn a_half_setup_that_holds_a_binding_is_kept() {
    let done = remove_half_setup("half-bound", &["binding.json"]);
    assert_eq!(done.code, Some(1), "{}", done.output);
    assert!(!done.called(&["sudo", "rm"]), "{}", done.output);
}

/// A `ragon web` that knows only that the air gap is off and that its node is a single one: a bridge
/// leaves every message unread until it has the first answer, and does not connect before the second.
/// Returns its port.
fn ragon_web() -> u16 {
    let web = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = web.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in web.incoming().flatten() {
            let mut request = [0u8; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            let (status, body) = match &request[..read] {
                asked if asked.starts_with(b"GET /api/airgapped") => ("200 OK", AIRGAP_OFF),
                asked if asked.starts_with(b"GET /api/node/role") => ("200 OK", r#"{"role":"single"}"#),
                _ => ("404 Not Found", "{}"),
            };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    port
}

/// What the bridges printed, and every program call.
fn logs(node: &Home) -> String {
    let logs = ["ragon-signal.service.log", "ragon-signal@work.service.log"].map(|log| std::fs::read_to_string(node.0.join(log)).unwrap_or_default());
    format!("{}\n{:?}", logs.join("\n"), calls(&node.0))
}

/// Waits for the `count`th message a bridge sent, and returns all of them.
fn sent(node: &Home, folder: &str, account: &str, count: usize) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let sent: Vec<String> = calls(&node.0).into_iter().filter(|call| call[..3] == ["sent", folder, account]).map(|mut call| call.remove(3)).collect();
        if sent.len() >= count {
            return sent;
        }
        assert!(Instant::now() < deadline, "{folder} sent {sent:?}\n{}", logs(node));
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The accounts each bridge's signal-cli was started for, in order.
fn started(node: &Home) -> Vec<(String, String)> {
    calls(&node.0).into_iter().filter(|call| call[0] == "daemon").map(|call| (call[1].clone(), call[2].clone())).collect()
}

#[test]
fn after_a_restart_the_chosen_bridge_runs_the_number_registered_for_it() {
    let port = ragon_web();
    let node = scratch_node("restart");
    let ragon_signal = |args: &[&str], typed: &str| {
        let done = signal(&node, args, typed, Some(port));
        assert_eq!(done.code, Some(0), "{args:?}: {}\n{}", done.output, logs(&node));
        done.output
    };

    // Two bridges, each registered from the terminal and paired by the code its owner sends it.
    let output = ragon_signal(&["setup", "--number", OTHER_NUMBER], &answers("123456"));
    assert!(output.contains("✅ Paired. Ask Ragon anything"), "{output}");
    let output = ragon_signal(&["setup", "--number", NUMBER, "--name", "work"], &answers("123456"));
    assert!(output.contains("✅ Paired. Ask Ragon anything"), "{output}");
    let first = ("ragon-signal".to_string(), OTHER_NUMBER.to_string());
    let work = ("ragon-signal-work".to_string(), NUMBER.to_string());
    assert_eq!(started(&node), [first.clone(), work.clone()]);
    let before = sent(&node, "ragon-signal-work", NUMBER, 1).len();

    // Only the chosen one stops.
    let status = |folder: &str| node.0.join("root/run").join(folder).join("status.json");
    ragon_signal(&["stop", "--name", "work"], "");
    assert!(!status("ragon-signal-work").exists() && status("ragon-signal").exists());

    // Started again, it is on the registered number, knows its owner and answers from that number.
    ragon_signal(&["start", "--name", "work"], "");
    let messages = sent(&node, "ragon-signal-work", NUMBER, before + 1);
    assert!(messages[before].contains("/help"), "{messages:?}");
    assert_eq!(started(&node), [first, work.clone(), work]);
    // It writes its status every five seconds.
    let deadline = Instant::now() + Duration::from_secs(20);
    while !status("ragon-signal-work").exists() {
        assert!(Instant::now() < deadline, "no status\n{}", logs(&node));
        std::thread::sleep(Duration::from_millis(50));
    }
    let status: Value = serde_json::from_str(&std::fs::read_to_string(status("ragon-signal-work")).unwrap()).unwrap();
    assert_eq!((&status["instance"], &status["ownerPaired"]), (&"work".into(), &true.into()), "{status}");
}
