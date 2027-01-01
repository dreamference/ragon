//! What the service of a Windows node believes beside its state folder: the folder they lie in, the web
//! home, the sidecars' settings and their own folders. `server install` looks at them, closes them and
//! looks again, before the service runs. install.ps1 closes the whole tree before it. Closing takes
//! rights and gives none (`kept_rights`): who could not read something before cannot afterwards.
//!
//! Windows asks an access list when something is opened, and never again: closing a thing ends no handle
//! on it, and no question tells of one that may only change the list or the owner. So a thing that was
//! there before is not judged by what may still have it open. It is made anew, closed from its first
//! moment, and takes the old one's place; the old one is deleted and never used again.
//!
//! Another administrator of the same computer may have installed the node: what belongs to an account
//! that is one now is taken over, and said. Every other owner is refused, with the way to go on.
//!
//! The rule for a private folder, the web home or a sidecar's own, and for all that is in it
//! (`close_private`; a test `rule_...` for each line of it below):
//!
//! | | |
//! |---|---|
//! | who may own an entry | the service, SYSTEM, the Administrators. What an administrator's own account owns is given to the Administrators. Any other owner is refused, and so is one of whom it is not known whether they are an administrator |
//! | who may change or read it | the service, SYSTEM, the Administrators, as far as its list lets them: nobody is let in anew |
//! | the folder itself | what it takes from the folder above goes; an entry of its own that lets another account in is refused |
//! | an install | the owners of all of it; what somebody else may change is refused, who else may only read it is shut out |
//! | an update | the owners of all of it; everybody else is shut out, from reading and from changing |
//! | an owner or a list that cannot be read, or a link | refused, on an install and on an update |
//! | what somebody opened before | is not in use afterwards: the folder and all in it are made anew. Where Windows does not let the old one go, because a program has something in it open, that is refused with the advice to restart, and the old one stays as it was |
//! | what a program is seen to have open | to change or delete it, or to read it where another account could: refused before the copying and once more after it, as what is copied could change meanwhile |
//! | who may change the list or the owner | an account that is no administrator is refused: what is in the folder may be its work |
//! | an update while the service is at work, is absent, or in a state that is not known or cannot be read | refused before any folder and any rule of the firewall (`sidecar_run::prepare_step`): what the service has open cannot be made anew beside it |
//! | what is said | that a folder is closed, and what was taken over or shut for it, only once the last look was through |
//! | the folder is gone, and one `<folder>.old-<number>` that holds nothing but its `source` lies beside one `<folder>.new-<number>` of the same run | a run was cut off while it compared the two: `source` is put back, and the copy goes (`put_back`) |
//! | the folder is there, and beside it one `<folder>.old-<number>`, with nothing in it and the `<folder>.new-<number>` of the same run, or with that one in it as `copy`, or alone with nothing in it | the clean-up after such a run was cut off: they go |
//! | another run is at work on the sidecars' folders | refused before any folder: what it set aside looks like what a run that was cut off left (`cli::hold_folders`). An update that is undone holds them until the service has started |
//! | any other `<folder>.new-<number>`, `<folder>.old-<number>` | left by a run that was cut off: refused until somebody looked at it, as what the node kept may be in there. One of an account that is no administrator is passed over and never used |
//!
//! The node's own folder is made anew too (`renew_root`), with what is in it moved over, and so are the
//! settings (`renew_file`). What else lies in the node's own folder is moved and not copied, and a folder
//! that is not the node's own is not replaced: it is refused when others may change it.
//!
//! What a look refuses is refused before anything in that folder was changed.

use std::path::{Path, PathBuf};

use crate::kept_rights::{
    CHANGES_IT, Entry, INHERIT_ONLY, INHERITED, List, below, closed, plain, private, readable,
    sddl, the_nodes,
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

/// What becomes of the entries by which others change what is in a private folder.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reach {
    /// They go, as all others that let somebody else in: an update, with the service stopped.
    Kept,
    /// What somebody else may change is refused: an install, before the service ever ran.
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

    /// Whose a place is once it is taken over: what an administrator's own account has goes to the
    /// Administrators, as whoever stops being one could otherwise still open it to others.
    fn owner_of<'a>(&self, before: &'a str) -> &'a str {
        if before == SID_SYSTEM || before == self.service {
            before
        } else {
            SID_ADMINISTRATORS
        }
    }

    /// What to say of `theirs` once it is taken over.
    fn taken(&self, theirs: &Theirs) -> Vec<String> {
        theirs
            .iter()
            .filter(|(_, owner)| *owner != self.service && *owner != self.installer)
            .map(|(place, owner)| {
                format!(
                    "{}: it belonged to {owner}, an administrator of this computer, and belongs to the Administrators now",
                    place.display()
                )
            })
            .collect()
    }
}

/// Which file or folder something is, whatever its name.
pub type Which = (u64, u64);

/// Writes into `new` what `old` holds, with its time. The caller publishes `new` and deletes `old`,
/// so `flush` is what puts `new` on the disk before that.
#[cfg(any(windows, test))]
pub(crate) fn fill(
    old: &mut std::fs::File,
    new: &mut std::fs::File,
    flush: impl FnOnce(&std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    std::io::copy(old, new)?;
    new.set_modified(old.metadata()?.modified()?)?;
    flush(new)
}

/// What [`close_private`] and [`renew_root`] ask of the computer, and have it do to one place.
pub trait Computer {
    /// Whose a place is, and its access list.
    fn listed(&self, place: &Path) -> Result<(String, List), String>;
    /// Which file or folder is there now.
    fn which(&self, place: &Path) -> Result<Which, String>;
    /// Whether an account is an administrator of this computer.
    fn administrator(&self, sid: &str) -> Result<bool, String>;
    /// Refuses a place that another program has open so that it could still change or delete it, and with
    /// `readers` one that a program has open to read. Closing a place ends no such handle.
    fn nobody_has_open(&self, place: &Path, readers: bool) -> Result<(), String>;
    /// Makes a folder that admits nobody but the node's own accounts and the installer from its first
    /// moment. Refuses a name that is there.
    fn make(&self, folder: &Path) -> Result<(), String>;
    /// Makes a folder in one that [`Computer::make`] made, whose list it takes over.
    fn make_in(&self, folder: &Path) -> Result<(), String>;
    /// Makes `to` a new file with what `from` holds, while nobody else can change that. Refuses a name
    /// that is there.
    fn copy(&self, from: &Path, to: &Path) -> Result<(), String>;
    /// Gives something that was just made its owner and its list, and nothing below it.
    fn admit(&self, place: &Path, owner: &str, sddl: &str) -> Result<(), String>;
    /// Gives a file or folder another name on the same disk. Refused where Windows does not do it, as
    /// for a folder in which something is open.
    fn rename(&self, from: &Path, to: &Path) -> Result<(), String>;
    /// Deletes a file, or a folder and all in it.
    fn remove(&self, place: &Path) -> Result<(), String>;
    /// Deletes a folder that is empty, and no other.
    fn remove_empty(&self, folder: &Path) -> Result<(), String>;
}

/// Refuses, before anything is changed, what the closing leaves as it is and the look afterwards refuses:
/// an entry of the private `folder`'s own that lets another account in, and an entry of its own that the
/// rules do not read on something in the folder. An inherited one goes with the folder's.
fn none_stays(folder: &Path, readers: &[&str], on: &impl Computer) -> Result<(), String> {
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

/// The names beside `place` that a making anew uses. The process's number keeps two runs apart, and a
/// name that somebody else took is passed over: whatever is there is never used.
fn beside(place: &Path, what: &str) -> Result<PathBuf, String> {
    let first = std::process::id();
    for number in first..first.saturating_add(1000) {
        let mut name = place.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{what}-{number}"));
        let free = place.with_file_name(name);
        if matches!(free.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            return Ok(free);
        }
    }
    Err(told(place, "no name beside it is free"))
}

/// The folder in which [`put_in_place`] keeps what it set aside.
const SOURCE: &str = "source";
/// Where [`put_back`] moves the copy that is of no use any more, in the same folder.
const COPY: &str = "copy";

/// What a run that was cut off left of `place` beside it, what it had set aside first: which of the two
/// it is, the run's number, and where. What an account that `trust` does not know put there under such a
/// name is none of it.
fn left_beside(
    place: &Path,
    trust: &Trust,
    on: &impl Computer,
) -> Result<Vec<(&'static str, String, PathBuf)>, String> {
    let mut found = Vec::new();
    let Some(above) = place.parent().filter(|above| above.is_dir()) else {
        return Ok(found);
    };
    let name = place.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_lowercase();
    for entry in std::fs::read_dir(above).map_err(|e| told(above, e))? {
        let entry = entry.map_err(|e| told(above, e))?;
        let other = entry.file_name().to_string_lossy().to_lowercase();
        let number = [OLD, NEW]
            .into_iter()
            .find_map(|what| Some((what, other.strip_prefix(&name)?.strip_prefix(what)?)));
        let Some((what, number)) = number else {
            continue;
        };
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let left = entry.path();
        let owner = on.listed(&left)?.0;
        if trust.sids.contains(&owner.as_str()) || (trust.administrator)(&owner)? {
            found.push((what, number.to_string(), left));
        }
    }
    found.sort_by_key(|(what, ..)| *what != OLD);
    Ok(found)
}

const OLD: &str = ".old-";
const NEW: &str = ".new-";

/// Refuses while a run that was cut off left something of `place` beside it: what the node kept may be in
/// there. Says where that is.
fn none_was_cut_off(place: &Path, trust: &Trust, on: &impl Computer) -> Result<(), String> {
    let left = left_beside(place, trust, on)?;
    let Some((_, _, first)) = left.first() else {
        return Ok(());
    };
    let shown = |places: Vec<PathBuf>, between: &str| {
        let places: Vec<String> = places.iter().map(|p| p.display().to_string()).collect();
        places.join(between)
    };
    let kept: Vec<PathBuf> = left.iter().map(|(.., at)| at.join(SOURCE)).collect();
    let kept: Vec<PathBuf> = kept.into_iter().filter(|at| at.exists()).collect();
    let all = shown(left.iter().map(|(.., at)| at.clone()).collect(), " and ");
    let how = if !is_there(place)? && !kept.is_empty() {
        format!(
            "{} is not there. What it held is in {}: move the one that was in use last to {}, then delete {all}",
            place.display(),
            shown(kept, " or "),
            place.display()
        )
    } else {
        let kept = if kept.is_empty() {
            all.clone()
        } else {
            shown(kept, " or ")
        };
        format!(
            "If {} lacks something that is in {kept}, copy it from there; then delete {all}",
            place.display()
        )
    };
    Err(told(
        first,
        format!(
            "it was left by an install or an update that did not finish. {how}, and install or update again"
        ),
    ))
}

/// Puts the folder `place` back that a run had set aside when it was cut off, and deletes the copy that it
/// had made. Only where nothing else can have happened: the folder is gone, and beside it lie one folder
/// that was set aside, closed and with nothing else in it, and one copy, both of the same run. Or this was
/// cut off itself once the folder was back: then only the rest goes. For that the copy is moved to where
/// the folder had been: while any of it is left, it shows what it is. Whatever else is there stays for
/// [`none_was_cut_off`]. Returns what there is to say.
fn put_back(place: &Path, trust: &Trust, on: &impl Computer) -> Result<Option<String>, String> {
    let in_place = is_there(place)?;
    let left = left_beside(place, trust, on)?;
    let (old, new) = match left.as_slice() {
        [(OLD, run, old), (NEW, copied, new)] if run == copied => (old, Some(new)),
        [(OLD, _, old)] if in_place => (old, None),
        _ => return Ok(None),
    };
    if !is_there(old)? || !old.is_dir() {
        return Ok(None);
    }
    let (source, copy) = (old.join(SOURCE), old.join(COPY));
    let holds = all_in(old)?;
    let as_left = match new {
        Some(_) if in_place => holds.is_empty(),
        Some(_) => holds == [source.clone()] && is_there(&source)? && source.is_dir(),
        None => holds.is_empty() || holds == [copy.clone()],
    };
    if !as_left {
        return Ok(None);
    }
    let list = on.listed(old)?.1;
    for entry in list.entries.iter().filter(|e| e.kind == 0 && e.mask != 0) {
        if !trust.sids.contains(&entry.sid.as_str()) && !(trust.administrator)(&entry.sid)? {
            return Ok(None);
        }
    }
    if !list.protected {
        return Ok(None);
    }
    if !in_place {
        on.rename(&source, place)?;
    }
    if let Some(new) = new {
        on.rename(new, &copy)?;
    }
    // Not all of `old`: what somebody put in there by now is not deleted.
    if is_there(&copy)? {
        on.remove(&copy)?;
    }
    on.remove_empty(old)?;
    let what = if in_place {
        "what an install or an update that did not finish had left beside it was deleted"
    } else {
        "an install or an update that did not finish had set it aside; it was put back"
    };
    Ok(Some(format!("{}: {what}", place.display())))
}

/// [`put_back`] when an update is undone, before the service starts. While what the node kept is still set
/// aside, it is an error that says where, as the service would start without it: the folder is gone, or is
/// one that was made again since.
#[cfg(any(windows, test))]
fn back_before_start(
    folder: &Path,
    accounts: &Accounts,
    on: &impl Computer,
) -> Result<Option<String>, String> {
    no_link_in(folder)?;
    let trust = Trust {
        sids: &accounts.trusted(),
        administrator: &|sid| on.administrator(sid),
        readers: &[],
    };
    let back = put_back(folder, &trust, on)?;
    for (what, _, left) in left_beside(folder, &trust, on)? {
        if what == OLD && is_there(&left.join(SOURCE))? {
            none_was_cut_off(folder, &trust, on)?;
        }
    }
    Ok(back)
}

/// The advice for what Windows does not let go.
const LET_GO: &str =
    "Close the programs that use it, or restart the computer, then install or update again";

/// One place of a folder as it is.
#[derive(PartialEq)]
struct Kept {
    place: PathBuf,
    owner: String,
    list: List,
    which: Which,
    folder: bool,
}

fn kept_in(folder: &Path, on: &impl Computer) -> Result<Vec<Kept>, String> {
    let kept = |place: PathBuf| {
        let (owner, list) = on.listed(&place)?;
        let (which, folder) = (on.which(&place)?, place.is_dir());
        Ok(Kept {
            place,
            owner,
            list,
            which,
            folder,
        })
    };
    places(folder, true)?.into_iter().map(kept).collect()
}

/// Whether two lists say the same. Windows writes a generic right as the rights that it stands for.
fn same_list(a: &List, b: &List) -> bool {
    let spelled = |list: &List| {
        let spelled = |e: &Entry| Entry {
            mask: plain(e.mask),
            ..e.clone()
        };
        sorted(&list.entries.iter().map(spelled).collect::<Vec<_>>())
    };
    a.protected == b.protected && spelled(a) == spelled(b)
}

/// Gives something that was just made its owner and list, and reads back what it has.
fn admit(place: &Path, owner: &str, list: &List, on: &impl Computer) -> Result<(), String> {
    on.admit(place, owner, &sddl(list.protected, &list.entries))?;
    let (has, now) = on.listed(place)?;
    if has != owner {
        return Err(told(place, format!("it belongs to {has}, not to {owner}")));
    }
    if !same_list(&now, list) {
        return Err(told(place, "its access list is not the one just set"));
    }
    Ok(())
}

/// Makes the private folder `new` from what the old one `kept` (first the folder itself), everything in it
/// anew, each with its old owner and the entries of its old list that do not go. Nobody else gets in on the
/// way: until each has its list, `new` admits the node's own accounts and the installer only. Tells what
/// had let others in.
fn make_anew(
    kept: &[Kept],
    new: &Path,
    accounts: &Accounts,
    goes: impl Fn(&Kept, &Entry) -> bool,
    on: &impl Computer,
) -> Result<Vec<PathBuf>, String> {
    let service = &accounts.service;
    // The folder's own list: what was denied stays denied.
    let mut own: Vec<Entry> = Vec::new();
    if let Some(old) = kept.first() {
        let denied = |e: &&Entry| e.kind == 1 && e.flags & INHERITED == 0;
        own.extend(old.list.entries.iter().filter(denied).cloned());
    }
    own.extend(the_nodes(service));
    let top = List {
        protected: true,
        entries: own,
    };
    let old_top = kept.first().map_or(new, |old| old.place.as_path());
    let mut lists = std::collections::HashMap::from([(PathBuf::new(), top.entries.clone())]);
    let (mut made, mut let_in) = (Vec::new(), Vec::new());
    for one in kept.iter().skip(1) {
        let inside = one.place.strip_prefix(old_top);
        let inside = inside.map_err(|e| told(&one.place, e))?;
        let to = new.join(inside);
        if one.folder {
            on.make_in(&to)?;
        } else {
            on.copy(&one.place, &to)?;
        }
        let left = private(&one.list.entries, service, |entry| goes(one, entry));
        let left = left.map_err(|why| told(&one.place, why))?;
        if left != one.list.entries {
            let_in.push(one.place.clone());
        }
        let entries = if one.list.protected {
            left
        } else {
            let above = lists.get(inside.parent().unwrap_or(Path::new("")));
            let above = above.ok_or_else(|| told(&one.place, "what it lies in was not made"))?;
            below(above, &left, service, one.folder)
        };
        lists.insert(inside.to_path_buf(), entries.clone());
        let protected = one.list.protected;
        made.push((
            to,
            accounts.owner_of(&one.owner),
            List { protected, entries },
        ));
    }
    // From the inside out: a folder's own list may shut out who fills it.
    for (place, owner, list) in made.iter().rev() {
        admit(place, owner, list, on)?;
    }
    admit(new, SID_ADMINISTRATORS, &top, on)?;
    Ok(let_in)
}

/// Open the retained object after detaching it from the live name. On Windows this pins
/// the source against writers and refuses data streams the ordinary copier cannot represent.
fn retained(place: &Path) -> Result<std::fs::File, String> {
    #[cfg(windows)]
    let file = crate::state_renewal::retained(place);
    #[cfg(not(windows))]
    let file = std::fs::File::open(place);
    file.map_err(|e| told(place, e))
}

/// Compare complete byte sequences, allowing different short reads from either file.
fn equal_bytes(left: &std::fs::File, right: &std::fs::File) -> std::io::Result<bool> {
    use std::io::{BufRead, BufReader};
    let (mut left, mut right) = (BufReader::new(left), BufReader::new(right));
    loop {
        let (a, b) = (left.fill_buf()?, right.fill_buf()?);
        let count = a.len().min(b.len());
        if count == 0 {
            return Ok(a.is_empty() && b.is_empty());
        }
        if a[..count] != b[..count] {
            return Ok(false);
        }
        left.consume(count);
        right.consume(count);
    }
}

/// Keep every authoritative source open through publication. A save completed before detachment
/// is visible here even when it kept the size, timestamps, identity and permissions.
fn verify_copy(
    live: &Path,
    old: &Path,
    new: &Path,
    expected: &[Kept],
    on: &impl Computer,
) -> Result<Vec<std::fs::File>, String> {
    let mut held = Vec::new();
    if places(old, true)?.len() != expected.len() {
        return Err(told(live, "its contents changed during renewal"));
    }
    for entry in expected {
        let rel = entry.place.strip_prefix(live).map_err(|e| told(live, e))?;
        let source = if rel.as_os_str().is_empty() {
            old.to_owned()
        } else {
            old.join(rel)
        };
        let target = if rel.as_os_str().is_empty() {
            new.to_owned()
        } else {
            new.join(rel)
        };
        let guard = retained(&source)?;
        if guard.metadata().map_err(|e| told(&source, e))?.is_dir() != entry.folder {
            return Err(told(&entry.place, "its type changed during renewal"));
        }
        let (owner, list) = on.listed(&source)?;
        if on.which(&source)? != entry.which || owner != entry.owner || list != entry.list {
            return Err(told(
                &entry.place,
                "its identity or permissions changed during renewal",
            ));
        }
        if !entry.folder
            && !equal_bytes(&guard, &retained(&target)?).map_err(|e| told(&source, e))?
        {
            return Err(told(&entry.place, "its contents changed during renewal"));
        }
        held.push(guard);
    }
    Ok(held)
}

/// Detach into a private directory, verify the authoritative source there, then publish. If the
/// live name has been recreated, both publication and restoration must leave that object alone.
fn put_in_place(
    new: &Path,
    live: &Path,
    backup: Option<&Path>,
    expected: &[Kept],
    on: &impl Computer,
) -> Result<(), String> {
    let Some(backup) = backup else {
        return on.rename(new, live);
    };
    on.make(backup)?;
    let old = backup.join(SOURCE);
    if let Err(why) = on.rename(live, &old) {
        let cleanup = on.remove_empty(backup);
        return Err(format!(
            "{why}. {LET_GO}{}",
            cleanup.err().map_or_else(String::new, |e| format!("; {e}"))
        ));
    }
    let publish = verify_copy(live, &old, new, expected, on).and_then(|_held| on.rename(new, live));
    if let Err(why) = publish {
        return Err(
            match on.rename(&old, live).and_then(|()| on.remove_empty(backup)) {
                Ok(()) => format!("{why}. {LET_GO}"),
                Err(e) => format!("{why}; the original is in {}: {e}", backup.display()),
            },
        );
    }
    Ok(())
}

/// Makes one folder private to the service, SYSTEM and the Administrators. Closing one ends nothing that
/// somebody opened in it before, and Windows does not tell of all that is open, also not of who had a right
/// that was taken away since. So the folder is made anew with a copy of all in it, and nothing that was
/// there before is in use afterwards. What the first looks refuse (the rule at the top of this file) is
/// refused before anything is made, and until the new folder is whole the old one stays as it is.
///
/// Returns what there is to say about it, once the last look was through.
pub fn close_private(
    folder: &Path,
    accounts: &Accounts,
    reach: Reach,
    on: &impl Computer,
) -> Result<Vec<String>, String> {
    let service = &accounts.service;
    no_link_in(folder)?;
    let trusted = accounts.trusted();
    let trust = Trust {
        sids: &trusted,
        administrator: &|sid| on.administrator(sid),
        readers: &[SID_SYSTEM, SID_ADMINISTRATORS, service],
    };
    let back = put_back(folder, &trust, on)?;
    none_was_cut_off(folder, &trust, on)?;
    let first = match reach {
        Reach::All => Look::Before,
        Reach::Kept => Look::Owner,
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
    let (mut old, mut anew, mut say) = (None, None, Vec::new());
    close_after(first, folder, true, &trust, rights, |theirs| {
        none_stays(folder, trust.readers, on)?;
        let kept = places(folder, true)?;
        none_changes_the_list(&kept, &trust, on)?;
        let shut = shut_already(&kept, trust.readers, on)?;
        nothing_is_open(folder, &shut, on)?;
        let kept = kept_in(folder, on)?;
        let goes = |one: &Kept, entry: &Entry| {
            reach == Reach::Kept
                || plain(entry.mask) & CHANGES_IT == 0
                || trusted.contains(&entry.sid.as_str())
                || theirs.contains(&(one.place.clone(), entry.sid.clone()))
        };
        let new = beside(folder, "new")?;
        on.make(&new)?;
        let filled = make_anew(&kept, &new, accounts, goes, on).and_then(|let_in| {
            // What somebody opened or changed while it was copied shows here.
            nothing_is_open(folder, &shut, on)?;
            if kept_in(folder, on)? != kept {
                return Err(told(
                    folder,
                    "something in it was changed while it was copied. Find out by whom, then install or update again",
                ));
            }
            look(&places(&new, true)?, Look::Closed, &trust, rights)?;
            if !kept.is_empty() {
                old = Some(beside(folder, "old")?);
            }
            anew = Some(on.which(&new)?);
            put_in_place(&new, folder, old.as_deref(), &kept, on)?;
            Ok(let_in)
        });
        let let_in = filled.map_err(|why| match is_there(&new) {
            Ok(false) => why,
            _ => match on.remove(&new) {
                Ok(()) => why,
                Err(e) => format!("{why}; and the copy that was made cannot be deleted: {e}"),
            },
        })?;
        say = accounts.taken(theirs);
        if let Some(first) = let_in.first() {
            say.push(format!(
                "{}: other accounts were let in here, as in {} more below {}; now only the service, SYSTEM and the Administrators are",
                first.display(),
                let_in.len() - 1,
                folder.display()
            ));
        }
        Ok(())
    })?;
    if anew != Some(on.which(folder)?) {
        return Err(told(
            folder,
            format!("another folder is there than the one just made. {BELIEVED}"),
        ));
    }
    let List { protected, entries } = on.listed(folder)?.1;
    let aces: Vec<_> = entries.into_iter().map(|e| (e.kind, e.sid)).collect();
    dacl_is_private(protected, &aces, service)
        .map_err(|why| format!("{}: not private: {why}", folder.display()))?;
    old.map_or(Ok(()), |old| gone(&old, folder, on.remove(&old)))?;
    say.splice(0..0, back);
    Ok(say)
}

/// Whether the `old` folder is `deleted`: what was private in it is not to lie about.
fn gone(old: &Path, place: &Path, deleted: Result<(), String>) -> Result<(), String> {
    deleted.map_err(|why| {
        format!(
            "{}: it was made anew, but the old one cannot be deleted: {why}. Restart the computer, delete {}, then install or update again",
            place.display(),
            old.display()
        )
    })
}

/// All that is directly in `folder`, links too.
fn all_in(folder: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::read_dir(folder)
        .and_then(|found| found.map(|entry| Ok(entry?.path())).collect())
        .map_err(|e| told(folder, e))
}

/// Makes the node's own folder anew, with the owner and the list that it was closed with, and moves over
/// what is in it: whoever could once open the folder to themselves has the old one, which is empty and
/// goes. The things in it are not made anew here.
pub fn renew_root(root: &Path, on: &impl Computer) -> Result<(), String> {
    let original = on.which(root)?;
    let (owner, list) = on.listed(root)?;
    let (new, old) = (beside(root, "new")?, beside(root, "old")?);
    on.make(&new)?;
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let done = (|| {
        let anew = on.which(&new)?;
        for place in all_in(root)? {
            let to = new.join(place.file_name().unwrap_or_default());
            on.rename(&place, &to)?;
            moved.push((place, to));
        }
        if let Some(late) = all_in(root)?.first() {
            return Err(told(
                late,
                "it was put there while the folder was made anew",
            ));
        }
        admit(&new, &owner, &list, on)?;
        on.rename(root, &old)?;
        let publish = retained(&old).and_then(|_guard| {
            if !all_in(&old)?.is_empty() {
                return Err(told(root, "its contents changed during renewal"));
            }
            on.rename(&new, root)
        });
        if let Err(why) = publish {
            return Err(match on.rename(&old, root) {
                Ok(()) => why,
                Err(e) => format!("{why}; the old one could not be put back either: {e}"),
            });
        }
        Ok(anew)
    })();
    let anew = done.map_err(|why| {
        let back = on.which(root).and_then(|current| {
            if current != original { return Err(told(root, "the original directory is no longer here")); }
            moved.iter().rev().try_for_each(|(from, to)| on.rename(to, from))
        });
        match back.and_then(|()| on.remove_empty(&new)) {
            Ok(()) => format!("{why}. {LET_GO}"),
            Err(e) => format!(
                "{why}; and what was moved to {} could not all be put back: {e}. Move it back, then install again",
                new.display()
            ),
        }
    })?;
    let (has, now) = on.listed(root)?;
    if on.which(root)? != anew || has != owner || !same_list(&now, &list) {
        return Err(told(
            root,
            format!(
                "another folder is there than the one just made, or with other rights. {BELIEVED}"
            ),
        ));
    }
    gone(&old, root, on.remove_empty(&old))
}

/// Makes the file `place` anew, with the owner and the list it has: whoever had the old one open has
/// nothing that is in use. The copy lies in a folder that is closed to others until it has its list.
fn renew_file(place: &Path, accounts: &Accounts, on: &impl Computer) -> Result<(), String> {
    let before = kept_in(place, on)?;
    let entry = before
        .first()
        .ok_or_else(|| told(place, "the retained file is absent"))?;
    let backup = beside(place, "old")?;
    let apart = beside(place, "new")?;
    let new = apart.join(place.file_name().unwrap_or_default());
    on.make(&apart)?;
    let (owner, list) = (&entry.owner, &entry.list);
    let done = (|| {
        on.copy(place, &new)?;
        admit(&new, accounts.owner_of(owner), list, on)?;
        on.nobody_has_open(place, false)?;
        if kept_in(place, on)? != before {
            return Err(told(place, "it was changed while it was copied"));
        }
        let anew = on.which(&new)?;
        put_in_place(&new, place, Some(&backup), &before, on)?;
        if on.which(place)? != anew {
            return Err(told(place, "another file is there than the one just made"));
        }
        gone(&backup, place, on.remove(&backup))
    })();
    let done = done.map_err(|why: String| format!("{why}. {LET_GO}"));
    match (done, on.remove(&apart)) {
        (done, Ok(())) => done,
        (Ok(()), Err(e)) => Err(format!("{e}. It is of no use any more: delete it")),
        (Err(why), Err(e)) => Err(format!("{why}; and the copy cannot be deleted: {e}")),
    }
}

#[cfg(windows)]
mod on_windows {
    use super::{
        Accounts, Computer, List, Look, Reach, Trust, Which, back_before_start, close_private,
        close_root, close_tree, look, none_was_cut_off, places, renew_file, renew_root, same,
        strangers, told,
    };
    use crate::kept_rights::{judged, passed_on};
    use crate::sidecar::SETTINGS_FILE;
    use crate::sidecar_run::{Access, SID_ADMINISTRATORS, no_link_in, win};
    use std::path::{Path, PathBuf};

    /// Windows' own account for its files: it owns `Program Files`, and may change all there.
    const SID_TRUSTED_INSTALLER: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

    /// The list of a folder that is about to be deleted: SYSTEM and the Administrators.
    const TO_DELETE: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

    fn icacls(folder: &Path, args: &[&str]) -> Result<(), String> {
        let out = std::process::Command::new(ragon_safegit::programs::system("icacls.exe"))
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
            .map_err(|e| told(folder, e))
    }

    /// Closes the folder that `state_dir` lies in, and what the service reads there whatever sidecars are
    /// installed. Run before the state folder itself is closed. `sidecars` are the sidecars' own folders,
    /// which are left as they are: the install looks at each before it closes it. The folder and what
    /// the service reads there are made anew ([`renew_root`], [`renew_file`], [`close_private`]), but
    /// for a folder that is not the node's own. Returns what there is to say.
    pub fn close(
        state_dir: &Path,
        account: &str,
        sidecars: &[PathBuf],
    ) -> Result<Vec<String>, String> {
        let state_dir =
            std::path::absolute(state_dir).map_err(|e| format!("{}: {e}", state_dir.display()))?;
        let Some(root) = state_dir.parent() else {
            return Ok(Vec::new());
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
        let here = &Here;
        none_was_cut_off(root, &trust, here)?;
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
        none_was_cut_off(&settings, &trust, here)?;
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
        let mut say = Vec::new();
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
            say = strangers(&kept, &trust);
            say.extend(accounts.taken(theirs));
            if theirs.iter().any(|(_, owner)| *owner != accounts.service) {
                give(root)?;
            }
            Ok(())
        })?;
        if ours {
            win::nobody_has_open(root, false)?;
            // Closing ends no handle, and one that may only change the list shows nowhere. A folder that
            // was made here just now has none.
            if !made {
                // A folder in which something is open cannot be moved, and Windows does not say what it is.
                for place in places(&settings, false)?.iter().chain(&places(&web, true)?) {
                    win::nobody_has_open(place, false)?;
                }
                renew_root(root, here)?;
            }
        }
        for settings in places(&settings, false)? {
            win::nobody_has_open(&settings, false)?;
            renew_file(&settings, &accounts, here)?;
        }
        of_the_settings()?;
        say.extend(accounts.taken(&theirs));
        // It never takes over who may read the folder it lies in.
        make(&state_dir)?;
        say.extend(close_folder(&web, account, Reach::All)?);
        Ok(say)
    }

    /// This computer.
    struct Here;

    impl Computer for Here {
        fn listed(&self, place: &Path) -> Result<(String, List), String> {
            listed(place)
        }

        fn which(&self, place: &Path) -> Result<Which, String> {
            win::rights(place).map(|access| access.file)
        }

        fn administrator(&self, sid: &str) -> Result<bool, String> {
            win::is_administrator(sid)
        }

        fn nobody_has_open(&self, place: &Path, readers: bool) -> Result<(), String> {
            win::nobody_has_open(place, readers)
        }

        fn make(&self, folder: &Path) -> Result<(), String> {
            if make(folder)? {
                return Ok(());
            }
            Err(told(folder, "it is there already"))
        }

        fn make_in(&self, folder: &Path) -> Result<(), String> {
            std::fs::create_dir(folder).map_err(|e| told(folder, e))
        }

        fn copy(&self, from: &Path, to: &Path) -> Result<(), String> {
            crate::state_renewal::copy_alone(from, to).map_err(|e| told(from, e))
        }

        fn admit(&self, place: &Path, owner: &str, sddl: &str) -> Result<(), String> {
            win::set_owner_and_list(place, owner, sddl)
        }

        fn rename(&self, from: &Path, to: &Path) -> Result<(), String> {
            crate::state_renewal::rename_new(from, to).map_err(|e| {
                told(
                    from,
                    format!(
                        "it cannot be moved to {}, as when a program has something in it open: {e}",
                        to.display()
                    ),
                )
            })
        }

        fn remove(&self, place: &Path) -> Result<(), String> {
            let done = if place.is_dir() {
                // A folder in it may admit SYSTEM alone: then nobody else sees what is to be deleted.
                let mut next = vec![place.to_path_buf()];
                while let Some(folder) = next.pop() {
                    win::set_list(&folder, TO_DELETE)?;
                    let inside = super::within(&folder)?.into_iter();
                    next.extend(inside.filter(|(_, is_folder)| *is_folder).map(|(at, _)| at));
                }
                std::fs::remove_dir_all(place)
            } else {
                std::fs::remove_file(place)
            };
            done.map_err(|e| told(place, e))
        }

        fn remove_empty(&self, folder: &Path) -> Result<(), String> {
            std::fs::remove_dir(folder).map_err(|e| told(folder, e))
        }
    }

    /// [`close_private`] on this computer, for the service that runs as `account`.
    pub fn close_folder(folder: &Path, account: &str, reach: Reach) -> Result<Vec<String>, String> {
        let accounts = &Accounts::of(account)?;
        win::enable_backup();
        close_private(folder, accounts, reach, &Here)
    }

    /// [`back_before_start`] on this computer, for the service that runs as `account`.
    pub fn put_folder_back(folder: &Path, account: &str) -> Result<Option<String>, String> {
        let accounts = Accounts::of(account)?;
        win::enable_backup();
        back_before_start(folder, &accounts, &Here)
    }
}
#[cfg(windows)]
pub use on_windows::{close, close_folder, put_folder_back};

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

    fn entry(flags: u8, sid: &str, mask: u32) -> Entry {
        Entry {
            kind: 0,
            flags,
            sid: sid.into(),
            mask,
        }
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
        // The folder that the node makes for itself is `Ragon` in `ProgramData`.
        let usual = std::env::var_os("ProgramData").unwrap();
        // SAFETY: the box proof runs this test alone, and nothing else reads the environment meanwhile.
        unsafe { std::env::set_var("ProgramData", &base) };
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
            close_folder(&web, &me, Reach::Kept)
                .unwrap_err()
                .contains("it is a link")
        );
        std::fs::remove_dir(&web).unwrap();
        // The folder above admits others, and is not the one that the node makes for itself.
        // SAFETY: as above.
        unsafe { std::env::set_var("ProgramData", usual) };
        run(
            "icacls",
            &[&named(&root), "/grant", "*S-1-5-32-545:(OI)(CI)M"],
        );
        // The settings in it took over who may change them, and are refused by their own name.
        let settings = root.join(SETTINGS_FILE);
        let why = close(&state, &me, &[]).unwrap_err();
        assert!(why.contains(&named(&settings)), "{why}");
        assert!(!web.exists(), "refused before anything was made");
        // With none there, the folder is what is refused.
        std::fs::remove_file(&settings).unwrap();
        let why = close(&state, &me, &[]).unwrap_err();
        assert!(why.contains("--state-dir"), "{why}");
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
        /// Whether the copying began: what was opened late shows from then on.
        began: Cell<bool>,
        /// Complete a save to this source immediately after the copier finishes its read.
        save_after_copy: Option<PathBuf>,
        /// A list that is set on what is made under this name is not taken.
        deaf: Option<&'static str>,
        /// What somebody does once the new folder has its place.
        after: Option<fn(&Drawn)>,
        /// The run ends for good, as when the power fails, once it looks at the folder it set aside.
        cut: Cell<bool>,
        /// What happens once, right before the named step ([`Drawn::step`]).
        at: Cell<Option<(&'static str, Step)>>,
    }

    /// Another run that comes in between, a step that fails, or the power that does ([`power_fails`]).
    type Step = fn(&Drawn) -> Result<(), String>;

    fn power_fails(_: &Drawn) -> Result<(), String> {
        std::panic::resume_unwind(Box::new("cut off"));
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
            std::fs::create_dir(base.join("node")).unwrap();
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
                began: Cell::new(false),
                save_after_copy: None,
                deaf: None,
                after: None,
                cut: Cell::new(false),
                at: Cell::new(None),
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
            let (state, plans, accounts) = self.node(plans);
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

        /// The state folder, `plans` times the one sidecar, and who runs the node.
        fn node(&self, plans: usize) -> (PathBuf, Vec<crate::sidecar::Plan>, Accounts) {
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
            let accounts = Accounts {
                service: SERVICE.into(),
                installer: UPDATING.into(),
            };
            (state, vec![plan.unwrap(); plans], accounts)
        }

        /// What an update that is undone does before it starts the node; an error, and it does not start.
        fn roll_back(&self) -> Result<Vec<String>, String> {
            let (state, plans, accounts) = self.node(1);
            let _held = crate::cli::hold_folders(&state)?;
            crate::sidecar_run::folders_back(&state, &plans, |folder| {
                back_before_start(folder, &accounts, self)
            })
        }

        fn step(&self, name: &str) -> Result<(), String> {
            match self.at.get() {
                Some((at, then)) if at == name => {
                    self.at.set(None);
                    then(self)
                }
                _ => Ok(()),
            }
        }

        /// All there is: which file or folder, whose, with which list, and what it holds.
        fn all(&self) -> std::collections::BTreeMap<PathBuf, (Which, (String, List), String)> {
            let one = |place: PathBuf| {
                let kept = self.kept.borrow().get(&place).cloned();
                let kept = kept.unwrap_or((String::new(), Self::private()));
                let holds = std::fs::read_to_string(&place).unwrap_or_default();
                (place.clone(), (self.which(&place).unwrap(), kept, holds))
            };
            // A link that a test put there is not read, and the state folder's lock is none of it.
            let mut found = vec![self.base.clone()];
            let mut next = 0;
            while next < found.len() {
                if !found[next].is_symlink() && found[next].is_dir() {
                    let inside = all_in(&found[next]).unwrap();
                    found.extend(inside.into_iter().filter(|p| *p != self.base.join("node")));
                }
                next += 1;
            }
            found
                .into_iter()
                .filter(|p| !p.is_symlink())
                .map(one)
                .collect()
        }

        /// Refused for each of `by`, with everything as it was and nothing beside it.
        fn refuses(&self, reach: Reach, by: &[&str]) {
            let before = self.all();
            let why = self.prepare(reach).expect_err("accepted");
            assert!(by.iter().all(|word| why.contains(word)), "{why}");
            assert_eq!(self.all(), before, "{why}");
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
            let kept = self.kept.borrow().get(place).cloned();
            kept.ok_or_else(|| told(place, "nothing is known of it"))
        }

        fn which(&self, place: &Path) -> Result<Which, String> {
            if place.ends_with("source") && self.cut.take() {
                std::panic::resume_unwind(Box::new("cut off"));
            }
            if place.ends_with("source") {
                self.step("compare")?;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let data = place.symlink_metadata().map_err(|e| told(place, e))?;
                Ok((data.dev(), data.ino()))
            }
            #[cfg(windows)]
            crate::sidecar_run::win::rights(place).map(|access| access.file)
        }

        fn admit(&self, place: &Path, owner: &str, sddl: &str) -> Result<(), String> {
            if self.deaf.is_some_and(|name| place.ends_with(name)) {
                return Ok(());
            }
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
            let list = List {
                protected: head.starts_with("D:P"),
                entries: entries.collect(),
            };
            let mut kept = self.kept.borrow_mut();
            kept.insert(place.into(), (owner.into(), list));
            Ok(())
        }

        fn administrator(&self, sid: &str) -> Result<bool, String> {
            match sid {
                PRIOR | UPDATING => Ok(true),
                UNKNOWN => Err("the group cannot be read".into()),
                _ => Ok(false),
            }
        }

        fn make(&self, folder: &Path) -> Result<(), String> {
            self.began.set(true);
            std::fs::create_dir(folder).map_err(|e| told(folder, e))?;
            let made = (UPDATING.to_string(), Self::private());
            self.kept.borrow_mut().insert(folder.into(), made);
            Ok(())
        }

        fn make_in(&self, folder: &Path) -> Result<(), String> {
            self.make(folder)
        }

        fn copy(&self, from: &Path, to: &Path) -> Result<(), String> {
            assert!(!to.exists(), "{}", to.display());
            std::fs::copy(from, to).map_err(|e| told(from, e))?;
            if self.save_after_copy.as_deref() == Some(from) {
                std::fs::write(from, b"save").unwrap();
            }
            let made = (UPDATING.to_string(), Self::private());
            self.kept.borrow_mut().insert(to.into(), made);
            Ok(())
        }

        /// Windows moves no folder in which something is open, be it only to read.
        fn rename(&self, from: &Path, to: &Path) -> Result<(), String> {
            if self.held.iter().any(|(held, ..)| held.starts_with(from)) {
                return Err(told(from, "it cannot be moved"));
            }
            if from == self.home {
                self.step("set aside")?;
            }
            if to.ends_with(COPY) {
                self.step("move the copy")?;
            }
            std::fs::rename(from, to).map_err(|e| told(from, e))?;
            let mut kept = self.kept.borrow_mut();
            let moved: Vec<PathBuf> = kept
                .keys()
                .filter(|p| p.starts_with(from))
                .cloned()
                .collect();
            for place in moved {
                let has = kept.remove(&place).unwrap();
                let inside = place.strip_prefix(from).unwrap();
                let now = inside
                    .iter()
                    .fold(to.to_path_buf(), |at, part| at.join(part));
                kept.insert(now, has);
            }
            drop(kept);
            if let (true, Some(after)) = (to == self.home, self.after) {
                after(self);
            }
            Ok(())
        }

        fn remove(&self, place: &Path) -> Result<(), String> {
            self.step("remove")?;
            self.kept.borrow_mut().retain(|p, _| !p.starts_with(place));
            let done = if place.is_dir() {
                std::fs::remove_dir_all(place)
            } else {
                std::fs::remove_file(place)
            };
            done.map_err(|e| told(place, e))
        }

        fn remove_empty(&self, folder: &Path) -> Result<(), String> {
            self.step("remove the empty one")?;
            std::fs::remove_dir(folder).map_err(|e| told(folder, e))?;
            self.kept.borrow_mut().remove(folder);
            Ok(())
        }

        /// As Windows has it: the handle stays whatever is done to the list, and shows to who asks.
        fn nobody_has_open(&self, place: &Path, readers: bool) -> Result<(), String> {
            let closing = self.began.get();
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
            assert_eq!(beside, 3, "something is left beside the folder");
        }
    }

    #[test]
    fn rule_a_reader_in_a_folder_that_was_shut_already_only_stops_its_replacement() {
        // Windows moves no folder in which something is open: refused with the way on, and as it was.
        for reach in BOTH {
            let mut node = Drawn::new("rule-moved");
            node.held.push((node.deep(), false, false));
            node.refuses(reach(), &["cannot be moved", "restart the computer"]);
        }
    }

    #[test]
    fn rule_a_list_that_windows_did_not_take_is_no_success() {
        for reach in BOTH {
            for place in ["file", "sub", "deep"] {
                let mut node = Drawn::new("rule-deaf");
                node.deaf = Some(place);
                node.refuses(reach(), &["it belongs to"]);
            }
        }
    }

    #[test]
    fn a_generic_right_that_was_written_out_is_the_same_list_and_any_other_right_is_not() {
        let list = |mask: u32, protected: bool| List {
            protected,
            entries: vec![entry(3, SERVICE, READ), entry(3, SID_SYSTEM, mask)],
        };
        let mut turned = list(FULL, true);
        turned.entries.reverse();
        assert!(same_list(&list(0x1000_0000, true), &turned));
        for other in [list(MODIFY, true), list(FULL, false)] {
            assert!(!same_list(&list(0x1000_0000, true), &other));
        }
    }

    #[test]
    fn rule_the_last_look_is_at_the_folder_under_its_own_name_and_success_comes_after_it() {
        for reach in BOTH {
            // Another folder with the same rights in its place, and a file of somebody else in it.
            let swapped = |node: &Drawn| {
                let list = node.kept.borrow()[&node.home].clone();
                // Made while the other is there, so that it cannot get its number.
                let other = node.base.join("other");
                std::fs::create_dir(&other).unwrap();
                node.remove(&node.home).unwrap();
                std::fs::rename(&other, &node.home).unwrap();
                node.kept.borrow_mut().insert(node.home.clone(), list);
            };
            let added = |node: &Drawn| {
                let late = node.home.join("late");
                std::fs::write(&late, "").unwrap();
                let theirs = (SOMEBODY.to_string(), Drawn::private());
                node.kept.borrow_mut().insert(late, theirs);
            };
            type After = fn(&Drawn);
            let swapped: (After, &str) = (swapped, "another folder is there");
            for (after, says) in [swapped, (added, SOMEBODY)] {
                let mut node = Drawn::new("rule-last");
                node.after = Some(after);
                let why = node.prepare(reach()).expect_err("accepted");
                assert!(why.contains(says), "{why}");
            }
        }
    }

    #[test]
    fn rule_what_a_cut_off_run_left_is_named_and_what_somebody_else_put_there_is_passed_over() {
        for reach in BOTH {
            for what in ["new", "old"] {
                let node = Drawn::new("rule-cut");
                let left = node.base.join(format!("standin.{what}-7"));
                node.make(&left).unwrap();
                node.make_in(&left.join("source")).unwrap();
                node.refuses(reach(), &[&left.display().to_string(), "did not finish"]);
                // The names that this run would take, by somebody who is no administrator.
                let node = Drawn::new("rule-cut");
                let taken = format!("standin.{what}-{}", std::process::id());
                let taken = node.base.join(taken);
                node.make(&taken).unwrap();
                let node = node.owned(&taken, SOMEBODY);
                node.prepare(reach()).unwrap();
                assert!(taken.is_dir() && node.owner(&taken) == SOMEBODY);
            }
        }
    }

    /// An update that was cut off while it compared the folder it had set aside with the copy.
    /// Returns where the two are.
    fn cut_off(name: &str) -> (Drawn, PathBuf, PathBuf) {
        let node = Drawn::new(name);
        node.cut.set(true);
        let run = std::panic::AssertUnwindSafe(|| node.prepare(stopped()));
        assert!(std::panic::catch_unwind(run).is_err(), "it was not cut off");
        let beside = |what: &str| {
            let name = format!("standin.{what}-{}", std::process::id());
            node.base.join(name)
        };
        let (old, new) = (beside("old"), beside("new"));
        assert!(!node.home.exists() && old.join("source").is_dir() && new.is_dir());
        (node, old, new)
    }

    #[test]
    fn rule_the_one_folder_that_a_cut_off_run_had_set_aside_is_put_back() {
        for reach in BOTH {
            let whole = Drawn::new("rule-back");
            let names: Vec<PathBuf> = whole.all().into_keys().collect();
            let lists = whole.kept.borrow().clone();
            let (node, old, _) = cut_off("rule-back");
            // What was set aside counts, not the copy.
            std::fs::write(old.join("source").join("file"), "saved last").unwrap();
            let said = node.prepare(reach()).unwrap();
            assert!(
                said.iter().any(|line| line.contains("was put back")),
                "{said:?}"
            );
            let holds = |place: PathBuf| std::fs::read_to_string(place).unwrap();
            assert_eq!(holds(node.home.join("file")), "saved last");
            assert_eq!(holds(node.deep()), "kept");
            assert_eq!(*node.kept.borrow(), lists);
            assert_eq!(node.all().into_keys().collect::<Vec<_>>(), names);
        }
    }

    #[test]
    fn rule_a_cut_off_run_puts_back_the_source_even_after_the_copy_is_removed() {
        for reach in BOTH {
            let (node, old, new) = cut_off("rule-source-only");
            node.remove(&new).unwrap();
            let said = node.prepare(reach()).unwrap();
            assert!(said.iter().any(|line| line.contains("was put back")));
            assert_eq!(std::fs::read_to_string(node.deep()).unwrap(), "kept");
            assert!(!old.exists());
        }

        let (node, old, new) = cut_off("rule-source-only-undo");
        node.remove(&new).unwrap();
        let said = node.roll_back().unwrap();
        assert!(said.iter().any(|line| line.contains("was put back")));
        assert_eq!(std::fs::read_to_string(node.deep()).unwrap(), "kept");
        assert!(!old.exists());
    }

    #[test]
    fn rule_whatever_else_a_cut_off_run_left_is_for_a_person_who_is_told_where_the_data_is() {
        type Then = fn(&Drawn, &Path, &Path);
        let others: [Then; 5] = [
            // A service that started meanwhile made the folder again.
            |node, _, _| node.make(&node.home).unwrap(),
            |node, _, _| {
                let other = node.base.join("standin.old-7");
                node.make(&other).unwrap();
                node.make_in(&other.join("source")).unwrap();
            },
            |node, _, new| {
                node.remove(new).unwrap();
                node.make(&node.base.join("standin.new-7")).unwrap();
            },
            |node, old, _| node.make_in(&old.join("more")).unwrap(),
            |node, old, _| {
                node.lets(old, true, entry(3, USERS, MODIFY));
            },
        ];
        for reach in BOTH {
            for then in others {
                let (node, old, new) = cut_off("rule-hand");
                then(&node, &old, &new);
                let source = old.join("source").display().to_string();
                node.refuses(reach(), &["did not finish", &source]);
            }
            // What somebody who is no administrator put there is not the node's.
            let (node, old, new) = cut_off("rule-hand");
            node.owned(&old, SOMEBODY);
            node.refuses(reach(), &["did not finish", &new.display().to_string()]);
        }
    }

    #[test]
    fn rule_the_clean_up_after_a_cut_off_run_is_finished_by_the_next_one() {
        let fails: Step = |node| Err(told(&node.base, "it is in use"));
        for reach in BOTH {
            for how in [power_fails as Step, fails] {
                for step in ["move the copy", "remove", "remove the empty one"] {
                    for undone in [false, true] {
                        let whole = Drawn::new("rule-rest");
                        let names: Vec<PathBuf> = whole.all().into_keys().collect();
                        let (node, ..) = cut_off("rule-rest");
                        node.at.set(Some((step, how)));
                        let run = std::panic::AssertUnwindSafe(|| node.prepare(reach()));
                        let run = std::panic::catch_unwind(run);
                        assert!(!matches!(run, Ok(Ok(_))), "{step}: nothing stopped it");
                        // It is in its place again, and the node may have used it since.
                        std::fs::write(node.home.join("file"), "saved since").unwrap();
                        if undone {
                            node.roll_back().unwrap();
                        } else {
                            node.prepare(reach()).unwrap();
                        }
                        let holds = |place: PathBuf| std::fs::read_to_string(place).unwrap();
                        assert_eq!(holds(node.home.join("file")), "saved since", "{step}");
                        assert_eq!(holds(node.deep()), "kept", "{step}");
                        let now: Vec<PathBuf> = node.all().into_keys().collect();
                        assert_eq!(now, names, "{step}");
                    }
                }
            }
        }
    }

    #[test]
    fn rule_an_update_undone_after_a_cut_off_run_puts_the_folder_back_or_stops_before_the_start() {
        let (node, ..) = cut_off("rule-undo");
        let said = node.roll_back().unwrap();
        assert!(
            said.len() == 1 && said[0].contains("was put back"),
            "{said:?}"
        );
        assert_eq!(std::fs::read_to_string(node.deep()).unwrap(), "kept");
        assert_eq!(node.roll_back(), Ok(Vec::new()), "nothing is left to do");

        // A person has to look: the node does not start, and is told where the data is.
        type Then = fn(&Drawn, &Path);
        let by_hand: [Then; 2] = [
            |node, new| {
                node.remove(new).unwrap();
                node.make(&node.base.join("standin.new-7")).unwrap();
            },
            |node, _| node.make(&node.home).unwrap(),
        ];
        for then in by_hand {
            let (node, old, new) = cut_off("rule-undo");
            then(&node, &new);
            let before = node.all();
            let why = node.roll_back().expect_err("the node would start");
            let source = old.join("source").display().to_string();
            assert!(
                why.contains("did not finish") && why.contains(&source),
                "{why}"
            );
            assert_eq!(node.all(), before, "{why}");
        }

        // A run that was cut off while it copied had set nothing aside: the folder is in its place.
        let node = Drawn::new("rule-undo");
        node.make(&node.base.join("standin.new-7")).unwrap();
        let before = node.all();
        assert_eq!(node.roll_back(), Ok(Vec::new()));
        assert_eq!(node.all(), before);
    }

    /// A folder that is set aside by a run at work looks as after one that was cut off: an update that is
    /// undone meanwhile stops before the start, and the run at work finishes.
    #[test]
    fn rule_a_run_that_is_still_at_work_is_not_taken_for_a_cut_off_run() {
        for reach in BOTH {
            for step in ["set aside", "compare"] {
                let node = Drawn::new("rule-two");
                node.at.set(Some((step, |node| {
                    let why = node.roll_back().expect_err("the node would start");
                    assert!(why.contains("another install or update is at work"), "{why}");
                    Ok(())
                })));
                let names: Vec<PathBuf> = node.all().into_keys().collect();
                let done = node.prepare(reach());
                assert!(done.is_ok(), "{step}: {done:?}");
                assert!(node.at.get().is_none(), "{step}: nothing came in between");
                assert_eq!(node.all().into_keys().collect::<Vec<_>>(), names, "{step}");
                assert_eq!(std::fs::read_to_string(node.deep()).unwrap(), "kept");
                assert_eq!(node.roll_back(), Ok(Vec::new()), "{step}: it holds nothing any more");
            }
        }
    }

    /// From the last look of an update that is undone until the service has started, no other run passes
    /// its look at the service, which is still stopped, and none sets a folder aside.
    #[test]
    fn rule_no_run_begins_while_an_undone_update_starts_the_node_after_a_cut_off_run() {
        let (node, ..) = cut_off("rule-start");
        node.roll_back().unwrap();
        let held = crate::cli::hold_folders(&node.base.join("node")).unwrap();
        let before = node.all();
        let asked = Cell::new(false);
        let state = |_: &str| {
            asked.set(true);
            Ok(Some("stopped"))
        };
        let why = node.prepare_by(1, state, |_, _| panic!("a rule was made")).expect_err("it began");
        assert!(why.contains("another install or update is at work"), "{why}");
        assert!(!asked.get(), "what it saw of the service would be old by now");
        assert_eq!(node.all(), before);
        drop(held);
        let started = node.prepare_by(1, |_| Ok(Some("running")), |_, _| Ok(()));
        assert!(started.is_err(), "the service is at work");
        node.prepare(stopped()).unwrap();
    }

    /// The clean-up looked, and only then the run at work sets the folder aside: it is not deleted there.
    #[test]
    fn rule_the_clean_up_after_a_cut_off_run_never_deletes_what_another_run_sets_aside_meanwhile() {
        for reach in [None, Some(Reach::All), Some(stopped())] {
            let (node, old, new) = cut_off("rule-meanwhile");
            node.rename(&old.join("source"), &node.home).unwrap();
            node.at.set(Some(("move the copy", |node| {
                let old = format!("standin.old-{}", std::process::id());
                node.rename(&node.home, &node.base.join(old).join("source"))
            })));
            let done = match reach {
                None => node.roll_back(),
                Some(reach) => node.prepare(reach),
            };
            assert!(done.is_err() && !new.exists(), "{done:?}");
            let kept = old.join("source").join("sub").join("deep");
            assert_eq!(std::fs::read_to_string(kept).unwrap(), "kept");
        }
    }

    #[test]
    fn rule_a_folder_that_is_not_there_is_made_and_nothing_is_said_of_it() {
        for reach in BOTH {
            let node = Drawn::new("rule-first");
            node.remove(&node.home).unwrap();
            assert_eq!(node.prepare(reach()).unwrap().len(), 1);
            let kept = (SID_ADMINISTRATORS.to_string(), Drawn::private());
            assert_eq!(node.kept.borrow()[&node.home], kept);
            assert_eq!(all_in(&node.base).unwrap().len(), 3);
        }
    }

    /// The node's own folder as an install finds it: closed by now, with folders and a link in it.
    fn a_root(name: &str) -> (Drawn, PathBuf) {
        let node = Drawn::new(name);
        let root = node.base.join("web");
        let list = List {
            entries: [Drawn::private().entries, vec![entry(3, USERS, READ)]].concat(),
            ..Drawn::private()
        };
        let known = (SID_ADMINISTRATORS.to_string(), list);
        for place in [
            ".config",
            ".config/dreamference",
            ".config/dreamference/config.toml",
        ] {
            let place = place
                .split('/')
                .fold(root.clone(), |at, part| at.join(part));
            node.kept.borrow_mut().insert(place, known.clone());
        }
        std::fs::write(root.join("node-id"), "id").unwrap();
        node.kept
            .borrow_mut()
            .insert(root.join("node-id"), known.clone());
        node.kept.borrow_mut().insert(root.clone(), known);
        (node, root)
    }

    #[test]
    fn the_nodes_own_folder_is_made_anew_and_what_is_in_it_moves_over_as_it_is() {
        let (node, root) = a_root("root-anew");
        let before = node.all();
        renew_root(&root, &node).unwrap();
        let after = node.all();
        assert!(before.keys().eq(after.keys()), "{:?}", after.keys());
        for (place, now) in &after {
            // The new one has the owner and the list of the old one; the rest are the same things.
            let is_new = now.0 != before[place].0;
            assert_eq!(is_new, *place == root, "{}", place.display());
            assert_eq!((&now.1, &now.2), (&before[place].1, &before[place].2));
        }
    }

    #[test]
    fn a_folder_of_the_node_that_cannot_be_made_anew_is_whole_and_the_way_on_is_told() {
        let deep = ["", ".config", ".config/dreamference/config.toml", "node-id"];
        for held in deep {
            let (mut node, root) = a_root("root-held");
            let place = held.split('/').filter(|part| !part.is_empty());
            let place = place.fold(root.clone(), |at, part| at.join(part));
            node.held.push((place, false, false));
            let before = node.all();
            let why = renew_root(&root, &node).unwrap_err();
            assert!(why.contains("restart the computer"), "{why}");
            assert_eq!(node.all(), before, "{why}");
        }
    }

    #[test]
    fn renewal_preserves_a_save_completed_after_the_copy() {
        for settings in [false, true] {
            let mut node = Drawn::new("completed-save");
            let file = node.home.join("file");
            node.save_after_copy = Some(file.clone());
            let _result = if settings {
                renew_file(
                    &file,
                    &Accounts {
                        service: SERVICE.into(),
                        installer: UPDATING.into(),
                    },
                    &node,
                )
            } else {
                node.prepare(Reach::Kept).map(|_| ())
            };
            assert_eq!(std::fs::read(file).unwrap(), b"save", "settings={settings}");
        }
    }

    #[test]
    fn the_settings_are_made_anew_with_the_rights_they_had_or_stay() {
        let accounts = Accounts {
            service: SERVICE.into(),
            installer: UPDATING.into(),
        };
        let node = Drawn::new("settings");
        let node = node.owned(&node.home.join("file"), PRIOR);
        let place = node.home.join("file");
        let (which, list) = (node.which(&place), node.listed(&place).unwrap().1);
        renew_file(&place, &accounts, node).unwrap();
        assert_ne!(node.which(&place), which);
        assert_eq!(node.listed(&place), Ok((SID_ADMINISTRATORS.into(), list)));
        assert_eq!(std::fs::read_to_string(&place).unwrap(), "kept");
        let mut node = Drawn::new("settings");
        let place = node.home.join("file");
        node.held.push((place.clone(), true, true));
        let before = node.all();
        let why = renew_file(&place, &accounts, &node).unwrap_err();
        assert!(why.contains("has it open"), "{why}");
        assert_eq!(node.all(), before);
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
        for reach in BOTH.map(|reach| reach()) {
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
                // Nobody else could read it: that is a virus scanner's or an administrator's own. The
                // folder is not replaced while it lasts.
                node.refuses(reach(), &["cannot be moved", "restart the computer"]);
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

    /// The preparation with a service of whose state `state` tells: what was done to the folders and
    /// whether the firewall's rules were made.
    fn by_state(
        name: &str,
        plans: usize,
        state: impl Fn() -> Result<Option<&'static str>, String>,
    ) -> (Result<Vec<String>, String>, bool, bool) {
        let node = Drawn::new(name);
        let before = node.all();
        let ruled = Cell::new(false);
        let done = node.prepare_by(
            plans,
            |_| state(),
            |_, _| {
                ruled.set(true);
                Ok(())
            },
        );
        let changed = node.all() != before;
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
                assert!(!changed && !ruled, "{why}");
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
        assert!(!changed && !ruled);
    }

    #[test]
    fn a_copy_is_flushed_before_its_original_goes() {
        use std::fs::File;
        use std::time::{Duration, SystemTime};
        let dir = folder("flush");
        std::fs::write(dir.join("old"), b"kept").unwrap();
        let then = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        File::options()
            .write(true)
            .open(dir.join("old"))
            .unwrap()
            .set_modified(then)
            .unwrap();
        let mut old = File::open(dir.join("old")).unwrap();
        let mut new = File::create_new(dir.join("new")).unwrap();
        let flushed = Cell::new(0);
        fill(&mut old, &mut new, |file| {
            // All of the copy is in the file by now.
            assert_eq!(std::fs::read(dir.join("new")).unwrap(), b"kept");
            assert_eq!(file.metadata()?.modified()?, then);
            flushed.set(flushed.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(flushed.get(), 1, "the copy was not flushed");
        // A flush that fails fails the copy: the original stays.
        let mut old = File::open(dir.join("old")).unwrap();
        let mut new = File::create_new(dir.join("other")).unwrap();
        let failed = fill(&mut old, &mut new, |_| {
            Err(std::io::Error::other("no disk"))
        });
        assert!(failed.is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
