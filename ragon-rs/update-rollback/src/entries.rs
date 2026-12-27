//! The guarded service entries of a Mac (§7 of the spec, tracker #1253). A launchd definition that names
//! an old path starts `ragon-rescue --start=<label> -- <its own command line>` instead. That takes the
//! lock of the service, asks the record, and becomes the program of the right version, so the lock is
//! held for as long as the service runs.

use crate::files::{self, at};
use crate::record::{Entry, check_id, entry};
use crate::stopping::admitted;
use crate::{Layout, Result, os};
use std::fs;
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The end of the name under which a guarded service is written down.
pub(crate) const SAVED: &str = ".plist";
const ARRAY: &str = "<key>ProgramArguments</key>";

/// The launchd definitions of a machine, for one installation.
pub(crate) struct Entries<'a> {
    pub layout: &'a Layout,
    pub rescue: &'a Path,
    /// `/Library/LaunchDaemons` and `/Library/LaunchAgents`.
    pub folders: &'a [PathBuf],
}

/// A guarded service: its own command line, and where launchd finds its definition.
pub(crate) struct Original {
    pub label: String,
    pub args: Vec<String>,
    pub file: PathBuf,
}

/// One definition file and what it would be with its guard.
struct Definition {
    path: PathBuf,
    label: String,
    text: String,
    guarded: String,
}

impl Entries<'_> {
    /// Finds a definition that cannot be guarded, and changes nothing.
    pub fn check(&self) -> Result<()> {
        self.unguarded().map(|_| ())
    }

    /// Guard every service. The original is saved first, so an interrupted run can be repeated or undone.
    pub fn guard(&self) -> Result<()> {
        for found in self.unguarded()? {
            let saved = self.saved(&found.label);
            files::make_folder(&self.services()).map_err(|error| at(&self.services(), error))?;
            files::atomic_write(&saved, found.text.as_bytes())
                .map_err(|error| at(&saved, error))?;
            let lock = lock_file(&self.layout.state, &found.label);
            // Only the account of the service may take its lock. An agent runs as whoever signs in.
            let account = value(&found.text, "UserName");
            let agent = found
                .path
                .parent()
                .is_some_and(|folder| folder.ends_with("LaunchAgents"));
            files::open_to_give(&lock)
                .and_then(|file| os::lock_belongs_to(&file, account.as_deref(), agent))
                .map_err(|error| at(&lock, error))?;
            files::atomic_write(&found.path, found.guarded.as_bytes())
                .map_err(|error| at(&found.path, error))?;
        }
        Ok(())
    }

    /// Put back what was there. A definition that somebody removed or replaced since stays as it is.
    pub fn restore(&self) -> Result<()> {
        for (label, original) in self.originals()? {
            for folder in self.folders {
                let path = folder.join(format!("{label}.plist"));
                match fs::read_to_string(&path) {
                    Ok(now) if now != original && now.contains(&self.guard_of(&label)) => {
                        files::atomic_write(&path, original.as_bytes())
                            .map_err(|error| at(&path, error))?;
                    }
                    Err(error) if error.kind() != io::ErrorKind::NotFound => {
                        return Err(at(&path, error));
                    }
                    _ => {}
                }
            }
            files::forget(&self.saved(&label))?;
        }
        Ok(())
    }

    /// Every service that names an old path starts through its guard, unchanged, and its program is there.
    pub fn verify(&self) -> Result<()> {
        if let Some(open) = self.unguarded()?.first() {
            return Err(format!(
                "{} starts without asking the update record",
                open.path.display()
            ));
        }
        for (label, original) in self.originals()? {
            let (_, args) = arguments(&original)?;
            let wanted = self.with_guard(&label, &original)?;
            let found = self.folders.iter().any(|folder| {
                fs::read_to_string(folder.join(format!("{label}.plist")))
                    .is_ok_and(|now| now == wanted)
            });
            if !found {
                return Err(format!("the start of {label} was changed or removed"));
            }
            let program = resolve(self.layout, &entry(self.layout)?, &args).swap_remove(0);
            if !Path::new(&program).is_file() {
                return Err(format!("{label} cannot start: {program} is missing"));
            }
        }
        Ok(())
    }

    /// Every service that starts through its guard.
    pub fn guarded(&self) -> Result<Vec<Original>> {
        let mut found = Vec::new();
        for (label, original) in self.originals()? {
            let guard = self.guard_of(&label);
            let file = self.folders.iter().find_map(|folder| {
                let file = folder.join(format!("{label}.plist"));
                fs::read_to_string(&file)
                    .is_ok_and(|now| now.contains(&guard))
                    .then_some(file)
            });
            let (_, args) = arguments(&original)?;
            // One without its guard is for `verify` to name.
            found.extend(file.map(|file| Original { label, args, file }));
        }
        Ok(found)
    }

    /// Where the services keep their data: the home folders of their accounts, and the folders that
    /// image search names itself.
    pub fn data(&self) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
        let (mut homes, mut images) = (Vec::new(), Vec::new());
        for (label, original) in self.originals()? {
            let home = value(&original, "HOME").map(PathBuf::from);
            let home = match (home, value(&original, "UserName")) {
                (Some(home), _) => Some(home),
                (None, Some(account)) => Some(
                    os::home_of(&account)
                        .map_err(|error| format!("the home folder of {label}: {error}"))?,
                ),
                // An agent runs as the user of the installation, whose home is known.
                (None, None) => None,
            };
            homes.extend(home);
            images.extend(value(&original, "RAGON_DATA_DIR").map(PathBuf::from));
        }
        homes.sort();
        homes.dedup();
        Ok((homes, images))
    }

    fn unguarded(&self) -> Result<Vec<Definition>> {
        let mut found = Vec::new();
        for folder in self.folders {
            let items = match fs::read_dir(folder) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                items => items.map_err(|error| at(folder, error))?,
            };
            for item in items {
                let path = item.map_err(|error| at(folder, error))?.path();
                if path
                    .extension()
                    .is_none_or(|extension| extension != "plist")
                {
                    continue;
                }
                let bytes = fs::read(&path).map_err(|error| at(&path, error))?;
                if let Some(definition) = self.definition(&path, &bytes)? {
                    found.push(definition);
                }
            }
        }
        found.sort_by(|one, other| one.path.cmp(&other.path));
        Ok(found)
    }

    /// `None`: it names no old path, or it has its guard.
    fn definition(&self, path: &Path, bytes: &[u8]) -> Result<Option<Definition>> {
        let text = String::from_utf8_lossy(bytes);
        let label = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if text.contains(&self.guard_of(&label)) {
            return Ok(None);
        }
        let read = arguments(&text);
        let linked = read.as_ref().is_ok_and(|(_, args)| self.is_old(&args[0]));
        if !linked && !self.names_old(&unescape(&text)) {
            return Ok(None);
        }
        let refuse = |why: &str| at(path, format!("cannot be guarded: {why}"));
        let (_, args) = read.map_err(|why| refuse(&why))?;
        check_id(&label).map_err(|why| refuse(&why))?;
        if path.is_symlink() {
            return Err(refuse("it is a link"));
        }
        // What follows can be moved to a generation; an old path anywhere else would start the old files.
        let mut rest = unescape(&text);
        for arg in &args {
            if self.is_old(arg) {
                rest = rest.replacen(arg.as_str(), "", 1);
            }
        }
        if !self.is_old(&args[0]) || self.names_old(&rest) {
            return Err(refuse(
                "it names an installed program in a way that no version can replace",
            ));
        }
        let guarded = self.with_guard(&label, &text)?;
        Ok(Some(Definition {
            path: path.into(),
            label,
            text: text.into_owned(),
            guarded,
        }))
    }

    fn is_old(&self, arg: &str) -> bool {
        below(self.layout, Path::new(arg)).is_some()
    }

    fn names_old(&self, text: &str) -> bool {
        names_old(self.layout, text)
    }

    fn guard_of(&self, label: &str) -> String {
        format!(
            "<string>{}</string><string>--start={label}</string><string>--</string>",
            escape(&self.rescue.to_string_lossy())
        )
    }

    fn with_guard(&self, label: &str, text: &str) -> Result<String> {
        let (start, _) = arguments(text)?;
        Ok(format!(
            "{}{}{}",
            &text[..start],
            self.guard_of(label),
            &text[start..]
        ))
    }

    fn services(&self) -> PathBuf {
        self.layout.state.join("services")
    }

    fn saved(&self, label: &str) -> PathBuf {
        saved_file(&self.layout.state, label)
    }

    fn originals(&self) -> Result<Vec<(String, String)>> {
        let folder = self.services();
        let items = match fs::read_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            items => items.map_err(|error| at(&folder, error))?,
        };
        let mut found = Vec::new();
        for item in items {
            let path = item.map_err(|error| at(&folder, error))?.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "plist")
            {
                let text = fs::read_to_string(&path).map_err(|error| at(&path, error))?;
                let label = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                found.push((label, text));
            }
        }
        found.sort();
        Ok(found)
    }
}

/// The lock of a service. It stays when the guard is taken away, for a definition that launchd has
/// loaded with its guard.
pub(crate) fn lock_file(state: &Path, label: &str) -> PathBuf {
    state.join("services").join(format!("{label}.lock"))
}

/// What the set-up wrote down about the service. Gone when the set-up was undone.
pub(crate) fn saved_file(state: &Path, label: &str) -> PathBuf {
    state.join("services").join(format!("{label}{SAVED}"))
}

/// `ragon-rescue --start=<label> -- <command line>`, in the account of the service. Returns only when
/// nothing was started.
pub(crate) fn start(layout: &Layout, label: &str, args: &[&str]) -> String {
    let lock = match take(layout, label) {
        Ok(lock) => lock,
        Err(why) => return why,
    };
    // The set-up was undone: the program is at its old path, which never changed.
    let undone = !layout.record().exists() && !saved_file(&layout.state, label).exists();
    if args.is_empty() {
        return format!("{label} was not started: no program was named");
    }
    let mut args: Vec<String> = args.iter().map(ToString::to_string).collect();
    let mut search = std::env::var("PATH").ok();
    if !undone {
        // Read once, so all of it is from one version.
        let entry = match entry(layout).or_else(|why| {
            // This start is part of the update or rollback that is unfinished.
            admitted(layout).map(Entry::Generation).ok_or(why)
        }) {
            Ok(entry) => entry,
            Err(why) => return format!("{label} was not started: {why}"),
        };
        args = resolve(layout, &entry, &args);
        search = search.map(|search| {
            let folders = search
                .split(':')
                .map(|folder| moved(layout, &entry, folder));
            folders.collect::<Vec<_>>().join(":")
        });
    }
    let error = match os::keep_over_exec(&lock) {
        Ok(()) => Command::new(&args[0])
            .args(&args[1..])
            .envs(search.map(|search| ("PATH", search)))
            .exec(),
        Err(error) => error,
    };
    format!("{label} was not started: {}: {error}", args[0])
}

/// A label names files, so it is one plain name; `x@.service` is a template of systemd.
pub(crate) fn check_label(label: &str) -> Result<()> {
    check_id(&label.replacen("@.", ".", 1))
}

fn take(layout: &Layout, label: &str) -> Result<fs::File> {
    check_label(label)?;
    let path = lock_file(&layout.state, label);
    let lock = os::open_not_followed(&path).map_err(|error| at(&path, error))?;
    // The instances of a systemd template run side by side, and hold its lock together.
    let try_lock = || {
        if label.contains("@.") {
            lock.try_lock_shared()
        } else {
            lock.try_lock()
        }
    };
    // Whoever looks whether the service runs has the lock for a moment.
    for _ in 0..20 {
        if try_lock().is_ok() {
            return Ok(lock);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err(format!("{label} was not started: it runs already"))
}

/// An old path as the same path in the installed generation, and any other word as it is.
fn moved(layout: &Layout, entry: &Entry, word: &str) -> String {
    let Entry::Generation(folder) = entry else {
        return word.into();
    };
    let path = match below(layout, Path::new(word)) {
        Some((name, file)) if file.as_os_str().is_empty() => folder.join(name),
        Some((name, file)) => folder.join(name).join(file),
        None => return word.into(),
    };
    path.to_string_lossy().into_owned()
}

/// The command line with every old path moved into the installed generation.
pub(crate) fn resolve(layout: &Layout, entry: &Entry, args: &[String]) -> Vec<String> {
    let args: Vec<String> = args.iter().map(|arg| moved(layout, entry, arg)).collect();
    if matches!(entry, Entry::Old) {
        return args;
    }
    // A script of the Python environment names its interpreter by the old path, in its copy too.
    let mut line = interpreter(Path::new(&args[0]));
    if line
        .first()
        .is_none_or(|program| below(layout, Path::new(program)).is_none())
    {
        return args;
    }
    line[0] = moved(layout, entry, &line[0]);
    line.extend(args);
    line
}

/// The command line that starts the installed version of the program at an old path, or `None` for a
/// program of no old path.
pub(crate) fn installed(layout: &Layout, program: &str) -> Result<Option<Vec<String>>> {
    if below(layout, Path::new(program)).is_none() {
        return Ok(None);
    }
    Ok(Some(resolve(layout, &entry(layout)?, &[program.into()])))
}

/// The words after `#!` in the first line of a script, or nothing.
fn interpreter(program: &Path) -> Vec<String> {
    let mut start = Vec::new();
    let read = fs::File::open(program).and_then(|file| file.take(4096).read_to_end(&mut start));
    let start = String::from_utf8_lossy(&start);
    let first = start
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("#!"));
    match (read, first) {
        // The kernel gives everything after the interpreter as one word.
        (Ok(_), Some(line)) => line
            .trim()
            .splitn(2, char::is_whitespace)
            .map(|word| word.trim().to_string())
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether a text names an old path.
pub(crate) fn names_old(layout: &Layout, text: &str) -> bool {
    layout.old.iter().any(|old| {
        let old = old.path.to_string_lossy();
        text.match_indices(&*old).any(|(start, _)| {
            let next = text[start + old.len()..].chars().next();
            next.is_none_or(|next| !next.is_alphanumeric() && !matches!(next, '-' | '_' | '.'))
        })
    })
}

/// The part that holds `path`, and the path below that part. A link into a part counts as well.
pub(crate) fn below<'a>(layout: &'a Layout, path: &Path) -> Option<(&'a str, PathBuf)> {
    let find = |path: &Path| {
        layout.old.iter().find_map(|old| {
            let file = path.strip_prefix(&old.path).ok()?;
            Some((old.name.as_str(), file.to_path_buf()))
        })
    };
    if !path.is_absolute() {
        return None;
    }
    find(path).or_else(|| find(&path.canonicalize().ok()?))
}

/// The command line of a launchd definition, and where its first word begins.
fn arguments(text: &str) -> Result<(usize, Vec<String>)> {
    let unreadable = || "its command line cannot be read".to_string();
    if text.matches(ARRAY).count() != 1
        || text.contains("<key>Program</key>")
        || text.contains("<!--")
    {
        return Err(unreadable());
    }
    let list = text.find(ARRAY).unwrap_or_default() + ARRAY.len();
    let list = list + text[list..].find("<array>").ok_or_else(unreadable)?;
    if !text[..list].trim_end().ends_with(ARRAY) {
        return Err(unreadable());
    }
    let start = list + "<array>".len();
    let mut rest = text[start..].trim_start();
    let mut args = Vec::new();
    while !rest.starts_with("</array>") {
        let word = rest.strip_prefix("<string>").ok_or_else(unreadable)?;
        let (word, after) = word.split_once("</string>").ok_or_else(unreadable)?;
        args.push(unescape(word));
        rest = after.trim_start();
    }
    if args.is_empty() {
        return Err(unreadable());
    }
    Ok((start, args))
}

fn value(text: &str, key: &str) -> Option<String> {
    let (_, rest) = text.split_once(&format!("<key>{key}</key>"))?;
    let (word, _) = rest
        .trim_start()
        .strip_prefix("<string>")?
        .split_once("</string>")?;
    Some(unescape(word))
}

const ESCAPES: [(&str, &str); 5] = [
    ("&lt;", "<"),
    ("&gt;", ">"),
    ("&quot;", "\""),
    ("&apos;", "'"),
    ("&amp;", "&"),
];

/// `&amp;` last, so that `&amp;lt;` stays `&lt;`.
fn unescape(text: &str) -> String {
    ESCAPES.iter().fold(text.to_string(), |text, (code, sign)| {
        text.replace(code, sign)
    })
}

fn escape(text: &str) -> String {
    ESCAPES
        .iter()
        .rev()
        .fold(text.to_string(), |text, (code, sign)| {
            text.replace(sign, code)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_with_another_name_is_given_to_no_definition() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout {
            generations: root.path().join("generations"),
            state: root.path().join("state"),
            install_lock: root.path().join("install.lock"),
            reserve_bytes: 0,
            old: vec![crate::Old::new(root.path().join("old"), "client")],
        };
        let folder = root.path().join("LaunchDaemons");
        fs::create_dir_all(&folder).unwrap();
        let text = format!(
            "<plist version=\"1.0\">\n<dict>\n<key>Label</key>\n<string>x</string>\n{ARRAY}\n\
             <array>\n<string>{}</string>\n</array>\n</dict>\n</plist>\n",
            root.path().join("old/ragon").display()
        );
        fs::write(folder.join("x.plist"), text).unwrap();
        let entries = Entries {
            layout: &layout,
            rescue: &root.path().join("ragon-rescue"),
            folders: &[folder],
        };
        let lock = lock_file(&layout.state, "x");
        files::only_one_name_is_given(&lock, || entries.guard());
    }
}
