//! The state folder of a node's service on Unix (`server install --state-dir` on a Mac). It holds
//! the pin of the node's primary and the cluster's certificate, so nobody but root and the service
//! may own or change what is in it, or put another folder in its place. The judgement is the
//! Windows install's (`close_between_looks` in src/sidecar_run.rs); this file reads the owner, the
//! mode and the Mac's access list for it. It builds on Linux too, for the tests.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use crate::held_folder::Folder;
use crate::sidecar_run::{Access, close_between_looks, content_of, no_link_in, only_theirs};
#[cfg(any(target_os = "macos", test))]
use crate::sidecar_run::nobody_else_writes;

/// Write and append, in the masks `nobody_else_writes` reads.
const WRITES: u32 = 0x0002 | 0x0004;
/// The rights in an access list of a folder above the state folder with which an account deletes, renames or replaces
/// the next folder on the way or that folder itself, or gives itself the right to: delete child,
/// delete, writesecurity, chown. Who may only add to it cannot touch what is there.
const MOVES: u32 = 0x0040 | 0x0001_0000 | 0x0004_0000 | 0x0008_0000;
/// The group everyone is in, by the UUID it has on every Mac.
const EVERYONE: &str = "ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000000C";
/// The kind of an entry that is not understood: `nobody_else_writes` refuses every kind above 1.
const UNREAD: u8 = 9;

/// An account as the judgement compares and names it.
pub fn account(uid: u32) -> String {
    format!("uid {uid}")
}

/// What a file's mode allows to others than its owner.
fn mode_entries(mode: u32, gid: u32) -> Vec<(u8, String, u32)> {
    let mut entries = Vec::new();
    if mode & 0o020 != 0 {
        entries.push((0, format!("group {gid}"), WRITES));
    }
    if mode & 0o002 != 0 {
        entries.push((0, "everyone".into(), WRITES));
    }
    entries
}

/// The places an entry of a folder's access list counts in: the folder itself, the files and the
/// folders made in it, and the files and the folders made further down.
const HERE: u8 = 1;
const FILES: u8 = 2;
const FOLDERS: u8 = 4;
const FILES_BELOW: u8 = 8;
const FOLDERS_BELOW: u8 = 16;
const PLACES: [u8; 5] = [HERE, FILES, FOLDERS, FILES_BELOW, FOLDERS_BELOW];

/// The places an entry with these flags counts in, as macOS hands it down, or nothing for a flag
/// that is not known. A folder hands on what it was handed, unless that was for one level
/// (`limit_inherit`); so only what goes to folders gets further down.
fn reach(flags: &str) -> Option<u8> {
    let (mut here, mut files, mut folders, mut one_level) = (true, false, false, false);
    for flag in flags.split(',') {
        match flag {
            "" | "inherited" => {}
            "only_inherit" => here = false,
            "file_inherit" => files = true,
            "directory_inherit" => folders = true,
            "limit_inherit" => one_level = true,
            _ => return None,
        }
    }
    let below = folders && !one_level;
    let places = [(here, HERE), (files, FILES), (folders, FOLDERS), (files && below, FILES_BELOW), (below, FOLDERS_BELOW)];
    Some(places.iter().filter(|(counts, _)| *counts).map(|(_, place)| place).sum())
}

/// An entry of a Mac access list that denies: to whom, in which places, and what.
struct Deny<'a> {
    who: (&'a str, &'a str),
    reach: u8,
    rights: u32,
}

/// The entries of a Mac access list as `acl_to_text` writes it, one a line:
/// `user:<UUID>:<name>:<uid>:allow,<flags>:read,write`. What is not known here is [`UNREAD`]. Of a
/// folder above the state folder (`above`) only the rights in [`MOVES`] are told, and not those an
/// entry only hands down (`only_inherit`): what is made in there is looked at itself.
///
/// The Mac takes the first entry that names a right and the account that asks, so an entry that
/// allows is told without the rights that an earlier one denies to the same account or group, or to
/// everyone. No other deny counts: who is in a group is not known here. That holds in each place of
/// the entry's [`reach`] by itself: a right is told when it is left in one of them.
pub fn acl_entries(text: &str, above: bool) -> Vec<(u8, String, u32)> {
    let mut denies: Vec<Deny> = Vec::new();
    let entry = |line| {
        let fields: Vec<&str> = str::split(line, ':').collect();
        let [who, uuid, _, id, kind, rights @ ..] = fields.as_slice() else {
            return (UNREAD, line.to_string(), 0);
        };
        let account = match (*who, *id) {
            (_, "") => format!("{who} {uuid}"),
            ("user", id) => format!("uid {id}"),
            _ => format!("{who} {id}"),
        };
        let mut mask = 0;
        for right in rights.iter().flat_map(|rights| rights.split(',')).filter(|right| !right.is_empty()) {
            mask |= match right {
                "read" | "execute" | "readattr" | "readextattr" | "readsecurity" | "synchronize" => 0,
                "write" => 0x0002,
                "append" => 0x0004,
                "writeextattr" => 0x0010,
                "delete_child" => 0x0040,
                "writeattr" => 0x0100,
                "delete" => 0x0001_0000,
                "writesecurity" => 0x0004_0000,
                "chown" => 0x0008_0000,
                _ => return (UNREAD, account, 0),
            };
        }
        let (kind, flags) = kind.split_once(',').unwrap_or((kind, ""));
        match kind {
            "allow" => {
                let left_in = |place: u8| {
                    let earlier = denies.iter().filter(|deny| deny.who == (*who, *uuid) || deny.who == ("group", EVERYONE));
                    earlier.filter(|deny| deny.reach & place != 0).fold(mask, |left, deny| left & !deny.rights)
                };
                // With a flag that is not known it may count everywhere.
                let reach = reach(flags).unwrap_or(PLACES.iter().sum());
                let (places, rights) = if above { (reach & HERE, MOVES) } else { (reach, u32::MAX) };
                let left = PLACES.iter().filter(|place| places & **place != 0).fold(0, |left, place| left | left_in(*place));
                (0, account, left & rights)
            }
            "deny" => {
                if let (false, Some(reach)) = (uuid.is_empty(), reach(flags)) {
                    denies.push(Deny { who: (*who, *uuid), reach, rights: mask });
                }
                (1, account, mask)
            }
            _ => (UNREAD, account, 0),
        }
    };
    text.lines().filter(|line| !line.is_empty() && !line.starts_with("!#acl")).map(entry).collect()
}

/// What only a Mac has, read from the open file.
#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{CStr, c_char, c_void};
    use std::os::fd::AsRawFd;

    /// <sys/fcntl.h>: a link is not followed, and a pipe put there meanwhile is not waited for.
    pub const OPEN_FLAGS: i32 = 0x0100 | 0x0004;
    const ACL_TYPE_EXTENDED: i32 = 0x100;
    const ENOENT: i32 = 2;
    const MNT_IGNORE_OWNERSHIP: u32 = 0x0020_0000;

    /// `struct statfs` of <sys/mount.h>, 2168 bytes with `f_flags` at 64.
    #[repr(C, align(8))]
    struct StatFs {
        before: [u8; 64],
        flags: u32,
        after: [u8; 2100],
    }
    const _: () = assert!(std::mem::size_of::<StatFs>() == 2168);

    unsafe extern "C" {
        fn acl_get_fd_np(fd: i32, kind: i32) -> *mut c_void;
        fn acl_to_text(acl: *mut c_void, length: *mut isize) -> *mut c_char;
        fn acl_free(object: *mut c_void) -> i32;
        #[cfg_attr(target_arch = "x86_64", link_name = "fstatfs$INODE64")]
        fn fstatfs(fd: i32, into: *mut StatFs) -> i32;
    }

    pub fn entries(file: &std::fs::File, above: bool) -> std::io::Result<Vec<(u8, String, u32)>> {
        let mut volume = StatFs { before: [0; 64], flags: 0, after: [0; 2100] };
        // SAFETY: an open descriptor and a structure of the size the call fills.
        if unsafe { fstatfs(file.as_raw_fd(), &mut volume) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: an open descriptor; the list and its text are each freed once, after their use.
        let mut entries = unsafe {
            let acl = acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED);
            if acl.is_null() {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(ENOENT) {
                    return Err(error);
                }
                Vec::new()
            } else {
                let text = acl_to_text(acl, std::ptr::null_mut());
                let error = std::io::Error::last_os_error();
                acl_free(acl);
                if text.is_null() {
                    return Err(error);
                }
                let entries = super::acl_entries(&CStr::from_ptr(text).to_string_lossy(), above);
                acl_free(text.cast());
                entries
            }
        };
        // An external drive is mounted like this: every account may write as if it owned the file.
        if volume.flags & MNT_IGNORE_OWNERSHIP != 0 {
            entries.push((0, "everyone, as its volume ignores who owns a file".into(), super::WRITES));
        }
        Ok(entries)
    }
}

/// Who owns a file or folder, who else its mode and its access list let change it, which file it is
/// and what is in it, all through one open file.
pub fn access(path: &Path) -> Result<Access, String> {
    look(path, false)
}

/// Opens a file or folder without following a link at its name: a link or a pipe there, and another
/// file that took its place meanwhile, are errors. Root reads and changes what lies in a folder of
/// the service's account through this.
///
/// # Errors
/// [`std::io::ErrorKind::InvalidInput`] for what is neither a file nor a folder.
pub(crate) fn open_unfollowed(path: &Path) -> std::io::Result<(std::fs::File, std::fs::Metadata)> {
    let there = path.symlink_metadata()?;
    if !there.is_file() && !there.is_dir() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "it is neither a file nor a folder"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "macos")]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, mac::OPEN_FLAGS);
    let file = options.open(path)?;
    let data = file.metadata()?;
    if (data.dev(), data.ino()) != (there.dev(), there.ino()) {
        return Err(std::io::Error::other("another file took its place"));
    }
    Ok((file, data))
}

/// As [`access`], but of a folder above the state folder (`above`) only who may move what is in it:
/// see [`MOVES`]. With the sticky bit, as `/tmp` has it, the mode lets others add to it but not move
/// what is not theirs.
pub(crate) fn look(path: &Path, above: bool) -> Result<Access, String> {
    let told = |why: String| format!("{}: it or its access list cannot be read: {why}", path.display());
    let (file, data) = open_unfollowed(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::InvalidInput => format!("{}: {e}", path.display()),
        _ => told(e.to_string()),
    })?;
    let mut aces = if above && data.mode() & 0o1000 != 0 { Vec::new() } else { mode_entries(data.mode(), data.gid()) };
    #[cfg(target_os = "macos")]
    aces.extend(mac::entries(&file, above).map_err(|e| told(e.to_string()))?);
    Ok(Access {
        owner: account(data.uid()),
        aces,
        file: (data.dev(), data.ino()),
        content: if data.is_dir() { None } else { Some(content_of(&file).map_err(|e| told(e.to_string()))?) },
    })
}

/// Refuses a state folder below one in which another account may move it away and put its own there.
/// One in which others may only add files or folders is good.
fn nobody_else_moves(state_dir: &Path, trusted: &[&str], access: impl Fn(&Path) -> Result<Access, String>) -> Result<(), String> {
    for folder in state_dir.ancestors().skip(1).filter(|folder| folder.symlink_metadata().is_ok()) {
        let Access { owner, aces, .. } = access(folder)?;
        only_theirs(&owner, &aces, trusted).map_err(|why| {
            format!(
                "{}: {why}, and so may put another folder in place of {}. Give --state-dir a folder that only root and the service's account may move, or close this one to others, then install again",
                folder.display(),
                state_dir.display()
            )
        })?;
    }
    Ok(())
}

/// Makes the state folder of the service that runs as `service`, one that nobody but root and the
/// service changes; others read the node's status there. Nothing is changed before the first look.
/// `before` is the account the installed service ran as until now, when it is another one: the
/// folder itself may still be its, what is in it may not.
///
/// # Errors
/// It is a link or behind one, another account may move it, it could not be closed, something in it
/// that decides which primary the node follows is another account's to change or could not be looked
/// at, or that was taken away, replaced or written to meanwhile.
pub fn close(state_dir: &Path, service: u32, before: Option<u32>) -> Result<Folder, String> {
    close_with(state_dir, service, before, look)
}

fn close_with(state_dir: &Path, service: u32, before: Option<u32>, look: impl Fn(&Path, bool) -> Result<Access, String>) -> Result<Folder, String> {
    let state_dir = &std::path::absolute(state_dir).map_err(|e| format!("{}: {e}", state_dir.display()))?;
    let told = |what: &str, e: std::io::Error| format!("cannot {what} {}: {e}", state_dir.display());
    let (root, service_name) = (account(0), account(service));
    let trusted = [root.as_str(), service_name.as_str()];
    no_link_in(state_dir)?;
    nobody_else_moves(state_dir, &trusted, |path| look(path, true))?;
    // Held from here on: what is changed below is this folder, whatever is at its path by then.
    let folder = Folder::create(state_dir).map_err(|e| told("create", e))?;
    let held = folder.id().map_err(|e| told("look at", e))?;
    // Again, with the folders just made.
    nobody_else_moves(state_dir, &trusted, |path| look(path, true))?;
    let judged = |path: &Path| {
        let mut seen = look(path, false)?;
        if path == state_dir && seen.file != held {
            return Err(format!("{}: another folder took its place", path.display()));
        }
        if path == state_dir && before.is_some_and(|uid| seen.owner == account(uid)) {
            seen.owner = service_name.clone();
        }
        Ok(seen)
    };
    close_between_looks(state_dir, &trusted, judged, || {
        folder.file().set_permissions(std::fs::Permissions::from_mode(0o755)).map_err(|e| told("chmod", e))?;
        std::os::unix::fs::fchown(folder.file(), Some(service), None).map_err(|e| told("chown", e))?;
        // The mode leaves an access list as it is; one that lets nobody else write is kept.
        #[cfg(target_os = "macos")]
        if nobody_else_writes(&mac::entries(folder.file(), false).map_err(|e| told("read the access list of", e))?, &trusted).is_err() {
            let out = in_folder(&folder, "/bin/chmod").args(["-N", "."]).output().map_err(|e| told("take the access list off", e))?;
            if !out.status.success() {
                return Err(format!("{}: chmod -N: {}", state_dir.display(), String::from_utf8_lossy(&out.stderr).trim()));
            }
        }
        Ok(())
    })?;
    Ok(folder)
}

/// `program`, to run in the held folder: its `.` is that folder, not what is at the folder's path.
#[cfg(target_os = "macos")]
fn in_folder(folder: &Folder, program: &str) -> std::process::Command {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    unsafe extern "C" {
        fn fchdir(folder: i32) -> i32;
    }
    let held = folder.file().as_raw_fd();
    let mut command = std::process::Command::new(program);
    // SAFETY: between fork and exec only `fchdir`, on a descriptor the caller holds open.
    unsafe { command.pre_exec(move || if fchdir(held) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }) };
    command
}

/// Why root starts nothing by hand in `state_dir`: another account owns it or may put another in
/// its place, so what root checked there is not what it would use by name.
///
/// # Errors
/// As above, or a folder could not be looked at.
pub(crate) fn only_roots(state_dir: &Path, look: impl Fn(&Path, bool) -> Result<Access, String>) -> Result<(), String> {
    let state_dir = &std::path::absolute(state_dir).map_err(|e| format!("{}: {e}", state_dir.display()))?;
    let root = account(0);
    // The folder and those above it, as far as they are there: what is missing, root makes.
    for folder in state_dir.ancestors().filter(|folder| folder.symlink_metadata().is_ok()) {
        let Access { owner, aces, .. } = look(folder, folder != state_dir)?;
        only_theirs(&owner, &aces, &[root.as_str()]).map_err(|why| format!("{}: {why}", folder.display()))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "state_folder_tests.rs"]
mod tests;
