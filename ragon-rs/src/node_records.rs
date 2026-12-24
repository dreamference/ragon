//! The records of the nodes that this machine has paired, as `NodePairing` and `KeyAccounts`
//! (dreamference/node/) keep them: `~/.config/dreamference/nodes/<id>.json`. Either program may read
//! what the other wrote.
//!
//! A record is there from before the key is sent until the node has given the key back. Until the node
//! has answered through the key it says `"unconfirmed": true`: the node may have the key, and nothing
//! but another pairing or the end of this one may use it ([`is_paired`]).

use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

pub(crate) type Entry = Map<String, Value>;

const UNCONFIRMED: &str = "unconfirmed";
/// Random; it tells two pairings of one node apart. An earlier release wrote none.
const MEMBERSHIP: &str = "membership";
const PAIRING_REQUEST: &str = "pairing_request";
/// The node's other accounts that may have this machine's key, each with the attempt that sent it.
const OTHER_ACCOUNTS: &str = "other_accounts";
/// The record's own account gave the key back; the record stays for the others.
const ENDED: [&str; 2] = ["unpair_confirmed", "wipe_confirmed"];
const WIPE_TOKEN: &str = "wipe_token";

/// Whether the node of this record has answered through its key: only then it is a paired node.
pub(crate) fn is_paired(record: &Value) -> bool {
    record[UNCONFIRMED] != true
}

pub(crate) fn text<'a>(entry: &'a Entry, key: &str) -> &'a str {
    entry.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn is_true(entry: &Entry, key: &str) -> bool {
    entry.get(key).is_some_and(|value| value == true)
}

/// Whether two records are of one pairing. Two without a membership are.
pub(crate) fn same_pairing(one: &Entry, other: &Entry) -> bool {
    [MEMBERSHIP, PAIRING_REQUEST].iter().all(|key| one.get(*key) == other.get(*key))
}

fn others(entry: &Entry) -> Entry {
    entry.get(OTHER_ACCOUNTS).and_then(Value::as_object).cloned().unwrap_or_default()
}

/// Whether another account's record names this one as an account that may have the key.
pub(crate) fn names_other(entry: &Entry, user: &str) -> bool {
    others(entry).contains_key(user)
}

fn with_others(entry: &mut Entry, others: Entry) {
    entry.remove(OTHER_ACCOUNTS);
    if !others.is_empty() {
        entry.insert(OTHER_ACCOUNTS.into(), others.into());
    }
}

/// Each account that may have the key, the record's own first. The record stays for them.
pub(crate) fn may_have(entry: &Entry) -> Vec<String> {
    let own = Some(text(entry, "user")).filter(|user| !user.is_empty() && !ENDED.iter().any(|key| is_true(entry, key)));
    let others = others(entry);
    own.map(String::from).into_iter().chain(others.keys().filter(|user| Some(user.as_str()) != own).cloned()).collect()
}

/// The key is about to be sent to the attempt's account.
fn sent(entry: &mut Entry, attempt: &Entry) {
    let user = text(attempt, "user");
    if may_have(entry).iter().any(|one| one == user) {
        return;
    }
    if text(entry, "user") == user {
        ENDED.iter().for_each(|key| _ = entry.remove(*key));
        return;
    }
    let mut noted = others(entry);
    noted.insert(user.into(), text(attempt, MEMBERSHIP).into());
    with_others(entry, noted);
}

/// The attempt certainly left no key; one that an attempt before it left may still be there.
fn not_taken(entry: &mut Entry, attempt: &Entry, before: Option<&Entry>) {
    let (user, mut noted) = (text(attempt, "user"), others(entry));
    if let Some(sender) = noted.get(user) {
        if sender == text(attempt, MEMBERSHIP) {
            noted.remove(user);
        }
        with_others(entry, noted);
    } else if text(entry, "user") != user {
    } else if same_pairing(entry, attempt) {
        entry.insert(ENDED[0].into(), true.into());
    } else if let Some(before) = before.filter(|before| same_pairing(entry, before)) {
        for key in ENDED {
            if let Some(value) = before.get(key) {
                entry.insert(key.into(), value.clone());
            }
        }
    }
}

/// The node said that the attempt's account does not have the key any more.
fn taken_back(entry: &mut Entry, attempt: &Entry) {
    let (user, mut noted) = (text(attempt, "user"), others(entry));
    if noted.remove(user).is_some() {
        with_others(entry, noted);
    } else if text(entry, "user") == user && same_pairing(entry, attempt) && entry.get(WIPE_TOKEN) == attempt.get(WIPE_TOKEN) {
        entry.insert(ENDED[0].into(), true.into());
    }
}

/// The folder of the records.
pub(crate) struct Records {
    dir: PathBuf,
}

impl Records {
    pub fn new(home: &Path) -> Records {
        Records { dir: crate::node_pairing::nodes_dir(home) }
    }

    pub fn known_hosts(&self) -> PathBuf {
        self.dir.join("known_hosts")
    }

    fn path(&self, node: &str) -> Result<PathBuf> {
        if !crate::node_pairing::is_node_id(node) {
            return Err(Error::new(ErrorKind::InvalidInput, format!("{node:?} is not a node id")));
        }
        Ok(self.dir.join(format!("{node}.json")))
    }

    /// The node's record; None without one that can be read as a record.
    pub fn stored(&self, node: &str) -> Result<Option<Entry>> {
        match std::fs::read(self.path(node)?) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Every record, by name, also those of nodes that only may have the key: to end or repeat them.
    pub fn on_record(&self) -> Vec<Entry> {
        let mut found: Vec<Entry> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "json"))
            .filter_map(|path| serde_json::from_slice(&std::fs::read(path).ok()?).ok())
            .collect();
        found.sort_by(|one, other| text(one, "name").cmp(text(other, "name")));
        found
    }

    fn save(&self, record: &Entry) -> Result<()> {
        let text = serde_json::to_string_pretty(record)?;
        crate::node_pairing::write_private(&self.path(text_of_node(record))?, &format!("{text}\n"))
    }

    pub fn remove(&self, node: &str) -> Result<()> {
        match std::fs::remove_file(self.path(node)?) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Held from before the key is sent until the pairing is saved or ended, and while one is removed
    /// (`NodePairing.member_lock`). `waits` is called when another one holds it.
    pub fn lock(&self, node: &str, waits: impl FnOnce()) -> Result<File> {
        let path = self.path(node)?.with_file_name(format!(".{node}.member.lock"));
        let lock = open_lock(&path)?;
        let mut waits = Some(waits);
        while lock.try_lock().is_err() {
            if let Some(waits) = waits.take() {
                waits();
            }
            if crate::node_pair_ends::broken_off() {
                return Err(Error::new(ErrorKind::Interrupted, "broken off"));
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        Ok(lock)
    }

    /// Has the attempt on record before its key is sent. The record of an earlier pairing stays, and
    /// takes a note of the attempt's account.
    pub fn publish_provisional(&self, attempt: &mut Entry) -> Result<()> {
        attempt.insert(UNCONFIRMED.into(), true.into());
        attempt.insert(MEMBERSHIP.into(), format!("{:032x}", rand::random::<u128>()).into());
        match self.stored(text_of_node(attempt))? {
            None => self.save(attempt),
            Some(_) => {
                let attempt = &*attempt;
                self.note(attempt, |entry| sent(entry, attempt))
            }
        }
    }

    /// Saves a pairing whose node answered through the key. It takes over each other account of the
    /// node that may still have the key.
    pub fn publish(&self, attempt: &Entry) -> Result<()> {
        let mut record = attempt.clone();
        record.remove(UNCONFIRMED);
        if let Some(kept) = self.stored(text_of_node(attempt))? {
            let mut noted = others(&kept);
            for user in may_have(&kept) {
                noted.entry(user).or_insert_with(|| text(&kept, MEMBERSHIP).into());
            }
            noted.remove(text(attempt, "user"));
            with_others(&mut record, noted);
        }
        self.save(&record)
    }

    pub fn note_not_taken(&self, attempt: &Entry, before: Option<&Entry>) -> Result<()> {
        self.note(attempt, |entry| not_taken(entry, attempt, before))
    }

    pub fn note_taken_back(&self, attempt: &Entry) -> Result<()> {
        self.note(attempt, |entry| taken_back(entry, attempt))
    }

    fn note(&self, attempt: &Entry, event: impl FnOnce(&mut Entry)) -> Result<()> {
        let Some(before) = self.stored(text_of_node(attempt))? else { return Ok(()) };
        let mut now = before.clone();
        event(&mut now);
        if now == before { Ok(()) } else { self.save(&now) }
    }

    /// Ends a pairing: its record and the node's host key go.
    pub fn drop_pairing(&self, node: &str) -> Result<()> {
        let lock = open_lock(&self.dir.join("known_hosts.lock"))?;
        lock.lock()?;
        match std::fs::read_to_string(self.known_hosts()) {
            Ok(known) => {
                let rest = crate::node_pairing::without_alias(&known, &crate::node_pairing::host_alias(node));
                if rest.lines().ne(known.lines()) {
                    crate::node_pairing::write_private(&self.known_hosts(), &rest)?;
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        self.remove(node)
    }
}

fn text_of_node(entry: &Entry) -> &str {
    text(entry, "node")
}

fn open_lock(path: &Path) -> Result<File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Windows locks no file that is open only for appending.
    File::options().read(true).write(true).create(true).truncate(false).open(path)
}
