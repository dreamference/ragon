//! What may come off, and what must stay, against a system of real folders with an access list each
//! (tracker #1256).
#![cfg(unix)]

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use ragon_deny_read::Crew;
use ragon_deny_read::Denial;
use ragon_deny_read::Kind;
use ragon_deny_read::Lease;
use ragon_deny_read::Os;
use ragon_deny_read::sync_with;

const SID: &str = "S-1-5-21-1-2-3-1000";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Entry {
    Ours,
    /// Complete, by an administrator or an earlier version.
    Theirs,
    /// By somebody else, and not for what is in the folder.
    Partly,
    AllowFirst,
}

#[derive(Default)]
struct System {
    lists: RefCell<BTreeMap<String, Vec<Entry>>>,
    uptime: Cell<u64>,
    open_to_the_sandbox: Cell<bool>,
    add_fails: Cell<bool>,
    add_does_nothing: Cell<bool>,
    remove_fails: Cell<bool>,
    /// Folders with an entry of their own that keeps the sandbox out.
    protected: RefCell<BTreeSet<String>>,
    /// Records that the sandbox may write all the same, or owns.
    in_its_hands: RefCell<BTreeSet<String>>,
    protect_fails: Cell<bool>,
    /// The sandbox may write the ledger, however its folder is.
    ledger_in_its_hands: Cell<bool>,
    /// The same for the lease that says that everything is in doubt.
    doubt_in_its_hands: Cell<bool>,
    /// How many more looks at the records and changes to them the setup lives for.
    lives_for: Cell<Option<usize>>,
}

impl System {
    /// Before each step on the records, and after the one that changes them.
    fn step(&self) {
        if let Some(left) = self.lives_for.get() {
            assert!(left > 0, "the setup dies here");
            self.lives_for.set(Some(left - 1));
        }
    }

    fn list(&self, path: &Path) -> Vec<Entry> {
        let identity = self.identity(&self.open(path).unwrap()).unwrap();
        self.lists.borrow().get(&identity).cloned().unwrap_or_default()
    }

    fn put(&self, path: &Path, entries: &[Entry]) {
        let identity = self.identity(&self.open(path).unwrap()).unwrap();
        self.lists.borrow_mut().insert(identity, entries.to_vec());
    }

    fn hand_over(&self, record: &Path) {
        let identity = self.identity(&self.open(record).unwrap()).unwrap();
        self.in_its_hands.borrow_mut().insert(identity);
    }
}

impl Os for System {
    type Object = PathBuf;

    fn open(&self, path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }

    fn identity(&self, object: &PathBuf) -> io::Result<String> {
        object.metadata().map(|data| format!("{}:{}", data.dev(), data.ino()))
    }

    fn denial(&self, object: &PathBuf) -> io::Result<Denial> {
        let list = self.list(object);
        let counting = || list.iter().take_while(|entry| **entry != Entry::AllowFirst);
        Ok(Denial {
            complete: counting().any(|entry| matches!(entry, Entry::Ours | Entry::Theirs)),
            by_others: counting().any(|entry| *entry == Entry::Theirs),
            ours: list.iter().filter(|entry| **entry == Entry::Ours).count(),
        })
    }

    fn add(&self, object: &PathBuf) -> io::Result<()> {
        if self.add_fails.get() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if !self.add_does_nothing.get() {
            let mut list = self.list(object);
            list.insert(0, Entry::Ours);
            self.put(object, &list);
        }
        Ok(())
    }

    fn remove(&self, object: &PathBuf) -> io::Result<()> {
        if self.remove_fails.get() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut list = self.list(object);
        let at = list.iter().position(|entry| *entry == Entry::Ours).expect("no entry of ours");
        list.remove(at);
        self.put(object, &list);
        Ok(())
    }

    fn open_record(&self, path: &Path, kind: Kind, inside: Option<&PathBuf>) -> io::Result<PathBuf> {
        self.step();
        let there = std::fs::symlink_metadata(path)?;
        if !(if kind == Kind::Folder { there.is_dir() } else { there.is_file() }) {
            return Err(io::Error::other(format!("not a real {kind:?}")));
        }
        let object = self.open(path)?;
        if inside.is_some_and(|folder| object.parent() != Some(folder)) {
            return Err(io::Error::other("elsewhere"));
        }
        Ok(object)
    }

    fn names(&self, folder: &PathBuf) -> io::Result<Vec<OsString>> {
        std::fs::read_dir(folder)?.map(|file| file.map(|file| file.file_name())).collect()
    }

    fn guarded(&self, record: &PathBuf) -> io::Result<bool> {
        self.step();
        if record.ends_with(".sandbox-secrets/deny-read.json") {
            return Ok(!self.ledger_in_its_hands.get());
        }
        assert!(record.ends_with(".sandbox-secrets"));
        Ok(!self.open_to_the_sandbox.get())
    }

    fn protected(&self, record: &PathBuf) -> io::Result<bool> {
        self.step();
        if record.ends_with("earlier-version") && self.doubt_in_its_hands.get() {
            return Ok(false);
        }
        let identity = self.identity(record)?;
        // A file has what its folder hands down.
        let entry = if record.is_dir() { identity.clone() } else { self.identity(&record.parent().unwrap().into())? };
        Ok(self.protected.borrow().contains(&entry) && !self.in_its_hands.borrow().contains(&identity))
    }

    fn protect(&self, folder: &PathBuf) -> io::Result<()> {
        self.step();
        if self.protect_fails.get() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        assert!(folder.ends_with("deny-read-leases"));
        self.protected.borrow_mut().insert(self.identity(folder)?);
        self.step();
        Ok(())
    }

    fn uptime(&self) -> u64 {
        self.uptime.get()
    }
}

/// The processes of a command, which a test ends.
#[derive(Clone, Default)]
struct Processes(Arc<AtomicBool>);

impl Crew for Processes {
    fn gone(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

impl Processes {
    fn end(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct Place {
    root: tempfile::TempDir,
    system: System,
    notes: RefCell<Vec<String>>,
}

impl Place {
    fn new() -> Self {
        let place = Self { root: tempfile::tempdir().unwrap(), system: System::default(), notes: RefCell::default() };
        place.system.uptime.set(60_000);
        place
    }

    fn home(&self) -> PathBuf {
        self.root.path().join("home")
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.root.path().canonicalize().unwrap().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn sync_in(&self, home: &Path, paths: &[&Path]) -> io::Result<Vec<PathBuf>> {
        let paths: Vec<PathBuf> = paths.iter().map(|path| path.to_path_buf()).collect();
        sync_with(&self.system, home, SID, &paths, &|note| self.notes.borrow_mut().push(note.to_string()))
    }

    fn sync(&self, paths: &[&Path]) {
        self.sync_in(&self.home(), paths).unwrap();
    }

    /// A command with these denials, before its setup.
    fn command(&self, paths: &[&Path]) -> Lease {
        let paths: Vec<PathBuf> = paths.iter().map(|path| path.to_path_buf()).collect();
        Lease::begin_at(&self.home(), &paths, self.system.uptime()).unwrap().unwrap()
    }

    fn ledger(&self) -> PathBuf {
        self.home().join(".sandbox-secrets").join("deny-read.json")
    }

    fn leases(&self) -> PathBuf {
        self.home().join(".sandbox-secrets").join("deny-read-leases")
    }

    fn noted(&self, part: &str) -> usize {
        self.notes.borrow().iter().filter(|note| note.contains(part)).count()
    }
}

/// An owner that died: its lease stays, and nobody holds it.
fn die(place: &Place, lease: Lease) {
    let leases = place.leases();
    let kept: Vec<_> = std::fs::read_dir(&leases).unwrap().map(|file| file.unwrap().path()).collect();
    let texts: Vec<_> = kept.iter().map(|path| std::fs::read(path).unwrap()).collect();
    std::mem::forget(lease);
    // The forgotten file stays locked in this process, so the same text goes into a new file.
    for (path, text) in kept.iter().zip(texts) {
        std::fs::remove_file(path).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

#[test]
fn a_denial_comes_off_when_the_profile_no_longer_has_it() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.sync(&[&secret]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), []);
    // And goes on again when it is asked for again.
    place.sync(&[&secret]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
}

#[test]
fn only_the_denials_no_longer_asked_for_come_off() {
    let place = Place::new();
    let (keep, drop) = (place.folder("keep"), place.folder("drop"));
    place.sync(&[&keep, &drop]);
    place.sync(&[&keep]);
    assert_eq!(place.system.list(&keep), [Entry::Ours]);
    assert_eq!(place.system.list(&drop), []);
}

#[test]
fn a_denial_stays_while_a_command_that_relies_on_it_starts_or_runs() {
    let place = Place::new();
    let secret = place.folder("secret");
    let lease = place.command(&[&secret]);
    place.sync(&[&secret]);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours], "it was only starting");
    let processes = Processes::default();
    lease.runs(Box::new(processes.clone())).unwrap();
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours], "it runs");
    // The one who started it is done with it, but a process it left behind is not.
    drop(lease);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours], "it left a process behind");
    processes.end();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !place.system.list(&secret).is_empty() {
        assert!(std::time::Instant::now() < end, "the denial stayed");
        std::thread::sleep(std::time::Duration::from_millis(50));
        place.sync(&[]);
    }
}

#[test]
fn a_command_that_ended_holds_nothing_when_its_result_is_told() {
    let place = Place::new();
    let secret = place.folder("secret");
    let lease = place.command(&[&secret]);
    place.sync(&[&secret]);
    let processes = Processes::default();
    lease.runs(Box::new(processes.clone())).unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        processes.end();
    });
    drop(lease);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), []);
}

#[test]
fn a_command_tried_twice_holds_until_both_tries_are_gone() {
    let place = Place::new();
    let secret = place.folder("secret");
    let lease = place.command(&[&secret]);
    place.sync(&[&secret]);
    let (first, second) = (Processes::default(), Processes::default());
    lease.runs(Box::new(first.clone())).unwrap();
    lease.runs(Box::new(second.clone())).unwrap();
    second.end();
    drop(lease);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    first.end();
}

#[test]
fn a_command_that_never_ran_holds_nothing() {
    let place = Place::new();
    let secret = place.folder("secret");
    let lease = place.command(&[&secret]);
    place.sync(&[&secret]);
    die(&place, lease);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), []);
}

#[test]
fn a_denial_stays_after_a_crash_until_the_machine_has_restarted() {
    let place = Place::new();
    let secret = place.folder("secret");
    let lease = place.command(&[&secret]);
    place.sync(&[&secret]);
    lease.runs(Box::new(Processes::default())).unwrap();
    die(&place, lease);
    for uptime in [60_000, 70_000, 900_000] {
        place.system.uptime.set(uptime);
        place.sync(&[]);
        assert_eq!(place.system.list(&secret), [Entry::Ours], "at {uptime}");
    }
    // Longer than when the command started, and yet less than it was last seen to be.
    place.system.uptime.set(800_000);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), []);
}

#[test]
fn a_command_that_relies_on_other_paths_holds_nothing_else() {
    let place = Place::new();
    let (secret, other) = (place.folder("secret"), place.folder("other"));
    place.sync(&[&secret, &other]);
    let lease = place.command(&[&other]);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), []);
    assert_eq!(place.system.list(&other), [Entry::Ours]);
    drop(lease);
}

#[test]
fn a_command_that_named_the_folder_by_a_link_relies_on_it_too() {
    let place = Place::new();
    let secret = place.folder("secret");
    let link = place.root.path().join("link");
    std::os::unix::fs::symlink(&secret, &link).unwrap();
    let lease = place.command(&[&link]);
    place.sync(&[&link]);
    // The link leads elsewhere now, and the command still runs.
    std::fs::remove_file(&link).unwrap();
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    drop(lease);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), []);
}

#[test]
fn a_lease_that_cannot_be_read_holds_everything() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.sync(&[&secret]);
    let leases = place.leases();
    std::fs::create_dir_all(&leases).unwrap();
    std::fs::write(leases.join("1-0"), "1{").unwrap();
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
}

#[test]
fn nothing_comes_off_when_the_sandbox_could_write_the_records() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.sync(&[&secret]);
    place.system.open_to_the_sandbox.set(true);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    assert_eq!(place.noted("the sandbox may write"), 1);
}

/// The folder of the leases, moved aside. Not deleted: a new folder could get its number.
fn without_leases(place: &Place) -> PathBuf {
    let aside = place.root.path().join("leases aside");
    std::fs::rename(place.leases(), &aside).unwrap();
    aside
}

#[test]
fn the_folder_of_the_leases_gets_an_entry_of_its_own_before_a_denial_is_added() {
    for begun in [false, true] {
        let place = Place::new();
        let secret = place.folder("secret");
        // The command makes the folder, before a setup could protect it.
        let lease = begun.then(|| place.command(&[&secret]));
        place.system.add_fails.set(true);
        place.sync_in(&place.home(), &[&secret]).unwrap_err();
        assert!(place.leases().is_dir(), "begun: {begun}");
        assert!(place.system.protected(&place.leases().canonicalize().unwrap()).unwrap(), "begun: {begun}");
        // No denial was there that somebody could have relied on: nothing waits for a restart.
        place.system.add_fails.set(false);
        place.sync(&[&secret]);
        drop(lease);
        place.sync(&[]);
        assert_eq!(place.system.list(&secret), [], "begun: {begun}");
    }
}

#[test]
fn nothing_comes_off_when_the_sandbox_could_write_the_leases() {
    let place = Place::new();
    let secret = place.folder("secret");
    let lease = place.command(&[&secret]);
    place.sync(&[&secret]);
    drop(lease);
    place.system.hand_over(&place.leases());
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    assert_eq!(place.noted("the sandbox may write in"), 1);
    assert_eq!(place.noted("deny-read-leases"), 1);
}

#[test]
fn nothing_comes_off_when_the_leases_cannot_be_protected() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.system.protect_fails.set(true);
    place.sync(&[&secret]);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    // What was in it until it is protected is in doubt until a restart.
    place.system.protect_fails.set(false);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    place.system.uptime.set(1_000);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), []);
}

#[test]
fn nothing_comes_off_when_the_leases_are_not_a_folder_in_the_records() {
    for link in [true, false] {
        let place = Place::new();
        let secret = place.folder("secret");
        let lease = place.command(&[&secret]);
        place.sync(&[&secret]);
        let aside = without_leases(&place);
        if link {
            // The same folder, with its entry, and yet not the one in the records.
            std::os::unix::fs::symlink(&aside, place.leases()).unwrap();
        } else {
            std::fs::write(place.leases(), "").unwrap();
        }
        drop(lease);
        let before = std::fs::read_dir(&aside).unwrap().count();
        place.sync(&[]);
        assert_eq!(place.system.list(&secret), [Entry::Ours], "link: {link}");
        assert_eq!(place.noted("who relies on them cannot be told"), 1, "link: {link}");
        assert_eq!(std::fs::read_dir(&aside).unwrap().count(), before, "link: {link}");
    }
}

#[test]
fn nothing_comes_off_when_the_records_are_a_link() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.sync(&[&secret]);
    let records = place.home().join(".sandbox-secrets");
    let aside = place.root.path().join("elsewhere").join(".sandbox-secrets");
    std::fs::create_dir(aside.parent().unwrap()).unwrap();
    std::fs::rename(&records, &aside).unwrap();
    std::os::unix::fs::symlink(&aside, &records).unwrap();
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
}

#[test]
fn nothing_comes_off_after_the_leases_were_lost_until_a_restart() {
    // The folder is gone, or a command has made it again.
    for made_again in [false, true] {
        let place = Place::new();
        let secret = place.folder("secret");
        let lease = place.command(&[&secret]);
        place.sync(&[&secret]);
        lease.runs(Box::new(Processes::default())).unwrap();
        std::mem::forget(lease);
        without_leases(&place);
        if made_again {
            drop(place.command(&[&place.folder("other")]));
        }
        for _ in 0..2 {
            place.sync(&[]);
            assert_eq!(place.system.list(&secret), [Entry::Ours], "made again: {made_again}");
        }
        place.system.uptime.set(1_000);
        place.sync(&[]);
        assert_eq!(place.system.list(&secret), [], "made again: {made_again}");
    }
}

#[test]
fn a_lease_the_sandbox_could_write_holds_everything_and_none_is_touched() {
    let place = Place::new();
    let secret = place.folder("secret");
    let lease = place.command(&[&secret]);
    place.sync(&[&secret]);
    drop(lease);
    // Each says that its command never ran; only what the sandbox cannot write is believed.
    let text = r#"0{"paths":[],"uptime":60000}"#;
    let names = ["1-0", "1-1", "1-2", "1-3.new"];
    for name in names {
        std::fs::write(place.leases().join(name), text).unwrap();
    }
    place.system.hand_over(&place.leases().join("1-1"));
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    assert_eq!(place.noted("1-1"), 1);
    for name in names {
        assert_eq!(std::fs::read_to_string(place.leases().join(name)).unwrap(), text, "{name}");
    }
}

#[test]
fn a_lease_that_is_not_a_file_of_the_folder_holds_everything() {
    let place = Place::new();
    let secret = place.folder("secret");
    let lease = place.command(&[&secret]);
    place.sync(&[&secret]);
    drop(lease);
    let elsewhere = place.root.path().join("elsewhere");
    std::fs::write(&elsewhere, r#"0{"paths":[],"uptime":60000}"#).unwrap();
    std::os::unix::fs::symlink(&elsewhere, place.leases().join("1-0")).unwrap();
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    std::fs::remove_file(place.leases().join("1-0")).unwrap();
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), []);
}

#[test]
fn an_earlier_versions_list_waits_until_its_doubt_can_be_written_down() {
    let place = Place::new();
    let secret = place.folder("secret");
    let lease = place.command(&[&secret]);
    place.sync(&[&secret]);
    drop(lease);
    let aside = without_leases(&place);
    std::os::unix::fs::symlink(&aside, place.leases()).unwrap();
    let list = earlier_version_ran(&place, &[&secret]);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    assert!(std::fs::read_to_string(&list).unwrap().contains(SID), "taken over without a doubt");
    // The folder is back, with its entry: the earlier version's command is still in doubt.
    std::fs::remove_file(place.leases()).unwrap();
    std::fs::rename(&aside, place.leases()).unwrap();
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    assert!(!std::fs::read_to_string(&list).unwrap().contains(SID));
    place.system.uptime.set(1_000);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), []);
}

/// A denial that a running command relies on, whose lease is lost: the folder of the leases is a new one
/// that the sandbox made, and could prepare names in.
fn leases_of_the_sandbox() -> (Place, PathBuf) {
    let place = Place::new();
    let secret = place.folder("secret");
    place.sync(&[&secret]);
    without_leases(&place);
    std::fs::create_dir(place.leases()).unwrap();
    (place, secret)
}

/// A file outside the records that a prepared name leads to.
fn victim(place: &Place) -> PathBuf {
    let victim = place.root.path().join("victim");
    std::fs::write(&victim, "not the sandbox's").unwrap();
    victim
}

fn untouched(victim: &Path) -> bool {
    std::fs::read_to_string(victim).unwrap() == "not the sandbox's"
}

const DOUBT: [&str; 2] = ["earlier-version", "earlier-version.new"];

#[test]
fn the_doubt_is_never_written_through_a_name_the_sandbox_prepared() {
    for name in DOUBT {
        for hard in [false, true] {
            let (place, secret) = leases_of_the_sandbox();
            let victim = victim(&place);
            let prepared = place.leases().join(name);
            if hard {
                std::fs::hard_link(&victim, &prepared).unwrap();
            } else {
                std::os::unix::fs::symlink(&victim, &prepared).unwrap();
            }
            place.sync(&[]);
            assert!(untouched(&victim), "{name}, hard: {hard}");
            assert_eq!(place.system.list(&secret), [Entry::Ours], "{name}, hard: {hard}");
            // The doubt is there all the same, and ends with a restart.
            place.sync(&[]);
            assert_eq!(place.system.list(&secret), [Entry::Ours], "{name}, hard: {hard}");
            place.system.uptime.set(1_000);
            place.sync(&[]);
            assert_eq!(place.system.list(&secret), [], "{name}, hard: {hard}");
            assert!(untouched(&victim), "{name}, hard: {hard}");
        }
    }
}

#[test]
fn the_doubt_is_a_new_file_and_not_one_the_sandbox_prepared() {
    for name in DOUBT {
        let (place, secret) = leases_of_the_sandbox();
        let prepared = place.leases().join(name);
        // It says that its command never ran, and the sandbox still has it open.
        let text = r#"0{"paths":[],"uptime":60000}"#;
        std::fs::write(&prepared, text).unwrap();
        let theirs = std::fs::File::open(&prepared).unwrap();
        place.sync(&[]);
        assert_eq!(std::io::read_to_string(&theirs).unwrap(), text, "{name}");
        assert_eq!(place.system.list(&secret), [Entry::Ours], "{name}");
        let doubt = std::fs::metadata(place.leases().join("earlier-version")).unwrap();
        assert_ne!(doubt.ino(), theirs.metadata().unwrap().ino(), "{name}");
        place.sync(&[]);
        assert_eq!(place.system.list(&secret), [Entry::Ours], "{name}");
    }
}

#[test]
fn a_doubt_that_cannot_be_written_keeps_the_denials_and_the_command_runs() {
    for name in DOUBT {
        let (place, secret) = leases_of_the_sandbox();
        let wanted = place.folder("wanted");
        let prepared = place.leases().join(name);
        std::fs::create_dir(&prepared).unwrap();
        std::fs::write(prepared.join("in it"), "").unwrap();
        let lease = r#"0{"paths":[],"uptime":60000}"#;
        std::fs::write(place.leases().join("1-0"), lease).unwrap();
        for _ in 0..2 {
            place.sync(&[&wanted]);
            assert_eq!(place.system.list(&secret), [Entry::Ours], "{name}");
            assert_eq!(place.system.list(&wanted), [Entry::Ours], "{name}");
            assert_eq!(std::fs::read_to_string(place.leases().join("1-0")).unwrap(), lease, "{name}");
        }
        assert_eq!(place.noted("who relies on them cannot be told"), 2, "{name}");
        // The folder has its entry by now. What it said before that is still in doubt.
        assert!(place.system.protected(&place.leases().canonicalize().unwrap()).unwrap(), "{name}");
        std::fs::remove_dir_all(&prepared).unwrap();
        place.sync(&[&wanted]);
        assert_eq!(place.system.list(&secret), [Entry::Ours], "{name}");
        place.system.uptime.set(1_000);
        place.sync(&[&wanted]);
        assert_eq!(place.system.list(&secret), [], "{name}");
    }
}

#[test]
fn an_earlier_versions_doubt_that_cannot_be_written_does_not_stop_the_command() {
    let place = Place::new();
    let (secret, wanted) = (place.folder("secret"), place.folder("wanted"));
    place.sync(&[&secret]);
    let prepared = place.leases().join("earlier-version.new");
    std::fs::create_dir(&prepared).unwrap();
    for text in [None, Some("not json")] {
        let list = earlier_version_ran(&place, &[&secret]);
        if let Some(text) = text {
            std::fs::write(&list, text).unwrap();
        }
        let before = std::fs::read(&list).unwrap();
        let ran = place.sync_in(&place.home(), &[&wanted]);
        assert!(ran.is_ok(), "{text:?}: {ran:?}");
        assert_eq!(place.system.list(&secret), [Entry::Ours], "{text:?}");
        assert_eq!(std::fs::read(&list).unwrap(), before, "{text:?}: taken over without a doubt");
    }
}

#[test]
fn nothing_is_written_among_the_leases_before_they_are_protected() {
    for owned in [false, true] {
        let (place, secret) = leases_of_the_sandbox();
        let victim = victim(&place);
        std::os::unix::fs::symlink(&victim, place.leases().join("earlier-version.new")).unwrap();
        if owned {
            // The entry goes on, and the sandbox could take it off again.
            place.system.hand_over(&place.leases());
        } else {
            place.system.protect_fails.set(true);
        }
        for _ in 0..2 {
            place.sync(&[]);
            assert_eq!(place.system.list(&secret), [Entry::Ours], "owned: {owned}");
            assert!(untouched(&victim), "owned: {owned}");
            let names = std::fs::read_dir(place.leases()).unwrap().map(|file| file.unwrap().file_name());
            assert_eq!(names.collect::<Vec<_>>(), ["earlier-version.new"], "owned: {owned}");
        }
        place.system.protect_fails.set(false);
        place.system.in_its_hands.borrow_mut().clear();
        place.sync(&[]);
        assert_eq!(place.system.list(&secret), [Entry::Ours], "owned: {owned}");
        assert!(untouched(&victim), "owned: {owned}");
        place.system.uptime.set(1_000);
        place.sync(&[]);
        assert_eq!(place.system.list(&secret), [], "owned: {owned}");
    }
}

#[test]
fn a_doubt_that_the_sandbox_could_take_out_again_protects_nothing() {
    for ledger in [false, true] {
        let (place, secret) = leases_of_the_sandbox();
        let wanted = place.folder("wanted");
        let in_its_hands = if ledger { &place.system.ledger_in_its_hands } else { &place.system.open_to_the_sandbox };
        in_its_hands.set(true);
        place.sync(&[&wanted]);
        assert_eq!(std::fs::read_dir(place.leases()).unwrap().count(), 0, "ledger: {ledger}");
        // Without its entry the folder still tells of the doubt.
        assert!(!place.system.protected(&place.leases().canonicalize().unwrap()).unwrap(), "ledger: {ledger}");
        assert_eq!(place.system.list(&secret), [Entry::Ours], "ledger: {ledger}");
        assert_eq!(place.system.list(&wanted), [Entry::Ours], "ledger: {ledger}");
        in_its_hands.set(false);
        place.sync(&[&wanted]);
        assert_eq!(place.system.list(&secret), [Entry::Ours], "ledger: {ledger}");
        place.system.uptime.set(1_000);
        place.sync(&[&wanted]);
        assert_eq!(place.system.list(&secret), [], "ledger: {ledger}");
    }
}

#[test]
fn a_doubt_counts_only_once_the_sandbox_cannot_write_it() {
    let (place, secret) = leases_of_the_sandbox();
    place.system.doubt_in_its_hands.set(true);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    // It takes it out again.
    std::fs::remove_file(place.leases().join("earlier-version")).unwrap();
    place.system.doubt_in_its_hands.set(false);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    place.system.uptime.set(1_000);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), []);
}

#[test]
fn the_doubt_outlives_a_setup_that_dies_at_any_step() {
    // A prepared link that is left would keep every denial by itself, and hide that the doubt is lost.
    for prepared in [false, true] {
        let mut steps = 0;
        while dies_after(steps, prepared) {
            steps += 1;
        }
        assert!(steps > 6, "it died at {steps} places only");
    }
}

/// Whether the setup died within so many steps. The doubt has to be there after it either way.
fn dies_after(steps: usize, prepared: bool) -> bool {
    let (place, secret) = leases_of_the_sandbox();
    let victim = victim(&place);
    if prepared {
        std::os::unix::fs::symlink(&victim, place.leases().join("earlier-version.new")).unwrap();
    }
    place.system.lives_for.set(Some(steps));
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| place.sync(&[]))).is_err();
    place.system.lives_for.set(None);
    assert!(untouched(&victim), "after {steps} steps");
    if !place.system.protected(&place.leases().canonicalize().unwrap()).unwrap() {
        // Until the folder has its entry, the sandbox can take away whatever is in it.
        for file in std::fs::read_dir(place.leases()).unwrap() {
            std::fs::remove_file(file.unwrap().path()).unwrap();
        }
    }
    for _ in 0..2 {
        place.sync(&[]);
        assert_eq!(place.system.list(&secret), [Entry::Ours], "after {steps} steps, prepared: {prepared}");
    }
    place.system.uptime.set(1_000);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [], "after {steps} steps, prepared: {prepared}");
    died
}

#[test]
fn the_ledger_and_codexs_list_are_not_written_through_a_prepared_name() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.sync(&[&secret]);
    let victim = victim(&place);
    std::os::unix::fs::symlink(&victim, place.ledger().with_extension("new")).unwrap();
    place.sync(&[&secret]);
    assert!(untouched(&victim), "the ledger");
    // The sandbox can write in the folder of Codex's list.
    let list = earlier_version_ran(&place, &[&secret]);
    let text = std::fs::read(&list).unwrap();
    let elsewhere = place.root.path().join("elsewhere.json");
    std::fs::write(&elsewhere, &text).unwrap();
    std::fs::remove_file(&list).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &list).unwrap();
    std::os::unix::fs::symlink(&victim, list.with_extension("new")).unwrap();
    place.sync(&[&secret]);
    assert_eq!(std::fs::read(&elsewhere).unwrap(), text, "the list");
    assert!(untouched(&victim), "the list");
    assert!(!std::fs::read_to_string(&list).unwrap().contains(SID));
}

#[test]
fn a_complete_denial_of_somebody_else_is_used_and_never_taken_off() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.system.put(&secret, &[Entry::Theirs]);
    place.sync(&[&secret]);
    assert_eq!(place.system.list(&secret), [Entry::Theirs]);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Theirs]);
}

#[test]
fn a_denial_that_is_not_complete_is_not_enough() {
    for before in [vec![Entry::Partly], vec![Entry::AllowFirst, Entry::Theirs]] {
        let place = Place::new();
        let secret = place.folder("secret");
        place.system.put(&secret, &before);
        place.sync(&[&secret]);
        assert_eq!(place.system.list(&secret), [&[Entry::Ours], &before[..]].concat());
        place.sync(&[]);
        assert_eq!(place.system.list(&secret), before);
    }
}

#[test]
fn the_command_does_not_start_without_its_denial() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.system.add_fails.set(true);
    let error = place.sync_in(&place.home(), &[&secret]).expect_err("it started").to_string();
    assert!(error.contains("deny reads of"), "{error}");
    place.system.add_fails.set(false);
    place.system.add_does_nothing.set(true);
    let error = place.sync_in(&place.home(), &[&secret]).expect_err("it started").to_string();
    assert!(error.contains("not in force"), "{error}");
}

#[test]
fn another_homes_denial_is_neither_relied_on_nor_taken_off() {
    let place = Place::new();
    let secret = place.folder("secret");
    let other = place.root.path().join("other home");
    place.sync_in(&other, &[&secret]).unwrap();
    place.sync(&[&secret]);
    assert_eq!(place.system.list(&secret), [Entry::Ours, Entry::Ours]);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    place.sync_in(&other, &[]).unwrap();
    assert_eq!(place.system.list(&secret), []);
}

/// The ledger as a stop between its writing and the change leaves it.
fn stopped_half_way(place: &Place) {
    let text = std::fs::read_to_string(place.ledger()).unwrap();
    std::fs::write(place.ledger(), text.replace("\"certain\": true", "\"certain\": false")).unwrap();
}

#[test]
fn a_denial_that_was_never_confirmed_is_not_taken_off() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.sync(&[&secret]);
    stopped_half_way(&place);
    place.sync(&[]);
    // It may be another home's. The user is told, once, and to look before doing anything.
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    assert_eq!(place.noted("Look at its entries first"), 1);
    assert_eq!(place.noted("/remove"), 0);
    place.sync(&[]);
    assert_eq!(place.noted("Look at its entries first"), 1);
}

#[test]
fn a_denial_that_was_never_confirmed_is_not_relied_on() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.sync(&[&secret]);
    stopped_half_way(&place);
    place.sync(&[&secret]);
    assert_eq!(place.system.list(&secret), [Entry::Ours, Entry::Ours]);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
}

#[test]
fn an_entry_that_never_came_to_be_is_forgotten() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.system.add_fails.set(true);
    place.sync_in(&place.home(), &[&secret]).unwrap_err();
    place.system.add_fails.set(false);
    place.sync(&[]);
    assert_eq!(place.noted("Look at"), 0);
    assert!(!std::fs::read_to_string(place.ledger()).unwrap().contains("secret"));
}

#[test]
fn a_removal_that_fails_is_tried_again() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.sync(&[&secret]);
    place.system.remove_fails.set(true);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    assert_eq!(place.noted("to be tried again"), 1);
    place.system.remove_fails.set(false);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), []);
}

#[test]
fn another_object_under_the_name_keeps_its_own_entries() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.sync(&[&secret]);
    let moved = secret.with_file_name("moved");
    std::fs::rename(&secret, &moved).unwrap();
    let new = place.folder("secret");
    place.system.put(&new, &[Entry::Ours]);
    place.sync(&[]);
    assert_eq!(place.system.list(&new), [Entry::Ours]);
    assert_eq!(place.system.list(&moved), [Entry::Ours]);
    assert_eq!(place.noted("no longer the object"), 1);
}

/// Codex's list, as a version before this one leaves it.
fn earlier_version_ran(place: &Place, paths: &[&Path]) -> PathBuf {
    let list = place.home().join(".sandbox").join("deny_read_acl_state.json");
    std::fs::create_dir_all(list.parent().unwrap()).unwrap();
    let text = serde_json::json!({ "principals": { SID: paths, "S-1-another": ["/kept"] } });
    std::fs::write(&list, text.to_string()).unwrap();
    list
}

#[test]
fn nothing_comes_off_after_an_earlier_version_ran_until_a_restart() {
    let place = Place::new();
    let (secret, theirs) = (place.folder("secret"), place.folder("theirs"));
    place.sync(&[&secret]);
    // It found Ragon's denial and relies on it, and has no lease.
    let list = earlier_version_ran(&place, &[&secret, &theirs]);
    place.system.put(&theirs, &[Entry::Theirs]);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    // Its own denial is named once and stays; what others keep in the list stays there.
    assert_eq!(place.noted("earlier version of Ragon"), 1);
    let left = std::fs::read_to_string(&list).unwrap();
    assert!(left.contains("/kept") && !left.contains(SID), "{left}");
    place.system.uptime.set(1_000);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), []);
    assert_eq!(place.system.list(&theirs), [Entry::Theirs]);
    assert_eq!(place.noted("earlier version of Ragon"), 1);
}

#[test]
fn records_that_cannot_be_read_take_nothing_off() {
    let place = Place::new();
    let secret = place.folder("secret");
    place.sync(&[&secret]);
    std::fs::write(place.ledger(), "not json").unwrap();
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
    assert_eq!(place.noted("cannot be read"), 1);
    let list = earlier_version_ran(&place, &[]);
    std::fs::write(&list, "not json").unwrap();
    place.sync(&[&secret]);
    place.sync(&[]);
    assert_eq!(place.system.list(&secret), [Entry::Ours, Entry::Ours]);
}

#[test]
fn a_folder_that_is_missing_is_made_and_denied() {
    let place = Place::new();
    let secret = place.root.path().join("not yet");
    place.sync(&[&secret]);
    assert_eq!(place.system.list(&secret), [Entry::Ours]);
}
