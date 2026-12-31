//! The `VERSION` file that install.sh leaves beside the client's programs. `node provision` and the uninstaller
//! read it, and `ragon update` writes it beside the old paths. On a machine that keeps its previous version
//! those are closed, so it is written here, whenever another version was put in charge (tracker #2454).
//!
//! It names the version for people and tools; no start asks it. So whatever goes wrong here is said, and the
//! update or rollback goes on. A failed undo write keeps the saved text for the next recovery.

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
/// may be shared. The mode stays, and only the delegated writer can keep its own owner. Like `PUT` in src/install_record.rs of the launcher, and:
/// `$2` is the number of bytes that come, so a sender that ended early changes nothing; the new file is on the
/// disk before it takes the name, and the folder after.
const PUT: &str = r#"keep_writer=${3:-}
new="$(mktemp "$1.XXXXXX")" || exit 1
cat > "$new" && [ "$(wc -c < "$new")" -eq "${2:--1}" ] &&
if [ -f "$1" ] && [ ! -L "$1" ]; then
    set -- "$1" $(stat -c "%u:%g %a" "$1" 2>/dev/null || stat -f "%u:%g %Lp" "$1") &&
    { chown "$2" "$new" || [ "$keep_writer" = folder-owner ]; } &&
    chmod "$3" "$new"
else
    chmod 0644 "$new"
fi && { sync "$new" 2>/dev/null || sync; } &&
mv -f "$new" "$1" || { rm -f "$new"; exit 1; }
sync "${1%/*}" 2>/dev/null || sync"#;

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
    let Some((file, now)) = ours(layout) else {
        return Ok(());
    };
    let was = std::fs::read_to_string(&before).map_err(|error| files::at(&before, error))?;
    if was != now {
        put(&file, &was).map_err(|error| files::at(&file, error))?;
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
    shell.args(["-c", PUT, "sh"]).arg(file).arg(text.len().to_string());
    shell
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin");
    if os::is_administrator() {
        let owner = std::fs::symlink_metadata(folder).map_err(|error| files::at(folder, error))?;
        if owner.uid() == 0 {
            os::only_administrators_write(folder)?;
        } else {
            shell.arg("folder-owner").uid(owner.uid()).gid(owner.gid());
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

#[cfg(test)]
mod tests {
    use super::PUT;
    #[cfg(target_os = "macos")]
    use super::put;
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    use std::process::{Command, Stdio};

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "bug #6580: the VERSION writer cannot find chown on macOS"]
    fn replacing_an_existing_version_file_can_find_chown() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("VERSION");
        std::fs::write(&file, "v1\n").unwrap();

        put(&file, "v2\n").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"v2\n");
    }

    /// The helper as `put` starts it, told that `length` bytes come, and given `input`.
    fn publish(file: &Path, length: usize, input: &[u8], path: &str, args: &[&str]) -> bool {
        let mut child = Command::new("/bin/sh")
            .args(["-c", PUT, "sh"])
            .arg(file)
            .arg(length.to_string())
            .args(args)
            .env("PATH", path)
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait().unwrap().success()
    }

    /// A program that ends while it hands the text over leaves the helper a plain end of input (tracker #2454).
    #[test]
    fn a_publisher_that_ends_before_the_text_is_whole_changes_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("VERSION");
        std::fs::write(&file, "v1\n").unwrap();
        for part in [&b""[..], b"v"] {
            assert!(!publish(&file, 3, part, "/usr/bin:/bin", &[]), "{part:?}");
            assert_eq!(std::fs::read(&file).unwrap(), b"v1\n", "{part:?}");
            assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1, "{part:?}");
        }
        assert!(publish(&file, 3, b"v2\n", "/usr/bin:/bin", &[]));
        assert_eq!(std::fs::read(&file).unwrap(), b"v2\n");
    }

    #[test]
    fn a_delegated_version_writer_can_keep_its_own_ownership() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("VERSION");
        let chown = folder.path().join("chown");
        std::fs::write(&file, "v1\n").unwrap();
        std::fs::write(&chown, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&chown, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:/usr/bin:/bin", folder.path().display());

        assert!(!publish(&file, 3, b"v2\n", &path, &[]));
        assert_eq!(std::fs::read(&file).unwrap(), b"v1\n");
        assert!(publish(&file, 3, b"v2\n", &path, &["folder-owner"]));
        assert_eq!(std::fs::read(&file).unwrap(), b"v2\n");
    }

    /// The new file is on the disk before it takes the name, and the name after (tracker #2454).
    #[test]
    fn the_file_is_synced_before_and_the_folder_after_it_takes_the_name() {
        let folder = tempfile::tempdir().unwrap();
        let (file, stubs) = (folder.path().join("VERSION"), folder.path().join("stubs"));
        std::fs::write(&file, "v1\n").unwrap();
        std::fs::create_dir(&stubs).unwrap();
        // Notes what it is asked to sync, and what the file holds then.
        let log = stubs.join("log");
        let stub = format!(
            "#!/bin/sh\necho \"$1 $(cat '{}')\" >> '{}'\n",
            file.display(),
            log.display()
        );
        std::fs::write(stubs.join("sync"), stub).unwrap();
        std::fs::set_permissions(stubs.join("sync"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:/usr/bin:/bin", stubs.display());
        assert!(publish(&file, 3, b"v2\n", &path, &[]));
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        let calls: Vec<&str> = log.lines().collect();
        assert_eq!(calls.len(), 2, "{calls:?}");
        let new = format!("{}.", file.display());
        assert!(calls[0].starts_with(&new) && calls[0].ends_with(" v1"), "{calls:?}");
        assert_eq!(calls[1], format!("{} v2", folder.path().display()));
    }
}
