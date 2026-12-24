//! How a pairing ends, on the machine that sent its key (tracker #1813): the same rule as `NodePairing`
//! (`_end_unconfirmed`, `_end_unauthorized` and `forget` in dreamference/node/node_pairing.py). The node
//! installs the key before it says so, and any answer can be lost. So the record goes only once the
//! node has said that the key is gone; until then it names the node, to pair it again or to unpair it.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;

use crate::night_send::{Real, Record, Reply, SSH_FAILED};
use crate::node_pairing::is_node_id;
use crate::node_records::{Entry, Records, is_paired, may_have, names_other, own_ended, same_pairing, text};

/// How long a node may take to give the key back; a slower one keeps its record here.
const TAKE_BACK_TIMEOUT: Duration = Duration::from_secs(120);
/// What a node prints once it has dropped the key.
const UNPAIRED: &str = "unpaired";
/// What `node authorize` prints once the key is in place, on every system.
const AUTHORISED: &str = "Authorised for Ragon node operations";
/// How ssh begins its last word when no login came about, so that nothing was sent.
const NO_LOGIN: [&str; 3] = ["ssh: connect to host ", "ssh: could not resolve ", "host key verification failed"];
/// A shell reports a program that was given up with the first, and one that was killed from the second on.
const TIMED_OUT: i32 = 124;
const SIGNAL_EXIT: i32 = 128;

/// The person pressed Ctrl-C: nothing more is asked of the node, and it is said what stays.
static BROKEN_OFF: AtomicBool = AtomicBool::new(false);

pub(crate) fn broken_off() -> bool {
    BROKEN_OFF.load(Ordering::SeqCst)
}

/// Runs a pairing command. Ctrl-C ends the `ssh` that it waits for and not the command itself.
pub(crate) async fn run(command: impl FnOnce() -> i32 + Send + 'static) -> i32 {
    let mut work = tokio::task::spawn_blocking(command);
    loop {
        tokio::select! {
            code = &mut work => return code.unwrap_or(1),
            pressed = tokio::signal::ctrl_c() => match pressed {
                Ok(()) => BROKEN_OFF.store(true, Ordering::SeqCst),
                Err(_) => return work.await.unwrap_or(1),
            },
        }
    }
}

/// One attempt to pair, from before its key is sent.
pub(crate) struct Attempt<'a> {
    pub records: &'a Records,
    pub record: Entry,
    /// The record that was there before it.
    pub earlier: Option<Entry>,
    /// The command that makes this attempt again.
    pub again: String,
    /// Asks the node over the new key, where this attempt reached it.
    pub ask: &'a dyn Fn(&str, Duration) -> Reply,
}

impl Attempt<'_> {
    /// Ends an attempt whose `node authorize` did not report success.
    pub fn unauthorized(&self, answer: &Reply) -> std::io::Result<()> {
        if !not_taken(answer) {
            eprintln!("{} did not say whether it authorised the key.", self.name());
            return self.unconfirmed();
        }
        eprintln!("{} did not authorise the key.", self.name());
        self.records.note_not_taken(&self.record, self.earlier.as_ref())?;
        self.drop_unconfirmed("")
    }

    /// Ends an attempt whose key the node may have. A node that is only slow may be right and still has
    /// the key, so that is taken back first. An earlier pairing of the same account needs it.
    pub fn unconfirmed(&self) -> std::io::Result<()> {
        let stored = self.records.stored(self.node())?;
        let own = stored.as_ref().is_some_and(|stored| same_pairing(stored, &self.record));
        let noted = stored.as_ref().is_some_and(|stored| names_other(stored, text(&self.record, "user")));
        let (user, mut told, mut given_back) = (text(&self.record, "user"), "", false);
        if own || noted {
            if !broken_off() && confirmed(&(self.ask)("unpair", TAKE_BACK_TIMEOUT)) {
                self.records.note_taken_back(&self.record)?;
                given_back = true;
            } else if own {
                self.say_kept();
                return Ok(());
            } else {
                self.say_account_kept(user);
                told = user;
            }
        }
        self.drop_unconfirmed(told)?;
        if given_back {
            let removed = if self.records.has_file(self.node()) { "" } else { "; pairing removed" };
            eprintln!("{} has given the key back{removed}.", self.name());
        }
        Ok(())
    }

    fn say_account_kept(&self, user: &str) {
        eprintln!(
            "The account {user} on {} may still have this machine's key. `ragon node unpair {}` has it dropped there too.",
            self.name(),
            self.node()
        );
    }

    /// Says that the record stays, and what goes on from it.
    pub fn say_kept(&self) {
        let again = &self.again;
        eprintln!(
            "{} may still have this machine's key, so the pairing is kept as not confirmed. Pair it again with `{again}`, or end it with `ragon node unpair {}`.{}",
            self.name(),
            self.node(),
            only_here(self.node())
        );
    }

    /// The record goes once no account may have the key, whichever attempt it is of; else it is said what
    /// it stays for. `told` is an account of which that was said already.
    fn drop_unconfirmed(&self, told: &str) -> std::io::Result<()> {
        let kept = self.records.stored(self.node())?.unwrap_or_default();
        let left = may_have(&kept);
        if left.is_empty() {
            self.records.drop_pairing(self.node())?;
        } else if is_paired(&Value::Object(kept.clone())) {
            eprintln!("The earlier pairing with {} is kept.", text(&kept, "name"));
        } else if own_ended(&kept) {
            left.iter().filter(|user| *user != told).for_each(|user| self.say_account_kept(user));
        } else {
            // The record of an earlier attempt that nobody confirmed is no pairing to rely on.
            self.say_kept();
        }
        Ok(())
    }

    fn node(&self) -> &str {
        text(&self.record, "node")
    }

    fn name(&self) -> &str {
        text(&self.record, "name")
    }
}

/// The way out when a node cannot say that the key is gone: the person's own choice.
fn only_here(node: &str) -> String {
    format!(
        " If it will not answer again, end the pairing on this machine alone with `ragon node unpair {node} --local-only`. Do that only when \
         the key is gone from the authorized_keys of that account, or the machine was set up again without it."
    )
}

/// Whether a failed `node authorize` certainly left the node without the key: no login came about, or the
/// node ended the command by itself and did not say that the key is in place.
fn not_taken(answer: &Reply) -> bool {
    if answer.code == SSH_FAILED {
        return answer.stderr.trim().to_lowercase().lines().any(|line| {
            NO_LOGIN.iter().any(|start| line.starts_with(start)) || (line.contains(": permission denied (") && line.trim_end().ends_with(")."))
        });
    }
    answer.code > 0 && answer.code < SIGNAL_EXIT && answer.code != TIMED_OUT && !answer.stdout.contains(AUTHORISED)
}

/// Whether the node said that it dropped the key. Its last whole line counts also when the connection was
/// cut before the exit code came.
fn confirmed(answer: &Reply) -> bool {
    let whole = answer.stdout.rfind('\n').map_or("", |end| &answer.stdout[..end]);
    let said = whole.lines().map(str::trim).any(|line| line == UNPAIRED || line.starts_with("unpaired;"));
    answer.code == 0 || (answer.code == SSH_FAILED && said)
}

/// Whether the node's SSH server refused the pairing key, so that no request arrived. A key that ssh cannot
/// read here is another matter.
fn key_refused(answer: &Reply) -> bool {
    let said = answer.stderr.to_lowercase();
    answer.code == SSH_FAILED && said.lines().any(|line| line.contains(": permission denied (")) && !said.lines().any(|line| line.starts_with("load key "))
}

/// `ragon node unpair <name or id> [--local-only]`: has each account that may have the key drop it, then
/// forgets the node. It finds also a pairing that was never confirmed.
pub(crate) fn unpair(home: &Path, wanted: &str, local_only: bool) -> i32 {
    match try_unpair(&Records::new(home), home, wanted, local_only) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(error) => {
            eprintln!("The pairing could not be removed on this machine: {error}. Run the command again.");
            1
        }
    }
}

/// The record as one that a node can be found and asked by, also when it has lost its name.
fn known(entry: &Entry) -> Option<Record> {
    let mut entry = entry.clone();
    if text(&entry, "name").is_empty() {
        entry.insert("name".into(), text(&entry, "node").into());
    }
    Record::from_json(&Value::Object(entry))
}

fn try_unpair(records: &Records, home: &Path, typed: &str, local_only: bool) -> std::io::Result<bool> {
    let wanted = typed.trim().to_lowercase();
    if wanted.is_empty() {
        eprintln!("Name the node whose pairing ends, by its name or id: `ragon node unpair <node>`. Nothing was removed.");
        return Ok(false);
    }
    let mut found: Vec<Record> = records.on_record().iter().filter_map(known).filter(|record| record.named(&wanted)).collect();
    // An id is one node's, whatever the others are called.
    if found.iter().any(|record| record.node.to_lowercase() == wanted) {
        found.retain(|record| record.node.to_lowercase() == wanted);
    }
    let found = match found.as_slice() {
        [] => return unpair_without_record(records, typed.trim(), local_only),
        [one] => one,
        more => {
            eprintln!("{wanted} fits {} nodes, so nothing was removed. Name one by its id:", more.len());
            more.iter().for_each(|record| eprintln!("  {}: `ragon node unpair {}`", record.name, record.node));
            return Ok(false);
        }
    };
    let (node, name) = (found.node.as_str(), found.name.as_str());
    let _lock = records.lock(node, || eprintln!("Another pairing or removal of this node is going on. Waiting for it to end."))?;
    let Some(entry) = records.stored(node)? else {
        eprintln!("No paired node named {wanted}.");
        return Ok(false);
    };
    let accounts = may_have(&entry);
    if !local_only && !accounts.is_empty() {
        let host = Real::resolve(found).unwrap_or_else(|| name.to_string());
        let mut kept = false;
        for user in &accounts {
            if broken_off() {
                eprintln!("Broken off; the pairing with {name} is kept.");
                return Ok(false);
            }
            let port = known(&entry).map_or(found.ssh_port, |record| record.ssh_port);
            let answer = crate::node_pairing::ask(home, &format!("{user}@{host}"), node, port, "unpair", TAKE_BACK_TIMEOUT);
            if confirmed(&answer) {
                let mut attempt = entry.clone();
                attempt.insert("user".into(), user.as_str().into());
                records.note_taken_back(&attempt)?;
                continue;
            }
            kept = true;
            if key_refused(&answer) {
                eprintln!(
                    "The account {user} on {name} refuses this machine's pairing key. It may be unpaired already, by a request whose answer \
                     was lost, or the machine was set up again; this machine cannot check which."
                );
            } else {
                let said = answer.stderr.trim().lines().last().unwrap_or_default().chars().filter(|c| !c.is_control()).take(300).collect::<String>();
                eprintln!("The account {user} on {name} did not confirm that this machine's key is gone. {said}");
            }
        }
        if kept {
            eprintln!("The pairing is kept.{}", only_here(node));
            return Ok(false);
        }
    }
    records.drop_pairing(node)?;
    if local_only && !accounts.is_empty() {
        println!("The pairing with {name} is ended on this machine alone. Nobody confirmed that the key is gone there.");
    } else {
        println!("{name} is no longer paired.");
    }
    Ok(true)
}

/// Ends what is left of a pairing that no record tells of: the node's host key, which would refuse the
/// machine once it has another one, or a file that cannot be read.
fn unpair_without_record(records: &Records, node: &str, local_only: bool) -> std::io::Result<bool> {
    if !is_node_id(node) || !(records.has_file(node) || records.is_pinned(node)?) {
        eprintln!("No paired node named {node}.");
        return Ok(false);
    }
    let _lock = records.lock(node, || eprintln!("Another pairing or removal of this node is going on. Waiting for it to end."))?;
    let file = records.has_file(node);
    if file && !local_only {
        eprintln!("The record of {node} cannot be read, so no account there can be asked to drop this machine's key.{}", only_here(node));
        return Ok(false);
    }
    if !file && records.removal_goes_on(node) {
        eprintln!("The removal of {node} is not finished and needs its host key. `ragon-admin node remove {node}` goes on with it.");
        return Ok(false);
    }
    records.drop_pairing(node)?;
    if file {
        println!("The pairing with {node} is ended on this machine alone. Nobody confirmed that the key is gone there.");
    } else {
        println!("The host key that was saved for {node} is removed. No pairing with it was on record here.");
    }
    Ok(true)
}
