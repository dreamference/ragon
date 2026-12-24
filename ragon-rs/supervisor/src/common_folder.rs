//! The folder in which the node's service tells the other accounts whom it follows when they cannot
//! enter its state folder ([`crate::macos_launchd::COMMON_DIR`]): `.config/dreamference` in the
//! node's home. `server install` gives it to the service's account, `server uninstall` takes the
//! file of a node that is not paired away (#1738). An account that had it may have put a link anywhere below the home, which is
//! root's, so root takes each level before it looks into it, and follows no link.

use std::ffi::{CString, c_char};
use std::fs::{self, File, Permissions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::json::{self, Value};
use crate::macos_launchd::{FACT_FILE, FACT_KEY};

const ROOT: u32 = 0;

/// The two levels below the node's home, the upper one first.
const LEVELS: [&str; 2] = [".config", "dreamference"];

fn levels(home: &Path) -> [PathBuf; 2] {
    let config = home.join(LEVELS[0]);
    let folder = config.join(LEVELS[1]);
    [config, folder]
}

/// Makes the folder in `home` for the account `uid`, or gives it that of the service that was
/// installed before, without what that one said last: the new service says its own when it starts.
/// The other files there stay as they are, and so does everything when a level is a link. `own`
/// gives one path, and never what a link there names, to an account.
///
/// # Errors
/// A level could not be made or given away, or the former service's word could not be deleted.
pub fn give(home: &Path, uid: u32, own: impl Fn(&Path, u32) -> io::Result<()>) -> io::Result<()> {
    let levels = levels(home);
    let [config, folder] = &levels;
    if levels.iter().any(|level| level.is_symlink()) || fs::symlink_metadata(folder).is_ok_and(|held| held.uid() == uid) {
        return Ok(());
    }
    fs::create_dir_all(home)?;
    fs::set_permissions(home, Permissions::from_mode(0o755))?;
    for level in &levels {
        match fs::create_dir(level) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => own(level, ROOT)?,
        }
        // Only now nobody else can put something in its place.
        if !fs::symlink_metadata(level)?.is_dir() {
            return Err(io::Error::new(io::ErrorKind::NotADirectory, format!("{} is not a folder", level.display())));
        }
        fs::set_permissions(level, Permissions::from_mode(0o755))?;
    }
    forget(home)?;
    own(folder, uid)?;
    own(config, uid)
}

/// Takes away what a service that is uninstalled said in `home`, when its own folder `state` says that
/// the node is not paired. The pairing of another one stays in `state`, so its word stays too: a service
/// from before the first that says it may be installed next, and an account that cannot look into
/// `state` would take that one for one that was never paired (#1744).
///
/// # Errors
/// The file is there and could not be deleted.
pub fn uninstalled(home: &Path, state: &Path) -> io::Result<()> {
    let said = fs::read_to_string(state.join(FACT_FILE)).ok().and_then(|text| json::parse(&text).ok());
    let unpaired = said.is_some_and(|said| matches!(said.get(FACT_KEY), Some(Value::Null)));
    if unpaired { forget(home) } else { Ok(()) }
}

/// Takes away what a service said in `home`.
fn forget(home: &Path) -> io::Result<()> {
    forget_after(home, || ())
}

/// The folder may still be the service account's (#1778): it is opened level by level, no link is
/// followed, and the file goes from the folder that was opened, whatever is at its path by then.
fn forget_after(home: &Path, opened: impl FnOnce()) -> io::Result<()> {
    let mut folder = match File::open(home) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        home => home?,
    };
    for level in LEVELS {
        let name = c_name(level)?;
        // SAFETY: the folder is open and the name ends with a zero byte.
        let below = unsafe { openat(folder.as_raw_fd(), name.as_ptr(), O_DIRECTORY | O_NOFOLLOW) };
        if below < 0 {
            let error = io::Error::last_os_error();
            let nothing = matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) || error.raw_os_error() == Some(ELOOP);
            return if nothing { Ok(()) } else { Err(error) };
        }
        // SAFETY: `openat` just returned it and nothing else has it.
        folder = unsafe { File::from_raw_fd(below) };
    }
    opened();
    let name = c_name(FACT_FILE)?;
    // SAFETY: as above; without a flag it deletes a file or a link, never a folder.
    if unsafe { unlinkat(folder.as_raw_fd(), name.as_ptr(), 0) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(error) }
}

fn c_name(name: &str) -> io::Result<CString> {
    CString::new(name).map_err(io::Error::from)
}

unsafe extern "C" {
    fn openat(folder: i32, name: *const c_char, flags: i32, ...) -> i32;
    fn unlinkat(folder: i32, name: *const c_char, flags: i32) -> i32;
}

// This crate has no libc; the numbers are the systems' own.
#[cfg(target_os = "macos")]
const O_DIRECTORY: i32 = 0x10_0000;
#[cfg(target_os = "macos")]
const O_NOFOLLOW: i32 = 0x100;
#[cfg(target_os = "macos")]
const ELOOP: i32 = 62;
#[cfg(all(not(target_os = "macos"), target_arch = "aarch64"))]
const O_DIRECTORY: i32 = 0o4_0000;
#[cfg(all(not(target_os = "macos"), target_arch = "aarch64"))]
const O_NOFOLLOW: i32 = 0o10_0000;
#[cfg(all(not(target_os = "macos"), not(target_arch = "aarch64")))]
const O_DIRECTORY: i32 = 0o20_0000;
#[cfg(all(not(target_os = "macos"), not(target_arch = "aarch64")))]
const O_NOFOLLOW: i32 = 0o40_0000;
#[cfg(not(target_os = "macos"))]
const ELOOP: i32 = 40;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const UNPAIRED: &str = r#"{"primary": null}"#;
    const PAIRED: &str = r#"{"primary":"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}"#;

    fn home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("ragon-common-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        fs::set_permissions(&home, Permissions::from_mode(0o755)).unwrap();
        home
    }

    /// A node is uninstalled and installed again with another account and a private state folder:
    /// what the former service said is gone, and the new one may say its own. With root the files
    /// really change hands and the new account writes them; without, who gets what is written down.
    #[test]
    fn a_new_install_with_another_account_gets_the_folder_and_not_the_former_fact() {
        let home = home("account");
        let [config, folder] = levels(&home);
        let me = fs::metadata(&home).unwrap().uid();
        let root = me == ROOT;
        let (former, new) = if root { (1001, 1002) } else { (me, me + 1) };
        let given = RefCell::new(Vec::new());
        let own = |at: &Path, uid: u32| {
            given.borrow_mut().push((at.to_path_buf(), uid));
            if root { std::os::unix::fs::lchown(at, Some(uid), None) } else { Ok(()) }
        };
        give(&home, former, own).unwrap();
        let fact = folder.join(FACT_FILE);
        for forgotten in [true, false] {
            fs::write(&fact, PAIRED).unwrap();
            fs::write(folder.join("node-id"), "the node's id").unwrap();
            if root {
                [&config, &folder, &fact].iter().for_each(|at| own(at, former).unwrap());
            }
            if forgotten {
                forget(&home).unwrap();
                assert!(!fact.exists(), "nobody says it any more");
                forget(&home).unwrap();
            }
            given.borrow_mut().clear();
            give(&home, new, own).unwrap();
            assert!(!fact.exists(), "it is not the new service's");
            assert_eq!(fs::read_to_string(folder.join("node-id")).unwrap(), "the node's id");
            // Root holds each level while it works below it, and lets go of the upper one last.
            let steps = [(&config, ROOT), (&folder, ROOT), (&folder, new), (&config, new)].map(|(at, uid)| (at.clone(), uid));
            assert_eq!(*given.borrow(), steps);
            if root {
                use std::os::unix::process::CommandExt;
                let says = |uid| std::process::Command::new("sh").args(["-c", "echo new > \"$0.tmp\" && mv \"$0.tmp\" \"$0\""]).arg(&fact).uid(uid).gid(uid).stderr(std::process::Stdio::null()).status().unwrap().success();
                assert!(says(new), "the new account says its own");
                assert!(!says(former), "the former one no more");
            }
        }
        given.borrow_mut().clear();
        fs::write(&fact, PAIRED).unwrap();
        if root {
            [&config, &folder].iter().for_each(|at| own(at, new).unwrap());
        }
        given.borrow_mut().clear();
        give(&home, if root { new } else { me }, own).unwrap();
        assert!(fact.exists() && given.borrow().is_empty(), "installed again with the same account: as it was");
        fs::remove_dir_all(&home).unwrap();
    }

    /// #1744: the pairing outlives the uninstall, so what the other accounts know of it does too.
    #[test]
    fn an_uninstall_leaves_the_word_of_a_paired_node_and_takes_that_of_another_one() {
        let home = home("uninstalled");
        let (fact, state) = (levels(&home)[1].join(FACT_FILE), home.join("node"));
        fs::create_dir_all(fact.parent().unwrap()).unwrap();
        fs::create_dir_all(&state).unwrap();
        for (said, stays) in [(Some(PAIRED), true), (Some(UNPAIRED), false), (Some("{"), true), (None, true)] {
            fs::write(&fact, said.unwrap_or(PAIRED)).unwrap();
            let _ = fs::remove_file(state.join(FACT_FILE));
            if let Some(said) = said {
                fs::write(state.join(FACT_FILE), said).unwrap();
            }
            uninstalled(&home, &state).unwrap();
            assert_eq!(fact.exists(), stays, "{said:?}");
        }
        fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_link_that_an_account_left_there_is_not_followed() {
        for level in [0, 1] {
            let home = home(&format!("link-{level}"));
            let elsewhere = home.join("elsewhere");
            fs::create_dir_all(elsewhere.join("dreamference")).unwrap();
            let facts = [elsewhere.join(FACT_FILE), elsewhere.join("dreamference").join(FACT_FILE)];
            facts.iter().for_each(|fact| fs::write(fact, PAIRED).unwrap());
            let link = &levels(&home)[level];
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&elsewhere, link).unwrap();
            let me = fs::metadata(&home).unwrap().uid();
            let touched = RefCell::new(Vec::new());
            let own = |at: &Path, _: u32| {
                touched.borrow_mut().push(at.to_path_buf());
                Ok(())
            };
            give(&home, me + 1, own).unwrap();
            forget(&home).unwrap();
            assert!(facts.iter().all(|fact| fact.exists()), "nothing behind the link changes");
            assert!(touched.borrow().iter().all(|at| levels(&home).contains(at)), "{touched:?}");
            assert!(link.is_symlink());
            fs::remove_dir_all(&home).unwrap();
        }
    }

    /// #1778: at the uninstall the folder is still the service account's, which may put a link in its
    /// place between the check and the deletion.
    #[test]
    fn a_folder_that_is_exchanged_during_the_uninstall_loses_nothing() {
        for level in [0, 1] {
            let home = home(&format!("exchanged-{level}"));
            let [_, folder] = levels(&home);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(FACT_FILE), PAIRED).unwrap();
            let elsewhere = home.join("elsewhere");
            fs::create_dir_all(elsewhere.join("dreamference")).unwrap();
            let facts = [elsewhere.join(FACT_FILE), elsewhere.join("dreamference").join(FACT_FILE)];
            facts.iter().for_each(|fact| fs::write(fact, PAIRED).unwrap());
            let (checked, aside) = (&levels(&home)[level], home.join("aside"));
            forget_after(&home, || {
                fs::rename(checked, &aside).unwrap();
                std::os::unix::fs::symlink(&elsewhere, checked).unwrap();
            })
            .unwrap();
            assert!(facts.iter().all(|fact| fact.exists()), "level {level}: another folder's file is deleted");
            let was = if level == 0 { aside.join("dreamference") } else { aside };
            assert!(!was.join(FACT_FILE).exists(), "level {level}: the checked folder's file stays");
            fs::remove_dir_all(&home).unwrap();
        }
    }
}
