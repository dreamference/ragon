//! Which rights stay when `server install` closes the folder that a Windows node's state folder lies
//! in. SYSTEM and the Administrators have full control, the service changes what is in it, and everybody
//! else keeps what they could read before: closing gives nobody else a right that they did not have.
//! Pure, so that every system's tests cover it; `beside_state` reads and sets the access lists.

use crate::sidecar_run::{CHANGES, SID_ADMINISTRATORS, SID_SYSTEM};

/// One entry of an access list: allowed (`kind` 0), denied (1) or one that these rules do not read.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Entry {
    pub kind: u8,
    pub flags: u8,
    pub sid: String,
    pub mask: u32,
}

/// An access list: whether it is cut off from the folder above, and its entries.
#[derive(Clone, Debug, PartialEq)]
pub struct List {
    pub protected: bool,
    pub entries: Vec<Entry>,
}

/// The files in a folder take the entry over.
pub const FILES: u8 = 1;
/// The folders in it do.
pub const FOLDERS: u8 = 2;
/// Only what is directly in the folder does.
pub const ONE_LEVEL: u8 = 4;
/// It is not for the folder itself.
pub const INHERIT_ONLY: u8 = 8;
/// It came from the folder above.
pub const INHERITED: u8 = 16;

const ALL: u32 = 0x001F_01FF;
const MODIFY: u32 = 0x0013_01BF;
/// The rights with which somebody changes a file or folder.
pub const CHANGES_IT: u32 = CHANGES;
/// Stands for whoever makes something in the folder, and for their group.
const WHOEVER_MAKES_IT: [&str; 2] = ["S-1-3-0", "S-1-3-1"];

/// `mask` with the generic rights as the rights to a file that they stand for.
pub fn plain(mask: u32) -> u32 {
    [
        (0x1000_0000, ALL),
        (0x2000_0000, 0x0012_00A0),
        (0x4000_0000, 0x0012_0116),
        (0x8000_0000, 0x0012_0089),
    ]
    .iter()
    .fold(mask & 0x0FFF_FFFF, |all, (generic, rights)| {
        if mask & generic != 0 {
            all | rights
        } else {
            all
        }
    })
}

/// What the node's own accounts have in the folder and in all below it.
pub fn the_nodes(service: &str) -> Vec<Entry> {
    let mut own = vec![(SID_SYSTEM, ALL), (SID_ADMINISTRATORS, ALL)];
    if !own.iter().any(|(sid, _)| *sid == service) {
        own.push((service, MODIFY));
    }
    own.into_iter()
        .map(|(sid, mask)| Entry {
            kind: 0,
            flags: FILES | FOLDERS,
            sid: sid.into(),
            mask,
        })
        .collect()
}

fn is_the_nodes(sid: &str, service: &str) -> bool {
    [SID_SYSTEM, SID_ADMINISTRATORS, service].contains(&sid)
}

/// Whether all `entries` are of the two types that these rules read.
///
/// # Errors
/// One is not.
pub fn readable(entries: &[Entry]) -> Result<(), String> {
    match entries.iter().find(|entry| entry.kind > 1) {
        Some(entry) => Err(format!(
            "it has an entry of type {}, which this check does not read",
            entry.kind
        )),
        None => Ok(()),
    }
}

/// The entries of a folder once it is closed: everybody but the node's own accounts keeps their entry
/// without the rights to change something, and what is denied stays denied.
///
/// # Errors
/// An entry of another type, which may admit somebody that these rules do not see.
pub fn closed(entries: &[Entry], service: &str) -> Result<Vec<Entry>, String> {
    readable(entries)?;
    let own = |entry: &Entry| Entry {
        flags: entry.flags & !INHERITED,
        ..entry.clone()
    };
    let mut after: Vec<Entry> = entries.iter().filter(|e| e.kind == 1).map(own).collect();
    after.extend(the_nodes(service));
    after.extend(
        entries
            .iter()
            .filter(|e| e.kind == 0 && !is_the_nodes(&e.sid, service))
            .map(|e| Entry {
                mask: plain(e.mask) & !CHANGES,
                ..own(e)
            })
            .filter(|e| e.mask != 0),
    );
    Ok(after)
}

/// The entries of something kept in a private folder, without those by which `goes` lets another account
/// in. What is denied stays denied, and the node's own accounts gain nothing.
///
/// # Errors
/// An entry of another type, which may admit somebody that these rules do not see.
pub fn private(
    entries: &[Entry],
    service: &str,
    goes: impl Fn(&Entry) -> bool,
) -> Result<Vec<Entry>, String> {
    readable(entries)?;
    Ok(entries
        .iter()
        .filter(|e| e.kind == 1 || is_the_nodes(&e.sid, service) || !goes(e))
        .cloned()
        .collect())
}

/// What a file or folder made in one with these entries takes over from it.
pub fn passed_on(above: &[Entry], folder: bool) -> Vec<Entry> {
    above
        .iter()
        .filter_map(|entry| {
            let further = if entry.flags & ONE_LEVEL != 0 {
                0
            } else {
                entry.flags & (FILES | FOLDERS)
            };
            let for_itself = !WHOEVER_MAKES_IT.contains(&entry.sid.as_str());
            let flags = match (folder, entry.flags & FOLDERS != 0) {
                (false, _) if entry.flags & FILES != 0 && for_itself => 0,
                (true, true) if for_itself => further,
                (true, _) if further != 0 => further | INHERIT_ONLY,
                _ => return None,
            };
            Some(Entry {
                flags: flags | INHERITED,
                ..entry.clone()
            })
        })
        .collect()
}

/// The entries of a file or folder below one that is closed (`above`), which had `before`. As Windows
/// has it, its own entries stay and the inherited ones follow the folder above; but where Windows would
/// admit an account here that this place did not admit, it stays shut out.
pub fn below(above: &[Entry], before: &[Entry], service: &str, folder: bool) -> Vec<Entry> {
    let (inherited, own): (Vec<_>, Vec<_>) = before
        .iter()
        .cloned()
        .partition(|entry| entry.flags & INHERITED != 0);
    let (mut denied, mut allowed) = (Vec::new(), Vec::new());
    for entry in passed_on(above, folder) {
        if entry.kind != 0 {
            denied.push(entry);
        } else if is_the_nodes(&entry.sid, service) {
            allowed.push(entry);
        } else {
            let mask = plain(entry.mask) & had(&inherited, &entry);
            if mask != 0 {
                allowed.push(Entry { mask, ..entry });
            }
        }
    }
    for entry in inherited {
        if entry.kind != 0 && !denied.contains(&entry) {
            denied.push(entry);
        }
    }
    [own, denied, allowed].concat()
}

/// The rights that `entries` gave the account of `wanted` wherever `wanted` gives some.
fn had(entries: &[Entry], wanted: &Entry) -> u32 {
    let reach = |entry: &Entry| {
        let further = if entry.flags & ONE_LEVEL != 0 {
            0
        } else {
            entry.flags & (FILES | FOLDERS)
        };
        further
            | if entry.flags & INHERIT_ONLY == 0 {
                4
            } else {
                0
            }
    };
    [FILES, FOLDERS, 4]
        .iter()
        .filter(|place| reach(wanted) & **place != 0)
        .map(|place| {
            entries
                .iter()
                .filter(|e| e.kind == 0 && e.sid == wanted.sid && reach(e) & place != 0)
                .fold(0, |all, e| all | plain(e.mask))
        })
        .fold(u32::MAX, |all, here| all & here)
}

/// The entries by which somebody may change the folder itself or what others put in it, as the checks
/// take them: one that only gives whoever makes something the rights to that thing is left out, its
/// owner is looked at instead.
pub fn judged(entries: &[Entry]) -> Vec<(u8, String, u32)> {
    entries
        .iter()
        .filter(|e| {
            !(e.kind == 0
                && e.flags & INHERIT_ONLY != 0
                && WHOEVER_MAKES_IT.contains(&e.sid.as_str()))
        })
        .map(|e| (e.kind, e.sid.clone(), e.mask))
        .collect()
}

/// The entries as the text that Windows makes an access list of. `ARAI` marks a list that hands its
/// entries down: without it, what is new in the folder has them as its own, and closing leaves them.
pub fn sddl(protected: bool, entries: &[Entry]) -> String {
    let mut text = String::from(if protected { "D:PARAI" } else { "D:ARAI" });
    for entry in entries {
        let kind = if entry.kind == 0 { "A" } else { "D" };
        let flags: String = [
            (FILES, "OI"),
            (FOLDERS, "CI"),
            (ONE_LEVEL, "NP"),
            (INHERIT_ONLY, "IO"),
            (INHERITED, "ID"),
        ]
        .iter()
        .filter(|(flag, _)| entry.flags & flag != 0)
        .map(|(_, name)| *name)
        .collect();
        text += &format!("({kind};{flags};{:#x};;;{})", entry.mask, entry.sid);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE: &str = "S-1-5-80-1";
    const USERS: &str = "S-1-5-32-545";
    const SOMEBODY: &str = "S-1-5-21-7";
    const READ: u32 = 0x0012_00A9;
    const BOTH: u8 = FILES | FOLDERS;

    fn entry(kind: u8, flags: u8, sid: &str, mask: u32) -> Entry {
        Entry {
            kind,
            flags,
            sid: sid.into(),
            mask,
        }
    }

    /// What `sid` is allowed on the folder itself, on the files and on the folders made in it.
    fn allowed(entries: &[Entry], sid: &str) -> [u32; 3] {
        [
            entry(0, 0, sid, 0),
            entry(0, FILES | INHERIT_ONLY, sid, 0),
            entry(0, FOLDERS | INHERIT_ONLY, sid, 0),
        ]
        .map(|place| had(entries, &place))
    }

    fn nobody_gained(before: &[Entry], after: &[Entry]) {
        for e in after.iter().filter(|e| !is_the_nodes(&e.sid, SERVICE)) {
            let (was, is) = (allowed(before, &e.sid), allowed(after, &e.sid));
            assert!(
                was.iter().zip(is).all(|(was, is)| is & !was == 0),
                "{}: {was:x?} -> {is:x?} in {before:?}",
                e.sid
            );
        }
        for denied in before.iter().filter(|e| e.kind == 1) {
            assert!(
                after.iter().any(
                    |e| (e.kind, &e.sid, e.mask) == (1, &denied.sid, denied.mask)
                        && e.flags & !INHERITED == denied.flags & !INHERITED
                ),
                "{denied:?} is gone"
            );
        }
    }

    /// Every pair of entries of two accounts, with every reach and the usual rights.
    fn lists() -> Vec<Vec<Entry>> {
        let masks = [
            READ,
            0x0000_0116,
            MODIFY,
            0x1000_0000,
            0xA000_0000,
            0x0000_0001,
        ];
        let mut one = Vec::new();
        for kind in [0, 1] {
            for flags in [
                0,
                FILES,
                FOLDERS,
                BOTH,
                BOTH | INHERIT_ONLY,
                BOTH | ONE_LEVEL,
            ] {
                for mask in masks {
                    for sid in [USERS, SOMEBODY, "S-1-3-0"] {
                        one.push(entry(kind, flags | INHERITED, sid, mask));
                    }
                }
            }
        }
        let mut all = vec![Vec::new()];
        for (i, a) in one.iter().enumerate() {
            all.push(vec![a.clone()]);
            all.extend(
                one[i..]
                    .iter()
                    .step_by(7)
                    .map(|b| vec![a.clone(), b.clone()]),
            );
        }
        all
    }

    #[test]
    fn closing_a_folder_gives_nobody_else_a_right_and_takes_the_ones_to_change_it() {
        for before in lists() {
            let after = closed(&before, SERVICE).unwrap();
            nobody_gained(&before, &after);
            for e in after.iter().filter(|e| e.kind == 0) {
                assert!(
                    is_the_nodes(&e.sid, SERVICE) || e.mask & CHANGES == 0,
                    "{e:?}"
                );
                assert_eq!(e.flags & INHERITED, 0, "the closed folder inherits nothing");
            }
            for own in the_nodes(SERVICE) {
                assert!(after.contains(&own), "{own:?}");
            }
            assert_eq!(
                closed(&after, SERVICE).unwrap(),
                after,
                "once more changes nothing"
            );
        }
        assert!(closed(&[entry(9, 0, USERS, READ)], SERVICE).is_err());
    }

    #[test]
    fn users_read_a_closed_folder_only_where_they_did() {
        // As a new folder in `ProgramData` is: users read, and add files and folders.
        let open = [
            entry(0, BOTH | INHERITED, USERS, READ),
            entry(0, FOLDERS | INHERITED, USERS, 0x0000_0116),
        ];
        assert_eq!(allowed(&closed(&open, SERVICE).unwrap(), USERS), [READ; 3]);
        let adds_only = [entry(0, FOLDERS, USERS, 0x0000_0116)];
        assert_eq!(
            allowed(&closed(&adds_only, SERVICE).unwrap(), USERS),
            [0; 3]
        );
        assert_eq!(allowed(&closed(&[], SERVICE).unwrap(), USERS), [0; 3]);
    }

    #[test]
    fn what_is_below_a_closed_folder_gains_nothing_and_keeps_its_own_entries() {
        let few: Vec<_> = lists().into_iter().step_by(97).collect();
        for above in &few {
            let above = closed(above, SERVICE).unwrap();
            for before in &few {
                for folder in [true, false] {
                    nobody_gained(before, &below(&above, before, SERVICE, folder));
                }
            }
        }
        let above = closed(&[entry(0, BOTH, USERS, READ)], SERVICE).unwrap();
        // Shut to the users without being cut off from the folder above, as a file moved here is.
        let private = [entry(0, INHERITED, SID_ADMINISTRATORS, ALL)];
        let after = below(&above, &private, SERVICE, false);
        assert_eq!(allowed(&after, USERS)[0], 0);
        assert_eq!(allowed(&after, SERVICE)[0], MODIFY);
        // A right of its own stays, an inherited one to change it goes.
        let mixed = [
            entry(0, BOTH, SOMEBODY, MODIFY),
            entry(0, BOTH | INHERITED, USERS, MODIFY),
        ];
        let after = below(&above, &mixed, SERVICE, true);
        assert_eq!(allowed(&after, SOMEBODY), [MODIFY; 3]);
        assert_eq!(allowed(&after, USERS), [READ; 3]);
        assert_eq!(below(&above, &after, SERVICE, true), after);
    }

    #[test]
    fn what_is_kept_in_a_private_folder_loses_only_the_entries_that_let_others_in() {
        for before in lists() {
            let after = private(&before, SERVICE, |_| true).unwrap();
            nobody_gained(&before, &after);
            let left = |e: &Entry| e.kind == 1 || is_the_nodes(&e.sid, SERVICE);
            assert!(after.iter().all(left), "{after:?}");
            assert_eq!(after.len(), before.iter().filter(|e| left(e)).count());
        }
        // What may not go stays, for the look afterwards to refuse; a tight list stays tight.
        let writes = [entry(0, 0, SID_SYSTEM, ALL), entry(0, 0, USERS, MODIFY)];
        assert_eq!(private(&writes, SERVICE, |_| false).unwrap(), writes);
        assert_eq!(
            private(&writes, SERVICE, |_| true).unwrap(),
            writes[..1],
            "the service is not let in where it was not"
        );
        assert!(private(&[entry(9, 0, USERS, READ)], SERVICE, |_| true).is_err());
    }

    #[test]
    fn a_new_folder_takes_over_what_windows_would_pass_on() {
        let above = [
            entry(0, BOTH, USERS, READ),
            entry(0, FILES, SOMEBODY, READ),
            entry(0, FOLDERS | ONE_LEVEL, SERVICE, READ),
            entry(0, BOTH | INHERIT_ONLY, "S-1-3-0", ALL),
            entry(0, 0, SID_SYSTEM, ALL),
        ];
        let flags = |folder| -> Vec<_> {
            passed_on(&above, folder)
                .iter()
                .map(|e| (e.sid.clone(), e.flags & !INHERITED))
                .collect()
        };
        assert_eq!(
            flags(true),
            [
                (USERS.into(), BOTH),
                (SOMEBODY.into(), FILES | INHERIT_ONLY),
                (SERVICE.into(), 0),
                ("S-1-3-0".into(), BOTH | INHERIT_ONLY)
            ]
        );
        assert_eq!(flags(false), [(USERS.into(), 0), (SOMEBODY.into(), 0)]);
    }

    #[test]
    fn only_whoever_makes_something_is_left_out_of_what_is_judged() {
        let list = [
            entry(0, BOTH | INHERIT_ONLY, "S-1-3-0", ALL),
            entry(0, 0, "S-1-3-0", ALL),
            entry(0, BOTH | INHERIT_ONLY, USERS, MODIFY),
        ];
        assert_eq!(
            judged(&list),
            [(0, "S-1-3-0".into(), ALL), (0, USERS.into(), MODIFY)]
        );
        assert_eq!(
            sddl(
                true,
                &[
                    entry(0, BOTH, USERS, READ),
                    entry(1, FILES | INHERITED, SOMEBODY, 1)
                ]
            ),
            "D:PARAI(A;OICI;0x1200a9;;;S-1-5-32-545)(D;OIID;0x1;;;S-1-5-21-7)"
        );
    }
}
