//! For an updater that does not run through the record: `ragon update` as it is today, and as it stays
//! on a machine where rollback was never set up (§1 of the spec).

use crate::engine::settled;
use crate::machine::PLACE;
use crate::record::Record;
use crate::{Layout, Result, files};
use std::path::Path;

const SET_UP: &str = "update rollback is set up on this machine, and this version cannot update a machine that keeps its previous version";

/// The shared update lock, held until it is dropped.
pub struct UpdateLock {
    _lock: files::Lock,
}

/// Why nothing in the folders of `layout` counts, or `None`: it counts, or there are no such folders. An
/// error: it counts, but a user could have written the file beside the record, so what the record means is
/// not known and nothing may go on (tracker #1867).
///
/// On Windows every user may create them. What is in the state folder can stop each start of `ragon`, an
/// update, a rollback and an uninstall, and the programs in the other one are started. So all four ask
/// this first, as `ragon-rescue` does. `trusted` says whether nobody but an administrator can change a
/// path; the real one is [`crate::only_administrators_write`].
pub fn ignored(layout: &Layout, trusted: fn(&Path) -> Result<()>) -> Result<Option<String>> {
    // The files too: a user's own file stays theirs in a folder that was closed later.
    let (record, more) = (layout.record(), layout.record_more());
    let place = layout.state.join(PLACE);
    let open = |path: &Path| {
        let is_there = !files::is_gone(path);
        is_there.then(|| trusted(path).err()).flatten()
    };
    let paths = [&layout.state, &record, &place, &layout.generations];
    let ignored = paths.into_iter().find_map(|path| open(path));
    match open(&more) {
        Some(why) if ignored.is_none() && !files::is_gone(&record) => Err(why),
        _ => Ok(ignored),
    }
}

/// Ask before the first download, and keep the answer until the update is over.
///
/// An error names an unfinished update or rollback, a set-up that waits for its restart, a record that
/// cannot be read, or a machine that is set up: its old paths are closed, and only `ragon-rescue` may
/// change what is installed. `None`: there is no shared lock on this machine to take, or this user may
/// not take it. A set-up that begins meanwhile does no harm: it counts only if the files it copied are
/// still the installed ones after the restart.
pub fn before_update(layout: &Layout) -> Result<Option<UpdateLock>> {
    never_set_up(layout)?;
    if !layout.state.is_dir() {
        return Ok(None);
    }
    let path = layout.lock();
    let lock = match files::open_lock(&path) {
        Ok(file) => files::take(file, &path)?,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return Ok(None),
        Err(error) => return Err(files::at(&path, error)),
    };
    // Whoever held the lock until now may have left a record.
    never_set_up(layout)?;
    Ok(Some(UpdateLock { _lock: lock }))
}

/// Whether this user may update an installation that is set up: only an administrator may. Asked first,
/// so that the answer says what to do.
pub fn may_change(layout: &Layout) -> Result<()> {
    match files::open_lock(&layout.lock()) {
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => Err(if cfg!(windows) {
            "this installation keeps its previous version, so only an administrator can update it: run `ragon update` in a terminal that was started as administrator; nothing was changed"
        } else {
            "this installation keeps its previous version, so only an administrator can update it: run `sudo ragon update`; nothing was changed"
        }
        .into()),
        // Whatever else is wrong, the update names.
        _ => Ok(()),
    }
}

/// Whether updates of this installation go through the record. A record in any other state than a settled
/// one is for [`before_update`] to refuse.
pub fn is_set_up(layout: &Layout) -> Result<bool> {
    Ok(Record::read(layout)?.is_some_and(|record| settled(record).is_ok()))
}

/// What the boot job found open at the last boot, for whoever can be told: nobody reads its output.
/// Ask [`ignored`] first; `trusted` is asked here about the report itself.
pub fn open_paths(layout: &Layout, trusted: impl FnOnce(&Path) -> Result<()>) -> Option<String> {
    // Without a record nothing is closed on purpose.
    if !layout.record().exists() {
        return None;
    }
    trusted(&layout.open_report()).ok()?;
    let found = std::fs::read_to_string(layout.open_report()).ok()?;
    Some(found.trim().into())
}

fn never_set_up(layout: &Layout) -> Result<()> {
    match Record::read(layout)? {
        None => Ok(()),
        Some(record) => {
            let why = settled(record).err().unwrap_or_else(|| SET_UP.into());
            Err(format!("{why}; nothing was changed"))
        }
    }
}
