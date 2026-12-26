//! What the service of a Windows node believes beside its state folder: the folder they lie in, the web
//! home, the sidecars' settings and their own folders. `server install` looks at them, closes them and
//! looks again, before the service runs. install.ps1 does the same to the whole tree. Closing takes
//! rights and gives none (`kept_rights`): who could not read something before cannot afterwards.
//!
//! Another administrator of the same computer may have installed the node: what belongs to an account
//! that is one now is taken over, and said. Every other owner is refused, with the way to go on.
//!
//! The rule for a private folder, the web home or a sidecar's own, and for all that is in it
//! (`close_private`; one test for each line of it below):
//!
//! | | |
//! |---|---|
//! | who may own an entry | the service, SYSTEM, the Administrators. What an administrator's own account owns is given to the Administrators. Any other owner is refused, and so is one of whom it is not known whether they are an administrator |
//! | who may change or read it | the service, SYSTEM, the Administrators, as far as its list lets them: nobody is let in anew |
//! | the folder itself | what it takes from the folder above goes; an entry of its own that lets another account in is refused |
//! | an install | the owners of all of it; what somebody else may change is refused, who else may only read it is shut out |
//! | an update, the service stopped | the owners of all of it; everybody else is shut out, from reading and from changing |
//! | an update beside a running service | the folder itself alone: the service could put another file in the place of one just looked at |
//! | an owner or a list that cannot be read, or a link | refused, on an install and on an update |
//! | what a program has open | the access list is asked when something is opened, and never again. With the service stopped, or before it ever ran: what a program has open to change or delete is refused, and so is what it has open to read where another account could read it. Asked before the closing and once more after it |
//! | who may change the list or the owner | an account that is no administrator is refused: it may have it open to do just that, and Windows shows nobody such a handle |
//! | an update while the service is absent, or in a state that is not known or cannot be read | refused before any folder and any rule of the firewall (`sidecar_run::prepare_step`) |
//!
//! Beside a running service nothing is said of what is open: its own programs have it open.
//!
//! Whatever is refused at the first look is refused before anything in that folder was changed. A second
//! look after the closing asks the same again of what is there then.

use std::path::{Path, PathBuf};

use crate::kept_rights::{
    CHANGES_IT, Entry, INHERIT_ONLY, INHERITED, List, below, closed, plain, private, readable, sddl,
};
use crate::sidecar_run::{
    Access, SID_ADMINISTRATORS, SID_SYSTEM, dacl_is_private, is_there, no_link_in,
    nobody_else_writes, only_theirs,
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
    /// All in it, whose it is too, and everybody else is shut out: the service is stopped.
    Kept,
    /// All in it; what somebody else may change is refused: the service never ran.
    All,
}

/// What a look asks of each place, beside whose it is.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    /// Nothing: who else is let in is about to be shut out.
    Owner,
    /// Who may change a file. Until it is closed a folder may admit others by what it inherits; what
    /// they made in it is theirs, and refused for that.
    Before,
    /// Who may change it, and who may read it where that is asked.
    Closed,
}

/// What a look found in another administrator's or the installer's name: the place and the owner.
pub type Theirs = Vec<(PathBuf, String)>;

/// What to do about an owner that nothing is known of.
fn way_on(place: &Path) -> String {
    format!(
        "If that account was an administrator of this computer and all in it is as they left it, `icacls \"{}\" /setowner *{SID_ADMINISTRATORS}` in an elevated shell gives it to the Administrators. Restart the computer, which ends what that account may still have open, then install or update again",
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

/// Whether one of `trusted` owns each of `places`, and what else `asked` says.
fn look(
    places: &[PathBuf],
    asked: Look,
    trust: &Trust,
    rights: impl Fn(&Path) -> Result<Access, String>,
) -> Result<Theirs, String> {
    let mut theirs = Vec::new();
    for place in places {
        let Access {
            owner, mut aces, ..
        } = rights(place)?;
        if asked == Look::Owner || asked == Look::Before && place.is_dir() {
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
        let private = asked == Look::Closed && !trust.readers.is_empty();
        if let (true, Some((_, sid, _))) = (private, aces.iter().find(reads)) {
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
    close_after(Look::Before, folder, deep, trust, rights, close)
}

/// [`close_between`] with what the `first` look asks.
fn close_after(
    first: Look,
    folder: &Path,
    deep: bool,
    trust: &Trust,
    rights: impl Fn(&Path) -> Result<Access, String>,
    close: impl FnOnce(&Theirs) -> Result<(), String>,
) -> Result<(), String> {
    let theirs = look(&places(folder, deep)?, first, trust, &rights)?;
    close(&theirs)?;
    let now = places(folder, deep)?;
    if now.is_empty() {
        return Err(format!(
            "{}: it is gone since the install closed it",
            folder.display()
        ));
    }
    look(&now, Look::Closed, trust, &rights).map(|_| ())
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

/// The accounts of this node: the service's and the one that installs or updates it.
pub struct Accounts {
    pub service: String,
    pub installer: String,
}

impl Accounts {
    fn trusted(&self) -> [&str; 4] {
        [
            SID_SYSTEM,
            SID_ADMINISTRATORS,
            &self.service,
            &self.installer,
        ]
    }

    /// Has `give` give the Administrators what an administrator's own account has: whoever stops being
    /// one could otherwise still open it to others.
    fn take(
        &self,
        theirs: &Theirs,
        give: impl Fn(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        for (place, owner) in theirs.iter().filter(|(_, owner)| *owner != self.service) {
            give(place)?;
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

/// What [`close_private`] asks of the computer, and has it do to one place.
pub trait Computer {
    /// Whose a place is, and its access list.
    fn listed(&self, place: &Path) -> Result<(String, List), String>;
    /// Sets the list of one place, and of nothing below it.
    fn set_list(&self, place: &Path, sddl: &str) -> Result<(), String>;
    /// Whether an account is an administrator of this computer.
    fn administrator(&self, sid: &str) -> Result<bool, String>;
    /// Gives a place to the Administrators.
    fn give(&self, place: &Path) -> Result<(), String>;
    /// Makes the folder itself, where there is none, and has it be the Administrators' and private.
    fn close(&self, folder: &Path) -> Result<(), String>;
    /// Refuses a place that another program has open so that it could still change or delete it, and with
    /// `readers` one that a program has open to read. Closing a place ends no such handle.
    fn nobody_has_open(&self, place: &Path, readers: bool) -> Result<(), String>;
}

/// Refuses, before anything is changed, what the closing leaves as it is and the look afterwards refuses:
/// an entry of the private `folder`'s own that lets another account in, and with `deep` an entry of its own
/// that the rules do not read on something in the folder. An inherited one goes with the folder's.
fn none_stays(
    folder: &Path,
    deep: bool,
    readers: &[&str],
    on: &impl Computer,
) -> Result<(), String> {
    if !is_there(folder)? {
        return Ok(());
    }
    let own = on.listed(folder)?.1.entries.into_iter();
    let own: Vec<Entry> = own.filter(|e| e.flags & INHERITED == 0).collect();
    readable(&own).map_err(|why| told(folder, why))?;
    let lets_in = |e: &&Entry| e.kind == 0 && e.mask != 0 && !readers.contains(&e.sid.as_str());
    if let Some(Entry { sid, .. }) = own.iter().find(lets_in) {
        return Err(told(
            folder,
            format!("another account ({sid}) may read it, by an entry of its own. {BELIEVED}"),
        ));
    }
    if !deep {
        return Ok(());
    }
    for place in places(folder, true)?.iter().skip(1) {
        let list = on.listed(place)?.1;
        let own = |entry: &&Entry| list.protected || entry.flags & INHERITED == 0;
        let own: Vec<Entry> = list.entries.iter().filter(own).cloned().collect();
        readable(&own).map_err(|why| told(place, why))?;
    }
    Ok(())
}

/// The rights with which somebody lets themselves and others in: to change the list, or the owner.
const CHANGES_THE_LIST: u32 = 0x0004_0000 | 0x0008_0000;

/// Refuses, before anything is changed, each of `places` on which an account that is no administrator may
/// change who is let in. Taking that right away ends no handle that it was opened with, and none of the
/// questions that Windows answers tells of one.
fn none_changes_the_list(
    places: &[PathBuf],
    trust: &Trust,
    on: &impl Computer,
) -> Result<(), String> {
    for place in places {
        for Entry { sid, .. } in on.listed(place)?.1.entries.iter().filter(|e| {
            e.kind == 0
                && e.flags & INHERIT_ONLY == 0
                && plain(e.mask) & CHANGES_THE_LIST != 0
                && !trust.sids.contains(&e.sid.as_str())
        }) {
            let known = (trust.administrator)(sid).map_err(|why| {
                told(place, format!("another account ({sid}) may change who is let in, and whether it is an administrator is not known: {why}"))
            })?;
            if !known {
                return Err(told(
                    place,
                    format!(
                        "another account ({sid}) may change who is let in, and may have it open to do so, which Windows does not show. Look at what is in it, take that right away, restart the computer, then install or update again"
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Those of `places` whose list lets nobody but `readers` in.
fn shut_already(
    places: &[PathBuf],
    readers: &[&str],
    on: &impl Computer,
) -> Result<Vec<PathBuf>, String> {
    let mut shut = Vec::new();
    for place in places {
        let entries = on.listed(place)?.1.entries;
        let others = |e: &Entry| e.kind == 0 && e.mask != 0 && !readers.contains(&e.sid.as_str());
        if !entries.iter().any(others) {
            shut.push(place.clone());
        }
    }
    Ok(shut)
}

/// Refuses what a program has open in the `folder`, or the folder itself: to change it everywhere, to
/// read it but in the places that were `shut` to others already.
fn nothing_is_open(folder: &Path, shut: &[PathBuf], on: &impl Computer) -> Result<(), String> {
    let shut: std::collections::HashSet<&PathBuf> = shut.iter().collect();
    places(folder, true)?
        .iter()
        .try_for_each(|place| on.nobody_has_open(place, !shut.contains(place)))
}

/// Makes one folder private to the service, SYSTEM and the Administrators, who own it from then on, and
/// reads back what it has. `reach` tells how much of what is in it is looked at and closed too: the rule
/// at the top of this file.
pub fn close_private(
    folder: &Path,
    accounts: &Accounts,
    reach: Reach,
    on: &impl Computer,
) -> Result<(), String> {
    let service = &accounts.service;
    no_link_in(folder)?;
    let trusted = accounts.trusted();
    let trust = Trust {
        sids: &trusted,
        administrator: &|sid| on.administrator(sid),
        readers: &[SID_SYSTEM, SID_ADMINISTRATORS, service],
    };
    let first = if reach == Reach::All {
        Look::Before
    } else {
        Look::Owner
    };
    let rights = |place: &Path| {
        let (owner, list) = on.listed(place)?;
        Ok(Access {
            owner,
            aces: list
                .entries
                .into_iter()
                .map(|e| (e.kind, e.sid, e.mask))
                .collect(),
            file: (0, 0),
            content: None,
        })
    };
    close_after(
        first,
        folder,
        reach != Reach::Itself,
        &trust,
        rights,
        |theirs| {
            none_stays(folder, reach != Reach::Itself, trust.readers, on)?;
            let mut shut = Vec::new();
            if reach != Reach::Itself {
                let kept = places(folder, true)?;
                none_changes_the_list(&kept, &trust, on)?;
                shut = shut_already(&kept, trust.readers, on)?;
                nothing_is_open(folder, &shut, on)?;
            }
            accounts.take(theirs, |place| on.give(place))?;
            on.close(folder)?;
            if reach == Reach::Itself {
                return Ok(());
            }
            let let_in = shut_out(
                folder,
                reach == Reach::Kept,
                service,
                &trusted,
                theirs,
                |place| on.listed(place),
                |place, sddl| on.set_list(place, sddl),
            )?;
            if let Some(first) = let_in.first() {
                println!(
                    "{}: other accounts were let in here, as in {} more below {}; now only the service, SYSTEM and the Administrators are",
                    first.display(),
                    let_in.len() - 1,
                    folder.display()
                );
            }
            // Nobody else opens anything any more: who did so until now shows here.
            nothing_is_open(folder, &shut, on)
        },
    )?;
    let List { protected, entries } = on.listed(folder)?.1;
    let aces: Vec<_> = entries.into_iter().map(|e| (e.kind, e.sid)).collect();
    dacl_is_private(protected, &aces, service)
        .map_err(|why| format!("{}: not private: {why}", folder.display()))
}

#[cfg(windows)]
mod on_windows {
    use super::{
        Accounts, Computer, List, Look, Reach, Trust, close_private, close_root, close_tree, look,
        places, same, strangers,
    };
    use crate::kept_rights::{judged, passed_on};
    use crate::sidecar::SETTINGS_FILE;
    use crate::sidecar_run::{
        Access, SID_ADMINISTRATORS, SID_SYSTEM, no_link_in, private_dir_args, win,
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

    impl Accounts {
        fn of(account: &str) -> Result<Self, String> {
            Ok(Self {
                service: win::account_sid(account)?,
                installer: crate::windows_service::current_user_sid().map_err(|e| e.to_string())?,
            })
        }
    }

    fn give(place: &Path) -> Result<(), String> {
        icacls(place, &["/setowner", &format!("*{SID_ADMINISTRATORS}")])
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
        let of_the_settings = || {
            look(
                &places(&settings, false)?,
                Look::Closed,
                &trust,
                win::rights,
            )
        };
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
            accounts.take(theirs, give)
        })?;
        // Closing ends no handle: with one, the folder could still be taken away, or the settings written.
        if ours {
            win::nobody_has_open(root, false)?;
        }
        accounts.take(&theirs, give)?;
        of_the_settings()?;
        for settings in places(&settings, false)? {
            win::nobody_has_open(&settings, false)?;
        }
        // It never takes over who may read the folder it lies in.
        make(&state_dir)?;
        close_folder(&web, account, Reach::All)
    }

    /// This computer, for the folder of one service.
    struct Here<'a> {
        account: &'a str,
        accounts: &'a Accounts,
    }

    impl Computer for Here<'_> {
        fn listed(&self, place: &Path) -> Result<(String, List), String> {
            listed(place)
        }

        fn set_list(&self, place: &Path, sddl: &str) -> Result<(), String> {
            win::set_list(place, sddl)
        }

        fn administrator(&self, sid: &str) -> Result<bool, String> {
            win::is_administrator(sid)
        }

        fn give(&self, place: &Path) -> Result<(), String> {
            give(place)
        }

        fn close(&self, folder: &Path) -> Result<(), String> {
            let installer = self.accounts.installer.as_str();
            let made = make(folder)?;
            let args = private_dir_args(folder, self.account).split_off(1);
            icacls(folder, &args.iter().map(String::as_str).collect::<Vec<_>>())?;
            if made && ![SID_SYSTEM, &self.accounts.service].contains(&installer) {
                icacls(folder, &["/remove:g", &format!("*{installer}")])?;
            }
            give(folder)
        }

        fn nobody_has_open(&self, place: &Path, readers: bool) -> Result<(), String> {
            win::nobody_has_open(place, readers)
        }
    }

    /// [`close_private`] on this computer, for the service that runs as `account`.
    pub fn close_folder(folder: &Path, account: &str, reach: Reach) -> Result<(), String> {
        let accounts = &Accounts::of(account)?;
        win::enable_backup();
        close_private(folder, accounts, reach, &Here { account, accounts })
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
        use crate::sidecar::SETTINGS_FILE;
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
        // What a program has open to change, although nobody else could open it any more.
        std::fs::write(root.join(SETTINGS_FILE), "").unwrap();
        for place in [&file, &web, &root, &root.join(SETTINGS_FILE)] {
            use std::os::windows::fs::OpenOptionsExt;
            const DELETE: u32 = 0x0001_0000;
            const SHARED: u32 = 7;
            const FOLDERS_TOO: u32 = 0x0200_0000; // FILE_FLAG_BACKUP_SEMANTICS
            let open = std::fs::OpenOptions::new()
                .access_mode(DELETE)
                .share_mode(SHARED)
                .custom_flags(FOLDERS_TOO)
                .open(place)
                .unwrap();
            let why = close(&state, &me, &[]).unwrap_err();
            assert!(why.contains("has it open"), "{}: {why}", place.display());
            drop(open);
            close(&state, &me, &[]).unwrap();
        }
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

    const PRIOR: &str = "S-1-5-21-500-1";
    const UPDATING: &str = "S-1-5-21-500-2";
    const UNKNOWN: &str = "S-1-5-21-500-9";
    const FULL: u32 = 0x001F_01FF;

    /// A node's data folder with one sidecar's folder in it: the files are real, whose they are and
    /// their lists are as Windows would keep them, and so is what closing the folder does to them.
    struct Drawn {
        base: PathBuf,
        home: PathBuf,
        kept: std::cell::RefCell<std::collections::HashMap<PathBuf, (String, List)>>,
        /// Its owner and list cannot be read.
        unread: Option<PathBuf>,
        /// What a program holds open, whether to change it (else to read it), and whether it did so only
        /// while the folder was being closed.
        held: Vec<(PathBuf, bool, bool)>,
        /// Every change that was made to a place.
        done: std::cell::RefCell<Vec<PathBuf>>,
    }

    impl Drawn {
        /// `standin` holds `file`, and `sub` with `sub/deep`. All is the service's and takes its list
        /// from the folder; the Administrators own the folder.
        fn new(name: &str) -> Self {
            let base = folder(name).canonicalize().unwrap();
            // Windows spells a canonical path in a way of its own.
            let base = if cfg!(windows) { folder(name) } else { base };
            let home = base.join("standin");
            std::fs::create_dir_all(home.join("sub")).unwrap();
            let inherited = |flags: u8| List {
                protected: false,
                entries: [
                    (SID_SYSTEM, FULL),
                    (SID_ADMINISTRATORS, FULL),
                    (SERVICE, MODIFY),
                ]
                .map(|(sid, mask)| entry(flags | INHERITED, sid, mask))
                .to_vec(),
            };
            let mut kept = std::collections::HashMap::new();
            let own = Self::private();
            kept.insert(home.clone(), (SID_ADMINISTRATORS.to_string(), own));
            for file in ["file", "sub/deep"] {
                let place = file.split('/').fold(home.clone(), |at, part| at.join(part));
                std::fs::write(&place, "kept").unwrap();
                kept.insert(place, (SERVICE.to_string(), inherited(0)));
            }
            kept.insert(home.join("sub"), (SERVICE.to_string(), inherited(3)));
            Self {
                base,
                home,
                kept: std::cell::RefCell::new(kept),
                unread: None,
                held: Vec::new(),
                done: Default::default(),
            }
        }

        fn private() -> List {
            List {
                protected: true,
                entries: vec![
                    entry(3, SID_SYSTEM, FULL),
                    entry(3, SID_ADMINISTRATORS, FULL),
                    entry(3, SERVICE, MODIFY),
                ],
            }
        }

        fn deep(&self) -> PathBuf {
            self.home.join("sub").join("deep")
        }

        fn owned(&self, place: &Path, owner: &str) -> &Self {
            self.kept.borrow_mut().get_mut(place).unwrap().0 = owner.into();
            self
        }

        fn lets(&self, place: &Path, protected: bool, more: Entry) -> &Self {
            let mut kept = self.kept.borrow_mut();
            let list = &mut kept.get_mut(place).unwrap().1;
            list.protected = protected;
            list.entries.push(more);
            drop(kept);
            self
        }

        fn owner(&self, place: &Path) -> String {
            self.kept.borrow()[place].0.clone()
        }

        fn who(&self, place: &Path) -> Vec<String> {
            let kept = self.kept.borrow();
            kept[place]
                .1
                .entries
                .iter()
                .map(|e| e.sid.clone())
                .collect()
        }

        /// What an install (`Reach::All`) or `server sidecar prepare`, which every update runs, does.
        fn prepare(&self, reach: Reach) -> Result<Vec<String>, String> {
            let state = match reach {
                Reach::Kept => "stopped",
                Reach::Itself => "running",
                Reach::All => return self.steps(1, |_| Ok(Some("stopped")), |_, _| Ok(()), true),
            };
            self.prepare_by(1, |_| Ok(Some(state)), |_, _| Ok(()))
        }

        /// The preparation of an update, of `plans` sidecars, with what is said of the service's state.
        fn prepare_by(
            &self,
            plans: usize,
            state: impl Fn(&str) -> Result<Option<&'static str>, String>,
            apply: impl FnOnce(&str, &[crate::firewall::SidecarRule]) -> Result<(), String>,
        ) -> Result<Vec<String>, String> {
            self.steps(plans, state, apply, false)
        }

        fn steps(
            &self,
            plans: usize,
            state_of: impl Fn(&str) -> Result<Option<&'static str>, String>,
            apply: impl FnOnce(&str, &[crate::firewall::SidecarRule]) -> Result<(), String>,
            install: bool,
        ) -> Result<Vec<String>, String> {
            use crate::sidecar::{Descriptor, Folders, Policy, Settings, Tier};
            let state = self.base.join("node");
            let folders = Folders {
                install: self.base.clone(),
                data_root: self.base.clone(),
                state: state.clone(),
            };
            let policy = Policy::parse(include_str!("../sidecars/policy.json"), "policy").unwrap();
            let text = r#"{"schema": 1, "id": "standin", "program": "standin.exe"}"#;
            let plan = Descriptor::parse(text, "standin").unwrap();
            let plan = plan.plan(&policy, &Settings::default(), Tier::Large, &folders);
            let plans = vec![plan.unwrap(); plans];
            let accounts = Accounts {
                service: SERVICE.into(),
                installer: UPDATING.into(),
            };
            let close = |dir: &Path, _: &str, reach| {
                assert_eq!(dir, self.home);
                close_private(dir, &accounts, reach, self)
            };
            let account = |name: &str| Ok(Some(format!(r"NT SERVICE\{name}")));
            crate::sidecar_run::prepare_step(
                "ragon-node",
                &state,
                Ok(plans),
                account,
                state_of,
                |state, plans, account, reach| {
                    let reach = if install { Reach::All } else { reach };
                    crate::sidecar_run::private_dirs(state, plans, account, reach, close)
                },
                apply,
            )
        }

        /// Refused for each of `by`, and nothing in the folder was changed.
        fn refuses(&self, reach: Reach, by: &[&str]) {
            let why = self.prepare(reach).expect_err("accepted");
            assert!(by.iter().all(|word| why.contains(word)), "{why}");
            assert_eq!(*self.done.borrow(), Vec::<PathBuf>::new(), "{why}");
        }
    }

    impl Drop for Drawn {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    impl Computer for Drawn {
        fn listed(&self, place: &Path) -> Result<(String, List), String> {
            if self.unread.as_deref() == Some(place) {
                return Err(told(place, "it or its access list cannot be read"));
            }
            Ok(self.kept.borrow()[place].clone())
        }

        fn set_list(&self, place: &Path, sddl: &str) -> Result<(), String> {
            self.done.borrow_mut().push(place.into());
            let (head, entries) = sddl.split_once('(').unwrap_or((sddl, ")"));
            // Whatever the text names is let in, as on Windows: also somebody who was not before.
            let entries = entries.trim_end_matches(')').split(")(");
            let entries = entries.filter(|text| !text.is_empty()).map(|text| {
                let field: Vec<&str> = text.split(';').collect();
                let flag = |(name, bit): (&str, u8)| if field[1].contains(name) { bit } else { 0 };
                Entry {
                    kind: u8::from(field[0] == "D"),
                    flags: [
                        ("OI", 1),
                        ("CI", 2),
                        ("NP", 4),
                        ("IO", 8),
                        ("ID", INHERITED),
                    ]
                    .map(flag)
                    .iter()
                    .sum(),
                    sid: field[5].into(),
                    mask: u32::from_str_radix(field[2].trim_start_matches("0x"), 16).unwrap(),
                }
            });
            self.kept.borrow_mut().get_mut(place).unwrap().1 = List {
                protected: head.starts_with("D:P"),
                entries: entries.collect(),
            };
            Ok(())
        }

        fn administrator(&self, sid: &str) -> Result<bool, String> {
            match sid {
                PRIOR | UPDATING => Ok(true),
                UNKNOWN => Err("the group cannot be read".into()),
                _ => Ok(false),
            }
        }

        fn give(&self, place: &Path) -> Result<(), String> {
            self.done.borrow_mut().push(place.into());
            self.kept.borrow_mut().get_mut(place).unwrap().0 = SID_ADMINISTRATORS.into();
            Ok(())
        }

        fn close(&self, folder: &Path) -> Result<(), String> {
            self.done.borrow_mut().push(folder.into());
            let mut kept = self.kept.borrow_mut();
            // As `icacls /inheritance:r /grant:r` does: an entry of somebody else's own stays, and what
            // is in the folder loses what it took from there.
            let mut list = Self::private();
            let (_, before) = &kept[folder];
            let stays = |e: &&Entry| {
                e.flags & INHERITED == 0 && !list.entries.iter().any(|own| own.sid == e.sid)
            };
            let own: Vec<Entry> = before.entries.iter().filter(stays).cloned().collect();
            list.entries.extend(own);
            kept.insert(folder.into(), (SID_ADMINISTRATORS.to_string(), list));
            Ok(())
        }

        /// As Windows has it: the handle stays whatever is done to the list, and shows to who asks.
        fn nobody_has_open(&self, place: &Path, readers: bool) -> Result<(), String> {
            let closing = !self.done.borrow().is_empty();
            let shows = |(held, changes, late): &&(PathBuf, bool, bool)| {
                held == place && (*changes || readers) && (closing || !late)
            };
            match self.held.iter().find(shows) {
                Some(_) => Err(told(place, "another program has it open")),
                None => Ok(()),
            }
        }
    }

    /// What `server sidecar prepare` reaches once the update has stopped the service.
    fn stopped() -> Reach {
        crate::sidecar_run::reach_of_update("ragon-node", Ok(Some("stopped"))).unwrap()
    }

    const BOTH: [fn() -> Reach; 2] = [|| Reach::All, stopped];

    #[test]
    fn rule_the_nodes_own_accounts_own_what_is_kept_and_it_stays_as_it_is() {
        for reach in BOTH {
            let node = Drawn::new("rule-own");
            let node = node.owned(&node.home.join("file"), SID_SYSTEM);
            let before = node.kept.borrow().clone();
            node.prepare(reach()).unwrap();
            assert_eq!(*node.kept.borrow(), before);
        }
    }

    #[test]
    fn rule_what_an_administrators_own_account_owns_is_given_to_the_administrators() {
        for reach in BOTH {
            // The one that installed it, and the one that updates it now.
            for owner in [PRIOR, UPDATING] {
                let node = Drawn::new("rule-admin");
                let (home, deep) = (node.home.clone(), node.deep());
                let node = node.owned(&home, owner).owned(&deep, owner);
                node.prepare(reach()).unwrap();
                for place in [&home, &deep] {
                    assert_eq!(node.owner(place), SID_ADMINISTRATORS, "{}", place.display());
                }
                assert_eq!(node.owner(&home.join("file")), SERVICE);
            }
        }
    }

    #[test]
    fn rule_an_entry_of_any_other_or_an_unknown_owner_is_refused_and_nothing_is_changed() {
        for reach in BOTH {
            for (owner, says) in [(SOMEBODY, "another account"), (UNKNOWN, "is not known")] {
                for place in ["", "file", "sub", "sub/deep"] {
                    let node = Drawn::new("rule-other");
                    let parts = place.split('/').filter(|part| !part.is_empty());
                    let place = parts.fold(node.home.clone(), |at, part| at.join(part));
                    // It lets nobody else in: whoever owns it could at any time.
                    let node = node.owned(&place, owner);
                    node.refuses(reach(), &[owner, says, &place.display().to_string()]);
                }
            }
        }
    }

    #[test]
    fn rule_nobody_is_let_in_anew_not_even_the_nodes_own_accounts() {
        for reach in BOTH {
            let node = Drawn::new("rule-anew");
            let (file, sub) = (node.home.join("file"), node.home.join("sub"));
            // Neither names all three of the node's accounts, and one lets the service only read.
            let few = |entries: Vec<Entry>| List {
                protected: true,
                entries,
            };
            let kept = [
                (
                    &file,
                    vec![entry(0, SID_ADMINISTRATORS, FULL), entry(0, SERVICE, READ)],
                ),
                (&sub, vec![entry(3, SID_SYSTEM, FULL)]),
            ];
            for (place, entries) in &kept {
                node.kept.borrow_mut().get_mut(*place).unwrap().1 = few(entries.clone());
                // Closing it is what writes its list anew.
                node.lets(place, true, entry(0, USERS, READ));
            }
            node.prepare(reach()).unwrap();
            for (place, entries) in kept {
                assert_eq!(
                    node.kept.borrow()[place].1,
                    few(entries),
                    "{}",
                    place.display()
                );
            }
        }
    }

    #[test]
    fn rule_an_install_shuts_out_who_reads_and_refuses_what_others_may_change() {
        let node = Drawn::new("rule-install");
        let (file, sub, deep) = (node.home.join("file"), node.home.join("sub"), node.deep());
        let node = node
            .lets(&file, true, entry(0, USERS, READ))
            .lets(&sub, false, entry(3, SOMEBODY, READ))
            .lets(&deep, false, entry(0, SOMEBODY, READ));
        node.prepare(Reach::All).unwrap();
        for place in [&file, &sub, &deep] {
            assert_eq!(
                node.who(place),
                [SID_SYSTEM, SID_ADMINISTRATORS, SERVICE],
                "{}",
                place.display()
            );
        }
        let node = Drawn::new("rule-install");
        let node = node.lets(&node.deep(), false, entry(0, USERS, MODIFY));
        node.refuses(Reach::All, &[USERS, "may change it"]);
    }

    #[test]
    fn rule_an_update_of_a_stopped_service_shuts_out_who_reads_and_who_changes() {
        let node = Drawn::new("rule-stopped");
        let (file, sub, deep) = (node.home.join("file"), node.home.join("sub"), node.deep());
        let node = node
            .lets(&file, true, entry(0, USERS, MODIFY))
            .lets(&sub, true, entry(3, SOMEBODY, MODIFY))
            .lets(&deep, false, entry(0, PRIOR, READ));
        node.prepare(stopped()).unwrap();
        for place in [&file, &sub, &deep] {
            assert_eq!(
                node.who(place),
                [SID_SYSTEM, SID_ADMINISTRATORS, SERVICE],
                "{}",
                place.display()
            );
        }
    }

    #[test]
    fn rule_an_update_beside_a_service_at_work_is_refused_and_nothing_is_changed() {
        for state in [
            "running",
            "start_pending",
            "stop_pending",
            "continue_pending",
            "pause_pending",
            "paused",
        ] {
            let node = Drawn::new("rule-running");
            let before = node.kept.borrow().clone();
            let ruled = Cell::new(false);
            let done = node.prepare_by(
                1,
                |_| Ok(Some(state)),
                |_, _| {
                    ruled.set(true);
                    Ok(())
                },
            );
            let why = done.expect_err(state);
            assert!(why.contains(state) && why.contains("server stop"), "{why}");
            assert_eq!(*node.kept.borrow(), before, "{state}");
            assert!(!ruled.get(), "{state}");
        }
    }

    /// The right was given, used to open something, and taken away again: no list tells of it, and no
    /// question that Windows answers. The handles are real ones, on real files.
    #[cfg(unix)]
    #[test]
    fn rule_what_somebody_opened_before_its_list_was_changed_is_not_in_use_afterwards() {
        use std::os::unix::fs::{FileExt, MetadataExt};
        for reach in BOTH {
            let node = Drawn::new("rule-retained");
            let open: Vec<std::fs::File> = EACH
                .iter()
                .map(|place| at(&node, place))
                .map(|place| {
                    let may_write = place.is_file();
                    node.lets(&place, false, entry(0, SOMEBODY, FULL));
                    let mut how = std::fs::OpenOptions::new();
                    let file = how.read(true).write(may_write).open(&place).unwrap();
                    node.kept
                        .borrow_mut()
                        .get_mut(&place)
                        .unwrap()
                        .1
                        .entries
                        .pop();
                    file
                })
                .collect();
            node.prepare(reach()).unwrap();
            let theirs: Vec<u64> = open.iter().map(|f| f.metadata().unwrap().ino()).collect();
            for place in EACH.iter().map(|place| at(&node, place)) {
                let now = place.metadata().unwrap();
                assert!(
                    !theirs.contains(&now.ino()),
                    "{} is the old one",
                    place.display()
                );
            }
            for file in open.iter().filter(|f| f.metadata().unwrap().is_file()) {
                file.write_all_at(b"late", 0).unwrap();
            }
            for place in ["file", "sub/deep"] {
                assert_eq!(std::fs::read_to_string(at(&node, place)).unwrap(), "kept");
            }
            let beside = std::fs::read_dir(&node.base).unwrap().count();
            assert_eq!(beside, 2, "something is left beside the folder");
        }
    }

    #[test]
    fn rule_what_was_shut_or_taken_over_is_said_with_the_success_and_not_before() {
        for reach in BOTH {
            let node = Drawn::new("rule-said");
            let (file, deep) = (node.home.join("file"), node.deep());
            let node = node
                .lets(&file, true, entry(0, USERS, READ))
                .owned(&deep, PRIOR);
            let said = node.prepare(reach()).unwrap().join("\n");
            for says in ["other accounts were let in", PRIOR] {
                assert_eq!(said.matches(says).count(), 1, "{said}");
            }
            let again = node.prepare(reach()).unwrap().join("\n");
            assert!(
                !again.contains("let in here") && !again.contains(PRIOR),
                "{again}"
            );
        }
    }

    #[test]
    fn rule_a_state_that_is_lost_after_one_folder_does_not_say_that_nothing_was_changed() {
        let asked = Cell::new(0);
        let node = Drawn::new("rule-second");
        let state = |_: &str| {
            asked.set(asked.get() + 1);
            Ok(Some(if asked.get() < 3 { "stopped" } else { "odd" }))
        };
        let why = node.prepare_by(2, state, |_, _| Ok(())).unwrap_err();
        assert!(
            why.contains("standin") && !why.contains("nothing was changed"),
            "{why}"
        );
        let node = Drawn::new("rule-second");
        let why = node
            .prepare_by(2, |_| Ok(Some("odd")), |_, _| Ok(()))
            .unwrap_err();
        assert!(why.contains("nothing was changed"), "{why}");
    }

    #[test]
    fn rule_what_cannot_be_read_is_refused_and_nothing_is_changed() {
        for reach in BOTH {
            for place in ["", "file", "sub", "sub/deep"] {
                let mut node = Drawn::new("rule-unread");
                let parts = place.split('/').filter(|part| !part.is_empty());
                let place = parts.fold(node.home.clone(), |at, part| at.join(part));
                node.unread = Some(place.clone());
                node.refuses(reach(), &["cannot be read", &place.display().to_string()]);
            }
            // An entry of its own of a type that the rules do not read may let anybody in.
            let node = Drawn::new("rule-unread");
            let odd = Entry {
                kind: 9,
                ..entry(0, "", 0)
            };
            let node = node.lets(&node.deep(), false, odd);
            node.refuses(reach(), &["type 9"]);
            #[cfg(unix)]
            {
                let node = Drawn::new("rule-unread");
                std::os::unix::fs::symlink(&node.base, node.home.join("link")).unwrap();
                node.refuses(reach(), &["it is a link"]);
            }
        }
    }

    #[test]
    fn rule_the_folder_itself_is_refused_with_an_entry_of_its_own_for_another_account() {
        for reach in [Reach::All, stopped(), Reach::Itself] {
            let node = Drawn::new("rule-itself");
            let node = node.lets(&node.home, true, entry(3, USERS, READ));
            node.refuses(reach, &[USERS, "may read it"]);
            // What it takes from the folder above goes.
            let node = Drawn::new("rule-itself");
            let node = node.lets(&node.home, false, entry(3 | INHERITED, USERS, READ));
            node.prepare(reach).unwrap();
            assert_eq!(
                node.who(&node.home),
                [SID_SYSTEM, SID_ADMINISTRATORS, SERVICE]
            );
        }
    }

    /// Each place in the folder, and the folder.
    const EACH: [&str; 4] = ["", "file", "sub", "sub/deep"];

    fn at(node: &Drawn, place: &str) -> PathBuf {
        let parts = place.split('/').filter(|part| !part.is_empty());
        parts.fold(node.home.clone(), |at, part| at.join(part))
    }

    #[test]
    fn rule_what_a_program_has_open_to_change_is_refused_and_nothing_is_changed() {
        for reach in BOTH {
            for place in EACH {
                let mut node = Drawn::new("rule-held");
                let place = at(&node, place);
                node.held.push((place.clone(), true, false));
                node.refuses(reach(), &["has it open", &place.display().to_string()]);
                // The program is closed: the same step goes through.
                node.held.clear();
                node.prepare(reach()).unwrap();
            }
        }
    }

    #[test]
    fn rule_what_is_opened_to_change_it_until_it_is_closed_is_refused_after_the_closing() {
        for reach in BOTH {
            for place in EACH {
                let mut node = Drawn::new("rule-late");
                let place = at(&node, place);
                node.held.push((place.clone(), true, true));
                let why = node.prepare(reach()).expect_err("accepted");
                let says = ["has it open", &place.display().to_string()];
                assert!(says.iter().all(|word| why.contains(word)), "{why}");
            }
        }
    }

    #[test]
    fn rule_what_others_could_read_is_refused_while_a_program_has_it_open_to_read() {
        for reach in BOTH {
            for place in EACH {
                let mut node = Drawn::new("rule-reader");
                let place = at(&node, place);
                node.held.push((place.clone(), false, false));
                // Nobody else could read it: that is a virus scanner's or an administrator's own.
                node.prepare(reach()).unwrap();
                node.done.borrow_mut().clear();
                let flags = if place == node.home { INHERITED } else { 0 };
                node.lets(&place, false, entry(flags, SOMEBODY, READ));
                node.refuses(reach(), &["has it open", &place.display().to_string()]);
            }
        }
    }

    #[test]
    fn rule_who_may_change_the_list_or_the_owner_is_refused_unless_an_administrator() {
        const LIST: u32 = 0x0004_0000;
        const OWNER: u32 = 0x0008_0000;
        for reach in BOTH {
            for place in EACH {
                for right in [LIST, OWNER, 0x1000_0000, FULL] {
                    for (who, says) in [(SOMEBODY, "may have it open"), (UNKNOWN, "not known")] {
                        let node = Drawn::new("rule-list");
                        let place = at(&node, place);
                        let flags = if place == node.home { INHERITED } else { 0 };
                        let node = node.lets(&place, false, entry(flags, who, READ | right));
                        // An install says of a file that others may change it, and asks no further.
                        let says = if reach() == Reach::All { who } else { says };
                        node.refuses(reach(), &[who, says, &place.display().to_string()]);
                    }
                }
            }
        }
        // An administrator may do so anyway, and who is only named for what is made in it may not.
        let node = Drawn::new("rule-list");
        let sub = node.home.join("sub");
        let node = node.lets(&sub, false, entry(3, PRIOR, FULL));
        let node = node.lets(&sub, false, entry(3 | 8, SOMEBODY, FULL));
        node.prepare(stopped()).unwrap();
        assert_eq!(node.who(&sub), [SID_SYSTEM, SID_ADMINISTRATORS, SERVICE]);
    }

    #[test]
    fn rule_beside_a_running_service_nothing_is_said_of_what_is_open() {
        let mut node = Drawn::new("rule-beside");
        for place in EACH {
            node.held.push((at(&node, place), true, false));
        }
        node.prepare(Reach::Itself).unwrap();
    }

    /// The preparation with a service of whose state `state` tells: what was done to the folders and
    /// whether the firewall's rules were made.
    fn by_state(
        name: &str,
        plans: usize,
        state: impl Fn() -> Result<Option<&'static str>, String>,
    ) -> (Result<Vec<String>, String>, Vec<PathBuf>, bool) {
        let node = Drawn::new(name);
        let ruled = Cell::new(false);
        let done = node.prepare_by(
            plans,
            |_| state(),
            |_, _| {
                ruled.set(true);
                Ok(())
            },
        );
        let changed = node.done.borrow().clone();
        (done, changed, ruled.get())
    }

    #[test]
    fn rule_a_service_state_that_is_absent_unknown_or_unreadable_is_refused_before_anything() {
        let unread = || Err("QueryServiceStatusEx: Access is denied.".to_string());
        for (state, says) in [
            (Ok(None), "is not installed"),
            (Ok(Some("unknown")), "\"unknown\""),
            (Ok(Some("")), "is in a state"),
            (unread(), "Access is denied"),
        ] {
            // Also with no sidecar at all: the rules of the firewall are made then too.
            for plans in [1, 0] {
                let (done, changed, ruled) = by_state("rule-state", plans, || state.clone());
                let why = done.expect_err("accepted");
                assert!(why.contains(says) && why.contains("ragon-node"), "{why}");
                assert!(changed.is_empty() && !ruled, "{why}");
            }
        }
    }

    #[test]
    fn rule_a_service_state_that_is_lost_on_the_way_makes_no_rule() {
        let asked = Cell::new(0);
        let state = || {
            asked.set(asked.get() + 1);
            Ok((asked.get() == 1).then_some("stopped"))
        };
        let (done, changed, ruled) = by_state("rule-lost", 1, state);
        assert!(done.unwrap_err().contains("is not installed"));
        assert!(changed.is_empty() && !ruled);
    }
}
