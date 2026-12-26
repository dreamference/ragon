//! What the service of a Windows node believes beside its state folder: the folder they lie in, the web
//! home, the sidecars' settings and their own folders. `server install` looks at them, closes them and
//! looks again, before the service runs. install.ps1 does the same to the whole tree. Closing takes
//! rights and gives none (`kept_rights`): who could not read something before cannot afterwards.
//!
//! Another administrator of the same computer may have installed the node: what belongs to an account
//! that is one now is taken over, and said. Every other owner is refused, with the way to go on.

use std::path::{Path, PathBuf};

use crate::kept_rights::{CHANGES_IT, Entry, List, below, closed, plain, private, readable, sddl};
use crate::sidecar_run::{
    Access, SID_ADMINISTRATORS, SID_SYSTEM, is_there, nobody_else_writes, only_theirs,
};

const BELIEVED: &str =
    "The node's service would believe what is in it. Look at it, move it away, then install again";

/// `folder`, and with `deep` all in it: nothing where there is none. A link is refused, not followed.
fn places(folder: &Path, deep: bool) -> Result<Vec<PathBuf>, String> {
    if !is_there(folder)? {
        return Ok(Vec::new());
    }
    let (mut found, mut next) = (vec![folder.to_path_buf()], 0);
    while deep && next < found.len() {
        let place = found[next].clone();
        next += 1;
        if !place.is_dir() {
            continue;
        }
        let told = |e: std::io::Error| format!("{}: {e}", place.display());
        for entry in std::fs::read_dir(&place).map_err(told)? {
            let path = entry.map_err(told)?.path();
            if is_there(&path)? {
                found.push(path);
            }
        }
    }
    Ok(found)
}

/// Who may own what the service believes.
pub struct Trust<'a> {
    /// They may also change it.
    pub sids: &'a [&'a str],
    /// Whether an account that is none of them is an administrator of this computer. Asked only then.
    pub administrator: &'a dyn Fn(&str) -> Result<bool, String>,
    /// Who alone may read what is in the folder once it is closed; empty where others may read.
    pub readers: &'a [&'a str],
}

/// How far the closing of a private folder goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reach {
    /// The folder itself: the service may be at work in it.
    Itself,
    /// Also who else may read what is in it: the service is stopped.
    Readers,
    /// All in it, its owners too: the service never ran.
    All,
}

/// What a look found in another administrator's or the installer's name: the place and the owner.
pub type Theirs = Vec<(PathBuf, String)>;

/// What to do about an owner that nothing is known of.
fn way_on(place: &Path) -> String {
    format!(
        "If that account was an administrator of this computer and all in it is as they left it, `icacls \"{}\" /setowner *{SID_ADMINISTRATORS}` in an elevated shell gives it to the Administrators, then install or update again",
        place.display()
    )
}

/// What to say of the `places` that stay as they are although neither `trust` nor an administrator owns
/// them: whoever owns a file can always open it to others. One line for each owner.
fn strangers(places: &[(PathBuf, String)], trust: &Trust) -> Vec<String> {
    let mut found: Vec<(&str, &Path, usize)> = Vec::new();
    for (place, owner) in places {
        if trust.sids.contains(&owner.as_str()) {
            continue;
        }
        match found.iter_mut().find(|(sid, ..)| sid == owner) {
            Some((_, _, count)) => *count += 1,
            None => found.push((owner, place, 1)),
        }
    }
    found.retain(|(owner, ..)| !matches!((trust.administrator)(owner), Ok(true)));
    found
        .into_iter()
        .map(|(owner, first, count)| {
            format!(
                "{}: it belongs to {owner}, no administrator of this computer that is known, as do {} more beside it. It is kept, and that account can still change it and let others in. `icacls \"{}\" /setowner *{SID_ADMINISTRATORS}` in an elevated shell gives it to the Administrators",
                first.display(),
                count - 1,
                first.display()
            )
        })
        .collect()
}

/// Whether one of `trusted` owns each of `places` and nobody else may change it. Until they are `closed`
/// a folder may admit others by what it inherits; what they made in it is theirs, and refused for that.
fn look(
    places: &[PathBuf],
    closed: bool,
    trust: &Trust,
    rights: impl Fn(&Path) -> Result<Access, String>,
) -> Result<Theirs, String> {
    let mut theirs = Vec::new();
    for place in places {
        let Access {
            owner, mut aces, ..
        } = rights(place)?;
        if !closed && place.is_dir() {
            aces.clear();
        }
        let refused = |why: String| format!("{}: {why}. {BELIEVED}", place.display());
        let mut trusted = trust.sids.to_vec();
        if !trusted.contains(&owner.as_str()) {
            let known = (trust.administrator)(&owner)
                .map_err(|why| refused(format!("whose it is ({owner}) is not known: {why}")))?;
            if !known {
                let why = only_theirs(&owner, &[], &trusted).err().unwrap_or_default();
                return Err(format!("{}. {}", refused(why), way_on(place)));
            }
            trusted.push(&owner);
        }
        nobody_else_writes(&aces, &trusted).map_err(refused)?;
        let reads = |(kind, sid, mask): &&(u8, String, u32)| {
            *kind == 0 && *mask != 0 && !trust.readers.contains(&sid.as_str())
        };
        if let (true, false, Some((_, sid, _))) =
            (closed, trust.readers.is_empty(), aces.iter().find(reads))
        {
            return Err(refused(format!("another account ({sid}) may read it")));
        }
        if ![SID_SYSTEM, SID_ADMINISTRATORS].contains(&owner.as_str()) {
            theirs.push((place.clone(), owner));
        }
    }
    Ok(theirs)
}

/// Looks at `folder`, `deep` or by itself, has `close` make and close it (told what in it does not
/// belong to SYSTEM or the Administrators), and looks again.
pub fn close_between(
    folder: &Path,
    deep: bool,
    trust: &Trust,
    rights: impl Fn(&Path) -> Result<Access, String>,
    close: impl FnOnce(&Theirs) -> Result<(), String>,
) -> Result<(), String> {
    let theirs = look(&places(folder, deep)?, false, trust, &rights)?;
    close(&theirs)?;
    let now = places(folder, deep)?;
    if now.is_empty() {
        return Err(format!(
            "{}: it is gone since the install closed it",
            folder.display()
        ));
    }
    look(&now, true, trust, &rights).map(|_| ())
}

/// The folder that the state folder lies in: whoever may write there puts a web home or settings beside
/// it, or takes the state folder away. One that is the node's own (`ours`) is closed; another one may
/// hold other people's files, so it is refused and left alone.
pub fn close_root(
    root: &Path,
    ours: bool,
    trust: &Trust,
    rights: impl Fn(&Path) -> Result<Access, String>,
    close: impl FnOnce(&Theirs) -> Result<(), String>,
) -> Result<(), String> {
    if !is_there(root)? {
        return Err(format!("{}: it is not there", root.display()));
    }
    let now = rights(root)?;
    if let (Err(why), false) = (nobody_else_writes(&now.aces, trust.sids), ours) {
        return Err(format!(
            "{}: {why}, and the node's service would believe what is put there. Give --state-dir a folder inside one that only administrators change",
            root.display()
        ));
    }
    close_between(root, false, trust, rights, |theirs| {
        if ours { close(theirs) } else { Ok(()) }
    })
}

fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

fn sorted(entries: &[Entry]) -> Vec<Entry> {
    let mut entries = entries.to_vec();
    entries.sort();
    entries
}

fn told(place: &Path, why: impl std::fmt::Display) -> String {
    format!("{}: {why}", place.display())
}

/// What is directly in `folder`, and whether each is a folder. Links are passed over.
fn within(folder: &Path) -> Result<Vec<(PathBuf, bool)>, String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).map_err(|e| told(folder, e))? {
        let place = entry.map_err(|e| told(folder, e))?.path();
        match place.symlink_metadata() {
            Ok(data) if data.file_type().is_symlink() => {}
            Ok(data) => found.push((place, data.is_dir())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(told(&place, e)),
        }
    }
    Ok(found)
}

/// Closes the node's own folder `root`, whose entries were `before`, and what takes its access list
/// from there. Each list is set by itself: setting one the usual way has Windows hand the entries
/// down, also to what was shut to an account without being cut off. Links are passed over, and so is
/// `apart`, which is looked at and closed by itself. Tells whose the rest is. `listed` reads a place's
/// owner and list, `set` sets the list; what cannot be read is not set.
pub fn close_tree(
    root: &Path,
    before: &[Entry],
    service: &str,
    apart: &[PathBuf],
    listed: impl Fn(&Path) -> Result<(String, List), String>,
    set: impl Fn(&Path, &str) -> Result<(), String>,
) -> Result<Theirs, String> {
    let mut owners = Vec::new();
    let now = listed(root)?.1;
    let after = closed(before, service).map_err(|why| told(root, why))?;
    if !now.protected || sorted(&now.entries) != sorted(&after) {
        set(root, &sddl(true, &after))?;
    }
    let mut next = vec![(root.to_path_buf(), after)];
    while let Some((folder, above)) = next.pop() {
        for (place, is_folder) in within(&folder)? {
            if apart.iter().any(|one| same(one, &place)) {
                continue;
            }
            let (owner, list) = listed(&place)?;
            owners.push((place.clone(), owner));
            if list.protected {
                continue;
            }
            readable(&list.entries).map_err(|why| told(&place, why))?;
            let after = below(&above, &list.entries, service, is_folder);
            if sorted(&list.entries) != sorted(&after) {
                set(&place, &sddl(false, &after))?;
            }
            if is_folder {
                next.push((place, after));
            }
        }
    }
    Ok(owners)
}

/// Takes from all that is in the private `folder` the entries that let another account in, and reads
/// back what is left. Closing the folder does not reach them: a file that is cut off from it, or has an
/// entry of its own, keeps its list, and opens by its full path. With `all` every such entry goes. Else
/// one stays by which an account changes it that is neither in `trusted` nor its owner in `theirs`, for
/// the look afterwards to refuse. Links are passed over. Tells what was changed.
pub fn shut_out(
    folder: &Path,
    all: bool,
    service: &str,
    trusted: &[&str],
    theirs: &Theirs,
    listed: impl Fn(&Path) -> Result<(String, List), String>,
    set: impl Fn(&Path, &str) -> Result<(), String>,
) -> Result<Vec<PathBuf>, String> {
    let (mut changed, mut next) = (Vec::new(), vec![folder.to_path_buf()]);
    while let Some(folder) = next.pop() {
        for (place, is_folder) in within(&folder)? {
            let its_owners = |sid: &str| theirs.iter().any(|(p, o)| *p == place && o == sid);
            let goes = |entry: &Entry| {
                all || plain(entry.mask) & CHANGES_IT == 0
                    || trusted.contains(&entry.sid.as_str())
                    || its_owners(&entry.sid)
            };
            let list = listed(&place)?.1;
            let left = private(&list.entries, service, goes).map_err(|why| told(&place, why))?;
            if left != list.entries {
                set(&place, &sddl(list.protected, &left))?;
                if sorted(&listed(&place)?.1.entries) != sorted(&left) {
                    return Err(told(&place, "its access list is not the one just set"));
                }
                changed.push(place.clone());
            }
            if is_folder {
                next.push(place);
            }
        }
    }
    Ok(changed)
}

#[cfg(windows)]
mod on_windows {
    use super::{
        List, Reach, Theirs, Trust, close_between, close_root, close_tree, look, places, same,
        shut_out, strangers,
    };
    use crate::kept_rights::{judged, passed_on};
    use crate::sidecar::SETTINGS_FILE;
    use crate::sidecar_run::{
        Access, SID_ADMINISTRATORS, SID_SYSTEM, dacl_is_private, no_link_in, private_dir_args, win,
    };
    use std::path::{Path, PathBuf};

    /// Windows' own account for its files: it owns `Program Files`, and may change all there.
    const SID_TRUSTED_INSTALLER: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

    fn icacls(folder: &Path, args: &[&str]) -> Result<(), String> {
        let out = std::process::Command::new("icacls")
            .arg(folder)
            .args(args)
            .output()
            .map_err(|e| format!("icacls: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        Err(format!(
            "{}: icacls: {}",
            folder.display(),
            String::from_utf8_lossy(&out.stdout).trim()
        ))
    }

    fn listed(place: &Path) -> Result<(String, List), String> {
        win::listed(place).map(|(access, list)| (access.owner, list))
    }

    /// The accounts of this node: the service's and the one that installs or updates it.
    struct Accounts {
        service: String,
        installer: String,
    }

    impl Accounts {
        fn of(account: &str) -> Result<Self, String> {
            Ok(Self {
                service: win::account_sid(account)?,
                installer: crate::windows_service::current_user_sid().map_err(|e| e.to_string())?,
            })
        }

        fn trusted(&self) -> [&str; 4] {
            [
                SID_SYSTEM,
                SID_ADMINISTRATORS,
                &self.service,
                &self.installer,
            ]
        }

        /// Gives the Administrators what an administrator's own account has: whoever stops being one
        /// could otherwise still open it to others.
        fn take(&self, theirs: &Theirs) -> Result<(), String> {
            for (place, owner) in theirs.iter().filter(|(_, owner)| *owner != self.service) {
                icacls(place, &["/setowner", &format!("*{SID_ADMINISTRATORS}")])?;
                if *owner != self.installer {
                    println!(
                        "{}: it belonged to {owner}, an administrator of this computer, and belongs to the Administrators now",
                        place.display()
                    );
                }
            }
            Ok(())
        }
    }

    /// Makes `folder` closed from its first moment, or gives the reason; one that is there stays.
    fn make(folder: &Path) -> Result<bool, String> {
        if super::is_there(folder)? {
            return Ok(false);
        }
        if let Some(above) = folder.parent() {
            std::fs::create_dir_all(above).map_err(|e| format!("{}: {e}", above.display()))?;
        }
        crate::state_renewal::make_closed(folder)
            .map(|()| true)
            .map_err(|e| format!("{}: {e}", folder.display()))
    }

    /// Closes the folder that `state_dir` lies in, and what the service reads there whatever sidecars are
    /// installed. Run before the state folder itself is closed. `sidecars` are the sidecars' own folders,
    /// which are left as they are: the install looks at each before it closes it.
    pub fn close(state_dir: &Path, account: &str, sidecars: &[PathBuf]) -> Result<(), String> {
        let state_dir =
            std::path::absolute(state_dir).map_err(|e| format!("{}: {e}", state_dir.display()))?;
        let Some(root) = state_dir.parent() else {
            return Ok(());
        };
        let accounts = Accounts::of(account)?;
        let trusted = accounts.trusted();
        let trust = Trust {
            sids: &trusted,
            administrator: &win::is_administrator,
            readers: &[],
        };
        win::enable_backup();
        no_link_in(&state_dir)?;
        let made = make(root)?;
        let ours = made
            || crate::cli::default_state_dir()
                .parent()
                .is_some_and(|own| same(own, root));
        // What a new folder would have taken over; else what the folder has.
        let before = match root.parent() {
            Some(above) if made => passed_on(&win::listed(above)?.1.entries, true),
            _ => win::listed(root)?.1.entries,
        };
        let settings = root.join(SETTINGS_FILE);
        let web = crate::node_home::web_home(&state_dir);
        let of_the_settings = || look(&places(&settings, false)?, true, &trust, win::rights);
        // Looked at while others could still write it, if they could: afterwards that shows no more.
        let theirs = of_the_settings()?;
        let mut above = trusted.to_vec();
        above.push(SID_TRUSTED_INSTALLER);
        let above = Trust {
            sids: &above,
            administrator: &win::is_administrator,
            readers: &[],
        };
        let on_it = |place: &Path| -> Result<Access, String> {
            let (access, list) = win::listed(place)?;
            Ok(Access {
                aces: judged(&list.entries),
                ..access
            })
        };
        close_root(root, ours, &above, on_it, |theirs| {
            let mut apart = vec![state_dir.clone(), web.clone(), settings.clone()];
            apart.extend_from_slice(sidecars);
            let kept = close_tree(
                root,
                &before,
                &accounts.service,
                &apart,
                listed,
                win::set_list,
            )?;
            strangers(&kept, &trust)
                .iter()
                .for_each(|line| println!("{line}"));
            accounts.take(theirs)
        })?;
        accounts.take(&theirs)?;
        of_the_settings()?;
        // It never takes over who may read the folder it lies in.
        make(&state_dir)?;
        close_folder(&web, account, Reach::All)
    }

    /// Makes one folder private to the service, SYSTEM and the Administrators, who own it from then on, and
    /// reads back what it has. `reach` tells how much of what is in it is looked at and closed too.
    pub fn close_folder(folder: &Path, account: &str, reach: Reach) -> Result<(), String> {
        let accounts = Accounts::of(account)?;
        let (service, installer) = (&accounts.service, &accounts.installer);
        win::enable_backup();
        no_link_in(folder)?;
        close_between(
            folder,
            reach == Reach::All,
            &Trust {
                sids: &accounts.trusted(),
                administrator: &win::is_administrator,
                readers: &[SID_SYSTEM, SID_ADMINISTRATORS, service],
            },
            win::rights,
            |theirs| {
                let made = make(folder)?;
                accounts.take(theirs)?;
                let args = private_dir_args(folder, account).split_off(1);
                icacls(folder, &args.iter().map(String::as_str).collect::<Vec<_>>())?;
                if made && ![SID_SYSTEM, service].contains(&installer.as_str()) {
                    icacls(folder, &["/remove:g", &format!("*{installer}")])?;
                }
                icacls(folder, &["/setowner", &format!("*{SID_ADMINISTRATORS}")])?;
                if reach == Reach::Itself {
                    return Ok(());
                }
                let all = reach == Reach::Readers;
                let trusted = accounts.trusted();
                let shut = shut_out(
                    folder,
                    all,
                    service,
                    &trusted,
                    theirs,
                    listed,
                    win::set_list,
                )?;
                if let Some(first) = shut.first() {
                    println!(
                        "{}: other accounts were let in here, as in {} more below {}; now only the service, SYSTEM and the Administrators are",
                        first.display(),
                        shut.len() - 1,
                        folder.display()
                    );
                }
                Ok(())
            },
        )?;
        let (protected, aces) = win::dacl(folder)?;
        dacl_is_private(protected, &aces, service)
            .map_err(|why| format!("{}: not private: {why}", folder.display()))
    }
}
#[cfg(windows)]
pub use on_windows::{close, close_folder};

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const SERVICE: &str = "S-1-5-80-1";
    const SOMEBODY: &str = "S-1-5-21-7";
    const USERS: &str = "S-1-5-32-545";
    const TRUSTED: Trust = Trust {
        sids: &[SID_SYSTEM, SID_ADMINISTRATORS, SERVICE],
        administrator: &|_| Ok(false),
        readers: &[],
    };
    const MODIFY: u32 = 0x0013_01BF;
    const READ: u32 = 0x0012_00A9;

    fn access(owner: &str, aces: &[(&str, u32)]) -> Result<Access, String> {
        Ok(Access {
            owner: owner.into(),
            aces: aces
                .iter()
                .map(|(sid, mask)| (0, (*sid).into(), *mask))
                .collect(),
            file: (0, 0),
            content: None,
        })
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("beside-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("web/.config/dreamference")).unwrap();
        std::fs::write(dir.join("web/.config/dreamference/config.toml"), "").unwrap();
        dir
    }

    #[test]
    fn a_folder_of_the_service_is_closed_only_when_all_in_it_is_the_nodes() {
        let dir = folder("owner");
        let web = dir.join("web");
        // Open to the users before it is closed, as what is new in `ProgramData` is.
        let run = |deep: bool, theirs: &str| {
            let closed = Cell::new(false);
            let rights = |place: &Path| {
                let owner = if place.ends_with(theirs) {
                    SOMEBODY
                } else {
                    SID_ADMINISTRATORS
                };
                access(
                    owner,
                    if closed.get() || place.is_file() {
                        &[(SERVICE, MODIFY), (USERS, READ)]
                    } else {
                        &[(USERS, MODIFY)]
                    },
                )
            };
            let done = close_between(&web, deep, &TRUSTED, rights, |_| {
                closed.set(true);
                Ok(())
            });
            (done, closed.get())
        };
        assert_eq!(run(true, "nobody's"), (Ok(()), true));
        for theirs in ["web", ".config", "dreamference", "config.toml"] {
            let (done, closed) = run(true, theirs);
            assert!(done.unwrap_err().contains(&format!(
                "{theirs}: it belongs to another account ({SOMEBODY})"
            )));
            assert!(!closed, "refused before anything was changed");
        }
        // Between two starts of a running node only the folder itself is looked at.
        assert!(run(false, "web").0.is_err() && run(false, "config.toml").0.is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_another_administrator_left_is_taken_over_and_any_other_owner_is_told_the_way_on() {
        const FORMER: &str = "S-1-5-21-8";
        let dir = folder("former");
        let web = dir.join("web");
        let asked = Cell::new(0);
        let administrator = |sid: &str| {
            asked.set(asked.get() + 1);
            match sid {
                FORMER => Ok(true),
                "S-1-5-21-9" => Err("the group cannot be read".to_string()),
                _ => Ok(false),
            }
        };
        let trust = Trust {
            sids: TRUSTED.sids,
            administrator: &administrator,
            readers: &[],
        };
        // Whose `config.toml` is, and who else may change it.
        let run = |owner: &str, other: &str| {
            let taken = std::cell::RefCell::new(Vec::new());
            let rights = |place: &Path| {
                let owner = if place.is_file() && taken.borrow().is_empty() {
                    owner
                } else {
                    SID_SYSTEM
                };
                access(owner, &[(other, MODIFY)])
            };
            let done = close_between(&web, true, &trust, rights, |theirs| {
                taken.borrow_mut().extend(theirs.iter().cloned());
                Ok(())
            });
            (done, taken.into_inner())
        };
        // Spelled as the look finds it.
        let file = [".config", "dreamference", "config.toml"]
            .iter()
            .fold(web.clone(), |above, name| above.join(name));
        assert_eq!(run(SID_ADMINISTRATORS, SERVICE), (Ok(()), Vec::new()));
        assert_eq!(asked.get(), 0, "nobody is asked about without a need");
        let (done, taken) = run(FORMER, SERVICE);
        assert_eq!((done, taken), (Ok(()), vec![(file.clone(), FORMER.into())]));
        // An administrator who does not own it, and everybody else, may not change it.
        assert!(run(SID_SYSTEM, FORMER).0.unwrap_err().contains(FORMER));
        assert!(run(FORMER, SOMEBODY).0.unwrap_err().contains(SOMEBODY));
        for (owner, says) in [
            (SOMEBODY, "another account"),
            ("S-1-5-21-9", "is not known"),
        ] {
            let (done, taken) = run(owner, SERVICE);
            let why = done.unwrap_err();
            assert!(why.contains(says) && why.contains(owner), "{why}");
            assert!(taken.is_empty(), "refused before anything was changed");
            let way = format!("icacls \"{}\" /setowner *S-1-5-32-544", file.display());
            assert_eq!(why.contains(&way), owner == SOMEBODY, "{why}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_stays_with_an_unknown_owner_is_told_once_for_each() {
        let place = |name: &str, owner: &str| (PathBuf::from(name), owner.to_string());
        let administrator = |sid: &str| match sid {
            "S-1-5-21-8" => Ok(true),
            "S-1-5-21-9" => Err("the group cannot be read".to_string()),
            _ => Ok(false),
        };
        let trust = Trust {
            sids: TRUSTED.sids,
            administrator: &administrator,
            readers: &[],
        };
        let known = [
            place("a", SID_SYSTEM),
            place("b", SERVICE),
            place("c", "S-1-5-21-8"),
        ];
        assert_eq!(strangers(&known, &trust), Vec::<String>::new());
        let others = [
            place("d", SOMEBODY),
            place("e", SOMEBODY),
            place("f", "S-1-5-21-9"),
        ];
        let said = strangers(&[&known[..], &others[..]].concat(), &trust);
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said[0].starts_with("d: ") && said[0].contains(SOMEBODY));
        assert!(said[0].contains("1 more") && said[0].contains("icacls \"d\" /setowner"));
        assert!(said[1].starts_with("f: ") && said[1].contains("S-1-5-21-9"));
    }

    #[test]
    fn a_folder_of_the_service_that_others_change_after_it_is_closed_is_refused() {
        let dir = folder("after");
        let web = dir.join("web");
        let admits = |mask: u32| {
            close_between(
                &web,
                true,
                &TRUSTED,
                |_| access(SID_SYSTEM, &[(USERS, mask)]),
                |_| Ok(()),
            )
        };
        // A file that others may write is refused at the first look, a folder at the second.
        assert!(admits(MODIFY).unwrap_err().contains(USERS));
        assert_eq!(admits(READ), Ok(()));
        std::fs::remove_file(web.join(".config/dreamference/config.toml")).unwrap();
        assert!(admits(MODIFY).unwrap_err().contains(USERS));
        // One that somebody puts there between the looks is theirs.
        let late = web.join("late");
        let rights = |place: &Path| access(if place == late { SOMEBODY } else { SID_SYSTEM }, &[]);
        let put = |_: &Theirs| std::fs::write(&late, "").map_err(|e| e.to_string());
        assert!(
            close_between(&web, true, &TRUSTED, rights, put)
                .unwrap_err()
                .contains(SOMEBODY)
        );
        let gone = |_: &Theirs| std::fs::remove_dir_all(&web).map_err(|e| e.to_string());
        let own = |_: &Path| access(SID_SYSTEM, &[]);
        assert!(
            close_between(&web, true, &TRUSTED, own, gone)
                .unwrap_err()
                .contains("it is gone")
        );
        // What cannot be read is refused, not passed over.
        let unread = |_: &Path| Err("its access list cannot be read".to_string());
        assert!(close_between(&dir, true, &TRUSTED, unread, |_| Ok(())).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Access lists by place, as Windows would keep them.
    struct Lists(std::cell::RefCell<std::collections::HashMap<PathBuf, List>>);

    impl Lists {
        fn read(&self, place: &Path) -> Result<(String, List), String> {
            let none = format!("{}: its access list cannot be read", place.display());
            let list = self.0.borrow().get(place).cloned().ok_or(none)?;
            Ok((SID_SYSTEM.into(), list))
        }

        /// Takes the entries that `sddl` spells: it names each account and mask once.
        fn set(&self, place: &Path, sddl: &str) -> Result<(), String> {
            let mut lists = self.0.borrow_mut();
            let list = lists.get_mut(place).unwrap();
            list.entries
                .retain(|e| sddl.contains(&format!("{:#x};;;{})", e.mask, e.sid)));
            Ok(())
        }

        fn rights(&self, place: &Path) -> Result<Access, String> {
            let (owner, list) = self.read(place)?;
            let aces: Vec<_> = list.entries.iter().map(|e| (&*e.sid, e.mask)).collect();
            access(&owner, &aces)
        }
    }

    fn entry(flags: u8, sid: &str, mask: u32) -> Entry {
        Entry {
            kind: 0,
            flags,
            sid: sid.into(),
            mask,
        }
    }

    #[test]
    fn what_is_kept_in_a_private_folder_is_closed_to_other_readers_too() {
        const READERS: Trust = Trust {
            readers: TRUSTED.sids,
            ..TRUSTED
        };
        let dir = folder("kept");
        let web = dir.join("web");
        let (config, below) = (
            web.join(".config"),
            web.join(".config").join("dreamference"),
        );
        let (file, tight) = (below.join("config.toml"), below.join("tight"));
        std::fs::write(&tight, "").unwrap();
        let own = |sid: &str| entry(3, sid, 0x001F_01FF);
        let list = |protected: bool, entries: &[Entry]| List {
            protected,
            entries: entries.to_vec(),
        };
        // A folder with an entry of its own, a file cut off from it, and one that is tight already.
        let start = |mask: u32| {
            Lists(std::cell::RefCell::new(
                [
                    (web.clone(), list(true, &[own(SERVICE)])),
                    (
                        config.clone(),
                        list(false, &[own(SERVICE), entry(3, USERS, READ)]),
                    ),
                    (below.clone(), list(false, &[own(SERVICE)])),
                    (
                        file.clone(),
                        list(true, &[own(SID_SYSTEM), entry(0, SOMEBODY, mask)]),
                    ),
                    (tight.clone(), list(true, &[own(SID_SYSTEM)])),
                ]
                .into(),
            ))
        };
        let run = |lists: &Lists, all: bool, theirs: &Theirs| {
            let changed = std::cell::RefCell::new(Vec::new());
            let done = close_between(
                &web,
                true,
                &READERS,
                |p| lists.rights(p),
                |_| {
                    *changed.borrow_mut() = shut_out(
                        &web,
                        all,
                        SERVICE,
                        TRUSTED.sids,
                        theirs,
                        |p| lists.read(p),
                        |p, text| lists.set(p, text),
                    )?;
                    Ok(())
                },
            );
            (done, changed.into_inner())
        };
        let lists = start(READ);
        let kept = lists.read(&tight).unwrap();
        assert_eq!(
            run(&lists, false, &Vec::new()),
            (Ok(()), vec![config.clone(), file.clone()])
        );
        assert_eq!(lists.read(&tight).unwrap(), kept, "nobody is let in anew");
        assert_eq!(lists.read(&file).unwrap().1, list(true, &[own(SID_SYSTEM)]));
        assert_eq!(run(&lists, false, &Vec::new()), (Ok(()), Vec::new()));
        // Left open, by a closing that does not reach it, it is refused.
        let lists = start(READ);
        let done = close_between(&web, true, &READERS, |p| lists.rights(p), |_| Ok(()));
        let why = done.unwrap_err();
        assert!(why.contains(USERS) && why.contains("may read it"), "{why}");
        // Whoever could change it: refused before a first install, shut out by an update.
        let shut = |lists: &Lists, all: bool, theirs: &Theirs| {
            shut_out(
                &web,
                all,
                SERVICE,
                TRUSTED.sids,
                theirs,
                |p| lists.read(p),
                |p, text| lists.set(p, text),
            )
            .unwrap()
            .contains(&file)
        };
        assert!(!shut(&start(MODIFY), false, &Vec::new()));
        assert!(shut(&start(MODIFY), true, &Vec::new()));
        assert!(shut(
            &start(MODIFY),
            false,
            &vec![(file.clone(), SOMEBODY.into())]
        ));
        assert!(run(&start(MODIFY), false, &Vec::new()).0.is_err());
        // A list that Windows did not take is no success.
        let lists = start(READ);
        let nothing = |_: &Path, _: &str| Ok(());
        let read = |p: &Path| lists.read(p);
        let done = shut_out(&web, true, SERVICE, &[], &Vec::new(), read, nothing);
        assert!(done.unwrap_err().contains("not the one just set"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_place_whose_access_list_cannot_be_read_is_not_given_another() {
        let dir = folder("unread");
        let web = dir.join("web");
        let open = List {
            protected: false,
            entries: vec![entry(19, USERS, MODIFY)],
        };
        for unread in [&dir, &web] {
            let set = std::cell::RefCell::new(Vec::new());
            let read = |place: &Path| {
                if place == unread {
                    return Err("whether it inherits its access list cannot be read".to_string());
                }
                Ok((SID_SYSTEM.to_string(), open.clone()))
            };
            let write = |place: &Path, _: &str| {
                set.borrow_mut().push(place.to_path_buf());
                Ok(())
            };
            let done = close_tree(&dir, &open.entries, SERVICE, &[], read, write);
            assert!(done.unwrap_err().contains("cannot be read"));
            assert!(!set.borrow().iter().any(|place| place.starts_with(unread)));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_a_folder_or_in_it_is_refused() {
        let dir = folder("link");
        let own = |_: &Path| access(SID_SYSTEM, &[]);
        let refused = |place: &Path, deep: bool| {
            let done = close_between(place, deep, &TRUSTED, own, |_| {
                panic!("closed what the link names")
            });
            assert!(
                done.unwrap_err().contains("it is a link"),
                "{}",
                place.display()
            );
        };
        std::os::unix::fs::symlink(dir.join("web"), dir.join("bridge")).unwrap();
        refused(&dir.join("bridge"), false);
        refused(&dir, true);
        std::fs::remove_file(dir.join("bridge")).unwrap();
        std::os::unix::fs::symlink(dir.join("gone"), dir.join("web/.config/link")).unwrap();
        refused(&dir.join("web"), true);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Elevated (a box proof): the real access lists, with the current user as the service's account.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs an administrator: run by the box proof of `server install`"]
    fn on_windows_the_folders_beside_the_state_folder_are_closed_or_refused() {
        let run = |program: &str, args: &[&str]| {
            let out = std::process::Command::new(program)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{program} {args:?}: {}",
                String::from_utf8_lossy(&out.stdout)
            );
        };
        let base = std::env::temp_dir().join(format!("beside-state-win-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (root, state) = (base.join("Ragon"), base.join("Ragon").join("node"));
        let me = std::env::var("USERNAME").unwrap();
        close(&state, &me, &[]).unwrap();
        close(&state, &me, &[]).unwrap();
        let web = root.join("web");
        assert!(web.is_dir(), "made with no sidecar installed");
        let named = |path: &Path| path.display().to_string();
        // Another owner, of the folder and of a file in it.
        let file = web.join("config.toml");
        std::fs::write(&file, "").unwrap();
        for place in [&file, &web] {
            run("icacls", &[&named(place), "/setowner", "*S-1-5-32-546"]);
            assert!(
                close(&state, &me, &[])
                    .unwrap_err()
                    .contains("S-1-5-32-546"),
                "{}",
                place.display()
            );
            run("icacls", &[&named(place), "/setowner", "*S-1-5-32-544"]);
        }
        close(&state, &me, &[]).unwrap();
        // A junction in its place, and one in place of a sidecar's folder.
        std::fs::rename(&web, base.join("elsewhere")).unwrap();
        run(
            "cmd",
            &[
                "/c",
                "mklink",
                "/J",
                &named(&web),
                &named(&base.join("elsewhere")),
            ],
        );
        assert!(
            close(&state, &me, &[])
                .unwrap_err()
                .contains("it is a link")
        );
        assert!(
            close_folder(&web, &me, Reach::Itself)
                .unwrap_err()
                .contains("it is a link")
        );
        std::fs::remove_dir(&web).unwrap();
        // The folder above admits others, and is not the one that the node makes for itself.
        run(
            "icacls",
            &[&named(&root), "/grant", "*S-1-5-32-545:(OI)(CI)M"],
        );
        assert!(close(&state, &me, &[]).unwrap_err().contains("--state-dir"));
        assert!(!web.exists(), "refused before anything was made");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_folder_above_is_closed_when_it_is_the_nodes_and_refused_when_it_is_not() {
        let dir = folder("root");
        let run = |ours: bool, owner: &str, mask: u32| {
            let closed = Cell::new(false);
            let rights =
                |_: &Path| access(owner, &[(USERS, if closed.get() { READ } else { mask })]);
            let done = close_root(&dir, ours, &TRUSTED, rights, |_| {
                closed.set(true);
                Ok(())
            });
            (done, closed.get())
        };
        assert_eq!(run(true, SID_SYSTEM, MODIFY), (Ok(()), true));
        assert_eq!(
            run(false, SID_SYSTEM, READ),
            (Ok(()), false),
            "closed already: left as it is"
        );
        let (done, closed) = run(false, SID_SYSTEM, MODIFY);
        assert!(
            done.unwrap_err().contains("--state-dir") && !closed,
            "other people's files may be in it"
        );
        for mask in [READ, MODIFY] {
            let (done, closed) = run(true, SOMEBODY, mask);
            assert!(done.unwrap_err().contains(SOMEBODY) && !closed);
        }
        assert!(
            close_root(
                &dir.join("not"),
                true,
                &TRUSTED,
                |_| access(SID_SYSTEM, &[]),
                |_| Ok(())
            )
            .is_err()
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
