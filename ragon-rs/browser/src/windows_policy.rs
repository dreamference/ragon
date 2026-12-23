//! The decisions behind the Windows file checks (`BX7`), kept free of Win32 calls so they run
//! and are tested on every platform: which access-control entries count as a write grant for
//! everyone, whether a SID is whole, and how a path splits into a root and plain names.

/// Why an entry or a path could not be judged. The caller refuses the object: fail closed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Unjudged {
    /// An entry type this code does not know, or an entry too short for its type.
    Entry,
    /// A file name that is not one plain path component.
    Name,
}

/// Rights that let a holder change an object or what it names: write or append data, add or
/// delete children, delete, change the permissions or the owner, and the generic forms.
pub(crate) const WRITE_RIGHTS: u32 = 0x0000_0002 // FILE_WRITE_DATA, FILE_ADD_FILE
    | 0x0000_0004 // FILE_APPEND_DATA, FILE_ADD_SUBDIRECTORY
    | 0x0000_0040 // FILE_DELETE_CHILD
    | 0x0001_0000 // DELETE
    | 0x0004_0000 // WRITE_DAC
    | 0x0008_0000 // WRITE_OWNER
    | 0x1000_0000 // GENERIC_ALL
    | 0x4000_0000; // GENERIC_WRITE

const INHERIT_ONLY: u8 = 0x08;
const HEADER: usize = 4;

/// Whether the entry grants a write right to a group that stands for everyone.
///
/// `ace` holds the whole entry (`AceSize` bytes); `is_everyone` is given the bytes that start
/// at the entry's SID and says whether that SID is one of the everyone groups. Entries that
/// only deny, audit or label are not grants and are skipped. Every grant type is judged: the
/// plain, callback (a condition can only narrow it; it is treated as applying), object and
/// compound forms. A type this code does not know is `Err`, so the object is refused.
pub(crate) fn ace_grants_write_to_everyone(
    ace: &[u8],
    is_everyone: impl Fn(&[u8]) -> bool,
) -> Result<bool, Unjudged> {
    if ace.len() < HEADER {
        return Err(Unjudged::Entry);
    }
    let (kind, flags) = (ace[0], ace[1]);
    let sid_at = match kind {
        // ACCESS_ALLOWED, ACCESS_ALLOWED_CALLBACK: header, mask, SID.
        0 | 9 => Some(8),
        // ACCESS_ALLOWED_OBJECT, ACCESS_ALLOWED_CALLBACK_OBJECT: header, mask, flags, then an
        // object GUID and an inherited-object GUID when the flags say so, then the SID.
        5 | 11 => {
            let object_flags = u32_at(ace, 8)?;
            Some(12 + 16 * (object_flags & 1) as usize + 16 * ((object_flags >> 1) & 1) as usize)
        }
        // ACCESS_ALLOWED_COMPOUND: two SIDs after a type; not parsed, see below.
        4 => None,
        // Deny (1, 6, 10, 12), audit and alarm (2, 3, 7, 8, 13..=16), mandatory label (17),
        // resource attribute (18) and scoped policy id (19): none of them grants access.
        1 | 2 | 3 | 6 | 7 | 8 | 10 | 12..=19 => return Ok(false),
        _ => return Err(Unjudged::Entry),
    };
    if flags & INHERIT_ONLY != 0 {
        return Ok(false);
    }
    let mask = u32_at(ace, 4)?;
    if mask & WRITE_RIGHTS == 0 {
        return Ok(false);
    }
    match sid_at {
        Some(at) => {
            let tail = ace.get(at..).ok_or(Unjudged::Entry)?;
            Ok(is_everyone(sid_bytes(tail)?))
        }
        // A compound grant with a write right is not examined further: treated as a grant.
        None => Ok(true),
    }
}

/// The bytes of the SID that starts `tail`, and no more: the fixed header (revision 1, the
/// subauthority count, the identifier authority) and as many 4-byte subauthorities as the
/// count declares, all of which must lie inside `tail`. A SID that is cut short, has another
/// revision or declares more than 15 subauthorities is `Err`, so nothing malformed reaches a
/// Win32 call.
pub(crate) fn sid_bytes(tail: &[u8]) -> Result<&[u8], Unjudged> {
    const SID_HEADER: usize = 8;
    const MAX_SUBAUTHORITIES: usize = 15;
    if tail.len() < SID_HEADER || tail[0] != 1 {
        return Err(Unjudged::Entry);
    }
    let count = usize::from(tail[1]);
    if count > MAX_SUBAUTHORITIES {
        return Err(Unjudged::Entry);
    }
    tail.get(..SID_HEADER + 4 * count).ok_or(Unjudged::Entry)
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, Unjudged> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or(Unjudged::Entry)
}

/// One plain file name: not empty, no separators, no drive or stream colon, no `.`/`..`.
pub(crate) fn plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['\\', '/', ':', '\0'])
}

/// Splits an absolute Windows path into its root, in verbatim form (`\\?\C:\` or
/// `\\?\UNC\server\share\`), and the plain names below it. The names are opened one at a
/// time, each relative to the handle of the one before. A relative path, a `.` or `..`
/// component, a stream or drive colon, or a device path other than a drive or a UNC share is
/// `Err`. Empty components (a doubled or trailing separator) are skipped.
pub(crate) fn root_and_names(path: &str) -> Result<(String, Vec<String>), Unjudged> {
    let unified = path.replace('/', "\\");
    let (root, rest) = if let Some(after) = unified.strip_prefix("\\\\?\\UNC\\") {
        unc_root(after)?
    } else if let Some(after) = unified.strip_prefix("\\\\?\\") {
        drive_root(after)?
    } else if let Some(after) = unified.strip_prefix("\\\\") {
        if after.starts_with(['?', '.']) {
            return Err(Unjudged::Name);
        }
        unc_root(after)?
    } else {
        drive_root(&unified)?
    };
    let mut names = Vec::new();
    for name in rest.split('\\').filter(|name| !name.is_empty()) {
        if !plain_name(name) {
            return Err(Unjudged::Name);
        }
        names.push(name.to_owned());
    }
    Ok((root, names))
}

/// Like `root_and_names`, for a user-data directory: a path that is only a drive or share
/// root has no directory below the root to hold and check, so it is `Err` (fail closed).
pub(crate) fn profile_root_and_names(path: &str) -> Result<(String, Vec<String>), Unjudged> {
    let (root, names) = root_and_names(path)?;
    if names.is_empty() {
        return Err(Unjudged::Name);
    }
    Ok((root, names))
}

fn drive_root(path: &str) -> Result<(String, &str), Unjudged> {
    let bytes = path.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return Err(Unjudged::Name);
    }
    Ok((
        format!("\\\\?\\{}:\\", path[..1].to_ascii_uppercase()),
        &path[3..],
    ))
}

fn unc_root(after: &str) -> Result<(String, &str), Unjudged> {
    let mut parts = after.splitn(3, '\\');
    let (server, share, rest) = (parts.next(), parts.next(), parts.next().unwrap_or(""));
    match (server, share) {
        (Some(server), Some(share)) if plain_name(server) && plain_name(share) => {
            Ok((format!("\\\\?\\UNC\\{server}\\{share}\\"), rest))
        }
        _ => Err(Unjudged::Name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORLD: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    const OWNER: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];

    fn world(sid: &[u8]) -> bool {
        sid.starts_with(&WORLD)
    }

    fn plain(kind: u8, flags: u8, mask: u32, sid: &[u8]) -> Vec<u8> {
        let mut ace = vec![kind, flags, 0, 0];
        ace.extend(mask.to_le_bytes());
        ace.extend(sid);
        ace
    }

    fn object(kind: u8, mask: u32, object_flags: u32, sid: &[u8]) -> Vec<u8> {
        let mut ace = vec![kind, 0, 0, 0];
        ace.extend(mask.to_le_bytes());
        ace.extend(object_flags.to_le_bytes());
        ace.extend(vec![0xAA; 16 * (object_flags & 1) as usize]);
        ace.extend(vec![0xBB; 16 * ((object_flags >> 1) & 1) as usize]);
        ace.extend(sid);
        ace
    }

    #[test]
    fn plain_allow_for_everyone_with_write_is_a_grant() {
        assert_eq!(
            ace_grants_write_to_everyone(&plain(0, 0, 0x2, &WORLD), world),
            Ok(true)
        );
        assert_eq!(
            ace_grants_write_to_everyone(&plain(0, 0, 0x2, &OWNER), world),
            Ok(false)
        );
        assert_eq!(
            ace_grants_write_to_everyone(&plain(0, 0, 0x1, &WORLD), world),
            Ok(false)
        );
        assert_eq!(
            ace_grants_write_to_everyone(&plain(0, 0x08, 0x2, &WORLD), world),
            Ok(false)
        );
    }

    #[test]
    fn callback_allow_is_judged_not_skipped() {
        assert_eq!(
            ace_grants_write_to_everyone(&plain(9, 0, 0x4, &WORLD), world),
            Ok(true)
        );
    }

    #[test]
    fn object_allow_finds_the_sid_after_its_guids() {
        for object_flags in [0, 1, 2, 3] {
            for kind in [5, 11] {
                let ace = object(kind, 0x2, object_flags, &WORLD);
                assert_eq!(
                    ace_grants_write_to_everyone(&ace, world),
                    Ok(true),
                    "{kind} {object_flags}"
                );
                let ace = object(kind, 0x2, object_flags, &OWNER);
                assert_eq!(ace_grants_write_to_everyone(&ace, world), Ok(false));
            }
        }
    }

    #[test]
    fn compound_allow_with_write_is_a_grant() {
        assert_eq!(
            ace_grants_write_to_everyone(&plain(4, 0, 0x2, &OWNER), world),
            Ok(true)
        );
        assert_eq!(
            ace_grants_write_to_everyone(&plain(4, 0, 0x1, &OWNER), world),
            Ok(false)
        );
    }

    #[test]
    fn deny_audit_and_label_entries_are_not_grants() {
        for kind in [1, 2, 3, 6, 7, 8, 10, 12, 13, 14, 15, 16, 17, 18, 19] {
            assert_eq!(
                ace_grants_write_to_everyone(&plain(kind, 0, 0x2, &WORLD), world),
                Ok(false),
                "{kind}"
            );
        }
    }

    #[test]
    fn an_unknown_type_or_a_short_entry_is_refused() {
        assert_eq!(
            ace_grants_write_to_everyone(&plain(20, 0, 0x2, &WORLD), world),
            Err(Unjudged::Entry)
        );
        assert_eq!(
            ace_grants_write_to_everyone(&plain(255, 0, 0, &WORLD), world),
            Err(Unjudged::Entry)
        );
        assert_eq!(
            ace_grants_write_to_everyone(&[0, 0, 0], world),
            Err(Unjudged::Entry)
        );
        assert_eq!(
            ace_grants_write_to_everyone(&plain(0, 0, 0x2, &[]), world),
            Err(Unjudged::Entry)
        );
        assert_eq!(
            ace_grants_write_to_everyone(&[5, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0], world),
            Err(Unjudged::Entry)
        );
    }

    #[test]
    fn names_must_be_one_plain_component() {
        for bad in ["", ".", "..", "a\\b", "a/b", "C:x", "x:stream", "a\0b"] {
            assert!(!plain_name(bad), "{bad:?}");
        }
        assert!(plain_name("DevToolsActivePort"));
        assert!(plain_name("Local State"));
    }

    #[test]
    fn a_truncated_or_malformed_sid_is_refused_before_it_is_inspected() {
        let never =
            |_: &[u8]| -> bool { panic!("a malformed SID must not be handed to a Win32 call") };
        // Declares 5 subauthorities (28 bytes) but carries 12; revision 2; 16 subauthorities;
        // a header cut short; a lone header byte count.
        let cut = [1u8, 5, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        let revision = [2u8, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        let mut many = vec![1u8, 16, 0, 0, 0, 0, 0, 1];
        many.extend(vec![0u8; 64]);
        for sid in [
            &cut[..],
            &revision[..],
            &many[..],
            &WORLD[..7],
            &WORLD[..11],
            &[1u8][..],
        ] {
            for ace in [
                plain(0, 0, 0x2, sid),
                plain(9, 0, 0x2, sid),
                object(5, 0x2, 3, sid),
                object(11, 0x2, 0, sid),
            ] {
                assert_eq!(
                    ace_grants_write_to_everyone(&ace, never),
                    Err(Unjudged::Entry),
                    "{sid:?}"
                );
            }
        }
    }

    #[test]
    fn the_sid_handed_on_is_exactly_its_declared_length() {
        let mut padded = WORLD.to_vec();
        padded.extend([0xEE; 9]);
        let seen = std::cell::RefCell::new(Vec::new());
        let ace = plain(0, 0, 0x2, &padded);
        let result = ace_grants_write_to_everyone(&ace, |sid| {
            seen.borrow_mut().extend_from_slice(sid);
            true
        });
        assert_eq!(result, Ok(true));
        assert_eq!(*seen.borrow(), WORLD.to_vec());
        assert_eq!(
            sid_bytes(&[1, 0, 0, 0, 0, 0, 0, 5]),
            Ok(&[1u8, 0, 0, 0, 0, 0, 0, 5][..])
        );
        assert_eq!(sid_bytes(&[1, 15, 0, 0, 0, 0, 0, 5]), Err(Unjudged::Entry));
    }

    #[test]
    fn a_path_is_split_into_a_root_and_plain_names() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            root_and_names(r"C:\Users\u\Data"),
            Ok((r"\\?\C:\".into(), names(&["Users", "u", "Data"])))
        );
        assert_eq!(
            root_and_names(r"c:/Users//u/"),
            Ok((r"\\?\C:\".into(), names(&["Users", "u"])))
        );
        assert_eq!(
            root_and_names(r"\\?\D:\x"),
            Ok((r"\\?\D:\".into(), names(&["x"])))
        );
        assert_eq!(root_and_names(r"C:\"), Ok((r"\\?\C:\".into(), vec![])));
        assert_eq!(
            root_and_names(r"\\srv\share\a\b"),
            Ok((r"\\?\UNC\srv\share\".into(), names(&["a", "b"])))
        );
        assert_eq!(
            root_and_names(r"\\?\UNC\srv\share\a"),
            Ok((r"\\?\UNC\srv\share\".into(), names(&["a"])))
        );
        for bad in [
            "",
            "relative\\x",
            r"C:x",
            r"\Users",
            r"C:\a\..\b",
            r"C:\a\.\b",
            r"C:\a\b:stream",
            r"\\.\PhysicalDrive0",
            r"\\?\GLOBALROOT\x",
            r"\\srv",
            r"\\srv\",
            r"\\?\UNC\srv\share:x\a",
        ] {
            assert!(root_and_names(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_profile_path_that_is_only_a_drive_or_share_root_is_refused() {
        for root in [
            r"C:\",
            r"C:/",
            r"\\?\D:\",
            r"\\srv\share",
            r"\\srv\share\",
            r"\\?\UNC\srv\share\",
        ] {
            assert!(root_and_names(root).is_ok(), "{root:?} is a root");
            assert!(profile_root_and_names(root).is_err(), "{root:?}");
        }
        assert!(profile_root_and_names(r"C:\Users\u\Data").is_ok());
        assert!(profile_root_and_names(r"\\srv\share\Data").is_ok());
    }
}
