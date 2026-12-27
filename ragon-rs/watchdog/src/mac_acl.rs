//! What a Mac says about a file or folder beside its owner and mode: the access list, which can give
//! another account any right while the mode stays as it was, and a volume that ignores owners.
//! It builds on the other systems too, for the tests.

#[cfg(target_os = "macos")]
use std::path::Path;

/// The rights with which nobody changes anything.
const READS: [&str; 6] = [
    "read",
    "execute",
    "readattr",
    "readextattr",
    "readsecurity",
    "synchronize",
];

/// Whether an access list, as `acl_to_text` writes it, gives nobody but root a right: to change the
/// file, or with `hidden` also to read it. One entry a line:
/// `user:<UUID>:<name>:<uid>:allow,<flags>:read,write`.
///
/// What an entry takes away does not count, and one that is only handed down to what is made in a
/// folder counts as well: both can only refuse more. So does a line that is not understood.
fn is_closed(list: &str, hidden: bool) -> bool {
    let is_harmless = |line: &str| {
        let fields: Vec<&str> = line.split(':').collect();
        let [who, _, _, id, kind, rights] = fields.as_slice() else {
            return false;
        };
        match kind.split(',').next() {
            Some("deny") => true,
            Some("allow") if (*who, *id) == ("user", "0") => true,
            Some("allow") => !hidden && rights.split(',').all(|right| READS.contains(&right)),
            _ => false,
        }
    };
    let mut lines = list.lines().filter(|line| !line.is_empty());
    lines.next().is_some_and(|line| line.starts_with("!#acl ")) && lines.all(is_harmless)
}

/// Whether the access list of this file or folder leaves it to root and its owner: to change it, or with
/// `hidden` also to read it. False for one that cannot be read. A link is judged itself.
#[cfg(target_os = "macos")]
pub(crate) fn keeps_others_out(path: &Path, hidden: bool) -> bool {
    match mac::list(path) {
        Ok(None) => true,
        Ok(Some(list)) => is_closed(&list, hidden),
        Err(_) => false,
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;

    const ACL_TYPE_EXTENDED: c_int = 0x100;
    const ENOENT: i32 = 2;
    /// Every account may write as if it owned the file, as on most external drives.
    const MNT_IGNORE_OWNERSHIP: u32 = 0x0020_0000;

    /// `struct statfs` of <sys/mount.h>, 2168 bytes with `f_flags` at 64.
    #[repr(C, align(8))]
    struct StatFs {
        before: [u8; 64],
        flags: u32,
        after: [u8; 2100],
    }
    const _: () = assert!(size_of::<StatFs>() == 2168);

    unsafe extern "C" {
        fn acl_get_link_np(path: *const c_char, kind: c_int) -> *mut c_void;
        fn acl_to_text(list: *mut c_void, length: *mut isize) -> *mut c_char;
        fn acl_free(object: *mut c_void) -> c_int;
        #[cfg_attr(target_arch = "x86_64", link_name = "statfs$INODE64")]
        fn statfs(path: *const c_char, into: *mut StatFs) -> c_int;
    }

    /// The access list, or `None` where there is none.
    pub fn list(path: &Path) -> io::Result<Option<String>> {
        // macOS says "no such file" for a file without a list too.
        std::fs::symlink_metadata(path)?;
        let path = CString::new(path.as_os_str().as_bytes())?;
        let mut volume = StatFs {
            before: [0; 64],
            flags: 0,
            after: [0; 2100],
        };
        // SAFETY: a path that ends with a zero, and a structure of the size that the call fills.
        if unsafe { statfs(path.as_ptr(), &raw mut volume) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if volume.flags & MNT_IGNORE_OWNERSHIP != 0 {
            return Err(io::Error::other("its volume ignores who owns a file"));
        }
        // SAFETY: a path that ends with a zero. The list and its text are each freed once, after their use.
        unsafe {
            let list = acl_get_link_np(path.as_ptr(), ACL_TYPE_EXTENDED);
            if list.is_null() {
                let error = io::Error::last_os_error();
                return match error.raw_os_error() {
                    Some(ENOENT) => Ok(None),
                    _ => Err(error),
                };
            }
            let text = acl_to_text(list, null_mut());
            let error = io::Error::last_os_error();
            acl_free(list);
            if text.is_null() {
                return Err(error);
            }
            let list = CStr::from_ptr(text).to_string_lossy().into_owned();
            acl_free(text.cast());
            Ok(Some(list))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERYONE: &str = "group:ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000000C:everyone:12";
    const ROOT: &str = "user:FFFFEEEE-DDDD-CCCC-BBBB-AAAA00000000:root:0";

    #[test]
    fn only_an_entry_that_lets_another_account_change_or_read_it_opens_a_file() {
        // Whether it keeps others from changing it, and also from reading it.
        for (entries, unchanged, hidden) in [
            (vec![], true, true),
            (vec![format!("{EVERYONE}:deny:delete")], true, true),
            (vec![format!("{ROOT}:allow:read,write,chown")], true, true),
            (vec![format!("{EVERYONE}:allow:read,execute")], true, false),
            (
                vec![format!("{EVERYONE}:allow,inherited:read,readattr")],
                true,
                false,
            ),
            (vec![format!("{EVERYONE}:allow:read,write")], false, false),
            (vec![format!("{EVERYONE}:allow:append")], false, false),
            (vec![format!("{EVERYONE}:allow:delete")], false, false),
            (vec![format!("{EVERYONE}:allow:delete_child")], false, false),
            (vec![format!("{EVERYONE}:allow:writeattr")], false, false),
            (vec![format!("{EVERYONE}:allow:writeextattr")], false, false),
            (
                vec![format!("{EVERYONE}:allow:writesecurity")],
                false,
                false,
            ),
            (vec![format!("{EVERYONE}:allow:chown")], false, false),
            // What is made in the folder would get it.
            (
                vec![format!("{EVERYONE}:allow,file_inherit,only_inherit:write")],
                false,
                false,
            ),
            // A deny in front of it does not save it.
            (
                vec![
                    format!("{EVERYONE}:deny:write"),
                    format!("{EVERYONE}:allow:write"),
                ],
                false,
                false,
            ),
            // A group whose number is zero, and an account that is gone.
            (
                vec!["group:ABCDEFAB-CDEF-ABCD-EFAB-CDEF00000000:wheel:0:allow:write".to_owned()],
                false,
                false,
            ),
            (
                vec!["user:0F0F0F0F-0F0F-0F0F-0F0F-0F0F0F0F0F0F:::allow:write".to_owned()],
                false,
                false,
            ),
            // Not known here.
            (vec![format!("{EVERYONE}:allow:fly")], false, false),
            (vec![format!("{EVERYONE}:audit:read")], false, false),
            (vec!["everyone".to_owned()], false, false),
        ] {
            let list = format!("!#acl 1\n{}\n", entries.join("\n"));
            assert_eq!(is_closed(&list, false), unchanged, "{list}");
            assert_eq!(is_closed(&list, true), hidden, "{list}");
        }
        assert!(!is_closed("", false));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_list_is_read_from_the_file_itself_and_one_that_cannot_be_read_is_open() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a file");
        assert!(!keeps_others_out(&path, false));
        std::fs::write(&path, "").unwrap();
        for (entry, unchanged, hidden) in [
            ("everyone deny delete", true, true),
            ("root allow write", true, true),
            ("everyone allow read", true, false),
            ("everyone allow append", false, false),
        ] {
            assert!(keeps_others_out(&path, true));
            let chmod = |arguments: &[&str]| {
                let mut command = std::process::Command::new("/bin/chmod");
                assert!(
                    command
                        .args(arguments)
                        .arg(&path)
                        .status()
                        .unwrap()
                        .success()
                );
            };
            chmod(&["+a", entry]);
            assert_eq!(keeps_others_out(&path, false), unchanged, "{entry}");
            assert_eq!(keeps_others_out(&path, true), hidden, "{entry}");
            chmod(&["-N"]);
        }
        // The owner itself cannot look into this folder, unless the owner is root.
        let closed = folder.path().join("closed");
        std::fs::create_dir(&closed).unwrap();
        std::fs::write(closed.join("file"), "").unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mode = |mode| std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(mode));
        mode(0).unwrap();
        let seen = std::fs::symlink_metadata(closed.join("file")).is_ok();
        assert_eq!(keeps_others_out(&closed.join("file"), false), seen);
        mode(0o700).unwrap();
    }
}
