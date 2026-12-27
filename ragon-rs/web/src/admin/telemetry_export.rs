//! `telemetry.export.set`, `.off` and `.status`: the one collector of a node that runs its supervisor in
//! Rust (specs/DREAMFERENCE_OBSERVABILITY.md O6). `ragon-telemetry-export` beside this program checks
//! the inputs, the switch and the air gap and writes the settings, so there is one set of rules. `set`
//! is a `danger` action: the password was asked for again, for this node and these very inputs.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::{Value, json};

use ragon_log::telemetry::{ADMIN_POLICY_FILE, admin_policy_name, export_dir, private_dir};

use super::native_runner::{atomic_write_bytes, ok_answer, refused, user_config_path};

pub const STATUS: &str = "telemetry.export.status";
pub const SET: &str = "telemetry.export.set";
pub const OFF: &str = "telemetry.export.off";
const PROGRAM: &str = "ragon-telemetry-export";

pub fn act(home: &Path, action: &str, inputs: &Value) -> Value {
    act_with(&program(), home, action, inputs)
}

/// Returns once no export runs and the next one has answered that it reads the air gap as on:
/// `airgap.set` asks this after it wrote the policy (O6). Without the program nobody is asked; the policy
/// file itself holds every export that a later program begins, whatever its environment says and whatever
/// its home folder is: it is named for the exporter first.
pub fn ended(home: &Path) -> Result<(), String> {
    let named = name_policy(home);
    // Asked also if that failed: an export that runs has to end.
    let ended = ended_with(&program(), home);
    named.and(ended)
}

/// Writes down where Admin's policy file is, for an exporter with another home folder and the same state.
/// After the policy: until then the file of the last change counts.
fn name_policy(home: &Path) -> Result<(), String> {
    let write = || {
        let policy = user_config_path(home);
        let none = || std::io::Error::other("a folder's path is not usable");
        let name = admin_policy_name(&policy).ok_or_else(none)?;
        let dir = export_dir(home).ok_or_else(none)?;
        if let Some(logs) = dir.parent() {
            std::fs::create_dir_all(logs)?;
        }
        private_dir(&dir)?;
        atomic_write_bytes(&dir.join(ADMIN_POLICY_FILE), name.as_bytes())
    };
    write().map_err(|e| format!("the policy file could not be named for the telemetry export: {e}"))
}

fn ended_with(program: &Path, home: &Path) -> Result<(), String> {
    if !program.is_file() {
        return Ok(());
    }
    run(program, home, "ended", None).map(|_| ())
}

/// The admin set the air gap off again: a refusal of [`ended`] holds the export no more.
pub fn lifted(home: &Path) -> Result<(), String> {
    let named = name_policy(home);
    let lifted = lifted_with(&program(), home);
    named.and(lifted)
}

fn lifted_with(program: &Path, home: &Path) -> Result<(), String> {
    if !program.is_file() {
        return Ok(());
    }
    run(program, home, "lifted", None).map(|_| ())
}

/// Why an air gap that is set to on is not confirmed, for `airgap.status`: the last refusal of [`ended`],
/// or an export that runs all the same.
pub fn not_confirmed(home: &Path) -> Option<String> {
    not_confirmed_with(&program(), home)
}

fn not_confirmed_with(program: &Path, home: &Path) -> Option<String> {
    if !program.is_file() {
        return None;
    }
    let state = run(program, home, "status", None).ok()?;
    let state: Value = serde_json::from_str(&state).ok()?;
    let runs = || (state["running"] == true).then_some("an environment value keeps the export on");
    state["not_confirmed"].as_str().or_else(runs).map(str::to_string)
}

fn program() -> PathBuf {
    std::env::current_exe()
        .map(|here| here.with_file_name(format!("{PROGRAM}{}", std::env::consts::EXE_SUFFIX)))
        .unwrap_or_else(|_| PathBuf::from(PROGRAM))
}

fn act_with(program: &Path, home: &Path, action: &str, inputs: &Value) -> Value {
    if !program.is_file() {
        return refused("Telemetry export is not installed on this node.", "not_installed");
    }
    match action {
        SET => {
            let settings = match settings(inputs) {
                Ok(settings) => settings,
                Err(why) => return refused(why, "inputs"),
            };
            match run(program, home, "enable", Some(&settings)) {
                Ok(collector) => ok_answer(
                    format!("This node sends its telemetry to {}.", collector.trim()),
                    json!({ "changed": true, "collector": collector.trim() }),
                ),
                Err(why) => refused(&format!("Telemetry export stays as it was: {why}."), "export"),
            }
        }
        OFF => match run(program, home, "disable", None) {
            Ok(_) => ok_answer("This node sends no telemetry.", json!({ "changed": true })),
            Err(why) => refused(&format!("Telemetry export is not confirmed as off: {why}."), "export"),
        },
        _ => match run(program, home, "status", None).map(|text| serde_json::from_str(&text)) {
            Ok(Ok(fields)) => {
                let fields: Value = fields;
                let summary = match (&fields["allowed"], fields["why_not"].as_str()) {
                    (Value::Bool(true), _) => "Telemetry export is on.".to_string(),
                    (_, why) => format!("Telemetry export is off: {}.", why.unwrap_or("unknown")),
                };
                ok_answer(summary, fields)
            }
            _ => refused("The state of the telemetry export could not be read.", "export"),
        },
    }
}

/// What `enable` reads. The program checks the values; here only the upload is unpacked.
fn settings(inputs: &Value) -> Result<String, &'static str> {
    let authority = match inputs.get("authority") {
        None | Some(Value::Null) => Value::Null,
        Some(file) => file["data"]
            .as_str()
            .and_then(crate::telegram_app::base64url_decode)
            .and_then(|pem| String::from_utf8(pem).ok())
            .map(Value::String)
            .ok_or("The certificate authority is not a PEM file.")?,
    };
    if inputs["ownCollector"] != true {
        return Err("Confirm that the collector is your own.");
    }
    let settings = json!({
        "collector": inputs["collector"],
        "token": inputs["token"],
        "ca_pem": authority,
        "owner_confirmed": true,
    });
    Ok(settings.to_string())
}

/// The program's output, or its one line of error. It names no value that it was given.
fn run(program: &Path, home: &Path, word: &str, input: Option<&str>) -> Result<String, String> {
    let mut command = ragon_safegit::programs::given(program).map_err(|error| error.to_string())?;
    command
        .arg(word)
        .env("HOME", home)
        .current_dir(home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    command.env("USERPROFILE", home);
    let mut child = command.spawn().map_err(|_| "the program did not start".to_string())?;
    if let Some(mut to) = child.stdin.take() {
        // A program that refuses before it has read everything says why below.
        let _ = to.write_all(input.unwrap_or_default().as_bytes());
    }
    let done = child.wait_with_output().map_err(|e| e.to_string())?;
    if done.status.success() {
        return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
    }
    let error = String::from_utf8_lossy(&done.stderr);
    Err(error.lines().next_back().unwrap_or("no reason given").to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;
    use std::os::unix::fs::PermissionsExt;

    /// A stand-in for the program that keeps its word and its input and then does `then`.
    fn stand_in(home: &Path, then: &str) -> PathBuf {
        let program = home.join("exporter");
        let script = format!("#!/bin/sh\nprintf %s \"$1\" > word\ncat > given\n{then}\n");
        // Written by another process: a test that forks while this one holds the file open for writing
        // keeps it open, and the system refuses to start it ("Text file busy").
        let mut write = Command::new("/bin/sh")
            .args(["-c", "cat > \"$0\""])
            .arg(&program)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        write.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
        assert!(write.wait().unwrap().success());
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        program
    }

    fn inputs() -> Value {
        json!({
            "collector": "https://otel.example.org:4318", "token": "0123456789abcdef", "ownCollector": true,
            "authority": { "name": "ca.pem", "type": "pem", "size": 2, "data": "Q0E=" },
        })
    }

    #[test]
    fn set_hands_the_settings_over_on_standard_input_and_answers_without_the_token() {
        let home = tempfile::tempdir().unwrap();
        let program = stand_in(home.path(), "echo otel.example.org:4318");
        let answer = act_with(&program, home.path(), SET, &inputs());
        assert_eq!(answer["ok"], true, "{answer}");
        assert_eq!(answer["fields"]["collector"], "otel.example.org:4318");
        assert!(!answer.to_string().contains("0123456789abcdef"));
        let read = |name: &str| std::fs::read_to_string(home.path().join(name)).unwrap();
        assert_eq!(read("word"), "enable");
        let given: Value = serde_json::from_str(&read("given")).unwrap();
        assert_eq!(given, json!({
            "collector": "https://otel.example.org:4318", "token": "0123456789abcdef",
            "ca_pem": "CA", "owner_confirmed": true,
        }));
    }

    #[test]
    fn set_needs_the_owners_word_and_passes_a_refusal_on() {
        let home = tempfile::tempdir().unwrap();
        let program = stand_in(home.path(), "echo 'the machine is air-gapped' >&2; exit 1");
        for own in [json!(false), Value::Null] {
            let mut unconfirmed = inputs();
            unconfirmed["ownCollector"] = own;
            let answer = act_with(&program, home.path(), SET, &unconfirmed);
            assert_eq!(answer["refused"], "inputs");
            assert!(!home.path().join("given").exists(), "the program was started");
        }
        let answer = act_with(&program, home.path(), SET, &inputs());
        assert_eq!(answer["ok"], false);
        assert_eq!(answer["summary"], "Telemetry export stays as it was: the machine is air-gapped.");
    }

    #[test]
    fn off_and_status_run_their_own_words_and_a_node_without_the_program_says_so() {
        let home = tempfile::tempdir().unwrap();
        let program = stand_in(home.path(), r#"echo '{"allowed":false,"why_not":"no collector is set"}'"#);
        assert_eq!(act_with(&program, home.path(), OFF, &json!({}))["ok"], true);
        assert_eq!(std::fs::read_to_string(home.path().join("word")).unwrap(), "disable");
        let status = act_with(&program, home.path(), STATUS, &json!({}));
        assert_eq!(status["summary"], "Telemetry export is off: no collector is set.");
        let missing = act_with(&home.path().join("nothing"), home.path(), STATUS, &json!({}));
        assert_eq!(missing["refused"], "not_installed");
    }

    #[test]
    fn the_air_gap_is_not_confirmed_when_the_program_says_so() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(not_confirmed_with(&home.path().join("nothing"), home.path()), None);
        let environment = "an environment value keeps the export on";
        for (state, why) in [
            (r#"{"running":true,"not_confirmed":null}"#, Some(environment)),
            (r#"{"running":false,"not_confirmed":"nobody answered"}"#, Some("nobody answered")),
            (r#"{"running":false,"not_confirmed":null}"#, None),
        ] {
            let program = stand_in(home.path(), &format!("echo '{state}'"));
            assert_eq!(not_confirmed_with(&program, home.path()).as_deref(), why);
        }
        let program = stand_in(home.path(), "exit 0");
        assert_eq!(lifted_with(&program, home.path()), Ok(()));
        assert_eq!(std::fs::read_to_string(home.path().join("word")).unwrap(), "lifted");
    }

    #[test]
    fn off_is_not_reported_while_an_export_still_runs() {
        let home = tempfile::tempdir().unwrap();
        let program = stand_in(home.path(), "echo 'the export has not ended' >&2; exit 1");
        let answer = act_with(&program, home.path(), OFF, &json!({}));
        assert_eq!(answer["ok"], false);
        assert_eq!(answer["summary"], "Telemetry export is not confirmed as off: the export has not ended.");
    }

    #[test]
    fn a_node_without_the_program_has_nothing_to_wait_for_and_one_with_it_is_asked() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(ended_with(&home.path().join("nothing"), home.path()), Ok(()));
        let program = stand_in(home.path(), "echo 'the export has not ended' >&2; exit 1");
        assert_eq!(ended_with(&program, home.path()), Err("the export has not ended".into()));
        assert_eq!(std::fs::read_to_string(home.path().join("word")).unwrap(), "ended");
    }
}
