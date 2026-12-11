//! The admin side of the public listener's account switch and lockout (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md
//! PW-6, PW-31, PW-43): `deny <user>`, `allow <user>`, `unlock <user>` and `denied`.
//!
//! The limiter and the sessions live in the `ragon web` process, so the commands talk to it through
//! files in `web-public/control/` of the node's state directory (0700, files 0600; the node's own
//! user is the only one who can write them, which is the authority `ragon-admin` has too):
//! The denied file stores each account's decision and last deny generation in a single rename.
//! An allow retains the generation. Request checks and the idle-session sweep use that same
//! generation. A missing, unreadable or malformed initialized file closes access until recovery.
//! Unlock requests are published separately and consumed by the timer.
//! The step-up the admin commands need (PW9) belongs to the `ragon-admin` surface, a later row.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, OpenOptions};
#[cfg(unix)]
use cap_std::fs::{DirBuilderExt, OpenOptionsExt};

use futures::future::BoxFuture;

use crate::public_limits::NAME_CHARS;
use crate::public_limits::name_key;
use crate::public_session::Tokens;
use crate::public_signin::Accounts;
use crate::public_signin::Grant;
use crate::public_signin::Service;
use crate::public_signin::Standing;

pub const CONTROL_DIR: &str = "control";
pub const DENIED_FILE: &str = "denied";
pub const UNLOCK_DIR: &str = "unlock";
/// `ragon-admin web public disable` leaves this file to end every session; the node consumes it.
pub const END_ALL_FILE: &str = "end-all.req";
/// Unlock requests read at one tick; the rest wait for the next.
const UNLOCKS_PER_TICK: usize = 64;
const MAX_UNLOCKS: usize = 1024;
const MAX_REQUEST_BYTES: u64 = 512;
const MAX_DENIED: usize = 100_000;
const MAX_STATE_BYTES: u64 = 16 << 20;
type Decisions = BTreeMap<String, Decision>;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Decision {
    barred: bool,
    generation: u64,
}

pub fn control_dir(web_public_dir: &Path) -> PathBuf {
    web_public_dir.join(CONTROL_DIR)
}

/// The canonical name of a command argument, or why it is refused.
pub fn canonical_arg(arg: &str) -> Result<String, String> {
    if arg.len() > MAX_REQUEST_BYTES as usize {
        return Err("account argument too long".into());
    }
    let key = arg.trim().to_lowercase();
    if key.is_empty() {
        return Err("give an account name".into());
    }
    if key.chars().count() > NAME_CHARS {
        return Err(format!("an account name has at most {NAME_CHARS} canonical characters"));
    }
    if key.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("an account name has no spaces or control characters".into());
    }
    Ok(key)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid public control state")
}

fn open_private_child(parent: &Dir, name: &OsStr) -> io::Result<Dir> {
    let dir = parent.open_dir_nofollow(name)?;
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        let meta = dir.dir_metadata()?;
        // SAFETY: geteuid has no preconditions or side effects.
        if meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() } {
            return Err(invalid());
        }
    }
    Ok(dir)
}

fn private_child(parent: &Dir, name: &OsStr) -> io::Result<Dir> {
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    match parent.create_dir_with(name, &builder) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    open_private_child(parent, name)
}

fn control(web: &Path) -> io::Result<Dir> {
    let parent = web.parent().ok_or_else(invalid)?;
    std::fs::create_dir_all(parent)?;
    let parent = Dir::open_ambient_dir(parent, cap_std::ambient_authority())?;
    let web = private_child(&parent, web.file_name().ok_or_else(invalid)?)?;
    private_child(&web, CONTROL_DIR.as_ref())
}

fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.follow(FollowSymlinks::No);
    #[cfg(unix)]
    options.mode(0o600).custom_flags(libc::O_NONBLOCK);
    options
}

fn plain(dir: &Dir, name: &OsStr, options: &OpenOptions) -> io::Result<File> {
    let file = dir.open_with(name, options)?.into_std();
    let meta = file.metadata()?;
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 || std::os::unix::fs::MetadataExt::mode(&meta) & 0o022 != 0 {
        return Err(invalid());
    }
    if !meta.is_file() {
        return Err(invalid());
    }
    Ok(file)
}

fn read_text(file: &File, limit: u64) -> io::Result<String> {
    if file.metadata()?.len() > limit {
        return Err(invalid());
    }
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(invalid());
    }
    Ok(text)
}

fn publish(dir: &Dir, name: &str, text: &str) -> io::Result<()> {
    let staging = format!(".pending-{}", crate::auth::random_hex(16));
    let mut file = plain(dir, staging.as_ref(), options().write(true).create_new(true))?;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        dir.rename(&staging, dir, name)?;
        #[cfg(unix)]
        dir.open(".")?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = dir.remove_file(staging);
    }
    result
}

fn decode(text: &str) -> io::Result<Decisions> {
    let mut lines = text.lines();
    let count = lines
        .next()
        .and_then(|line| line.strip_prefix("deny-v1 "))
        .and_then(|n| n.parse::<usize>().ok())
        .ok_or_else(invalid)?;
    if count > MAX_DENIED || !text.ends_with('\n') {
        return Err(invalid());
    }
    let mut state = Decisions::new();
    for line in lines {
        let mut fields = line.split('\t');
        let key = fields.next().ok_or_else(invalid)?;
        let generation = fields.next().and_then(|s| s.parse::<u64>().ok()).filter(|n| *n > 0).ok_or_else(invalid)?;
        let barred = match fields.next() {
            Some("blocked") => true,
            Some("allowed") => false,
            _ => return Err(invalid()),
        };
        if state.len() == count
            || fields.next().is_some()
            || canonical_arg(key).as_deref() != Ok(key)
            || state.insert(key.to_string(), Decision { barred, generation }).is_some()
        {
            return Err(invalid());
        }
    }
    if state.len() != count {
        return Err(invalid());
    }
    Ok(state)
}

fn save(dir: &Dir, state: &Decisions) -> io::Result<()> {
    use std::fmt::Write as _;
    let mut text = format!("deny-v1 {}\n", state.len());
    for (name, d) in state {
        writeln!(text, "{name}\t{}\t{}", d.generation, if d.barred { "blocked" } else { "allowed" }).unwrap();
        if text.len() as u64 > MAX_STATE_BYTES {
            return Err(invalid());
        }
    }
    publish(dir, DENIED_FILE, &text)
}

fn state_file(dir: &Dir) -> io::Result<File> {
    plain(dir, DENIED_FILE.as_ref(), options().read(true))
}

/// The lock also records successful initialization. Once marked, a missing snapshot is an error,
/// including after a restart. Old name-only lists can be imported only before this marker exists.
fn with_lock<T>(dir: &Dir, f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let mut lock = plain(dir, ".lock".as_ref(), options().read(true).write(true).create(true))?;
    lock.lock()?;
    match read_text(&lock, 16)?.as_str() {
        "deny-v1" => {}
        "" => {
            let text = match state_file(dir) {
                Ok(file) => read_text(&file, MAX_STATE_BYTES)?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
                Err(e) => return Err(e),
            };
            if text.starts_with("deny-v1 ") {
                decode(&text)?;
            } else {
                let mut state = Decisions::new();
                for name in text.lines() {
                    if canonical_arg(name).as_deref() != Ok(name)
                        || state.len() >= MAX_DENIED
                        || state.insert(name.to_string(), Decision { barred: true, generation: 1 }).is_some()
                    {
                        return Err(invalid());
                    }
                }
                save(dir, &state)?;
            }
            lock.write_all(b"deny-v1")?;
            lock.sync_all()?;
        }
        _ => return Err(invalid()),
    }
    f()
}

/// Cached contents of an open snapshot. Every lookup opens the current file, so an access
/// failure closes the gate even when the last successful snapshot has been cached.
pub struct Deny {
    dir: Dir,
    web: PathBuf,
    cache: Mutex<Option<(File, Stamp, Arc<Decisions>)>>,
}

#[cfg(unix)]
type Stamp = (u64, u64, i64, i64, u64);
#[cfg(not(unix))]
type Stamp = ();

impl Deny {
    pub fn open(web: &Path) -> io::Result<Arc<Self>> {
        let dir = control(web)?;
        with_lock(&dir, || Ok(()))?;
        let deny = Arc::new(Self { dir, web: web.to_owned(), cache: Mutex::new(None) });
        deny.snapshot()?;
        Ok(deny)
    }

    fn snapshot(&self) -> io::Result<Arc<Decisions>> {
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        // A replaced control directory must not leave the listener reading the old inode while
        // admin commands publish into the new one.
        let parent = self.web.parent().ok_or_else(invalid)?;
        let parent = Dir::open_ambient_dir(parent, cap_std::ambient_authority())?;
        let web = open_private_child(&parent, self.web.file_name().ok_or_else(invalid)?)?;
        let current = open_private_child(&web, CONTROL_DIR.as_ref())?;
        let opened = self.dir.dir_metadata()?;
        let live = current.dir_metadata()?;
        if (cap_fs_ext::MetadataExt::dev(&opened), cap_fs_ext::MetadataExt::ino(&opened))
            != (cap_fs_ext::MetadataExt::dev(&live), cap_fs_ext::MetadataExt::ino(&live))
        {
            return Err(invalid());
        }
        let file = state_file(&current)?;
        #[cfg(unix)]
        let stamp = {
            use std::os::unix::fs::MetadataExt;
            let m = file.metadata()?;
            (m.dev(), m.ino(), m.ctime(), m.ctime_nsec(), m.len())
        };
        #[cfg(not(unix))]
        let stamp = ();
        #[cfg(unix)]
        if let Some((_, old, state)) = &*cache
            && *old == stamp
        {
            return Ok(state.clone());
        }
        let state = Arc::new(decode(&read_text(&file, MAX_STATE_BYTES)?)?);
        *cache = Some((file, stamp, state.clone()));
        Ok(state)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.snapshot().map_or(true, |s| s.get(key).is_some_and(|d| d.barred))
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
        let key = name_key(account);
        let decision = self.deny.snapshot().ok()?.get(&key).copied().unwrap_or_default();
        s.barred |= decision.barred;
        s.deny_generation = decision.generation;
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
    /// Sessions ended by an end-all request (`disable`, `/airgapped on`).
    pub ended_all: usize,
}

/// The node's end of the control files.
pub struct Control {
    deny: Arc<Deny>,
    logged: Mutex<BTreeMap<String, u64>>,
}

impl Control {
    pub fn new(web: &Path, deny: Arc<Deny>) -> io::Result<Self> {
        if web != deny.web {
            return Err(invalid());
        }
        private_child(&deny.dir, UNLOCK_DIR.as_ref())?;
        let logged = deny.snapshot()?.iter().map(|(key, d)| (key.clone(), d.generation)).collect();
        Ok(Self { deny, logged: Mutex::new(logged) })
    }

    pub async fn poll(&self, service: &Service) -> Report {
        let mut report = Report::default();
        // An end-all request is consumed whatever it holds: its presence is the request.
        // The control directory is held by handle: a link in its place is removed, never followed.
        if self.deny.dir.symlink_metadata(END_ALL_FILE).is_ok_and(|m| m.is_file()) && self.deny.dir.remove_file(END_ALL_FILE).is_ok() {
            report.ended_all = service.end_all_sessions().await;
            service.log_admin("disable", "-", &format!("{} sessions ended", report.ended_all));
        }
        let Ok(current) = self.deny.snapshot() else { return report };
        {
            // Sample live accounts on every tick. Cancellation during a revoke leaves subsequent
            // sessions eligible for the next sweep without advancing a consumption cursor.
            let changes = service.sessions().stale_accounts(|key| current.get(key).map_or(0, |d| d.generation));
            // A poll can resume after another deny, allow and sign-in. Its snapshot authorizes
            // removal only of sessions older than the recorded generation.
            for name in changes {
                report.ended_sessions += service.end_before_deny(&name, current[&name].generation).await;
            }
            // Audit denials even when the account had no sessions or its last cookie was already
            // rejected. Bound log I/O per tick independently of immediate cookie invalidation.
            let mut logged = self.logged.lock().unwrap_or_else(|p| p.into_inner());
            for (key, d) in current.iter() {
                if logged.get(key).copied().unwrap_or(0) < d.generation {
                    service.log_admin("deny", key, "sessions ended");
                    logged.insert(key.clone(), d.generation);
                    report.newly_denied.push(key.clone());
                    if report.newly_denied.len() == UNLOCKS_PER_TICK {
                        break;
                    }
                }
            }
        }
        let Ok(unlocks) = open_private_child(&self.deny.dir, UNLOCK_DIR.as_ref()) else { return report };
        let Ok(entries) = unlocks.entries() else { return report };
        let mut consumed = 0;
        for entry in entries.take(MAX_UNLOCKS).flatten() {
            let name = entry.file_name();
            if Path::new(&name).extension().is_none_or(|ext| ext != "req") {
                continue;
            }
            let account = match plain(&unlocks, &name, options().read(true)).and_then(|f| read_text(&f, MAX_REQUEST_BYTES)) {
                Ok(text) => canonical_arg(text.trim()).ok(),
                Err(e) if e.kind() == io::ErrorKind::InvalidData => None,
                Err(_) if unlocks.symlink_metadata(&name).is_ok_and(|m| !m.is_file()) => None,
                Err(_) => continue, // Retry transient failures without losing the request.
            };
            if unlocks.remove_file(&name).is_err() {
                continue;
            }
            consumed += 1;
            if let Some(account) = account {
                let had = service.unlock(&account);
                service.log_admin("unlock", &account, if had { "cleared" } else { "nothing held" });
                report.unlocked += 1;
            }
            if consumed == UNLOCKS_PER_TICK {
                break;
            }
        }
        report
    }
}

pub fn set_denied(web: &Path, name: &str, deny: bool) -> Result<bool, String> {
    let key = canonical_arg(name)?;
    let dir = control(web).map_err(|e| e.to_string())?;
    with_lock(&dir, || {
        let mut state = decode(&read_text(&state_file(&dir)?, MAX_STATE_BYTES)?)?;
        let mut entry = state.get(&key).copied().unwrap_or_default();
        if entry.barred == deny {
            return Ok(false);
        }
        if deny {
            if state.len() == MAX_DENIED && entry.generation == 0 {
                return Err(io::Error::other("the deny list is full"));
            }
            entry.generation = entry.generation.checked_add(1).ok_or_else(invalid)?;
        }
        entry.barred = deny;
        state.insert(key, entry);
        save(&dir, &state)?;
        Ok(true)
    })
    .map_err(|e| format!("cannot update the deny list: {e}"))
}

pub fn request_unlock(web: &Path, name: &str) -> Result<(), String> {
    let key = canonical_arg(name)?;
    let dir = control(web).map_err(|e| e.to_string())?;
    with_lock(&dir, || {
        let requests = private_child(&dir, UNLOCK_DIR.as_ref())?;
        for (index, entry) in requests.entries()?.enumerate() {
            entry?;
            if index + 1 == MAX_UNLOCKS {
                return Err(io::Error::other("the unlock queue is full"));
            }
        }
        publish(&requests, &format!("{}.req", crate::auth::random_hex(16)), &key)
    })
    .map_err(|e| format!("cannot write the request: {e}"))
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
        ["denied"] => Deny::open(web_public_dir).and_then(|d| d.snapshot()).map(|state| {
            let names: Vec<_> = state.iter().filter(|(_, d)| d.barred).map(|(key, _)| key.as_str()).collect();
            if names.is_empty() { "No account is barred from the internet.".to_string() } else { names.join("\n") }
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
        let d = std::env::temp_dir().join(format!("ragon-public-control-{tag}-{}", crate::auth::random_hex(16)));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&d).unwrap();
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
        assert!(!deny.contains("account-a"));
        assert_eq!(run(&["deny", " Account-A "], &d).0, 0);
        assert!(deny.contains("account-a"), "read again at the next check, no restart");
        assert!(run(&["deny", "account-a"], &d).1.contains("already barred"));
        assert_eq!(run(&["denied"], &d).1.trim(), "account-a");
        assert_eq!(run(&["allow", "account-a"], &d).0, 0);
        assert!(!deny.contains("account-a"));
        assert!(run(&["allow", "account-a"], &d).1.contains("was not barred"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn bad_names_and_bad_usage_are_refused_never_cut_or_guessed() {
        let d = dir("bad");
        assert!(canonical_arg(&" ".repeat(MAX_REQUEST_BYTES as usize + 1)).is_err());
        assert!(canonical_arg(&"İ".repeat(NAME_CHARS)).is_err());
        assert_eq!(run(&["deny", &"a".repeat(65)], &d).0, 1);
        assert_eq!(run(&["deny", "a b"], &d).0, 1);
        assert_eq!(run(&["deny", "a\u{7}"], &d).0, 1);
        assert_eq!(run(&["deny", "  "], &d).0, 1);
        assert_eq!(run(&["deny"], &d).0, 2);
        assert_eq!(run(&["deny", "a", "b"], &d).0, 2);
        assert_eq!(run(&["unlock"], &d).0, 2);
        assert_eq!(run(&[], &d).0, 2);
        assert!(Deny::open(&d).unwrap().snapshot().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn legacy_barred_names_survive_migration_and_allow_retains_the_generation() {
        let root = dir("migration");
        let ctl = control(&root).unwrap();
        publish(&ctl, DENIED_FILE, "account-a\n").unwrap();
        let initial = Deny::open(&root).unwrap();
        assert!(initial.contains("account-a"));
        let cutoff = initial.snapshot().unwrap()["account-a"].generation;
        set_denied(&root, "account-a", false).unwrap();
        let restarted = Deny::open(&root).unwrap();
        assert!(!restarted.contains("account-a"));
        assert_eq!(restarted.snapshot().unwrap()["account-a"].generation, cutoff);
        publish(&ctl, DENIED_FILE, "account-b\n").unwrap();
        assert!(Deny::open(&root).is_err(), "initialized state never falls back to legacy");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_or_overflowing_generations_refuse_updates_without_writing() {
        let root = dir("invalid");
        let deny = Deny::open(&root).unwrap();
        for bad in [
            "deny-v1 2\naccount-a\t1\tblocked\n",
            "deny-v1 1\naccount-a\t0\tallowed\n",
            "deny-v1 1\naccount-a\t1\tunknown\n",
            "deny-v1 2\naccount-a\t1\tblocked\naccount-a\t2\tallowed\n",
            "deny-v1 1\nACCOUNT-A\t1\tblocked\n",
            "deny-v1 1\naccount-a\t1\tblocked",
        ] {
            publish(&deny.dir, DENIED_FILE, bad).unwrap();
            assert!(deny.contains("unlisted"));
            assert!(set_denied(&root, "account-b", false).is_err());
            assert_eq!(read_text(&state_file(&deny.dir).unwrap(), MAX_STATE_BYTES).unwrap(), bad);
        }
        let full = format!("deny-v1 1\naccount-a\t{}\tallowed\n", u64::MAX);
        publish(&deny.dir, DENIED_FILE, &full).unwrap();
        assert!(set_denied(&root, "account-a", true).is_err());
        assert_eq!(read_text(&state_file(&deny.dir).unwrap(), MAX_STATE_BYTES).unwrap(), full);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn linked_state_lock_and_control_directory_never_read_or_change_a_foreign_file() {
        use std::os::unix::fs::symlink;
        let root = dir("links");
        let deny = Deny::open(&root).unwrap();
        let outside = root.join("outside");
        std::fs::write(&outside, "deny-v1 0\n").unwrap();
        let ctl = control_dir(&root);
        let state = ctl.join(DENIED_FILE);
        std::fs::remove_file(&state).unwrap();
        symlink(&outside, &state).unwrap();
        assert!(deny.contains("unlisted"));
        assert!(set_denied(&root, "account-a", true).is_err());
        std::fs::remove_file(&state).unwrap();
        std::fs::hard_link(&outside, &state).unwrap();
        assert!(deny.contains("unlisted"));
        std::fs::remove_file(ctl.join(".lock")).unwrap();
        symlink(&outside, ctl.join(".lock")).unwrap();
        assert!(set_denied(&root, "account-a", true).is_err());
        let old = root.join("original");
        std::fs::rename(&ctl, &old).unwrap();
        symlink(&old, &ctl).unwrap();
        assert!(deny.snapshot().is_err());
        assert!(request_unlock(&root, "account-a").is_err());
        assert_eq!(std::fs::read_to_string(outside).unwrap(), "deny-v1 0\n");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn loose_permissions_refuse_both_lookup_and_publication() {
        use std::os::unix::fs::PermissionsExt;
        let root = dir("loose-mode");
        let deny = Deny::open(&root).unwrap();
        let control = control_dir(&root);
        let state = control.join(DENIED_FILE);
        let before = std::fs::read(&state).unwrap();
        for (path, bad, good) in [(&state, 0o666, 0o600), (&control, 0o770, 0o700)] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(bad)).unwrap();
            assert!(deny.snapshot().is_err());
            assert!(set_denied(&root, "account-a", true).is_err());
            assert_eq!(std::fs::read(&state).unwrap(), before);
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(good)).unwrap();
        }
        assert!(!deny.contains("account-a"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_oversized_snapshot_and_a_full_unlock_queue_fail_closed() {
        let root = dir("bounds");
        let deny = Deny::open(&root).unwrap();
        let file = plain(&deny.dir, DENIED_FILE.as_ref(), options().write(true)).unwrap();
        file.set_len(MAX_STATE_BYTES + 1).unwrap();
        assert!(deny.snapshot().is_err());
        assert!(set_denied(&root, "account-a", false).is_err());
        assert_eq!(file.metadata().unwrap().len(), MAX_STATE_BYTES + 1);
        let requests = private_child(&deny.dir, UNLOCK_DIR.as_ref()).unwrap();
        for n in 0..MAX_UNLOCKS {
            requests.create(format!("{n}.req")).unwrap();
        }
        assert!(request_unlock(&root, "account-a").is_err());
        assert_eq!(requests.entries().unwrap().count(), MAX_UNLOCKS);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn files_and_directories_are_private() {
        let d = dir("mode");
        assert_eq!(run(&["deny", "account-a"], &d).0, 0);
        assert_eq!(run(&["unlock", "account-a"], &d).0, 0);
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
    fn an_unreadable_deny_file_closes_access_to_every_account() {
        let d = dir("closed");
        run(&["deny", "account-a"], &d);
        let path = control_dir(&d).join(DENIED_FILE);
        let deny = Deny::open(&d).unwrap();
        // A directory cannot supply either a decision or its generation.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(deny.contains("account-a"));
        assert!(deny.contains("unlisted"));
        assert!(Deny::open(&d).is_err(), "a start with an unreadable list refuses");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_name_is_barred_through_the_accounts_wrapper_and_an_unknown_name_stays_unknown() {
        struct Inner;
        impl Accounts for Inner {
            fn standing(&self, a: &str) -> Option<Standing> {
                (a != "ghost").then_some(Standing { barred: false, epoch: 3, deny_generation: 0 })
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
        assert_eq!(a.standing("account-a"), Some(Standing { barred: false, epoch: 3, deny_generation: 0 }));
        run(&["deny", "ACCOUNT-A"], &d);
        let barred = a.standing("Account-A").unwrap();
        assert!(barred.barred);
        assert_ne!(barred.deny_generation, 0, "a deny changes the epoch, so sessions made before it end");
        run(&["deny", "ghost"], &d);
        assert_eq!(a.standing("ghost"), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
