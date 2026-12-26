//! The install record: what an install put on the machine, written by the installer as it goes, so that
//! `ragon uninstall` removes exactly that.
//!
//! One line per thing, `kind<TAB>value<TAB>path`, after the header. install.sh writes three of them:
//! - a Mac node's, `ragon-install-record` in its prefix, root's: the two folders (`root`), each folder it made
//!   (`dir`), each file with its sha256 (`file`), the files the daemon will write (`data`), links with
//!   their target (`link`), daemons with their data folder (`daemon`), and the role account and its group
//!   with their numbers (`account`, `group`) when it made them.
//! - an engine folder's, `.install-record` in it, with paths in the folder; the updater writes it too.
//! - the client's, `ragon-install-record` beside `VERSION`, with paths in the install folder.
//!
//! `older` says that there was an install without a record before: the installer or `ragon update` began this
//! one over it, so what it does not name is judged as without a record.
//!
//! A thing is noted before it is made, and only when it was not there: what a person had stays theirs. A
//! file or a link that is replaced with each version is noted each time, so one path can have more than one
//! sha256 or target: each is one that Ragon put there. A line that was cut short is not a line.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The record of a Mac node and of a client. The name says whose it is: a folder of a person's choice can hold
/// another package's `install-record`.
pub const NAME: &str = "ragon-install-record";
/// The record in an engine's folder.
pub const ENGINE_NAME: &str = ".install-record";
/// The first line; a later format has another number.
pub const HEADER: &str = "ragon-install-record\t1";

/// Shell that puts its input in place as the record `$1`, for a record that root writes: through a new file
/// whose name nothing has, whole or not at all, keeping the mode and owner of a record it replaces (a new one is for all to read). install.sh has the same as `RECORD_PUT`.
pub const PUT: &str = r#"new="$(mktemp "$1.XXXXXX")" || exit 1; cat > "$new" && if [ -f "$1" ] && [ ! -L "$1" ]; then set -- "$1" $(stat -c "%u:%g %a" "$1" 2>/dev/null || stat -f "%u:%g %Lp" "$1") && chown "$2" "$new" && chmod "$3" "$new"; else chmod 0644 "$new"; fi && mv -f "$new" "$1" || { rm -f "$new"; exit 1; }"#;

/// What the record says of one path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Made {
    /// A file with one of these sha256s.
    File(Vec<String>),
    /// A file whose content changes as Ragon runs.
    Data,
    /// A link to one of these targets.
    Link(Vec<String>),
    Folder,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    lines: Vec<[String; 3]>,
}

impl Record {
    /// The record's lines, or why it cannot be used.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.split_inclusive('\n').filter_map(|line| line.strip_suffix('\n'));
        match lines.next() {
            Some(HEADER) => {}
            Some(other) if other.starts_with("ragon-install-record\t") => {
                return Err("a newer Ragon wrote it; uninstall with that version".into());
            }
            _ => return Err("it is not an install record".into()),
        }
        let lines = lines
            .filter_map(|line| {
                let mut words = line.split('\t').map(str::to_string);
                let line = [words.next()?, words.next()?, words.next()?];
                (words.next().is_none() && !line[2].is_empty()).then_some(line)
            })
            .collect();
        Ok(Self { lines })
    }

    /// The path of the last line of this kind and value: `root state`, `daemon <label>`.
    pub fn path_of(&self, kind: &str, value: &str) -> Option<&str> {
        self.lines.iter().rev().find(|line| line[0] == kind && line[1] == value).map(|line| line[2].as_str())
    }

    /// The value of the last line of this kind: `account`, `group`.
    pub fn value_of(&self, kind: &str) -> Option<&str> {
        self.lines.iter().rev().find(|line| line[0] == kind).map(|line| line[1].as_str())
    }

    /// Everything on disk that the record names, by its path below `base` (an absolute path stays as it
    /// is). A path with a `..` in it names nothing.
    pub fn made(&self, base: &Path) -> BTreeMap<PathBuf, Made> {
        let mut made = BTreeMap::new();
        for [kind, value, path] in &self.lines {
            let path = base.join(path);
            if path.components().any(|part| part.as_os_str() == "..") {
                continue;
            }
            let one = match kind.as_str() {
                "file" | "link" => {
                    let mut values = match made.remove(&path) {
                        Some(Made::File(values)) if kind == "file" => values,
                        Some(Made::Link(values)) if kind == "link" => values,
                        _ => Vec::new(),
                    };
                    values.push(value.clone());
                    if kind == "file" { Made::File(values) } else { Made::Link(values) }
                }
                "data" => Made::Data,
                "dir" => Made::Folder,
                _ => continue,
            };
            made.insert(path, one);
        }
        made
    }

    /// The record with only the lines `keep` wants, as text.
    pub fn only(&self, keep: impl Fn(&str, &str) -> bool) -> String {
        let lines = self.lines.iter().filter(|[kind, _, path]| keep(kind, path));
        std::iter::once(HEADER.to_string()).chain(lines.map(|line| line.join("\t"))).map(|line| line + "\n").collect()
    }
}

/// Puts a record, or `VERSION` beside it, in place, whole or not at all, through a new file whose name nothing
/// has: the folder may be shared, and what is in it is not Ragon's to write over.
pub fn put(file: &Path, text: &str) -> std::io::Result<()> {
    put_with_rights_of(file, text, None)
}

/// [`put`], with the mode, owner and group of the file it replaces, exactly: a private record stays private,
/// and one that the uninstaller refuses, since others can write it, is not made to look trusted.
fn put_with_rights_of(file: &Path, text: &str, old: Option<&std::fs::Metadata>) -> std::io::Result<()> {
    let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    let mut prefix = name.to_os_string();
    prefix.push(".");
    let mut new = tempfile::Builder::new().prefix(&prefix).tempfile_in(dir)?;
    new.write_all(text.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let made = new.as_file().metadata()?;
        // The new file is its maker's alone until the mode is set, which is after the owner is.
        if let Some(old) = old.filter(|old| (old.uid(), old.gid()) != (made.uid(), made.gid())) {
            std::os::unix::fs::fchown(new.as_file(), Some(old.uid()), Some(old.gid()))?;
        }
        // Whatever the umask: the uninstaller reads it, and refuses a record that others can write.
        let mode = old.map_or(0o644, |old| old.mode() & 0o7777);
        new.as_file().set_permissions(std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = old;
    new.persist(file).map(drop).map_err(|error| error.error)
}

/// Begins the record of an install that was made before there was one, with these lines, an `older`
/// one among them: it names what an update puts in place, and says nothing of the rest. One that is there stays.
pub fn begin(record: &Path, lines: &[(&str, String, String)]) -> std::io::Result<()> {
    if std::fs::symlink_metadata(record).is_ok() {
        return Ok(());
    }
    let mut text = format!("{HEADER}\n");
    text.extend(lines.iter().map(|(kind, value, path)| format!("{kind}\t{value}\t{path}\n")));
    put(record, &text)
}

/// Notes files and links that are about to be put in place, as (kind, value, path), in a record that is
/// there; without one there is none to keep. A file without Ragon's header, or a link, is somebody else's and
/// stays as it is.
pub fn note(record: &Path, lines: &[(&str, String, String)]) -> std::io::Result<()> {
    let Some((_, add)) = noted(record, lines)? else { return Ok(()) };
    std::fs::OpenOptions::new().append(true).open(record)?.write_all(add.as_bytes())
}

/// [`begin`] and [`note`] in one step: the record has all of these lines afterwards, or it is as it was, or
/// not there, when this fails. One that is there keeps its mode, owner and group.
pub fn begin_and_note(record: &Path, first: &[(&str, String, String)], lines: &[(&str, String, String)]) -> std::io::Result<()> {
    let old = match std::fs::symlink_metadata(record) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return begin(record, &[first, lines].concat()),
        old => old?,
    };
    match noted(record, lines)? {
        Some((text, add)) => put_with_rights_of(record, &(text + &add), Some(&old)),
        None => Ok(()),
    }
}

/// The text of a record that is there, and what [`note`] adds to it; `None` where it adds nothing.
fn noted(record: &Path, lines: &[(&str, String, String)]) -> std::io::Result<Option<(String, String)>> {
    let text = match std::fs::symlink_metadata(record) {
        Ok(meta) if meta.is_file() => std::fs::read(record)?,
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => return Ok(None),
    };
    let Some(text) = String::from_utf8(text).ok().filter(|text| Record::parse(text).is_ok()) else {
        return Ok(None);
    };
    // A line that was cut short is ended, so that it does not run into the next one.
    let mut add = if text.ends_with('\n') { String::new() } else { "\n".to_string() };
    add.extend(lines.iter().map(|(kind, value, path)| format!("{kind}\t{value}\t{path}\n")));
    Ok(Some((text, add)))
}

/// Writes the record of an unpacked engine folder into it.
pub fn write_engine(folder: &Path) -> std::io::Result<()> {
    fn walk(dir: &Path, folder: &Path, out: &mut String) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let (path, kind) = entry.and_then(|entry| Ok((entry.path(), entry.file_type()?)))?;
            let inside = path.strip_prefix(folder).unwrap_or(&path).display().to_string();
            if kind.is_dir() {
                out.push_str(&format!("dir\t-\t{inside}\n"));
                walk(&path, folder, out)?;
            } else if kind.is_file() {
                out.push_str(&format!("file\t{}\t{inside}\n", sha256(&path)?));
            }
        }
        Ok(())
    }
    let mut text = format!("{HEADER}\n");
    walk(folder, folder, &mut text)?;
    put(&folder.join(ENGINE_NAME), &text)?;
    // The uninstaller trusts no list in a folder that others can write, whatever the umask of the update was.
    #[cfg(unix)]
    std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    Ok(())
}

/// The sha256 of a file, in hexadecimal.
pub fn sha256(path: &Path) -> std::io::Result<String> {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hash)?;
    Ok(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_is_read_as_far_as_it_was_written() {
        let record = Record::parse(&format!("{HEADER}\nroot\tstate\t/s\nfile\ta\t/s/f\nfile\tb\t/s/f\nodd\nmore\t1\t2\t3\ndir\t-\t/s/x/../..\ndir\t-\t/s/cut")).unwrap();
        assert_eq!(record.path_of("root", "state"), Some("/s"));
        assert_eq!(record.made(Path::new("/")), BTreeMap::from([("/s/f".into(), Made::File(vec!["a".into(), "b".into()]))]));
        assert_eq!(record.only(|_, path| path == "/s"), format!("{HEADER}\nroot\tstate\t/s\n"));
        for (text, why) in [("", "not an install record"), ("notes\n", "not an install record"), ("ragon-install-record\t2\n", "newer"), (HEADER, "not an install record")] {
            assert!(Record::parse(text).unwrap_err().contains(why), "{text:?}");
        }
    }

    #[test]
    fn an_update_notes_its_files_only_in_a_record_that_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NAME);
        let new = [("file", "b".to_string(), "bin/ragon".to_string()), ("link", "engine-2".to_string(), "engine".to_string())];
        note(&path, &new).unwrap();
        assert!(!path.exists());
        begin(&path, &[("older", "-".into(), "bin".into())]).unwrap();
        begin(&path, &new).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{HEADER}\nolder\t-\tbin\n"), "one that is there stays");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        std::fs::write(&path, format!("{HEADER}\nfile\ta\tbin/ragon\nlink\tengine-1\tengine\nfile\tcut sh")).unwrap();
        note(&path, &new).unwrap();
        let record = Record::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(record.made(Path::new("")), BTreeMap::from([
            ("bin/ragon".into(), Made::File(vec!["a".into(), "b".into()])),
            ("engine".into(), Made::Link(vec!["engine-1".into(), "engine-2".into()])),
        ]));
    }

    /// Reviews 3 and 4 of #269: a file of that name can be another package's, or not whole. The shell's check
    /// is held to the same list (tests/test_mac_install_record.py).
    #[test]
    fn a_file_without_ragons_header_gets_no_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NAME);
        let foreign: [&[u8]; 9] = [
            b"another package's\nlines",
            b"",
            b"ragon-install-record\t2\nfile\ta\tb\n",
            b"ragon-install-record\t1",
            b"ragon-install-record\t1\0\n",
            b"\0ragon-install-record\t1\n",
            b"ragon-install\0-record\t1\nfile\ta\tb\n",
            b"ragon-install-record\t1\r\n",
            b"\xff\xfe binary",
        ];
        for text in foreign {
            std::fs::write(&path, text).unwrap();
            begin(&path, &[("older", "-".into(), "bin".into())]).unwrap();
            note(&path, &[("file", "b".to_string(), "bin/ragon".to_string())]).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), text);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn a_record_begun_and_noted_in_one_step_reads_as_in_two() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        let first = [("older", "-".to_string(), "bin".to_string())];
        let new = [("file", "b".to_string(), "bin/ragon".to_string())];
        for before in [None, Some(format!("{HEADER}\nfile\ta\tbin/ragon\nfile\tcut sh")), Some("another package's\n".into())] {
            for path in [&one, &two] {
                let _ = std::fs::remove_file(path);
                if let Some(text) = &before {
                    std::fs::write(path, text).unwrap();
                }
            }
            begin_and_note(&one, &first, &new).unwrap();
            begin(&two, &first).and_then(|()| note(&two, &new)).unwrap();
            assert_eq!(std::fs::read_to_string(&one).unwrap(), std::fs::read_to_string(&two).unwrap(), "{before:?}");
        }
    }

    /// Review 4 of #269, point 2.
    #[test]
    fn a_file_beside_a_new_record_stays() {
        let dir = tempfile::tempdir().unwrap();
        for name in [NAME, ENGINE_NAME] {
            let beside = dir.path().join(name).with_extension("new");
            std::fs::write(&beside, "a person's").unwrap();
            begin(&dir.path().join(name), &[("older", "-".into(), "bin".into())]).unwrap();
            assert!(Record::parse(&std::fs::read_to_string(dir.path().join(name)).unwrap()).is_ok());
            assert_eq!(std::fs::read_to_string(&beside).unwrap(), "a person's");
            std::fs::remove_file(&beside).unwrap();
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2, "nothing of the writing is left");
    }

    /// The uninstaller refuses a link in the record's place, so nothing is written through one.
    #[cfg(unix)]
    #[test]
    fn a_link_in_the_records_place_gets_no_line() {
        let dir = tempfile::tempdir().unwrap();
        let (path, other) = (dir.path().join(NAME), dir.path().join("other"));
        std::fs::write(&other, format!("{HEADER}\n")).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        note(&path, &[("file", "b".to_string(), "bin/ragon".to_string())]).unwrap();
        assert_eq!(std::fs::read_to_string(&other).unwrap(), format!("{HEADER}\n"));
    }

    #[test]
    fn an_engine_folders_record_names_what_is_in_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("bin")).unwrap();
        std::fs::write(dir.path().join("bin/ragon-serve"), "abc").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o775)).unwrap();
        write_engine(dir.path()).unwrap();
        #[cfg(unix)]
        for path in [dir.path().to_path_buf(), dir.path().join(ENGINE_NAME)] {
            let mode = std::os::unix::fs::MetadataExt::mode(&std::fs::metadata(&path).unwrap());
            assert_eq!(mode & 0o022, 0, "{}", path.display());
        }
        let record = Record::parse(&std::fs::read_to_string(dir.path().join(ENGINE_NAME)).unwrap()).unwrap();
        let sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(record.made(Path::new("")), BTreeMap::from([("bin".into(), Made::Folder), ("bin/ragon-serve".into(), Made::File(vec![sum.into()]))]));
    }
}
