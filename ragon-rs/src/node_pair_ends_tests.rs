//! Tracker #1813: every way in which a step of `ragon node pair` and `ragon node unpair` can end. The
//! launcher runs as a process of its own, against an `ssh` that plays the node: what is on disk here,
//! what the node holds, what the person is told, and whether the command that it names goes on.

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

use crate::night_send::Transport as _;

const NODE: &str = "11111111-1111-4111-8111-111111111111";
/// Another node, whose id begins as the first one's.
const OTHER: &str = "11111111-2222-4222-8222-222222222222";
const ARGS: &str = "PAIR_TEST_ARGS";

/// The nodes. `key-<user>-<node>` is the line in that account's authorized_keys; `asked` lists each
/// request; `at-<step>` is the launcher's record at the moment of that step. As sshd does, a login that
/// offers a key on file there gets that key's forced command, also where the person has a password.
const SSH: &str = r#"#!/bin/sh
offers= own=
for a; do
  target=$cmd; cmd=$a
  case $a in
    ControlPath=none) own=yes;;
    UserKnownHostsFile=*) known=${a#*=};; HostKeyAlias=*) alias=${a#*=};; StrictHostKeyChecking=*) strict=${a#*=};;
    */ragon-node_ed25519) offers=yes;;
  esac
done
node=${alias#ragon-node-}; [ "$node" = pending ] && node=$PAIR_TEST_NODE
user=${target%%@*}; key="$PAIR_TEST_DIR/key-$user-$node"; record="$HOME/.config/dreamference/nodes/$node.json"
host_key="$alias ssh-ed25519 ${PAIR_TEST_HOST_KEY:-AAAAone}"
if [ -n "$PAIR_TEST_SHARED" ] && [ -z "$own" ]; then
  : # goes over the connection that the person left open: no host key is asked for or saved
elif ! grep -qxF "$host_key" "$known" 2> /dev/null; then
  if [ "$strict" != accept-new ] || grep -q "^$alias " "$known" 2> /dev/null; then
    echo "Host key verification failed." >&2; exit 255
  fi
  echo "$host_key" >> "$known"
fi
let_in=; [ -n "$offers" ] && [ -e "$key" ] && let_in=yes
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
  *"node id"*|*"node authorize")
    [ -z "$let_in" ] || { echo "ragon node serve-job: this key may only ask for Ragon node operations" >&2; exit 2; };;
esac
case $cmd in
  *"node id"*) echo "$node"; echo spark; exit 0;;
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
    [ -n "$let_in" ] || denied
    end "$PAIR_TEST_INFO"; echo "{\"node\": \"${PAIR_TEST_ANSWERS:-$node}\", \"name\": \"spark\"}";;
  unpair)
    [ -n "$let_in" ] || denied
    [ "$user" = "$PAIR_TEST_KEEPS" ] && end lost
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

    fn key(&self, user: &str, node: &str) -> PathBuf {
        self.dir.join(format!("key-{user}-{node}"))
    }

    fn has_key(&self, user: &str) -> bool {
        self.key(user, NODE).exists()
    }

    fn asked(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("asked")).unwrap_or_default().lines().map(String::from).collect()
    }

    fn pinned(&self) -> bool {
        let known = std::fs::read_to_string(self.record_path().with_file_name("known_hosts")).unwrap_or_default();
        known.contains(&crate::node_pairing::host_alias(NODE))
    }

    /// No node is offered for work by any name of this one.
    fn assert_not_offered(&self) {
        for name in ["spark", NODE] {
            assert!(crate::night_send::Real::new().find(name).unwrap().is_none(), "{name}");
        }
    }

    /// The record stays as not confirmed, nothing here takes the node for a paired one, and each
    /// command that the person is told is one that ends or repeats the pairing.
    fn assert_kept(&self, said: &Said) {
        assert!(!said.ok);
        assert_eq!(self.record().expect("the record is kept")["unconfirmed"], true);
        assert!(crate::night_send::Real::new().find("spark").unwrap().is_none());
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
        assert!(crate::night_send::Real::new().find("spark").unwrap().is_some());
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
        assert!(play.has_key("anna") && crate::night_send::Real::new().find("spark").unwrap().is_none());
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
    std::fs::remove_file(play.key("anna", NODE)).unwrap();
    let said = play.ragon("ragon node unpair spark", &[]);
    assert!(!said.ok && play.record().is_some());
    let named = said.text.split('`').nth(1).unwrap_or_default();
    assert_eq!(named, format!("ragon node unpair {NODE} --local-only"));
    let asked = play.asked().len();
    assert!(play.ragon(named, &[]).ok);
    assert!(play.record().is_none() && !play.pinned());
    assert_eq!(play.asked().len(), asked);
}

/// Tracker #1954: the login that authorises the key is the person's. The pairing key would get its forced
/// command there, which refuses.
#[test]
fn pairing_again_works_after_every_ending() {
    let play = Play::new();
    for ends in [
        &[][..],
        &[("authorize", "no")],
        &[("authorize", "denied")],
        &[("authorize", "gone")],
        &[("authorize", "killed")],
        &[("authorize", "ctrl-c")],
        &[("authorize", "lost")],
        &[("authorize", "lost"), ("unpair", "lost")],
        &[("info", "killed")],
        &[("info", "ctrl-c")],
        &[("info", "lost")],
        &[("info", "lost"), ("unpair", "cut")],
        &[("info", "lost"), ("unpair", "lost")],
        &[("info", "no"), ("unpair", "no")],
    ] {
        assert_eq!(play.pair(ends).ok, ends.is_empty(), "{ends:?}");
        assert!(play.pair(&[]).ok, "{ends:?}");
        play.assert_paired("anna");
        // The node keeps the key of a pairing that is ended here alone.
        assert!(play.ragon("ragon node unpair spark --local-only", &[]).ok);
        assert!(play.has_key("anna") && play.record().is_none());
        assert!(play.pair(&[]).ok, "{ends:?}");
        play.assert_paired("anna");
        assert!(play.ragon("ragon node unpair spark", &[]).ok);
        assert!(!play.has_key("anna") && play.record().is_none());
    }
}

/// Tracker #1951: what was saved for the node goes with the record, whichever way the pairing ends.
#[test]
fn no_way_to_end_a_pairing_leaves_a_host_key_behind() {
    let play = Play::new();
    let cache = play.record_path().with_file_name("model-probe").join(format!("{NODE}.json"));
    for ends in [
        &[("authorize", "no")][..],
        &[("authorize", "denied")],
        &[("authorize", "gone")],
        &[("authorize", "lost")],
        &[("info", "lost")],
        &[("info", "no")],
        &[("info", "lost"), ("unpair", "cut")],
    ] {
        assert!(!play.pair(ends).ok);
        assert!(play.record().is_none() && !play.pinned(), "{ends:?}");
        assert!(play.pair(&[("host_key", "AAAAtwo")]).ok, "the machine was set up again, after {ends:?}");
        assert!(play.pinned());
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        std::fs::write(&cache, "{}").unwrap();
        assert!(play.ragon("ragon node unpair spark", &[("host_key", "AAAAtwo")]).ok);
        assert!(play.record().is_none() && !play.pinned() && !cache.exists(), "{ends:?}");
    }
}

/// Tracker #1951: each command that is named goes on, until the node with its new host key is paired.
#[test]
fn a_changed_host_key_locks_nobody_out() {
    let new = ("host_key", "AAAAtwo");
    let named = |said: &Said| said.text.split('`').nth(1).unwrap_or_default().to_string();
    let play = Play::new();
    for ends in [&[][..], &[("info", "lost"), ("unpair", "lost")], &[("info", "killed")]] {
        play.pair(ends);
        let said = play.pair(&[new]);
        assert!(!said.ok && play.pinned() && play.record().is_some(), "{ends:?}");
        assert_eq!(named(&said), format!("ragon node unpair {NODE}"));
        let said = play.ragon(&named(&said), &[new]);
        assert!(!said.ok && play.record().is_some(), "nobody asked the node: {}", said.text);
        assert_eq!(named(&said), format!("ragon node unpair {NODE} --local-only"));
        assert!(play.ragon(&named(&said), &[new]).ok);
        assert!(play.record().is_none() && !play.pinned());
        assert!(play.pair(&[new]).ok);
        play.assert_paired("anna");
        assert!(play.ragon("ragon node unpair spark", &[new]).ok);
    }
}

/// Tracker #1951: an attempt that was killed early, or an earlier version, left a host key and no record.
#[test]
fn unpair_removes_a_host_key_that_no_record_goes_with() {
    let play = Play::new();
    assert!(play.pair(&[]).ok);
    std::fs::remove_file(play.record_path()).unwrap();
    let said = play.pair(&[("host_key", "AAAAtwo")]);
    assert!(!said.ok && play.pinned());
    let command = said.text.split('`').nth(1).unwrap_or_default();
    assert_eq!(command, format!("ragon node unpair {NODE}"));
    assert!(!play.ragon(&format!("ragon node unpair {OTHER}"), &[]).ok);
    // A primary's removal of this node that is not finished needs the host key.
    let removal = play.record_path().with_file_name("removed").join(format!("{NODE}.json"));
    std::fs::create_dir_all(removal.parent().unwrap()).unwrap();
    std::fs::write(&removal, "{}").unwrap();
    assert!(!play.ragon(command, &[]).ok && play.pinned());
    std::fs::remove_file(&removal).unwrap();
    assert!(play.ragon(command, &[]).ok && !play.pinned());
    assert!(play.pair(&[("host_key", "AAAAtwo")]).ok);
    play.assert_paired("anna");
}

/// Tracker #1978: ssh gives no host key where it goes over a connection that is open already.
#[test]
fn pairing_works_while_the_person_has_a_shared_connection_open() {
    let play = Play::new();
    let said = play.pair(&[("shared", "yes")]);
    assert!(said.ok && play.pinned(), "{}", said.text);
    play.assert_paired("anna");
}

/// Tracker #1976: an empty shell variable in place of the node's name.
#[test]
fn an_empty_name_ends_no_pairing() {
    let play = Play::new();
    assert!(play.pair(&[]).ok);
    for empty in ["ragon node unpair ", "ragon node unpair  --local-only"] {
        let said = play.ragon(empty, &[]);
        assert!(!said.ok && said.text.contains("Name the node"), "{}", said.text);
        play.assert_paired("anna");
        assert!(play.pinned());
    }
}

/// Tracker #1949.
#[test]
fn a_name_of_two_nodes_ends_neither_and_an_id_always_works() {
    let play = Play::new();
    let known = play.record_path().with_file_name("known_hosts");
    let other = play.record_path().with_file_name(format!("{OTHER}.json"));
    assert!(play.pair(&[]).ok && play.pair(&[("node", OTHER)]).ok);
    let on_disk = || [play.record_path(), other.clone(), known.clone()].map(|path| std::fs::read(path).ok());
    let (before, asked) = (on_disk(), play.asked());
    for wanted in ["spark", "Spark", "11111111"] {
        for flag in ["", " --local-only"] {
            let said = play.ragon(&format!("ragon node unpair {wanted}{flag}"), &[]);
            assert!(!said.ok && said.text.contains(NODE) && said.text.contains(OTHER), "{}", said.text);
            assert!(on_disk() == before && play.asked() == asked, "{wanted}{flag}");
        }
    }
    assert!(play.ragon(&format!("ragon node unpair {OTHER}"), &[]).ok);
    assert!(!other.exists() && !play.key("anna", OTHER).exists());
    play.assert_paired("anna");
    assert!(play.pair(&[("node", OTHER)]).ok);
    assert!(play.ragon(&format!("ragon node unpair {NODE} --local-only"), &[]).ok);
    assert!(play.record().is_none() && other.exists());
    // A name that is one node's again is enough.
    assert!(play.ragon("ragon node unpair spark", &[]).ok);
    assert!(!other.exists());
}

/// Tracker #1949: a record that says less than it should, or nothing that can be read.
#[test]
fn an_id_ends_a_pairing_whose_record_is_damaged() {
    let play = Play::new();
    let local = format!("ragon node unpair {NODE} --local-only");
    assert!(play.pair(&[]).ok);
    let mut record = play.record().unwrap();
    record.as_object_mut().unwrap().remove("name");
    std::fs::write(play.record_path(), record.to_string()).unwrap();
    assert!(play.ragon(&format!("ragon node unpair {NODE}"), &[]).ok);
    assert!(play.record().is_none() && !play.pinned() && !play.has_key("anna"));

    assert!(play.pair(&[]).ok);
    std::fs::write(play.record_path(), "{").unwrap();
    let said = play.ragon(&format!("ragon node unpair {NODE}"), &[]);
    assert!(!said.ok && play.record_path().exists() && said.text.contains(&format!("`{local}`")), "{}", said.text);
    let said = play.ragon(&local, &[]);
    assert!(said.ok && said.text.contains("Nobody confirmed that the key is gone there"), "{}", said.text);
    assert!(!play.record_path().exists() && !play.pinned());
}

/// Tracker #1950: two accounts have the key and one gives it back.
#[test]
fn an_account_whose_key_is_gone_is_offered_for_no_work() {
    let play = Play::new();
    let berta = "ragon node pair berta@there 2200";
    assert!(play.pair(&[]).ok && play.ragon(berta, &[]).ok);
    // The other account's key is gone: the one of the record is still in use.
    assert!(!play.ragon("ragon node unpair spark", &[("keeps", "berta")]).ok);
    assert!(!play.has_key("anna"));
    play.assert_paired("berta");

    assert!(play.pair(&[]).ok && play.ragon(berta, &[]).ok);
    let said = play.ragon("ragon node unpair spark", &[("keeps", "anna")]);
    assert!(!said.ok && play.has_key("anna") && !play.has_key("berta"));
    assert!(play.record().unwrap()["other_accounts"]["anna"].is_string());
    play.assert_not_offered();
    // Going on asks only the account that is left.
    let asked = play.asked().len();
    assert!(play.ragon("ragon node unpair spark", &[]).ok);
    assert_eq!(play.asked()[asked..], ["anna unpair"]);
    assert!(play.record().is_none() && !play.pinned() && !play.has_key("anna"));
}

/// Tracker #1950: the account that gave its key back is paired again, and that can end in every way too.
#[test]
fn an_account_whose_key_is_gone_is_offered_again_only_once_it_answers() {
    let play = Play::new();
    let (anna, berta) = ("ragon node pair anna@there 2200", "ragon node pair berta@there 2200");
    let one_gone = || {
        assert!(play.ragon(anna, &[]).ok && play.ragon(berta, &[]).ok);
        assert!(!play.ragon("ragon node unpair spark", &[("keeps", "anna")]).ok);
        play.assert_not_offered();
    };
    one_gone();
    for (ends, has_key) in [
        (&[("authorize", "no")][..], false),
        (&[("info", "lost")], false),
        (&[("info", "lost"), ("unpair", "lost")], true),
        (&[("info", "killed")], true),
        (&[("authorize", "ctrl-c")], true),
    ] {
        let said = play.ragon(berta, ends);
        assert!(!said.ok);
        play.assert_not_offered();
        assert_eq!(play.has_key("berta"), has_key, "{ends:?}");
        assert_eq!(said.text.contains("has given the key back."), ends == [("info", "lost")], "{ends:?}: {}", said.text);
        assert!(!said.text.contains("pairing removed") && !said.text.contains("earlier pairing"), "{ends:?}: {}", said.text);
        assert!(play.record().unwrap()["other_accounts"]["anna"].is_string(), "{ends:?}");
    }
    assert!(play.ragon(berta, &[]).ok);
    play.assert_paired("berta");
    assert!(play.record().unwrap()["other_accounts"]["anna"].is_string());
    assert!(play.ragon("ragon node unpair spark", &[]).ok);
    assert!(play.record().is_none() && !play.has_key("anna") && !play.has_key("berta"));

    // The account that is left fails: nobody has the key then, or it is still named.
    one_gone();
    let said = play.ragon(anna, &[("info", "lost"), ("unpair", "lost")]);
    assert!(said.text.contains("The account anna on spark may still have this machine's key"), "{}", said.text);
    play.assert_not_offered();
    assert!(!play.ragon(anna, &[("info", "lost")]).ok);
    assert!(play.record().is_none() && !play.pinned() && !play.has_key("anna"));

    one_gone();
    assert!(play.ragon(anna, &[]).ok);
    play.assert_paired("anna");
    assert!(play.record().unwrap()["other_accounts"].is_null());
}
