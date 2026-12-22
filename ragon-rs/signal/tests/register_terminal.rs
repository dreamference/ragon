//! A dedicated number registered from the terminal (specs/DREAMFERENCE_RAGON_SIGNAL.md §4.1): the
//! command line `ragon signal setup --number …`, with typed answers on its stdin, against stand-in
//! system programs and a signal-cli peer (`support/register_tools.py`). Nothing of the machine is
//! touched: the programs come first on PATH and the node's files are read under a scratch root.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ragon_signal::cli::{Host, Invocation, run};
use serde_json::Value;

const NUMBER: &str = "+15551234567";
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
    home: PathBuf,
}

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

impl Drop for Outcome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// `ragon signal setup --number NUMBER [more]`, answering its questions with `typed`.
fn setup(name: &str, more: &[&str], typed: &str) -> Outcome {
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
    let mut args = vec!["setup", "--number", NUMBER];
    args.extend(more);
    let path = format!("{}:/usr/bin:/bin", home.join("bin").display());
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["command_under_test", "--exact", "--nocapture", "--test-threads=1"])
        .env(SCRATCH, &home)
        .env("REGISTER_BRIDGE", env!("CARGO_BIN_EXE_ragon-signal"))
        .env("REGISTER_ARGS", serde_json::to_string(&args).unwrap())
        .env("PATH", path)
        .env("HOME", &home)
        .env("TMPDIR", home.join("tmp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(typed.as_bytes()).unwrap();
    let done = child.wait_with_output().unwrap();
    let output = format!("{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
    Outcome { code: done.status.code(), output, calls: calls(&home), home }
}

/// Every program started so far, with its arguments. A line still being written is left out.
fn calls(home: &Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(home.join("calls.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Vec<Value>>(line).ok())
        .map(|line| line.into_iter().map(|v| v.as_str().unwrap().to_string()).collect())
        .collect()
}

/// Starts the real bridge from the settings `setup` left, as its unit does, until signal-cli has
/// taken `number` of its starts; then stops it.
fn start_bridge(home: &Path, state: &Path, number: usize) {
    let served = || calls(home).into_iter().filter(|call| call[0] == "signal-cli serves").collect::<Vec<_>>();
    let mut bridge = Command::new(env!("CARGO_BIN_EXE_ragon-signal"))
        .args(["serve", "--state"])
        .arg(state)
        .arg("--runtime")
        .arg(home.join("run"))
        .env("HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(home.join("bridge.log")).unwrap())
        .spawn()
        .unwrap();
    let limit = Instant::now() + Duration::from_secs(20);
    let ended = loop {
        let ended = bridge.try_wait().unwrap();
        if ended.is_some() || served().len() >= number || Instant::now() > limit {
            break ended;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = bridge.kill();
    let _ = bridge.wait();
    let config = state.join("signal-cli").to_string_lossy().into_owned();
    assert_eq!(
        served(),
        vec![vec!["signal-cli serves".to_string(), config, NUMBER.to_string()]; number],
        "start {number} (ended: {ended:?}): {}",
        std::fs::read_to_string(home.join("bridge.log")).unwrap()
    );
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
    assert_eq!(std::fs::read_to_string(done.home.join("kept/var/lib/ragon-signal/pin")).unwrap(), pin);
    // Then the bridge is paired, configured for this number (not linked), and started.
    assert!(done.called(&["bridge", "pair", "--state", "/var/lib/ragon-signal", "--port", "3177"]), "{:?}", done.calls);
    let init = done.calls.iter().find(|call| call.starts_with(&["bridge".into(), "init".into()])).expect("init");
    assert!(init.windows(2).any(|pair| pair == ["--account", NUMBER]), "{init:?}");
    assert!(!init.iter().any(|word| word == "--linked"), "{init:?}");
    assert!(done.called(&["sudo", "systemctl", "enable", "--now"]), "{:?}", done.calls);
    assert!(done.output.contains("OWNER-CODE-42"), "{}", done.output);

    // The bridge starts for the registered number, and again after a restart. Pairing with
    // `ragon web` is a stand-in here, so the cookie it stores is written by hand.
    let state = done.home.join("root/var/lib/ragon-signal");
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    for number in 1..=2 {
        start_bridge(&done.home, &state, number);
    }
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
    assert!(!done.home.join("root/var/lib/ragon-signal/bridge.json").exists(), "the bridge is left unconfigured");
}
