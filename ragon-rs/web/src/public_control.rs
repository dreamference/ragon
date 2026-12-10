//! The admin side of the public listener's account switch and lockout (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md
//! PW-6, PW-31, PW-43): `deny <user>`, `allow <user>`, `unlock <user>` and `denied`.
//!
//! The limiter and the sessions live in the `ragon web` process, so the commands talk to it through
//! files in `web-public/control/` of the node's state directory (0700, files 0600; the node's own
//! user is the only one who can write them, which is the authority `ragon-admin` has too):
//! - `denied`: the names barred from the internet, one canonical name ([`name_key`]) per line,
//!   replaced whole and atomically under a lock. The node reads it again whenever its modification
//!   time or length changes, on every standing check, so a `deny` bars the next sign-in and ends the
//!   next request of every session of the name at once; the timer then ends the sessions that
//!   nobody uses and revokes their tokens (PW-31);
//! - `revoke/<random>.req`: one pending deny event per `deny`, holding the name; the node ends the
//!   sessions of the name and then deletes it, so an `allow` before the next tick does not undo it;
//! - `unlock/<random>.req`: one request to clear a lockout, holding the name. The node consumes it
//!   (read, then delete) on its next tick and calls `Service::unlock`.
//!
//! Fail closed: a deny file that exists and cannot be read as a regular file, or whose read fails
//! after a change, leaves the previous list in force, and at start the node refuses to open the
//! listener ([`Deny::open`] errs); a name longer than 64 characters or with a character no name has
//! is refused by the command instead of being cut to another account's name.
//! The step-up the admin commands need (PW9) belongs to the `ragon-admin` surface, a later row.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::Arc;
use std::time::SystemTime;

use futures::future::BoxFuture;

use crate::public_limits::NAME_CHARS;
use crate::public_limits::name_key;
use crate::public_log::create_private_dir;
use crate::public_session::Tokens;
use crate::public_signin::Accounts;
use crate::public_signin::Grant;
use crate::public_signin::Service;
use crate::public_signin::Standing;

pub const CONTROL_DIR: &str = "control";
pub const DENIED_FILE: &str = "denied";
pub const UNLOCK_DIR: &str = "unlock";
/// Pending deny events: `deny` leaves one per name it bars, the node consumes it after ending the
/// sessions, so a deny followed by an allow between two ticks still ends them (PW-31).
pub const REVOKE_DIR: &str = "revoke";
/// Unlock requests read at one tick; the rest wait for the next.
const UNLOCKS_PER_TICK: usize = 64;
const MAX_REQUEST_BYTES: u64 = 512;
/// Names the deny file may hold.
const MAX_DENIED: usize = 100_000;

pub fn control_dir(web_public_dir: &Path) -> PathBuf {
    web_public_dir.join(CONTROL_DIR)
}

/// The canonical name of a command argument, or why it is refused.
pub fn canonical_arg(arg: &str) -> Result<String, String> {
    let key = name_key(arg);
    if key.is_empty() {
        return Err("give an account name".into());
    }
    if arg.trim().chars().count() > NAME_CHARS {
        return Err(format!("an account name has at most {NAME_CHARS} characters"));
    }
    if key.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("an account name has no spaces or control characters".into());
    }
    Ok(key)
}

fn read_names(path: &Path) -> std::io::Result<BTreeSet<String>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(e),
    };
    if !meta.file_type().is_file() || meta.len() > 16 << 20 {
        return Err(std::io::Error::other("the deny list is not a plain file of a sane size"));
    }
    let text = std::fs::read_to_string(path)?;
    let names: BTreeSet<String> = text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect();
    // Never cut a list to fit: a name past the cut would be let in.
    if names.len() > MAX_DENIED {
        return Err(std::io::Error::other("the deny list is over its size limit"));
    }
    Ok(names)
}

/// What tells that the file was replaced: its time, its length and (where there is one) its inode,
/// which every atomic rewrite changes, so a same-length edit within the clock's granularity shows.
type Stamp = (SystemTime, u64, u64);

fn stamp_of(path: &Path) -> Option<Stamp> {
    let m = std::fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&m);
    #[cfg(not(unix))]
    let inode = 0;
    Some((m.modified().ok()?, m.len(), inode))
}

/// The node's view of the deny list.
pub struct Deny {
    path: PathBuf,
    state: Mutex<(BTreeSet<String>, Option<Stamp>)>,
}

impl Deny {
    /// Reads the list at start. An unreadable file is an error: the listener must not open.
    pub fn open(web_public_dir: &Path) -> std::io::Result<Arc<Deny>> {
        let dir = control_dir(web_public_dir);
        create_private_dir(&dir)?;
        let path = dir.join(DENIED_FILE);
        let names = read_names(&path)?;
        let stamp = stamp_of(&path);
        Ok(Arc::new(Deny { path, state: Mutex::new((names, stamp)) }))
    }

    /// Runs `f` on the list, read again first if the file changed. A failed read keeps what was
    /// known (and is tried again next time: the stamp is left as it was).
    fn with_list<T>(&self, f: impl FnOnce(&BTreeSet<String>) -> T) -> T {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let now = stamp_of(&self.path);
        if now != s.1
            && let Ok(names) = read_names(&self.path)
        {
            *s = (names, now);
        }
        f(&s.0)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.with_list(|l| l.contains(key))
    }

    pub fn names(&self) -> BTreeSet<String> {
        self.with_list(BTreeSet::clone)
    }
}

/// The account store with the node's deny list applied: a denied name is barred whatever the
/// store says (PW-6), and the store's `None` (unknown, or cannot say) stays `None`.
pub struct DenyAccounts {
    pub inner: Arc<dyn Accounts>,
    pub deny: Arc<Deny>,
}

impl Accounts for DenyAccounts {
    fn standing(&self, account: &str) -> Option<Standing> {
        let mut s = self.inner.standing(account)?;
        if self.deny.contains(&name_key(account)) {
            s.barred = true;
        }
        Some(s)
    }
    fn grant<'a>(&'a self, account: &'a str, password: &'a str) -> BoxFuture<'a, Grant> {
        self.inner.grant(account, password)
    }
    fn dummy_grant<'a>(&'a self, password: &'a str) -> BoxFuture<'a, ()> {
        self.inner.dummy_grant(password)
    }
    fn change_password<'a>(&'a self, account: &'a str, old: &'a str, new: &'a str) -> BoxFuture<'a, bool> {
        self.inner.change_password(account, old, new)
    }
    fn revoke<'a>(&'a self, tokens: Tokens) -> BoxFuture<'a, bool> {
        self.inner.revoke(tokens)
    }
}

/// What one tick did, for the tests and the node's stderr.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub unlocked: usize,
    pub ended_sessions: usize,
    pub newly_denied: Vec<String>,
}

/// The node's end of the control files.
pub struct Control {
    dir: PathBuf,
    deny: Arc<Deny>,
    known: Mutex<BTreeSet<String>>,
}

impl Control {
    pub fn new(web_public_dir: &Path, deny: Arc<Deny>) -> std::io::Result<Control> {
        let dir = control_dir(web_public_dir);
        create_private_dir(&dir)?;
        create_private_dir(&dir.join(UNLOCK_DIR))?;
        create_private_dir(&dir.join(REVOKE_DIR))?;
        let known = Mutex::new(deny.names());
        Ok(Control { dir, deny, known })
    }

    /// One tick: consume the unlock requests, end the sessions of names denied since the last tick.
    pub async fn poll(&self, service: &Service) -> Report {
        let mut report = Report::default();
        let current = self.deny.names();
        let mut added: Vec<String> = {
            let mut known = self.known.lock().unwrap_or_else(|p| p.into_inner());
            let added = current.difference(&known).cloned().collect();
            *known = current;
            added
        };
        // Pending deny events outlive an allow that follows the deny. An event is deleted only
        // after its sessions ended; one that cannot be read or parsed is deleted (nothing to act on).
        let mut consumed: Vec<PathBuf> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(self.dir.join(REVOKE_DIR)) {
            for entry in entries.flatten().take(UNLOCKS_PER_TICK) {
                let path = entry.path();
                let plain = std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file() && m.len() <= MAX_REQUEST_BYTES);
                let is_event = path.extension().is_some_and(|e| e == "req");
                let name = if is_event && plain { std::fs::read_to_string(&path).ok().and_then(|t| canonical_arg(t.trim()).ok()) } else { None };
                if let Some(name) = name {
                    if !added.contains(&name) {
                        added.push(name.clone());
                    }
                }
                consumed.push(path);
            }
        }
        for name in added {
            report.ended_sessions += service.end_account(&name).await;
            service.log_admin("deny", &name, "sessions ended");
            report.newly_denied.push(name);
        }
        for path in consumed {
            let _ = std::fs::remove_file(&path);
        }
        let Ok(entries) = std::fs::read_dir(self.dir.join(UNLOCK_DIR)) else { return report };
        for entry in entries.flatten().take(UNLOCKS_PER_TICK) {
            let path = entry.path();
            let is_request = path.extension().is_some_and(|e| e == "req");
            let plain = std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file() && m.len() <= MAX_REQUEST_BYTES);
            let text = if is_request && plain { std::fs::read_to_string(&path).ok() } else { None };
            // Consumed whether or not it parsed: a junk file must not be read again every tick.
            let _ = std::fs::remove_file(&path);
            let Some(Ok(name)) = text.map(|t| canonical_arg(t.trim())) else { continue };
            let had = service.unlock(&name);
            service.log_admin("unlock", &name, if had { "cleared" } else { "nothing held" });
            report.unlocked += 1;
        }
        report
    }
}

fn with_lock<T>(dir: &Path, f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    let lock = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(".lock"))?;
    lock.lock()?;
    let out = f();
    let _ = lock.unlock();
    out
}

fn write_names(path: &Path, names: &BTreeSet<String>) -> std::io::Result<()> {
    let mut text = String::new();
    for n in names {
        text.push_str(n);
        text.push('\n');
    }
    crate::auth::write_private(path, &text)
}

/// `deny` or `allow`: edits the list under a lock. Returns whether it changed.
pub fn set_denied(web_public_dir: &Path, name: &str, deny: bool) -> Result<bool, String> {
    let key = canonical_arg(name)?;
    let dir = control_dir(web_public_dir);
    create_private_dir(&dir).map_err(|e| format!("cannot prepare {}: {e}", dir.display()))?;
    let path = dir.join(DENIED_FILE);
    with_lock(&dir, || {
        if deny {
            // The event first: if the list write then fails the sessions end for nothing, never the reverse.
            let events = dir.join(REVOKE_DIR);
            create_private_dir(&events)?;
            crate::auth::write_private(&events.join(format!("{}.req", crate::auth::random_hex(8))), &key)?;
        }
        let mut names = read_names(&path)?;
        if deny && names.len() >= MAX_DENIED && !names.contains(&key) {
            return Err(std::io::Error::other("the deny list is full"));
        }
        let changed = if deny { names.insert(key.clone()) } else { names.remove(&key) };
        if changed {
            write_names(&path, &names)?;
        }
        Ok(changed)
    })
    .map_err(|e| format!("cannot update the deny list: {e}"))
}

/// `unlock`: leaves a request for the node.
pub fn request_unlock(web_public_dir: &Path, name: &str) -> Result<(), String> {
    let key = canonical_arg(name)?;
    let dir = control_dir(web_public_dir).join(UNLOCK_DIR);
    create_private_dir(&dir).map_err(|e| format!("cannot prepare {}: {e}", dir.display()))?;
    crate::auth::write_private(&dir.join(format!("{}.req", crate::auth::random_hex(8))), &key).map_err(|e| format!("cannot write the request: {e}"))
}

pub const USAGE: &str = "Usage: ragon web public deny <user> | allow <user> | unlock <user> | denied";

/// `ragon web public ...`. `out` is stdout, `err` stderr.
pub fn run_cli(args: &[String], web_public_dir: &Path, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match words.as_slice() {
        ["deny", user] => set_denied(web_public_dir, user, true).map(|changed| {
            let name = name_key(user);
            if changed {
                format!("{name} may no longer sign in from the internet; its internet sessions end within seconds. The LAN sign-in is unchanged.")
            } else {
                format!("{name} was already barred from the internet.")
            }
        }),
        ["allow", user] => set_denied(web_public_dir, user, false).map(|changed| {
            let name = name_key(user);
            if changed { format!("{name} may sign in from the internet again, with a password of at least 12 characters.") } else { format!("{name} was not barred.") }
        }),
        ["unlock", user] => request_unlock(web_public_dir, user).map(|()| {
            format!("Asked the node to clear the internet lockout of {}; it acts within seconds if `ragon web` is running.", name_key(user))
        }),
        ["denied"] => read_names(&control_dir(web_public_dir).join(DENIED_FILE)).map(|names| {
            if names.is_empty() { "No account is barred from the internet.".to_string() } else { names.into_iter().collect::<Vec<_>>().join("\n") }
        }).map_err(|e| format!("cannot read the deny list: {e}")),
        _ => {
            let _ = writeln!(err, "{USAGE}");
            return 2;
        }
    };
    match result {
        Ok(text) => {
            let _ = writeln!(out, "{text}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ragon-public-control-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn run(args: &[&str], d: &Path) -> (i32, String, String) {
        let (mut o, mut e) = (Vec::new(), Vec::new());
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let c = run_cli(&args, d, &mut o, &mut e);
        (c, String::from_utf8(o).unwrap(), String::from_utf8(e).unwrap())
    }

    #[test]
    fn deny_allow_and_the_list_round_trip_and_the_node_sees_each_change_at_once() {
        let d = dir("deny");
        let deny = Deny::open(&d).unwrap();
        assert!(!deny.contains("amy"));
        assert_eq!(run(&["deny", " Amy "], &d).0, 0);
        assert!(deny.contains("amy"), "read again at the next check, no restart");
        assert!(run(&["deny", "amy"], &d).1.contains("already barred"));
        assert_eq!(run(&["denied"], &d).1.trim(), "amy");
        assert_eq!(run(&["allow", "amy"], &d).0, 0);
        assert!(!deny.contains("amy"));
        assert!(run(&["allow", "amy"], &d).1.contains("was not barred"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn bad_names_and_bad_usage_are_refused_never_cut_or_guessed() {
        let d = dir("bad");
        assert_eq!(run(&["deny", &"a".repeat(65)], &d).0, 1);
        assert_eq!(run(&["deny", "a b"], &d).0, 1);
        assert_eq!(run(&["deny", "a\u{7}"], &d).0, 1);
        assert_eq!(run(&["deny", "  "], &d).0, 1);
        assert_eq!(run(&["deny"], &d).0, 2);
        assert_eq!(run(&["deny", "a", "b"], &d).0, 2);
        assert_eq!(run(&["unlock"], &d).0, 2);
        assert_eq!(run(&[], &d).0, 2);
        assert!(Deny::open(&d).unwrap().names().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn files_and_directories_are_private() {
        let d = dir("mode");
        assert_eq!(run(&["deny", "amy"], &d).0, 0);
        assert_eq!(run(&["unlock", "amy"], &d).0, 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&control_dir(&d)), 0o700);
            assert_eq!(mode(&control_dir(&d).join(DENIED_FILE)), 0o600);
            let req = std::fs::read_dir(control_dir(&d).join(UNLOCK_DIR)).unwrap().next().unwrap().unwrap().path();
            assert_eq!(mode(&req), 0o600);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_unreadable_deny_file_stops_the_start_and_a_later_bad_read_keeps_the_list() {
        let d = dir("closed");
        run(&["deny", "amy"], &d);
        let path = control_dir(&d).join(DENIED_FILE);
        let deny = Deny::open(&d).unwrap();
        // The file becomes a directory: the read fails, the known list stays in force.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(deny.contains("amy"), "the previous list stays");
        assert!(Deny::open(&d).is_err(), "a start with an unreadable list refuses");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_name_is_barred_through_the_accounts_wrapper_and_an_unknown_name_stays_unknown() {
        struct Inner;
        impl Accounts for Inner {
            fn standing(&self, a: &str) -> Option<Standing> {
                (a != "ghost").then_some(Standing { barred: false, epoch: 3 })
            }
            fn grant<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Grant> {
                Box::pin(async { Grant::Denied })
            }
            fn dummy_grant<'a>(&'a self, _: &'a str) -> BoxFuture<'a, ()> {
                Box::pin(async {})
            }
            fn change_password<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> BoxFuture<'a, bool> {
                Box::pin(async { false })
            }
            fn revoke<'a>(&'a self, _: Tokens) -> BoxFuture<'a, bool> {
                Box::pin(async { true })
            }
        }
        let d = dir("wrap");
        let deny = Deny::open(&d).unwrap();
        let a = DenyAccounts { inner: Arc::new(Inner), deny };
        assert_eq!(a.standing("amy"), Some(Standing { barred: false, epoch: 3 }));
        run(&["deny", "AMY"], &d);
        assert_eq!(a.standing("Amy"), Some(Standing { barred: true, epoch: 3 }));
        run(&["deny", "ghost"], &d);
        assert_eq!(a.standing("ghost"), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
