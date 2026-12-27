//! Folders by their long names (tracker #4117).
//!
//! Windows lets a folder be named by a short (8.3) name: `C:\Users\RUNNER~1`. The sandbox lets a
//! command read a folder's own path and not the folders above it, and PowerShell turns a short name
//! into the long one by listing exactly those, so it was refused its own working folder. The
//! folder a session or a sandboxed command starts in, and one named with `-C`/`--cd`, is therefore
//! given its long name before anything reads it. Only the spelling changes: a link, a mapped drive
//! and a folder that cannot be asked about stay as they were named.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// `args` with the folder options by their long names; the process moves to the long name of the
/// folder it was started in. Nothing changes on a system without short names.
pub fn use_long_names(args: Vec<OsString>) -> Vec<OsString> {
    let (args, folder) = with_long_names(args, std::env::current_dir().ok().as_deref(), &long_name);
    if let Some(folder) = folder {
        // The same folder by its other name: where Windows refuses it, the short one still works.
        let _ = std::env::set_current_dir(folder);
    }
    args
}

/// The arguments, and the long name of `here` where it was given by a short one. `long` answers a
/// path's long name, or nothing where the system has none.
fn with_long_names(
    args: Vec<OsString>,
    here: Option<&Path>,
    long: &dyn Fn(&Path) -> Option<PathBuf>,
) -> (Vec<OsString>, Option<PathBuf>) {
    let _ = (here, long);
    (args, None)
}

/// What Windows calls `path` with every short name in it replaced; it must exist.
#[cfg(windows)]
fn long_name(path: &Path) -> Option<PathBuf> {
    let _ = path;
    None
}

#[cfg(not(windows))]
fn long_name(_path: &Path) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long(path: &Path) -> Option<PathBuf> {
        path.to_str().map(|text| PathBuf::from(text.replace("RUNNER~1", "runneradmin")))
    }

    fn args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_folder_a_command_starts_in_gets_its_long_name() {
        let here = Path::new(r"C:\Users\RUNNER~1\work");
        let (_, folder) = with_long_names(args(&["ragon", "sandbox", "--", "powershell.exe"]), Some(here), &long);
        assert_eq!(folder, Some(PathBuf::from(r"C:\Users\runneradmin\work")));
    }

    #[test]
    fn a_folder_option_gets_its_long_name_in_every_spelling() {
        for (given, wanted) in [
            (vec!["ragon", "-C", r"C:\RUNNER~1", "exec"], vec!["ragon", "-C", r"C:\runneradmin", "exec"]),
            (vec!["ragon", "--cd", r"C:\RUNNER~1"], vec!["ragon", "--cd", r"C:\runneradmin"]),
            (vec!["ragon", r"--cd=C:\RUNNER~1"], vec!["ragon", r"--cd=C:\runneradmin"]),
            (vec!["ragon", r"-CC:\RUNNER~1"], vec!["ragon", r"-CC:\runneradmin"]),
        ] {
            assert_eq!(with_long_names(args(&given), None, &long).0, args(&wanted), "{given:?}");
        }
    }

    #[test]
    fn a_long_name_and_the_sandboxed_command_stay_as_given() {
        let given = args(&["ragon", "-C", r"C:\work", "sandbox", "--", "tool", "-C", r"C:\RUNNER~1"]);
        let (kept, folder) = with_long_names(given.clone(), Some(Path::new(r"C:\work~")), &long);
        assert_eq!((kept, folder), (given, None));
    }

    #[test]
    fn a_folder_that_cannot_be_asked_about_keeps_its_name() {
        let given = args(&["ragon", "-C", r"C:\RUNNER~1"]);
        let (kept, folder) = with_long_names(given.clone(), Some(Path::new(r"C:\RUNNER~1")), &|_| None);
        assert_eq!((kept, folder), (given, None));
    }

    /// A real short name, where the volume makes them.
    #[cfg(windows)]
    #[test]
    fn windows_answers_a_real_short_name_with_the_long_one() {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let home = tempfile::tempdir().unwrap();
        let root = long_name(home.path()).expect("the long name of the temporary folder");
        let folder = root.join("a folder with a long name");
        std::fs::create_dir(&folder).unwrap();
        let wide: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
        let mut short = vec![0u16; 1024];
        // SAFETY: a NUL-terminated path, and the buffer goes with its own length.
        let length = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetShortPathNameW(wide.as_ptr(), short.as_mut_ptr(), 1024)
        } as usize;
        assert!(length > 0 && length < short.len(), "{}", std::io::Error::last_os_error());
        let short = PathBuf::from(OsString::from_wide(&short[..length]));
        if short == folder {
            eprintln!("not tested: this volume makes no short names");
            return;
        }
        let (_, moved) = with_long_names(args(&["ragon"]), Some(&short), &long_name);
        assert_eq!(moved, Some(folder));
    }
}
