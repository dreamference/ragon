//! The rules of the ledger against a system made of real folders with an access list each.
#![cfg(unix)]

use ragon_deny_read::Denied;
use ragon_deny_read::Os;
use ragon_deny_read::Process;
use ragon_deny_read::hold;
use ragon_deny_read::sync_with;
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::path::PathBuf;

const SID: &str = "S-1-5-21-1-2-3-1000";
/// The entry Ragon adds, and entries of other people.
const OURS: &str = "deny read";
const ADMIN_BOTH: &str = "deny read+write, by the administrator";
const ADMIN_ALLOW: &str = "allow write, by the administrator";

#[derive(Default)]
struct System {
    lists: RefCell<BTreeMap<String, Vec<&'static str>>>,
    processes: RefCell<Vec<Process>>,
    /// Takes the last process away when it was looked at this many times.
    ends_after: Cell<Option<u32>>,
    remove_fails: Cell<bool>,
    add_fails: Cell<bool>,
    listing_fails: Cell<bool>,
}

impl System {
    fn list(&self, path: &Path) -> Vec<&'static str> {
        let identity = self.identity(&self.open(path).unwrap()).unwrap();
        self.lists
            .borrow()
            .get(&identity)
            .cloned()
            .unwrap_or_default()
    }

    fn put(&self, path: &Path, entry: &'static str) {
        let identity = self.identity(&self.open(path).unwrap()).unwrap();
        self.lists
            .borrow_mut()
            .entry(identity)
            .or_default()
            .push(entry);
    }
}

impl Os for System {
    type Object = PathBuf;

    fn open(&self, path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }

    fn identity(&self, object: &PathBuf) -> io::Result<String> {
        object
            .metadata()
            .map(|data| format!("{}:{}", data.dev(), data.ino()))
    }

    fn denied(&self, object: &PathBuf) -> io::Result<Denied> {
        let denies = |path: &Path| {
            self.list(path)
                .iter()
                .any(|entry| entry.starts_with("deny read"))
        };
        Ok(if denies(object) {
            Denied::Explicit
        } else if object.ancestors().skip(1).any(denies) {
            Denied::Inherited
        } else {
            Denied::No
        })
    }

    fn add(&self, object: &PathBuf) -> io::Result<()> {
        if self.add_fails.get() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.put(object, OURS);
        Ok(())
    }

    fn remove(&self, object: &PathBuf) -> io::Result<bool> {
        if self.remove_fails.get() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let identity = self.identity(object)?;
        let mut lists = self.lists.borrow_mut();
        let list = lists.entry(identity).or_default();
        let at = list.iter().position(|entry| *entry == OURS);
        Ok(at.map(|at| list.remove(at)).is_some())
    }

    fn processes(&self) -> io::Result<Vec<Process>> {
        if self.listing_fails.get() {
            return Err(io::Error::other("no listing"));
        }
        if let Some(left) = self.ends_after.get() {
            self.ends_after.set(left.checked_sub(1));
            if left == 0 {
                self.processes.borrow_mut().pop();
            }
        }
        Ok(self.processes.borrow().clone())
    }
}

fn process(pid: u32) -> Process {
    Process {
        pid,
        started: u64::from(pid) * 10,
        name: "node.exe".into(),
    }
}

struct Place {
    home: tempfile::TempDir,
    system: System,
    notes: RefCell<Vec<String>>,
}

impl Place {
    fn new() -> Self {
        Self {
            home: tempfile::tempdir().unwrap(),
            system: System::default(),
            notes: RefCell::default(),
        }
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.home.path().canonicalize().unwrap().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn sync(&self, paths: &[&Path]) -> io::Result<Vec<PathBuf>> {
        self.sync_as(SID, paths)
    }

    fn sync_as(&self, sid: &str, paths: &[&Path]) -> io::Result<Vec<PathBuf>> {
        let paths: Vec<PathBuf> = paths.iter().map(|path| path.to_path_buf()).collect();
        sync_with(&self.system, self.home.path(), sid, &paths, &|note| {
            self.notes.borrow_mut().push(note.into())
        })
    }

    fn told(&self, text: &str) -> usize {
        self.notes
            .borrow()
            .iter()
            .filter(|note| note.contains(text))
            .count()
    }
}

#[test]
fn a_denial_goes_when_the_profile_no_longer_has_it() {
    let b = Place::new();
    let secret = b.folder("secret");
    b.system.put(&secret, ADMIN_ALLOW);
    assert_eq!(b.sync(&[&secret]).unwrap(), std::slice::from_ref(&secret));
    b.sync(&[&secret]).unwrap();
    assert_eq!(b.system.list(&secret), [ADMIN_ALLOW, OURS], "added once");
    b.sync(&[]).unwrap();
    assert_eq!(b.system.list(&secret), [ADMIN_ALLOW]);
    assert_eq!(b.notes.borrow().len(), 0, "{:?}", b.notes.borrow());
}

#[test]
fn a_denial_that_was_there_before_is_used_and_stays() {
    let b = Place::new();
    let secret = b.folder("secret");
    b.system.put(&secret, ADMIN_BOTH);
    b.sync(&[&secret]).unwrap();
    assert_eq!(b.system.list(&secret), [ADMIN_BOTH]);
    b.sync(&[]).unwrap();
    assert_eq!(b.system.list(&secret), [ADMIN_BOTH]);
}

#[test]
fn a_denial_changed_by_someone_else_is_named_and_left() {
    let b = Place::new();
    let secret = b.folder("secret");
    b.sync(&[&secret]).unwrap();
    b.system.lists.borrow_mut().clear();
    b.system.put(&secret, ADMIN_BOTH);
    b.sync(&[]).unwrap();
    assert_eq!(b.system.list(&secret), [ADMIN_BOTH]);
    assert_eq!(b.told("changed or taken off by someone else"), 1);
}

#[test]
fn a_running_command_keeps_the_denial_it_started_with() {
    let b = Place::new();
    let secret = b.folder("secret");
    b.sync(&[&secret]).unwrap();
    b.system.processes.borrow_mut().push(process(7));
    b.sync(&[]).unwrap();
    assert_eq!(b.system.list(&secret), [OURS]);
    // Not even another profile's command and the end of its own launcher change that.
    let other = b.folder("other");
    b.sync(&[&other]).unwrap();
    assert_eq!(b.system.list(&secret), [OURS]);
    b.system.processes.borrow_mut().clear();
    b.sync(&[&other]).unwrap();
    assert!(b.system.list(&secret).is_empty());
    assert_eq!(b.system.list(&other), [OURS]);
}

#[test]
fn processes_older_than_the_denial_do_not_keep_it() {
    let b = Place::new();
    let secret = b.folder("secret");
    b.system.processes.borrow_mut().push(process(7));
    b.sync(&[&secret]).unwrap();
    b.sync(&[]).unwrap();
    assert!(b.system.list(&secret).is_empty());
    // The same number is another process when it started at another time.
    b.sync(&[&secret]).unwrap();
    b.system.processes.borrow_mut()[0].started += 1;
    b.sync(&[]).unwrap();
    assert_eq!(b.system.list(&secret), [OURS]);
}

#[test]
fn a_command_that_is_just_ending_is_waited_for() {
    let b = Place::new();
    let secret = b.folder("secret");
    b.sync(&[&secret]).unwrap();
    b.system.processes.borrow_mut().push(process(7));
    b.system.ends_after.set(Some(3));
    b.sync(&[]).unwrap();
    assert!(b.system.list(&secret).is_empty());
}

#[test]
fn a_starting_command_keeps_only_its_own_denials() {
    let b = Place::new();
    let (secret, other) = (b.folder("secret"), b.folder("other"));
    let starting = hold(b.home.path(), std::slice::from_ref(&secret)).unwrap();
    b.sync(&[&secret, &other]).unwrap();
    b.sync(&[]).unwrap();
    assert_eq!(b.system.list(&secret), [OURS]);
    assert!(b.system.list(&other).is_empty());
    drop(starting);
    b.sync(&[]).unwrap();
    assert!(b.system.list(&secret).is_empty());
    assert!(hold(b.home.path(), &[]).unwrap().is_none());
}

#[test]
fn a_failed_removal_is_tried_again() {
    let b = Place::new();
    let secret = b.folder("secret");
    b.sync(&[&secret]).unwrap();
    b.system.remove_fails.set(true);
    b.sync(&[]).unwrap();
    assert_eq!(b.told("to be tried again"), 1);
    b.system.remove_fails.set(false);
    b.system.listing_fails.set(true);
    b.sync(&[]).unwrap();
    assert_eq!(b.system.list(&secret), [OURS], "who runs is unknown");
    b.system.listing_fails.set(false);
    b.sync(&[]).unwrap();
    assert!(b.system.list(&secret).is_empty());
}

#[test]
fn a_denial_that_cannot_be_added_stops_the_command() {
    let b = Place::new();
    let secret = b.folder("secret");
    b.system.add_fails.set(true);
    let error = b.sync(&[&secret]).unwrap_err().to_string();
    assert!(
        error.contains("could not deny reads of") && error.contains("secret"),
        "{error}"
    );
}

#[test]
fn a_folder_put_in_the_place_of_another_is_not_touched() {
    let b = Place::new();
    let secret = b.folder("secret");
    b.sync(&[&secret]).unwrap();
    let moved = b.home.path().join("moved");
    std::fs::rename(&secret, &moved).unwrap();
    b.folder("secret");
    b.system.put(&secret, OURS);
    b.sync(&[]).unwrap();
    assert_eq!(b.system.list(&secret), [OURS]);
    assert_eq!(b.told("is another object now"), 1);
    // A deleted one needs nothing.
    let gone = b.folder("gone");
    b.sync(&[&gone]).unwrap();
    std::fs::remove_dir(&gone).unwrap();
    b.sync(&[]).unwrap();
    assert_eq!(b.notes.borrow().len(), 1, "{:?}", b.notes.borrow());
}

#[test]
fn a_link_that_leads_elsewhere_now_does_not_hide_the_denied_folder() {
    let b = Place::new();
    let (secret, other) = (b.folder("secret"), b.folder("other"));
    let link = b.home.path().join("link");
    std::os::unix::fs::symlink(&secret, &link).unwrap();
    b.sync(&[&link, &secret]).unwrap();
    assert_eq!(b.system.list(&secret), [OURS], "one object, one denial");
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&other, &link).unwrap();
    b.sync(&[&link]).unwrap();
    assert!(b.system.list(&secret).is_empty());
    assert_eq!(b.system.list(&other), [OURS]);
}

#[test]
fn a_folder_below_keeps_its_denial_when_the_one_above_goes() {
    let b = Place::new();
    let (above, below) = (b.folder("above"), b.folder("above/below"));
    b.sync(&[&above]).unwrap();
    b.sync(&[&below]).unwrap();
    assert!(b.system.list(&above).is_empty());
    assert_eq!(b.system.list(&below), [OURS]);
}

#[test]
fn a_missing_path_is_made_and_denied() {
    let b = Place::new();
    let later = b.home.path().join("later/.env");
    b.sync(&[&later]).unwrap();
    assert_eq!(b.system.list(&later), [OURS]);
}

#[test]
fn an_interrupted_command_leaves_a_ledger_that_knows_its_denials() {
    let b = Place::new();
    let secret = b.folder("secret");
    // Stopped after the ledger was written and before the entry was added.
    b.system.add_fails.set(true);
    b.sync(&[&secret]).unwrap_err();
    let ledger =
        std::fs::read_to_string(b.home.path().join(".sandbox-secrets/deny-read.json")).unwrap();
    assert!(ledger.contains("secret"), "{ledger}");
    // And after it was added.
    b.system.put(&secret, OURS);
    b.sync(&[]).unwrap();
    assert!(b.system.list(&secret).is_empty());
}

#[test]
fn an_unreadable_ledger_is_set_aside_and_nothing_is_taken_off() {
    let b = Place::new();
    let secret = b.folder("secret");
    b.sync(&[&secret]).unwrap();
    std::fs::write(b.home.path().join(".sandbox-secrets/deny-read.json"), "{").unwrap();
    b.sync(&[]).unwrap();
    assert_eq!(b.system.list(&secret), [OURS]);
    assert_eq!(b.told("deny-read.unreadable.json"), 1);
}

#[test]
fn principals_do_not_share_entries() {
    let b = Place::new();
    let secret = b.folder("secret");
    b.sync(&[&secret]).unwrap();
    b.sync_as("S-1-5-21-1-2-3-2000", &[]).unwrap();
    assert_eq!(b.system.list(&secret), [OURS]);
}

#[test]
fn a_denial_only_the_old_list_knows_is_named_once_and_left() {
    let b = Place::new();
    let (stuck, clean) = (b.folder("stuck"), b.folder("clean"));
    b.system.put(&stuck, OURS);
    let list = serde_json::json!({"principals": {SID: [stuck, clean, b.home.path().join("gone")]}});
    b.folder(".sandbox");
    std::fs::write(
        b.home.path().join(".sandbox/deny_read_acl_state.json"),
        list.to_string(),
    )
    .unwrap();
    b.sync(&[&stuck]).unwrap();
    assert_eq!(b.notes.borrow().len(), 0, "still asked for");
    b.sync(&[]).unwrap();
    b.sync(&[]).unwrap();
    assert_eq!(b.system.list(&stuck), [OURS]);
    assert_eq!(b.told("/remove:d *S-1-5-21-1-2-3-1000"), 1);
    assert_eq!(b.notes.borrow().len(), 1, "{:?}", b.notes.borrow());
}

#[test]
fn commands_at_the_same_time_lose_no_entry() {
    let home = tempfile::tempdir().unwrap();
    std::thread::scope(|scope| {
        for number in 0..8 {
            let home = home.path();
            scope.spawn(move || {
                let system = System::default();
                let path = home.join(format!("secret-{number}"));
                sync_with(&system, home, &format!("{SID}{number}"), &[path], &|_| ()).unwrap();
            });
        }
    });
    let ledger =
        std::fs::read_to_string(home.path().join(".sandbox-secrets/deny-read.json")).unwrap();
    for number in 0..8 {
        assert!(ledger.contains(&format!("secret-{number}\"")), "{ledger}");
    }
}
