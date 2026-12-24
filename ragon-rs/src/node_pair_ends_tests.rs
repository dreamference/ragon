//! Tracker #1813: every way in which a step of `ragon node pair` and `ragon node unpair` can end. The
//! launcher runs as a process of its own, against an `ssh` that plays the node: what is on disk here,
//! what the node holds, what the person is told, and whether the command that it names goes on.

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

use crate::night_send::Transport as _;

const NODE: &str = "11111111-1111-4111-8111-111111111111";
const ARGS: &str = "PAIR_TEST_ARGS";

/// The node. `key-<user>` is the line in that account's authorized_keys; `asked` lists each request;
/// `at-<step>` is the launcher's record at the moment of that step.
const SSH: &str = r#"#!/bin/sh
for a; do target=$cmd; cmd=$a; case $a in UserKnownHostsFile=*) known=${a#*=};; HostKeyAlias=*) alias=${a#*=};; esac; done
user=${target%%@*}; key="$PAIR_TEST_DIR/key-$user"; record="$HOME/.config/dreamference/nodes/$PAIR_TEST_NODE.json"
denied() { echo "$target: Permission denied (publickey,password)." >&2; exit 255; }
end() {
  case $1 in
    lost) exit 255;;
    no) echo "it cannot" >&2; exit 1;;
    denied) denied;;
    gone) echo "ssh: connect to host there port 2200: No route to host" >&2; exit 255;;
    killed) kill -9 $PPID; exit 255;;
    ctrl-c) kill -INT $PPID; sleep 1; exit 255;;
  esac
}
case $cmd in
  *"node id"*) echo "$alias ssh-ed25519 AAAAone" >> "$known"; echo "$PAIR_TEST_NODE"; echo spark; exit 0;;
  *"node authorize") step=authorize; cat > /dev/null;;
  *) step=$cmd;;
esac
echo "$user $step" >> "$PAIR_TEST_DIR/asked"
cat "$record" > "$PAIR_TEST_DIR/at-$step" 2> /dev/null
case $step in
  authorize)
    case $PAIR_TEST_AUTHORIZE in no|denied|gone) ;; *) touch "$key";; esac
    end "$PAIR_TEST_AUTHORIZE"; echo "Authorised for Ragon node operations only (there).";;
  info)
    [ -e "$key" ] || denied
    end "$PAIR_TEST_INFO"; echo "{\"node\": \"${PAIR_TEST_ANSWERS:-$PAIR_TEST_NODE}\", \"name\": \"spark\"}";;
  unpair)
    [ -e "$key" ] || denied
    case $PAIR_TEST_UNPAIR in no|lost) end "$PAIR_TEST_UNPAIR";; esac
    rm "$key"; echo unpaired; [ "$PAIR_TEST_UNPAIR" = cut ] && exit 255; exit 0;;
  *) exit 2;;
esac
"#;

struct Said {
    ok: bool,
    text: String,
}

struct Play {
    dir: PathBuf,
}

/// The launcher's own process: this test again, with a command line to run.
fn as_launcher() {
    let Ok(args) = std::env::var(ARGS) else { return };
    let args: Vec<String> = serde_json::from_str(&args).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    std::process::exit(runtime.block_on(crate::node::run_cli(&args)));
}

impl Play {
    fn new() -> Play {
        as_launcher();
        let dir = crate::node_pairing::home().unwrap().join("play");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let ssh = dir.join("bin/ssh");
        std::fs::write(&ssh, SSH).unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        Play { dir }
    }

    /// Runs the whole command line `words` (`ragon node …`), where `ends` says how the node's steps end.
    fn ragon(&self, words: &str, ends: &[(&str, &str)]) -> Said {
        let args: Vec<&str> = words.split(' ').skip(2).collect();
        let case = std::fs::read_to_string(std::env::var("RAGON_TEST_CASE_FILE").unwrap()).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", &case, "--nocapture", "--test-threads=1"]);
        command.env(ARGS, serde_json::to_string(&args).unwrap());
        command.env("PATH", format!("{}:{}", self.dir.join("bin").display(), std::env::var("PATH").unwrap()));
        command.env("PAIR_TEST_DIR", &self.dir).env("PAIR_TEST_NODE", NODE);
        for (step, end) in ends {
            command.env(format!("PAIR_TEST_{}", step.to_uppercase()), end);
        }
        let output = command.output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        println!("--- ragon {words} {ends:?}\n{text}");
        Said { ok: output.status.success(), text }
    }

    fn pair(&self, ends: &[(&str, &str)]) -> Said {
        self.ragon("ragon node pair anna@there 2200", ends)
    }

    fn record_path(&self) -> PathBuf {
        crate::node_pairing::nodes_dir(&crate::node_pairing::home().unwrap()).join(format!("{NODE}.json"))
    }

    fn record(&self) -> Option<Value> {
        Some(serde_json::from_str(&std::fs::read_to_string(self.record_path()).ok()?).unwrap())
    }

    /// The record as it was when the node was asked for `step`.
    fn at(&self, step: &str) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.dir.join(format!("at-{step}"))).unwrap()).unwrap_or_default()
    }

    fn has_key(&self, user: &str) -> bool {
        self.dir.join(format!("key-{user}")).exists()
    }

    fn asked(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("asked")).unwrap_or_default().lines().map(String::from).collect()
    }

    fn pinned(&self) -> bool {
        let known = std::fs::read_to_string(self.record_path().with_file_name("known_hosts")).unwrap_or_default();
        known.contains(&crate::node_pairing::host_alias(NODE))
    }

    /// The record stays as not confirmed, nothing here takes the node for a paired one, and each
    /// command that the person is told is one that ends or repeats the pairing.
    fn assert_kept(&self, said: &Said) {
        assert!(!said.ok);
        assert_eq!(self.record().expect("the record is kept")["unconfirmed"], true);
        assert!(crate::night_send::Real::new().find("spark").is_none());
        assert!(said.text.contains("may still have this machine's key"), "{}", said.text);
        let named: Vec<&str> = said.text.split('`').skip(1).step_by(2).collect();
        assert_eq!(
            named,
            ["ragon node pair anna@there 2200", &format!("ragon node unpair {NODE}"), &format!("ragon node unpair {NODE} --local-only")]
        );
    }

    fn assert_paired(&self, user: &str) {
        let record = self.record().expect("a record");
        assert_eq!((&record["unconfirmed"], &record["user"], &record["ssh_port"]), (&Value::Null, &user.into(), &2200.into()));
        assert_eq!((&record["node"], &record["name"]), (&NODE.into(), &"spark".into()));
        assert!(self.has_key(user));
        assert!(crate::night_send::Real::new().find("spark").is_some());
    }
}

#[test]
fn a_record_says_not_confirmed_until_the_node_answers_through_the_key() {
    let play = Play::new();
    assert!(play.pair(&[]).ok);
    assert_eq!(play.at("authorize")["unconfirmed"], true);
    assert_eq!(play.at("info")["unconfirmed"], true);
    play.assert_paired("anna");
}

#[test]
fn without_a_record_no_key_is_sent() {
    let play = Play::new();
    std::fs::create_dir_all(play.record_path()).unwrap();
    assert!(!play.pair(&[]).ok);
    assert!(play.asked().is_empty() && !play.has_key("anna"));
}

#[test]
fn a_node_that_did_not_take_the_key_leaves_no_record() {
    let play = Play::new();
    for end in ["no", "denied", "gone"] {
        assert!(!play.pair(&[("authorize", end)]).ok);
        assert!(play.record().is_none(), "{end}");
    }
    assert_eq!(play.asked(), ["anna authorize"; 3]);
}

#[test]
fn a_lost_answer_ends_the_pairing_once_the_node_gave_the_key_back() {
    let play = Play::new();
    for ends in [
        &[("authorize", "lost")][..],
        &[("info", "lost")],
        &[("info", "no")],
        &[("answers", "22222222-2222-4222-8222-222222222222")],
        // Its last word counts also when the connection was cut after it.
        &[("info", "lost"), ("unpair", "cut")],
    ] {
        let said = play.pair(ends);
        assert!(!said.ok);
        assert!(!play.has_key("anna"), "{ends:?}");
        assert!(play.record().is_none(), "{ends:?}");
        assert!(said.text.contains("has given the key back"), "{}", said.text);
    }
}

#[test]
fn a_failed_check_keeps_the_record_while_the_node_may_have_the_key() {
    let play = Play::new();
    for ends in [[("info", "lost"), ("unpair", "lost")], [("info", "no"), ("unpair", "no")], [("authorize", "lost"), ("unpair", "lost")]] {
        play.assert_kept(&play.pair(&ends));
        assert!(play.has_key("anna"));
        assert!(play.ragon(&format!("ragon node unpair {NODE}"), &[]).ok);
        assert!(play.record().is_none() && !play.has_key("anna"));
    }
}

#[test]
fn an_attempt_that_was_killed_is_on_record_and_goes_on() {
    let play = Play::new();
    for step in ["authorize", "info"] {
        assert!(!play.pair(&[(step, "killed")]).ok);
        assert_eq!(play.record().expect(step)["unconfirmed"], true, "{step}");
        assert!(play.has_key("anna") && crate::night_send::Real::new().find("spark").is_none());
        assert!(play.pair(&[]).ok);
        play.assert_paired("anna");
        assert!(play.ragon("ragon node unpair spark", &[]).ok);
        assert!(play.record().is_none() && !play.has_key("anna"));
    }
}

#[test]
fn an_attempt_that_the_person_broke_off_says_that_the_record_stays() {
    let play = Play::new();
    // The second attempt finds the first one's record, which is still not confirmed.
    for step in ["authorize", "info"] {
        play.assert_kept(&play.pair(&[(step, "ctrl-c")]));
        assert!(!play.asked().contains(&"anna unpair".to_string()));
    }
}

#[test]
fn a_failed_check_leaves_an_earlier_pairing_and_its_key() {
    let play = Play::new();
    assert!(play.pair(&[]).ok);
    let before = play.record();
    for ends in [&[("info", "lost")][..], &[("authorize", "lost")], &[("authorize", "no")]] {
        assert!(!play.pair(ends).ok);
        assert_eq!(play.record(), before, "{ends:?}");
        play.assert_paired("anna");
    }
    assert!(!play.asked().contains(&"anna unpair".to_string()));
}

#[test]
fn a_pairing_of_an_earlier_release_stays_too() {
    let play = Play::new();
    assert!(play.pair(&[]).ok);
    let old = crate::node_pairing::record_json(NODE, "spark", "anna", 2200);
    std::fs::write(play.record_path(), old.to_string()).unwrap();
    assert!(!play.pair(&[("info", "lost")]).ok);
    assert_eq!(play.record(), Some(old));
    play.assert_paired("anna");
}

#[test]
fn the_account_of_an_earlier_pairing_is_not_forgotten() {
    let play = Play::new();
    assert!(play.pair(&[]).ok);
    assert!(play.ragon("ragon node pair berta@there 2200", &[]).ok);
    play.assert_paired("berta");
    assert!(play.record().unwrap()["other_accounts"]["anna"].is_string());
    assert!(play.ragon("ragon node unpair spark", &[]).ok);
    assert!(!play.has_key("anna") && !play.has_key("berta"));
    assert!(play.record().is_none());
}

#[test]
fn a_failed_pairing_of_another_account_is_noted_until_its_key_is_gone() {
    let play = Play::new();
    assert!(play.pair(&[]).ok);
    let before = play.record();
    let berta = "ragon node pair berta@there 2200";
    assert!(!play.ragon(berta, &[("info", "lost")]).ok);
    assert_eq!(play.record(), before);
    assert!(play.has_key("anna") && !play.has_key("berta"));

    let said = play.ragon(berta, &[("info", "lost"), ("unpair", "lost")]);
    assert!(said.text.contains("The account berta on spark may still have this machine's key"), "{}", said.text);
    play.assert_paired("anna");
    assert!(play.record().unwrap()["other_accounts"]["berta"].is_string());
    // It certainly took no key this time, and may have the one of the attempt before.
    assert!(!play.ragon(berta, &[("authorize", "no")]).ok);
    assert!(play.record().unwrap()["other_accounts"]["berta"].is_string());
    assert!(play.ragon("ragon node unpair spark", &[]).ok);
    assert!(play.record().is_none() && !play.has_key("anna") && !play.has_key("berta"));
}

#[test]
fn unpairing_keeps_the_record_until_the_node_says_that_the_key_is_gone() {
    let play = Play::new();
    assert!(play.pair(&[]).ok);
    for end in ["lost", "no"] {
        assert!(!play.ragon("ragon node unpair spark", &[("unpair", end)]).ok);
        play.assert_paired("anna");
    }
    assert!(!play.ragon("ragon node unpair other", &[]).ok);
    assert!(play.ragon("ragon node unpair spark", &[("unpair", "cut")]).ok);
    assert!(play.record().is_none() && !play.pinned());
}

#[test]
fn a_node_that_refuses_the_key_is_ended_here_by_the_command_it_names() {
    let play = Play::new();
    assert!(play.pair(&[]).ok);
    std::fs::remove_file(play.dir.join("key-anna")).unwrap();
    let said = play.ragon("ragon node unpair spark", &[]);
    assert!(!said.ok && play.record().is_some());
    let named = said.text.split('`').nth(1).unwrap_or_default();
    assert_eq!(named, format!("ragon node unpair {NODE} --local-only"));
    let asked = play.asked().len();
    assert!(play.ragon(named, &[]).ok);
    assert!(play.record().is_none() && !play.pinned());
    assert_eq!(play.asked().len(), asked);
}
