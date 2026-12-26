//! Puts what decides which primary the node follows into new folders and files (Windows, tracker
//! #2144). Closing a folder ends no handle, and one opened before with only the right to change the
//! access list or the owner is in nobody's way, so no later open shows that it is there. It leads to
//! the file or folder it was opened on, never to a name: once those are new, it changes nothing.

use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetSecurityDescriptorControl, OWNER_SECURITY_INFORMATION, SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERITED, SECURITY_ATTRIBUTES,
    SetFileSecurityW, SetSecurityDescriptorControl,
};
use windows_sys::Win32::Storage::FileSystem::{CreateDirectoryW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT};

use crate::sidecar_run::{PIN_WAYS, SID_ADMINISTRATORS, SID_SYSTEM};

/// The new folder while it is filled, and the old one while it is emptied: both beside the state
/// folder, so that a rename moves what is not made anew.
fn beside(state_dir: &Path, what: &str) -> PathBuf {
    let mut name = state_dir.file_name().unwrap_or_default().to_os_string();
    name.push(what);
    state_dir.with_file_name(name)
}

fn told(path: &Path, why: impl std::fmt::Display) -> String {
    format!("{}: {why}", path.display())
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// Refuses while an earlier install that was cut off left one of its two folders: the state folder
/// may lack what is in there, the pin too.
///
/// # Errors
/// One of them is there, or cannot be looked at.
pub fn none_was_cut_off(state_dir: &Path) -> Result<(), String> {
    for left in [beside(state_dir, ".new"), beside(state_dir, ".old")] {
        match left.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(told(&left, e)),
            Ok(_) => {
                return Err(told(
                    &left,
                    format!(
                        "it was left by an install that did not finish. Move back into {} what is missing there, delete it, then install again",
                        state_dir.display()
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Renames, and for five seconds tries again: a virus scanner opens what was just written and is gone
/// in a moment, while a program that stays is refused.
pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    retry_rename(|| fs::rename(from, to))
}

/// Publication and recovery both require an absent destination.
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let (from, to) = (wide(from), wide(to));
    retry_rename(|| {
        // SAFETY: both paths are NUL-terminated and live throughout the call.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    })
}

fn retry_rename(mut rename: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let mut tries = 25;
    loop {
        match rename() {
            Err(e)
                if tries > 0
                    && (e.kind() == io::ErrorKind::PermissionDenied
                        || e.raw_os_error() == Some(ERROR_SHARING_VIOLATION)) =>
            {
                tries -= 1;
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            done => return done,
        }
    }
}

/// Makes a folder that from its first moment admits SYSTEM, the Administrators and this account only.
pub(crate) fn make_closed(folder: &Path) -> io::Result<()> {
    let me = crate::windows_service::current_user_sid()?;
    let sddl = format!("D:P(A;OICI;FA;;;{SID_SYSTEM})(A;OICI;FA;;;{SID_ADMINISTRATORS})(A;OICI;FA;;;{me})");
    let sddl: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut sd = std::ptr::null_mut();
    // SAFETY: NUL-terminated strings; the descriptor outlives the call that reads it and is freed once.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
        let made = if CreateDirectoryW(wide(folder).as_ptr(), &attributes) == 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
        LocalFree(sd as _);
        made
    }
}

/// Gives `to` the owner and the access list of `from`, entry by entry as they are. A list that hands its
/// entries down stays one: otherwise what is new in the folder has them as its own.
fn admit_as(from: &Path, to: &Path) -> io::Result<()> {
    let which = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut sd = std::ptr::null_mut();
    let (mut control, mut revision) = (0, 0);
    // SAFETY: NUL-terminated paths; the descriptor is filled by the first call and freed once.
    unsafe {
        let code = GetNamedSecurityInfoW(
            wide(from).as_ptr(),
            SE_FILE_OBJECT,
            which,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        );
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        // Windows keeps the mark only where it is asked to.
        let kept = GetSecurityDescriptorControl(sd, &mut control, &mut revision) != 0
            && (control & SE_DACL_AUTO_INHERITED == 0 || SetSecurityDescriptorControl(sd, SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERIT_REQ) != 0);
        let set = if !kept || SetFileSecurityW(wide(to).as_ptr(), which, sd) == 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
        LocalFree(sd as _);
        set
    }
}

/// Makes `to` a new file with what `from` holds.
fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    // The service's own pin admits no administrator: it opens with the right to back up.
    let mut old = OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(from)?;
    let mut new = OpenOptions::new().write(true).create_new(true).open(to)?;
    io::copy(&mut old, &mut new)?;
    new.set_modified(old.metadata()?.modified()?)
}

/// [`copy_file`] of a file that nobody may change or delete meanwhile, and that stays read-only if it is.
pub(crate) fn copy_alone(from: &Path, to: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let mut old = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).custom_flags(flags).open(from)?;
    let mut new = OpenOptions::new().write(true).create_new(true).open(to)?;
    io::copy(&mut old, &mut new)?;
    let data = old.metadata()?;
    new.set_modified(data.modified()?)?;
    if data.permissions().readonly() { new.set_permissions(data.permissions()) } else { Ok(()) }
}

/// Pin the detached source while its copy is verified and published. A retained directory may
/// itself have named data streams. A buffer too small for the stream inventory is a refusal.
pub(crate) fn retained(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_HANDLE_EOF;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_SHARE_READ, FILE_STREAM_INFO, FileStreamInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx,
    };

    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let dir = file.metadata()?.is_dir();
    if !dir {
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: the live handle and output storage have the required types.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, info.as_mut_ptr()) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful call initialized the output.
        if unsafe { info.assume_init() }.nNumberOfLinks != 1 {
            return Err(io::Error::other(
                "retained file has another name; the original must be kept",
            ));
        }
    }
    let mut buffer = [0u64; 64];
    let ptr = buffer.as_mut_ptr();
    // SAFETY: the live file handle and aligned, initialized output buffer cover the call.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as _,
            FileStreamInfo,
            ptr.cast(),
            std::mem::size_of_val(&buffer) as u32,
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        if dir && error.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
            return Ok(file);
        }
        return Err(io::Error::new(
            error.kind(),
            format!("cannot verify data streams: {error}"),
        ));
    }
    // SAFETY: FILE_STREAM_INFO fits in the buffer. Read the name from the enclosing allocation.
    let info = unsafe { &*ptr.cast::<FILE_STREAM_INFO>() };
    let default: Vec<u16> = "::$DATA".encode_utf16().collect();
    let name_offset = std::mem::offset_of!(FILE_STREAM_INFO, StreamName) / 2;
    // SAFETY: the fixed default name fits after the header inside the aligned buffer.
    let name =
        unsafe { std::slice::from_raw_parts(ptr.cast::<u16>().add(name_offset), default.len()) };
    let ordinary = if dir {
        info.StreamNameLength == 0
    } else {
        info.StreamNameLength as usize == default.len() * 2 && name == default
    };
    if info.NextEntryOffset != 0 || !ordinary {
        return Err(io::Error::other(
            "retained object has a named data stream; the original must be kept",
        ));
    }
    Ok(file)
}

/// Makes everything in `from` anew in the folder `to`.
fn copy_all(from: &Path, to: &Path) -> Result<(), String> {
    for entry in fs::read_dir(from).map_err(|e| told(from, e))? {
        let entry = entry.map_err(|e| told(from, e))?;
        let (old, new) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type().map_err(|e| told(&old, e))?;
        if kind.is_symlink() {
            return Err(told(&old, "it is a link"));
        }
        if kind.is_dir() {
            fs::create_dir(&new).map_err(|e| told(&new, e))?;
            copy_all(&old, &new)?;
        } else {
            copy_file(&old, &new).map_err(|e| told(&old, e))?;
        }
        admit_as(&old, &new).map_err(|e| told(&old, e))?;
    }
    Ok(())
}

/// Fills `new` with the folders of the pin and of the certificate and all that is in them. Each gets
/// its access list last: until then `new` admits no other account.
fn copy_ways(state_dir: &Path, new: &Path) -> Result<(), String> {
    for way in PIN_WAYS {
        let mut made = Vec::new();
        let (mut from, mut to) = (state_dir.to_path_buf(), new.to_path_buf());
        for name in way {
            from.push(name);
            to.push(name);
            if !from.is_dir() {
                break;
            }
            fs::create_dir(&to).map_err(|e| told(&to, e))?;
            made.push((from.clone(), to.clone()));
        }
        if made.len() == way.len() {
            copy_all(&from, &to)?;
        }
        for (from, to) in made.iter().rev() {
            admit_as(from, to).map_err(|e| told(from, e))?;
        }
    }
    Ok(())
}

/// Moves over what `from` holds and `to` does not, folder by folder, and notes each move in `moved`.
fn move_missing(from: &Path, to: &Path, moved: &mut Vec<(PathBuf, PathBuf)>) -> Result<(), String> {
    for entry in fs::read_dir(from).map_err(|e| told(from, e))? {
        let entry = entry.map_err(|e| told(from, e))?;
        let (here, there) = (entry.path(), to.join(entry.file_name()));
        match there.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                rename(&here, &there).map_err(|e| told(&here, e))?;
                moved.push((here, there));
            }
            Err(e) => return Err(told(&there, e)),
            Ok(kind) if kind.is_dir() && entry.file_type().is_ok_and(|kind| kind.is_dir()) => move_missing(&here, &there, moved)?,
            Ok(_) => {}
        }
    }
    Ok(())
}

/// Deletes the folders of the pin and of the certificate: Windows moves no folder in which a program
/// has something open, be it only to read, and what is deleted is no longer in it.
fn delete_ways(state_dir: &Path) -> Result<(), String> {
    for way in PIN_WAYS {
        let folder = way.iter().fold(state_dir.to_path_buf(), |folder, name| folder.join(name));
        match fs::remove_dir_all(&folder) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(told(&folder, e)),
            _ => {}
        }
    }
    Ok(())
}

/// Makes the state folder, the folders of the pin and of the certificate, and all that is in those
/// anew, with the owners and access lists they have, and moves the rest of the state folder over.
/// `check` is asked of the new folder before anything of the old one is touched.
///
/// # Errors
/// `check` refuses the new folder, or a program holds something in the state folder so that it
/// cannot be moved: the state folder is in its place then, with all that was in it. Or the emptied
/// old one could not be deleted.
pub fn renew(state_dir: &Path, check: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    let (new, old) = (beside(state_dir, ".new"), beside(state_dir, ".old"));
    let held = |e: String| format!("{e}. Close the programs that use {}, or restart the computer, then install again", state_dir.display());
    make_closed(&new).map_err(|e| told(&new, e))?;
    let filled = copy_ways(state_dir, &new).and_then(|()| admit_as(state_dir, &new).map_err(|e| told(state_dir, e))).and_then(|()| check(&new));
    if let Err(why) = filled {
        let _ = fs::remove_dir_all(&new);
        return Err(why);
    }
    // From here on a folder that cannot be put back stays, and `none_was_cut_off` names it.
    if let Err(why) = delete_ways(state_dir).and_then(|()| rename(state_dir, &old).map_err(|e| told(state_dir, e))) {
        return Err(held(put_back(&new, state_dir, why)));
    }
    let mut moved = Vec::new();
    if let Err(why) = rename(&new, state_dir).map_err(|e| told(&new, e)).and_then(|()| move_missing(&old, state_dir, &mut moved)) {
        let back = moved.iter().rev().try_for_each(|(from, to)| rename(to, from));
        let back = back.and_then(|()| if new.exists() { Ok(()) } else { rename(state_dir, &new) }).and_then(|()| rename(&old, state_dir));
        return Err(held(match back {
            Ok(()) => put_back(&new, state_dir, why),
            Err(e) => format!("{why}; it could not be put back either: {e}"),
        }));
    }
    fs::remove_dir_all(&old).map_err(|e| told(&old, format!("the state folder was made anew, but the old one cannot be deleted: {e}. Delete it, then install again")))
}

/// Gives the state folder the checked copies of what was deleted in it, and returns `why` with what
/// went wrong in that.
fn put_back(new: &Path, state_dir: &Path, why: String) -> String {
    match move_missing(new, state_dir, &mut Vec::new()).and_then(|()| fs::remove_dir_all(new).map_err(|e| told(new, e))) {
        Ok(()) => why,
        Err(e) => format!("{why}; what the state folder held could not all be put back: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELETE_TOO: u32 = 0x0007; // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
    const NOT_DELETE: u32 = 0x0003; // as Python and most programs open a file

    /// A state folder below a folder of its own, with a pin, a certificate, a setting beside the
    /// pin's folder and a log.
    fn a_state_folder(label: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("renew-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let state = root.join("node");
        for (file, text) in FILES {
            let file = state.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        (root, state)
    }

    const FILES: [(&str, &str); 5] = [
        (r".config\dreamference\primary-jwt.pub.pem", "the pin"),
        (r".config\dreamference\remote\server\key", "a key"),
        (r".config\other\setting", "a setting"),
        (r".local\share\dreamference\cluster-tls\node.pem", "the certificate"),
        (r"logs\engine.log", "a line"),
    ];

    fn is_whole(root: &Path, state: &Path, told: &str) {
        for (file, text) in FILES {
            assert_eq!(fs::read_to_string(state.join(file)).unwrap_or_default(), text, "{told}: {file}");
        }
        assert_eq!(fs::read_dir(root).unwrap().count(), 1, "{told}: a folder is left beside the state folder");
    }

    #[test]
    fn a_state_folder_in_use_stays_whole_and_is_made_anew_once_it_is_not() {
        let (root, state) = a_state_folder("held");
        for (file, share) in [(4, DELETE_TOO), (4, NOT_DELETE), (2, DELETE_TOO), (0, NOT_DELETE), (3, NOT_DELETE)] {
            let place = state.join(FILES[file].0);
            let told = format!("{} open, shared {share:#x}", place.display());
            let held = OpenOptions::new().read(true).share_mode(share).open(&place).unwrap();
            let why = renew(&state, |_| Ok(())).expect_err(&told);
            assert!(why.contains("Close the programs"), "{told}: {why}");
            drop(held);
            is_whole(&root, &state, &told);
        }
        assert_eq!(renew(&state, |_| Ok(())), Ok(()));
        is_whole(&root, &state, "nobody holds anything");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_new_folder_that_is_refused_replaces_nothing() {
        let (root, state) = a_state_folder("refused");
        let refused = renew(&state, |new| {
            assert_eq!(fs::read_to_string(new.join(FILES[0].0)).unwrap(), "the pin");
            Err("not that".into())
        });
        assert_eq!(refused, Err("not that".into()));
        is_whole(&root, &state, "refused");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn what_a_cut_off_install_left_is_named_and_kept() {
        let (root, state) = a_state_folder("cut");
        assert_eq!(none_was_cut_off(&state), Ok(()));
        for left in ["node.new", "node.old"] {
            let left = root.join(left);
            fs::create_dir(&left).unwrap();
            let why = none_was_cut_off(&state).unwrap_err();
            assert!(why.starts_with(&left.display().to_string()) && why.contains("did not finish"), "{why}");
            fs::remove_dir(&left).unwrap();
        }
        is_whole(&root, &state, "looked at only");
        fs::remove_dir_all(root).unwrap();
    }
}
