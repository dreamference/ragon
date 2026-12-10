//! The decisions behind the Windows file checks (`BX7`), kept free of Win32 calls so they run
//! and are tested on every platform: which access-control entries count as a write grant for
//! everyone, and whether an opened file is a direct child of the verified directory.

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
        Some(at) => Ok(ace.get(at..).filter(|sid| !sid.is_empty()).map_or(Err(Unjudged::Entry), |sid| Ok(is_everyone(sid)))?),
        // A compound grant with a write right is not examined further: treated as a grant.
        None => Ok(true),
    }
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, Unjudged> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or(Unjudged::Entry)
}

/// One plain file name: not empty, no separators, no drive or stream colon, no `.`/`..`.
pub(crate) fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['\\', '/', ':', '\0'])
}

/// Whether `child` (the final path of an opened file) is `name` directly inside `directory`
/// (the final path of the held directory handle). Windows compares paths without case.
pub(crate) fn is_direct_child(directory: &str, child: &str, name: &str) -> Result<bool, Unjudged> {
    if !plain_name(name) {
        return Err(Unjudged::Name);
    }
    let directory = directory.trim_end_matches('\\');
    let Some(rest) = child.get(..directory.len()).filter(|head| head.to_lowercase() == directory.to_lowercase()).map(|_| &child[directory.len()..]) else {
        return Ok(false);
    };
    Ok(rest
        .strip_prefix('\\')
        .is_some_and(|tail| tail.to_lowercase() == name.to_lowercase()))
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
        assert_eq!(ace_grants_write_to_everyone(&plain(0, 0, 0x2, &WORLD), world), Ok(true));
        assert_eq!(ace_grants_write_to_everyone(&plain(0, 0, 0x2, &OWNER), world), Ok(false));
        assert_eq!(ace_grants_write_to_everyone(&plain(0, 0, 0x1, &WORLD), world), Ok(false));
        assert_eq!(ace_grants_write_to_everyone(&plain(0, 0x08, 0x2, &WORLD), world), Ok(false));
    }

    #[test]
    fn callback_allow_is_judged_not_skipped() {
        assert_eq!(ace_grants_write_to_everyone(&plain(9, 0, 0x4, &WORLD), world), Ok(true));
    }

    #[test]
    fn object_allow_finds_the_sid_after_its_guids() {
        for object_flags in [0, 1, 2, 3] {
            for kind in [5, 11] {
                let ace = object(kind, 0x2, object_flags, &WORLD);
                assert_eq!(ace_grants_write_to_everyone(&ace, world), Ok(true), "{kind} {object_flags}");
                let ace = object(kind, 0x2, object_flags, &OWNER);
                assert_eq!(ace_grants_write_to_everyone(&ace, world), Ok(false));
            }
        }
    }

    #[test]
    fn compound_allow_with_write_is_a_grant() {
        assert_eq!(ace_grants_write_to_everyone(&plain(4, 0, 0x2, &OWNER), world), Ok(true));
        assert_eq!(ace_grants_write_to_everyone(&plain(4, 0, 0x1, &OWNER), world), Ok(false));
    }

    #[test]
    fn deny_audit_and_label_entries_are_not_grants() {
        for kind in [1, 2, 3, 6, 7, 8, 10, 12, 13, 14, 15, 16, 17, 18, 19] {
            assert_eq!(ace_grants_write_to_everyone(&plain(kind, 0, 0x2, &WORLD), world), Ok(false), "{kind}");
        }
    }

    #[test]
    fn an_unknown_type_or_a_short_entry_is_refused() {
        assert_eq!(ace_grants_write_to_everyone(&plain(20, 0, 0x2, &WORLD), world), Err(Unjudged::Entry));
        assert_eq!(ace_grants_write_to_everyone(&plain(255, 0, 0, &WORLD), world), Err(Unjudged::Entry));
        assert_eq!(ace_grants_write_to_everyone(&[0, 0, 0], world), Err(Unjudged::Entry));
        assert_eq!(ace_grants_write_to_everyone(&plain(0, 0, 0x2, &[]), world), Err(Unjudged::Entry));
        assert_eq!(ace_grants_write_to_everyone(&[5, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0], world), Err(Unjudged::Entry));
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
    fn a_child_must_sit_directly_in_the_held_directory() {
        let dir = r"\\?\C:\Users\u\Data";
        assert_eq!(is_direct_child(dir, r"\\?\C:\Users\u\Data\Local State", "Local State"), Ok(true));
        assert_eq!(is_direct_child(dir, r"\\?\c:\users\u\data\LOCAL STATE", "Local State"), Ok(true));
        assert_eq!(is_direct_child(r"\\?\C:\Users\u\Data\\", r"\\?\C:\Users\u\Data\Local State", "Local State"), Ok(true));
        // The file resolved elsewhere (a link in an ancestor, a swapped directory).
        assert_eq!(is_direct_child(dir, r"\\?\C:\Elsewhere\Local State", "Local State"), Ok(false));
        assert_eq!(is_direct_child(dir, r"\\?\C:\Users\u\Data\Sub\Local State", "Local State"), Ok(false));
        assert_eq!(is_direct_child(dir, r"\\?\C:\Users\u\Data2\Local State", "Local State"), Ok(false));
        assert_eq!(is_direct_child(dir, r"\\?\C:\Users\u\Data\Other", "Local State"), Ok(false));
        assert_eq!(is_direct_child(dir, r"\\?\C:\Users\u\Data\x", "..\\x"), Err(Unjudged::Name));
    }
}
