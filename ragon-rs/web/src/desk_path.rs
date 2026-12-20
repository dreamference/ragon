//! Where `ragon web` learns the `PATH` of a thread that works in a desk folder
//! (specs/DREAMFERENCE_RAGON_DESK_WORK.md §4.2, §6.1). The folder test and the `PATH` value live in
//! `ragon-desk`, which this crate does not link (its tests build without the rest of the launcher's
//! crates); the launcher registers the function once at start, and a server that never does
//! answers "no desk folder": every thread keeps the user's own `PATH`.

use std::path::Path;
use std::sync::OnceLock;

/// `(CODEX_HOME, the folder, the window's view choice)` to the `PATH` for that folder's commands,
/// or `None` for a code project.
pub type DeskPathSource = fn(&Path, &str, Option<&str>) -> Option<String>;

static SOURCE: OnceLock<DeskPathSource> = OnceLock::new();

/// Registers the source; the first registration stands.
pub fn set_source(source: DeskPathSource) {
    let _ = SOURCE.set(source);
}

/// The `PATH` for a thread in `cwd`, when a source is registered and `cwd` is a desk folder.
pub fn path_for(codex_home: &Path, cwd: &str, view: Option<&str>) -> Option<String> {
    SOURCE.get().and_then(|source| source(codex_home, cwd, view))
}
