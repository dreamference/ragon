use crate::{Layout, Result, files};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The spec fixes the field names only when R1 to R3 are closed, so this is a draft: no released version reads
/// or writes it, and a record with any other format starts nothing.
pub const FORMAT: u32 = 0;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Generation {
    pub id: String,
    pub version: String,
    /// SHA-256 of the sealed manifest. Empty while the folder is still being built.
    pub manifest: String,
}

impl Generation {
    /// The number by which the watchdog names an installed version in its ledger.
    pub fn number(&self) -> Option<u64> {
        u64::from_str_radix(self.manifest.get(..16)?, 16).ok()
    }
}

/// A reading of the clock that counts suspend and that nobody can set. Two of them compare only within
/// one boot of the machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Moment {
    /// [`crate::Host::boot`].
    pub boot: String,
    /// [`crate::Host::elapsed_ms`].
    pub ms: u64,
}

impl Moment {
    /// The milliseconds from this moment to `now`. `None`, so not known: another boot, or a clock that
    /// shows less than before.
    pub fn until(&self, now: &Self) -> Option<u64> {
        (self.boot == now.boot)
            .then(|| now.ms.checked_sub(self.ms))
            .flatten()
    }
}

/// The one rollback that the watchdog may ask for after an update.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    /// [`crate::Host::elapsed_ms`] before it was claimed, in the boot of [`Record::since`].
    pub at: u64,
    /// It is the operation that is running. Otherwise it is spent.
    pub running: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Rollback is being set up; the old paths are what runs.
    Adopting,
    /// The set-up is being undone; the old paths are what runs.
    Leaving,
    /// The set-up failed. The old paths are what runs, but they have not been started since, so the first
    /// generation is kept and not in use.
    Kept,
    /// The set-up failed and the old paths do not start; the first generation is what runs.
    Fallback,
    Stable,
    Claimed,
    Held,
    Checking,
    Repair,
}

/// How far the first generation is. Only this decides whether a set-up that failed may delete it without
/// an answer of the old version. The state of its files never does: whatever is missing, added, changed or
/// unreadable may come back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FirstCopy {
    /// Not finished, so it is no version yet.
    Unsealed,
    /// Written before the seal, so a sealed copy is never called unsealed.
    #[default]
    Sealed,
    /// The undo was allowed to delete it. Written before the first file goes, so without this every file
    /// that is missing was lost in another way.
    Removing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Operation {
    Update,
    Rollback,
}

/// The older program refuses a field that it does not know. On a machine that it set up it reads the record
/// for good: it stays at the old paths, and until the next update it is `ragon-rescue` too. So the file never
/// gets a new field, and no new state either: [`Record::to_files`]. What was added later is in [`More`]
/// (tracker #1867).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub format: u32,
    pub state: State,
    pub installed: Generation,
    pub previous: Option<Generation>,
    /// [`crate::Host::now`] when `installed` was committed; 0 if the time was not known. For people
    /// only: this clock can be set.
    pub activated: u64,
    /// Just before `installed` was committed; `None` if it was not known. The watchdog's window starts
    /// here.
    pub since: Option<Moment>,
    pub operation: Option<Operation>,
    pub target: Option<Generation>,
    pub operation_id: String,
    pub asked_by: String,
    /// Whether the installed generation answered its checks when the operation started.
    pub was_healthy: bool,
    /// The operation failed and is on its way back to `installed`.
    pub returning: bool,
    pub retries: u32,
    pub result: String,
    /// Generation folders that the clean-up still has to delete.
    pub leftovers: Vec<String>,
    /// Until the set-up is finished or undone: the last boot in which a program that writes to the old
    /// paths may have run.
    pub boot: Option<String>,
    /// A record that does not say it keeps the copy.
    #[serde(default)]
    pub copy: FirstCopy,
    /// While `Adopting`: only the restart is missing.
    #[serde(default)]
    pub prepared: bool,
    /// While `Kept` or `Fallback`: a digest of the files at the old paths that did not start.
    pub tried: Option<String>,
    /// Since `installed` was committed.
    pub watchdog: Option<Attempt>,
}

/// What [`Record`] got after its first version, in a file beside it: one entry for the record that is there
/// and one for the record that replaces it. It is written first, so whichever record is there after a loss
/// of power finds its own. An older program does not know the file and replaces the record alone; that
/// record finds no entry, and the fields are unknown.
///
/// A field that is not known here is ignored: a newer version may have written it. So every field needs a
/// default that is safe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct More {
    /// The SHA-256 of the record's file.
    of: String,
    since: Option<Moment>,
    boot: Option<String>,
    #[serde(default)]
    copy: FirstCopy,
    #[serde(default)]
    prepared: bool,
    tried: Option<String>,
}

impl More {
    fn new(bytes: &[u8], record: &Record) -> Self {
        Self {
            of: files::hash(bytes),
            since: record.since.clone(),
            boot: record.boot.clone(),
            copy: record.copy,
            prepared: record.prepared,
            tried: record.tried.clone(),
        }
    }

    fn read(layout: &Layout) -> Result<Vec<Self>> {
        let path = layout.record_more();
        let cannot = |error: &dyn std::fmt::Display| {
            format!(
                "the update record {} cannot be read: {error}",
                path.display()
            )
        };
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| cannot(&error)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(cannot(&error)),
        }
    }

    /// The entry of the record with these bytes.
    fn find(layout: &Layout, bytes: &[u8]) -> Result<Option<Self>> {
        let of = files::hash(bytes);
        let mut found = Self::read(layout)?;
        found.retain(|more| more.of == of);
        if found.len() > 1 {
            return Err(format!(
                "the update record {} contradicts itself",
                layout.record_more().display()
            ));
        }
        Ok(found.pop())
    }
}

impl Record {
    /// Also a record from before `prepared` (tracker #1860). That version named the boot of an unfinished
    /// set-up with its last step, so there a boot says that only the restart is missing. The other fields
    /// it did not have are unknown.
    ///
    /// A set-up that failed is known by what no other record has: a result while it is being set up, or a
    /// boot once it is finished (see [`Self::to_files`]).
    fn parse(bytes: &[u8]) -> serde_json::Result<Self> {
        #[derive(Deserialize)]
        struct Said {
            prepared: Option<IgnoredAny>,
        }
        // Typed from the start: a field that is there twice is refused (tracker #4222).
        let mut record: Self = serde_json::from_slice(bytes)?;
        if serde_json::from_slice::<Said>(bytes)?.prepared.is_none() {
            record.state = match record.state {
                State::Adopting if !record.result.is_empty() => State::Kept,
                State::Stable if record.boot.is_some() => State::Fallback,
                state => state,
            };
            record.prepared = record.state == State::Adopting && record.boot.is_some();
            if matches!(record.state, State::Kept | State::Fallback) {
                // Not known, so nothing that runs now counts as an answer of the old paths.
                record.tried = Some(String::new());
                record.boot = record.boot.filter(|boot| !boot.is_empty());
            }
        }
        Ok(record)
    }

    /// The file with this record, as the first version wrote it, and the file with what came later; `None`
    /// if that says enough already.
    ///
    /// That version has no word for a set-up that failed. It reads the state in which it starts the same
    /// programs, and [`Self::parse`] tells the two apart.
    pub(crate) fn to_files(&self, layout: &Layout) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
        let json = |error: serde_json::Error| error.to_string();
        let mut value = serde_json::to_value(self).map_err(json)?;
        if let Some(fields) = value.as_object_mut() {
            for later in ["since", "copy", "prepared", "tried"] {
                fields.remove(later);
            }
            match self.state {
                State::Adopting if !self.prepared => {
                    fields.insert("boot".into(), serde_json::Value::Null);
                }
                State::Kept => {
                    fields.insert("state".into(), "adopting".into());
                    if self.result.is_empty() {
                        fields.insert("result".into(), "the set-up failed".into());
                    }
                }
                State::Fallback => {
                    fields.insert("state".into(), "stable".into());
                    let boot = self.boot.as_deref().unwrap_or_default();
                    fields.insert("boot".into(), boot.into());
                }
                _ => {}
            }
        }
        let bytes = serde_json::to_vec_pretty(&value).map_err(json)?;
        let own = More::new(&bytes, self);
        // A file that cannot be read says nothing about the present record, which is read before this.
        let found = More::find(layout, &bytes).ok().flatten();
        let said = match found {
            Some(more) => more,
            None => More::new(&bytes, &Self::parse(&bytes).map_err(json)?),
        };
        if said == own {
            return Ok((bytes, None));
        }
        let mut entries = vec![own];
        if let Ok(now) = std::fs::read(layout.record())
            && now != bytes
            && let Ok(Some(record)) = Self::read(layout)
        {
            entries.push(More::new(&now, &record));
        }
        let more = serde_json::to_vec_pretty(&entries).map_err(json)?;
        Ok((bytes, Some(more)))
    }

    /// `None` when this machine was never adopted.
    pub fn read(layout: &Layout) -> Result<Option<Self>> {
        let path = layout.record();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(format!(
                    "the update record {} cannot be read: {error}",
                    path.display()
                ));
            }
        };
        let mut record = Self::parse(&bytes).map_err(|error| {
            format!(
                "the update record {} cannot be read: {error}",
                path.display()
            )
        })?;
        if let Some(more) = More::find(layout, &bytes)? {
            record.since = more.since;
            record.boot = more.boot;
            record.copy = more.copy;
            record.prepared = more.prepared;
            record.tried = more.tried;
        }
        if record.format != FORMAT {
            return Err(format!(
                "the update record {} has the unknown format {}",
                path.display(),
                record.format
            ));
        }
        for generation in [
            Some(&record.installed),
            record.previous.as_ref(),
            record.target.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            check_id(&generation.id)?;
        }
        record.leftovers.iter().try_for_each(|id| check_id(id))?;
        let busy = matches!(record.state, State::Claimed | State::Held | State::Checking);
        if busy != (record.operation.is_some() && record.target.is_some()) {
            return Err(format!(
                "the update record {} contradicts itself",
                path.display()
            ));
        }
        Ok(Some(record))
    }
}

/// A generation is named by one plain folder name, so a record can never point elsewhere.
pub(crate) fn check_id(id: &str) -> Result<()> {
    let plain = id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
    if id.is_empty() || id.len() > 128 || id.starts_with('.') || !plain {
        return Err(format!(
            "'{}' is not a generation name",
            id.escape_default()
        ));
    }
    Ok(())
}

/// What an adopted machine may start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// The programs at the old paths, while rollback is set up or that is undone, and after a set-up
    /// that failed.
    Old,
    /// The programs in this generation folder.
    Generation(PathBuf),
}

/// What a guarded entry may start, or why it starts nothing.
pub fn entry(layout: &Layout) -> Result<Entry> {
    let record =
        Record::read(layout)?.ok_or("the update record is missing, so nothing is started")?;
    match record.state {
        State::Adopting | State::Leaving | State::Kept => Ok(Entry::Old),
        State::Stable | State::Claimed | State::Fallback => {
            Ok(Entry::Generation(layout.generation(&record.installed.id)))
        }
        State::Held | State::Checking => {
            Err("an update or rollback is unfinished; run ragon-rescue --resume".into())
        }
        State::Repair => Err("the installation needs repair, so nothing is started".into()),
    }
}

/// The program that a service entry starts. `part` is a name of [`Layout::old`] and `file` a path below
/// it, for example `node` and `bin/ragon.exe`; empty when the part is itself the file.
pub fn program(layout: &Layout, part: &str, file: &str) -> Result<PathBuf> {
    let old = layout.old.iter().find(|old| old.name == part);
    let path = match entry(layout)? {
        Entry::Generation(folder) => folder.join(part),
        Entry::Old => old
            .map(|old| old.path.clone())
            .ok_or_else(|| format!("{part} is not installed, so nothing is started"))?,
    };
    Ok(below(path, Path::new(file)))
}

/// Joining an empty path would add a separator, and a file cannot be opened with one.
fn below(part: PathBuf, file: &Path) -> PathBuf {
    if file.as_os_str().is_empty() {
        part
    } else {
        part.join(file)
    }
}

/// What a program at an old path does first, the desktop app included: `None`, it goes on itself;
/// otherwise it starts the returned program in its place. Without a record rollback was never set up.
pub fn hand_over(layout: &Layout, own: &Path) -> Result<Option<PathBuf>> {
    let found = layout
        .old
        .iter()
        .find_map(|old| Some((old, own.strip_prefix(&old.path).ok()?)));
    let Some((old, file)) = found else {
        return Ok(None);
    };
    if Record::read(layout)?.is_none() {
        return Ok(None);
    }
    match entry(layout)? {
        Entry::Old => Ok(None),
        Entry::Generation(folder) => Ok(Some(below(folder.join(&old.name), file))),
    }
}
