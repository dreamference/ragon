//! The `VERSION` file that install.sh leaves beside the client's programs. `node provision` and the uninstaller
//! read it, and `ragon update` writes it beside the old paths. On a machine that keeps its previous version
//! those are closed, so it is written here, whenever another version was put in charge (tracker #2454).
//!
//! It names the version for people and tools; no start asks it. So whatever goes wrong here is said, and the
//! update, the rollback or the undo goes on.

use crate::{Layout, Result, files, os};
use std::io::Write as _;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const NAME: &str = "VERSION";
/// The client's install record and its first line, as src/install_record.rs of the launcher has them.
const RECORD: &str = "ragon-install-record";
const HEADER: &str = "ragon-install-record\t1";
/// In the state folder: the file as it was before the first change, for the undo of the set-up.
const BEFORE: &str = "version-before";
const NAME_LIMIT: u64 = 1 << 10;
const RECORD_LIMIT: u64 = 1 << 22;
/// Puts the input in place as `$1`, whole or not at all, through a new file whose name nothing has: the folder
/// may be shared. The file's mode and owner stay. The same as `PUT` in src/install_record.rs of the launcher.
const PUT: &str = r#"new="$(mktemp "$1.XXXXXX")" || exit 1; cat > "$new" && if [ -f "$1" ] && [ ! -L "$1" ]; then set -- "$1" $(stat -c "%u:%g %a" "$1" 2>/dev/null || stat -f "%u:%g %Lp" "$1") && chown "$2" "$new" && chmod "$3" "$new"; else chmod 0644 "$new"; fi && mv -f "$new" "$1" || { rm -f "$new"; exit 1; }"#;

/// The installed version is `version` now. The first change keeps what the file held.
pub(crate) fn name(layout: &Layout, version: &str) {
    let Some((file, now)) = ours(layout) else {
        return;
    };
    let line = format!("v{}\n", version.trim_start_matches('v'));
    if now == line {
        return;
    }
    let before = layout.state.join(BEFORE);
    let kept = if files::is_gone(&before) {
        files::atomic_write(&before, now.as_bytes()).map_err(|error| files::at(&before, error))
    } else {
        Ok(())
    };
    say(&file, kept.and_then(|()| put(&file, &line)));
}

/// The set-up is taken back: the programs at the old paths are those of before it, and so is their name.
pub(crate) fn give_back(layout: &Layout) -> Result<()> {
    let before = layout.state.join(BEFORE);
    if files::is_gone(&before) {
        return Ok(());
    }
    if let Some((file, now)) = ours(layout) {
        let was = std::fs::read_to_string(&before).map_err(|error| files::at(&before, error));
        let given = was.and_then(|was| if was == now { Ok(()) } else { put(&file, &was) });
        say(&file, given);
    }
    files::forget(&before)
}

fn say(file: &Path, done: Result<()>) {
    if let Err(why) = done {
        eprintln!("⚠️  {} may name another version: {why}", file.display());
    }
}

/// The file and its text when it is Ragon's, by the rule of `ragon update`: a plain file that the install
/// record names, or, without a record of Ragon's, one word at install.sh's own place.
fn ours(layout: &Layout) -> Option<(PathBuf, String)> {
    let client = layout.old.iter().find(|old| old.name == "client")?;
    let place = client.path.parent()?;
    // A link further up is the machine's own; one at the file or the record is not followed.
    let folder = place.canonicalize().ok()?;
    let file = folder.join(NAME);
    let text = files::read_foreign(&file, NAME_LIMIT).ok()?;
    let record = files::read_foreign(&folder.join(RECORD), RECORD_LIMIT).ok();
    let is_ours = match record
        .as_deref()
        .and_then(|record| record.strip_prefix(HEADER)?.strip_prefix('\n'))
    {
        Some(lines) => lines.lines().any(|line| {
            line.starts_with("older\t") || line.starts_with("file\t") && line.ends_with("\tVERSION")
        }),
        None => place.ends_with("dreamference/ragon") && text.split_whitespace().count() == 1,
    };
    is_ours.then_some((file, text))
}

/// Writes `text` with the rights of the folder's owner: root does nothing by a name in a folder that a user can
/// change at any moment.
fn put(file: &Path, text: &str) -> Result<()> {
    let folder = file.parent().ok_or("it has no folder")?;
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", PUT, "sh"]).arg(file);
    shell
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin");
    if os::is_administrator() {
        let owner = std::fs::symlink_metadata(folder).map_err(|error| files::at(folder, error))?;
        if owner.uid() == 0 {
            os::only_administrators_write(folder)?;
        } else {
            shell.uid(owner.uid()).gid(owner.gid());
        }
    }
    shell
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = shell.spawn().map_err(|error| format!("/bin/sh: {error}"))?;
    // A shell that ended early says why itself.
    let _ = child
        .stdin
        .take()
        .map(|mut input| input.write_all(text.as_bytes()));
    let output = child
        .wait_with_output()
        .map_err(|error| format!("/bin/sh: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(format!(
        "it could not be written: {}",
        said.lines().next().unwrap_or("no reason given")
    ))
}
