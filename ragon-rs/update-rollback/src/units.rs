//! The guarded services of Linux (§7 of the spec, tracker #216). systemd reads a drop-in file of ours last,
//! and that starts `ragon-rescue --start=<service> -- <the command line of the unit>`. The unit itself is
//! never changed, so whoever writes it again does not take the guard away.

use crate::entries::{SAVED, below, check_label, lock_file, names_old, resolve, saved_file};
use crate::files::{self, at};
use crate::os;
pub use crate::os::Account;
use crate::record::entry;
use crate::{Layout, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The last of the drop-ins of a unit, so that its command line is the one that counts.
const DROP_IN: &str = "zz-ragon-rescue.conf";
const HEAD: &str = "# Made by `ragon update --set-up-rollback`, which also takes it away. The unit is unchanged.\n";
/// No real unit comes near this.
const MAX_UNIT: u64 = 1 << 20;

/// Who runs the services of a folder.
#[derive(Clone, Debug)]
pub enum Runs {
    /// The system, each service in the account its unit names.
    System,
    /// One account, whose folder it is: it is read and written with that account's rights only.
    Account(Account),
    /// Whoever signs in.
    Anybody,
}

/// A folder of units.
#[derive(Clone, Debug)]
pub struct UnitFolder {
    pub units: PathBuf,
    /// Where the drop-ins go: the same folder, or `/etc` for units that a package brought.
    pub drop_ins: PathBuf,
    /// What `%h` stands for.
    pub home: PathBuf,
    pub runs: Runs,
}

/// The account that owns `path`.
pub fn account_of(path: &Path) -> Result<Account> {
    os::account_of(path).map_err(|error| at(path, error))
}

impl UnitFolder {
    /// The folders of this machine, for the installation of `account`. The first keeps the boot job.
    pub fn here(account: Account) -> Vec<Self> {
        let etc = |name: &str, home: &Path, runs| Self {
            units: Path::new("/etc/systemd").join(name),
            drop_ins: Path::new("/etc/systemd").join(name),
            home: home.into(),
            runs,
        };
        let root = Path::new("/root");
        let own = account.home.join(".config/systemd/user");
        vec![
            etc("system", root, Runs::System),
            Self {
                units: "/usr/lib/systemd/system".into(),
                ..etc("system", root, Runs::System)
            },
            etc("user", &account.home, Runs::Anybody),
            Self {
                units: own.clone(),
                drop_ins: own,
                home: account.home.clone(),
                runs: Runs::Account(account),
            },
        ]
    }

    /// Work on the files of this folder with the rights of whoever can change them.
    fn with_rights<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        match &self.runs {
            Runs::Account(account) => os::as_account(account, work)
                .map_err(|error| format!("the rights of {} were refused: {error}", account.name))?,
            _ => work(),
        }
    }

    /// The name of a service in the record's folder. The system and an account may have a unit each of
    /// the same name.
    fn label(&self, unit: &str) -> String {
        match self.runs {
            Runs::System => unit.into(),
            _ => format!("user.{unit}"),
        }
    }

    fn drop_in(&self, unit: &str) -> PathBuf {
        self.drop_ins.join(format!("{unit}.d")).join(DROP_IN)
    }
}

/// The units of a machine, for one installation.
pub(crate) struct Units<'a> {
    pub layout: &'a Layout,
    pub rescue: &'a Path,
    pub folders: &'a [UnitFolder],
}

/// The guard of one service.
struct Guard<'a> {
    folder: &'a UnitFolder,
    unit: String,
    label: String,
    /// The account the unit names.
    account: Option<String>,
    args: Vec<String>,
    text: String,
}

impl Units<'_> {
    /// Finds a unit that cannot be guarded, and changes nothing.
    pub fn check(&self) -> Result<()> {
        self.guards().map(|_| ())
    }

    /// Guard every service. What is written is saved first, so an interrupted run can be repeated or
    /// undone.
    pub fn guard(&self) -> Result<()> {
        for guard in self.guards()? {
            let saved = saved_file(&self.layout.state, &guard.label);
            let services = saved.parent().unwrap_or(&self.layout.state);
            files::make_folder(services).map_err(|error| at(services, error))?;
            files::atomic_write(&saved, guard.text.as_bytes())
                .map_err(|error| at(&saved, error))?;
            let lock = lock_file(&self.layout.state, &guard.label);
            // Only the account of the service may take its lock.
            let (account, anybody) = match &guard.folder.runs {
                Runs::System => (guard.account.as_deref(), false),
                Runs::Account(account) => (Some(account.name.as_str()), false),
                Runs::Anybody => (None, true),
            };
            files::open_to_give(&lock)
                .and_then(|file| os::lock_belongs_to(&file, account, anybody))
                .map_err(|error| at(&lock, error))?;
            let path = guard.folder.drop_in(&guard.unit);
            guard.folder.with_rights(|| {
                let folder = path.parent().unwrap_or(&guard.folder.drop_ins);
                fs::create_dir_all(folder).map_err(|error| at(folder, error))?;
                files::atomic_write(&path, guard.text.as_bytes()).map_err(|error| at(&path, error))
            })?;
        }
        Ok(())
    }

    /// Take the guards away. The units start what they always named.
    pub fn restore(&self) -> Result<()> {
        for label in self.saved()? {
            for folder in self.folders {
                let unit = label.strip_prefix("user.").unwrap_or(&label);
                if folder.label(unit) != label {
                    continue;
                }
                let path = folder.drop_in(unit);
                folder.with_rights(|| {
                    files::forget(&path)?;
                    // Its folder too, unless somebody keeps a file there.
                    if let Some(own) = path.parent() {
                        let _ = fs::remove_dir(own);
                    }
                    Ok(())
                })?;
            }
            files::forget(&saved_file(&self.layout.state, &label))?;
        }
        Ok(())
    }

    /// Every service that names an old path starts through its guard, and its program is there.
    pub fn verify(&self) -> Result<()> {
        let guards = self.guards()?;
        for guard in &guards {
            let path = guard.folder.drop_in(&guard.unit);
            let now = guard.folder.with_rights(|| Ok(fs::read_to_string(&path)))?;
            match now {
                Ok(now) if now == guard.text => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let unit = guard.folder.units.join(&guard.unit);
                    return Err(at(&unit, "starts without asking the update record"));
                }
                _ => return Err(format!("the start of {} was changed", guard.label)),
            }
            let program = resolve(self.layout, &entry(self.layout)?, &guard.args).swap_remove(0);
            if !Path::new(&program).is_file() {
                return Err(format!(
                    "{} cannot start: {program} is missing",
                    guard.label
                ));
            }
        }
        for label in self.saved()? {
            if !guards.iter().any(|guard| guard.label == label) {
                return Err(format!("the start of {label} was changed or removed"));
            }
        }
        Ok(())
    }

    /// The services that have a guard.
    fn saved(&self) -> Result<Vec<String>> {
        let path = saved_file(&self.layout.state, "all");
        let folder = path.parent().unwrap_or(&self.layout.state);
        let items = match fs::read_dir(folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            items => items.map_err(|error| at(folder, error))?,
        };
        let mut found = Vec::new();
        for item in items {
            let name = item.map_err(|error| at(folder, error))?.file_name();
            let name = name.to_string_lossy();
            if let Some(label) = name.strip_suffix(SAVED) {
                found.push(label.to_string());
            }
        }
        found.sort();
        Ok(found)
    }

    /// The guard of every service that starts from an old path.
    fn guards(&self) -> Result<Vec<Guard<'_>>> {
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        for folder in self.folders {
            let units = folder.with_rights(|| read_units(folder))?;
            for (unit, text) in units {
                // A unit in `/etc` replaces the one of the package.
                if !seen.insert((folder.drop_ins.clone(), unit.clone())) {
                    continue;
                }
                if let Some(guard) = self
                    .guard_of(folder, &unit, &text)
                    .map_err(|why| at(&folder.units.join(&unit), why))?
                {
                    found.push(guard);
                }
            }
        }
        Ok(found)
    }

    /// `None`: it names no old path.
    fn guard_of<'f>(
        &self,
        folder: &'f UnitFolder,
        unit: &str,
        text: &str,
    ) -> Result<Option<Guard<'f>>> {
        let home = folder.home.to_string_lossy();
        let expand = |text: &str| text.replace("%h", &home).replace("%%", "%");
        let is_old = |word: &String| below(self.layout, Path::new(word)).is_some();
        let words = |value: &str| {
            words(value).map(|words| words.iter().map(|word| expand(word)).collect::<Vec<_>>())
        };
        // The guard moves the folders of `PATH` when it starts the program.
        let search = |word: &String| {
            word.strip_prefix("PATH=").is_some_and(|search| {
                let mut folders = search.split(':').map(String::from);
                folders.all(|folder| is_old(&folder) || !names_old(self.layout, &folder))
            })
        };
        let mut starts: Vec<(String, std::result::Result<Vec<String>, &str>)> = Vec::new();
        let mut account = None;
        let mut elsewhere = false;
        for (key, value) in settings(text) {
            let (_, command) = split_prefix(&value);
            match key.as_str() {
                "ExecStart" if value.is_empty() => starts.clear(),
                "ExecStart" => starts.push((value.clone(), words(command))),
                "Environment" if words(&value).is_ok_and(|words| words.iter().all(search)) => {}
                _ => {
                    if key == "User" {
                        account = Some(expand(&value)).filter(|name| !name.is_empty());
                    }
                    elsewhere |= names_old(self.layout, &expand(&value))
                        || key.starts_with("Exec")
                            && words(command).is_ok_and(|words| words.iter().any(is_old));
                }
            }
        }
        let started = starts.iter().any(|(value, words)| {
            names_old(self.layout, &expand(value))
                || words.as_ref().is_ok_and(|words| words.iter().any(is_old))
        });
        if !started && !elsewhere {
            return Ok(None);
        }
        let refuse = |why: &str| Err(format!("cannot be guarded: {why}"));
        let [(value, args)] = starts.as_slice() else {
            return refuse("it does not start exactly one program");
        };
        let args = match args {
            Ok(args) => args,
            Err(why) => return refuse(why),
        };
        let (prefix, command) = split_prefix(value);
        let hidden = |word: &String| !is_old(word) && names_old(self.layout, word);
        if elsewhere || args.is_empty() || !is_old(&args[0]) || args.iter().any(hidden) {
            return refuse("it names an installed program in a way that no version can replace");
        }
        // As the first word it is taken as it is; after `--` a variable in it would be replaced.
        if args[0].contains('$') || !unit.ends_with(".service") {
            return refuse("its program cannot be given to a guard");
        }
        if check_label(unit).is_err() {
            return refuse("a name with such signs has no lock of its own");
        }
        let label = folder.label(unit);
        let rescue = quoted(&self.rescue.to_string_lossy());
        Ok(Some(Guard {
            folder,
            unit: unit.into(),
            text: format!(
                "{HEAD}[Service]\nExecStart=\nExecStart={prefix}{rescue} --start={label} -- {command}\n"
            ),
            label,
            account,
            args: args.clone(),
        }))
    }
}

/// Every unit of a folder, with the drop-ins of others behind it.
fn read_units(folder: &UnitFolder) -> Result<BTreeMap<String, String>> {
    let mut units = BTreeMap::new();
    for (name, path) in list(&folder.units)? {
        if [".service", ".socket", ".timer", ".path"]
            .iter()
            .any(|kind| name.ends_with(kind))
            && let Some(text) = read(&path)?
        {
            let mut drop_ins = list(&folder.units.join(format!("{name}.d")))?;
            drop_ins.extend(list(&folder.drop_ins.join(format!("{name}.d")))?);
            let mut whole = text;
            for (name, path) in drop_ins {
                if name.ends_with(".conf") && name != DROP_IN {
                    whole.push('\n');
                    whole.push_str(&read(&path)?.unwrap_or_default());
                }
            }
            units.insert(name, whole);
        }
    }
    Ok(units)
}

fn list(folder: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let items = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        items => items.map_err(|error| at(folder, error))?,
    };
    items
        .map(|item| {
            let item = item.map_err(|error| at(folder, error))?;
            Ok((item.file_name().to_string_lossy().into_owned(), item.path()))
        })
        .collect()
}

/// `None`: a unit that is masked, or a link to nothing.
fn read(path: &Path) -> Result<Option<String>> {
    match path.canonicalize() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(file) if !file.is_file() => Ok(None),
        file => file
            .and_then(|file| files::read_foreign(&file, MAX_UNIT))
            .map(Some)
            .map_err(|error| match error.kind() {
                io::ErrorKind::PermissionDenied => at(
                    path,
                    "only an administrator can read this service: use sudo",
                ),
                _ => at(path, error),
            }),
    }
}

/// `Key=value` of a unit in order, with continued lines joined as systemd joins them.
fn settings(text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut open = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(start) = line.strip_suffix('\\') {
            open.push_str(start);
            open.push(' ');
            continue;
        }
        open.push_str(line);
        if let Some((key, value)) = std::mem::take(&mut open).split_once('=') {
            found.push((key.trim().to_string(), value.trim().to_string()));
        }
    }
    found
}

/// The signs before a command line that can stay before the guard.
fn split_prefix(value: &str) -> (&str, &str) {
    value.split_at(value.len() - value.trim_start_matches(['-', ':', '+', '!']).len())
}

/// The words of a command line, as systemd splits it.
fn words(value: &str) -> std::result::Result<Vec<String>, &'static str> {
    let mut found = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut signs = value.chars();
    while let Some(sign) = signs.next() {
        match sign {
            '\\' => {
                let next = match signs.next() {
                    Some('s') => ' ',
                    Some(next @ ('\\' | '"' | '\'')) => next,
                    _ => return Err("its command line has a sign that is not known here"),
                };
                word.get_or_insert_default().push(next);
            }
            _ if quote == Some(sign) => quote = None,
            '"' | '\'' if quote.is_none() => {
                quote = Some(sign);
                word.get_or_insert_default();
            }
            _ if quote.is_none() && sign.is_whitespace() => found.extend(word.take()),
            ';' if quote.is_none() && word.is_none() => {
                return Err("it starts several programs");
            }
            _ => word.get_or_insert_default().push(sign),
        }
    }
    if quote.is_some() {
        return Err("its command line has an open quotation mark");
    }
    found.extend(word);
    Ok(found)
}

/// One word of a unit, which systemd reads back as it is.
pub(crate) fn quoted(word: &str) -> String {
    let word = word
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!("\"{word}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_is_split_as_systemd_splits_it() {
        let split = |text| words(text).unwrap();
        assert_eq!(
            split(r#"/a/b  -m 'x y' "c \"d\"" e\sf g"h i"j"#),
            ["/a/b", "-m", "x y", "c \"d\"", "e f", "gh ij"]
        );
        assert_eq!(split("/a ''"), ["/a", ""]);
        assert_eq!(split(&quoted(r#"/a "b" \c d"#)), [r#"/a "b" \c d"#]);
        for wrong in ["/a ; /b", "/a 'b", r"/a \x20", "/a \\"] {
            words(wrong).unwrap_err();
        }
        assert_eq!(split_prefix("-:/a -b"), ("-:", "/a -b"));
    }

    #[test]
    fn continued_lines_and_comments_are_read_as_systemd_reads_them() {
        let text = "[Service]\n# ExecStart=/no\nExecStart=/a \\\n; no\n  --b\nUser = x\n";
        let found = settings(text);
        assert_eq!(words(&found[0].1).unwrap(), ["/a", "--b"]);
        assert_eq!(found[1], ("User".into(), "x".into()));
    }

    #[test]
    fn a_lock_with_another_name_is_given_to_no_unit() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout {
            generations: root.path().join("generations"),
            state: root.path().join("state"),
            install_lock: root.path().join("install.lock"),
            reserve_bytes: 0,
            old: vec![crate::Old::new(root.path().join("old"), "client")],
        };
        let units = root.path().join("units");
        fs::create_dir_all(&units).unwrap();
        let program = root.path().join("old/ragon");
        let text = format!("[Service]\nExecStart={}\n", program.display());
        fs::write(units.join("x.service"), text).unwrap();
        let folders = [UnitFolder {
            drop_ins: units.clone(),
            units,
            home: root.path().into(),
            runs: Runs::Anybody,
        }];
        let units = Units {
            layout: &layout,
            rescue: &root.path().join("ragon-rescue"),
            folders: &folders,
        };
        let lock = lock_file(&layout.state, "user.x.service");
        files::only_one_name_is_given(&lock, || units.guard());
    }
}
