//! What lies in the state folder counts only if administrators alone can have written it. On Windows every
//! user may make a folder there before the set-up does, and what is in it stays theirs when the folder
//! above is closed. The set-up asks this about everything that it finds, and whoever reads something back
//! asks it again.

#[cfg(target_os = "linux")]
use crate::containers;
use crate::files::{self, at, is_gone};
use crate::{Result, os};
use std::fs;
use std::path::Path;

/// Refuses `path`, or whatever lies below it, if somebody other than an administrator can have written it.
/// Nothing is there: nothing to refuse. No link is followed.
pub(crate) fn check(path: &Path, trusted: &dyn Fn(&Path) -> Result<()>) -> Result<()> {
    let kind = match fs::symlink_metadata(path) {
        Err(_) if is_gone(path) => return Ok(()),
        found => found.map_err(|error| at(path, error))?.file_type(),
    };
    if !kind.is_file() && !kind.is_dir() {
        return Err(at(path, "is neither a plain file nor a folder"));
    }
    if let Err(why) = trusted(path) {
        let is_theirs = kind.is_file() && is_handed_over(path);
        // It can also have been removed or replaced since it was found.
        return if is_gone(path) || is_theirs && os::is_only_its_owners(path).unwrap_or(false) {
            Ok(())
        } else {
            Err(why)
        };
    }
    if kind.is_dir() {
        for item in fs::read_dir(path).map_err(|error| at(path, error))? {
            check(&item.map_err(|error| at(path, error))?.path(), trusted)?;
        }
    }
    Ok(())
}

/// Refuses a file at `path` or below it that the set-up gives to the account of a service, and that is
/// another file as well: its rights would change with it. The set-up asks this before it changes anything,
/// also about what [`check`] lets pass. Whoever changes the rights asks again, on the open file.
pub(crate) fn no_other_names(path: &Path) -> Result<()> {
    let kind = match fs::symlink_metadata(path) {
        Err(_) if is_gone(path) => return Ok(()),
        found => found.map_err(|error| at(path, error))?.file_type(),
    };
    if kind.is_dir() {
        for item in fs::read_dir(path).map_err(|error| at(path, error))? {
            no_other_names(&item.map_err(|error| at(path, error))?.path())?;
        }
    } else if is_handed_over(path) && os::names_at(path).map_err(|error| at(path, error))? != 1 {
        return Err(at(path, files::OTHER_NAME));
    }
    Ok(())
}

/// The files that the set-up itself gives to the account of a service: the locks, and on Linux what the
/// node monitor writes about the containers. Nothing in them is believed.
fn is_handed_over(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    if [containers::ASK, containers::STOPPED]
        .iter()
        .any(|name| path.ends_with(name))
    {
        return true;
    }
    path.extension().is_some_and(|end| end == "lock")
        && path
            .parent()
            .is_some_and(|folder| folder.ends_with("services"))
}
