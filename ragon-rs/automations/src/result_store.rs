//! Persistence and bridge reads for run results. All descendants of the store root are
//! opened relative to directory handles so replacing a name cannot redirect an operation.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::Path;

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, OpenOptions};

use crate::{
    AutomationError, AutomationFile, AutomationStore, Result, RunRecord, RunState, Sidecar,
};

pub(crate) const RECORD_BYTES: usize = 8 * 1024 * 1024;
const CONFIG_BYTES: usize = 512 * 1024;
const SCAN_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const SCAN_ENTRIES: usize = 16_384;

fn private_dir(parent: &Dir, name: &str) -> io::Result<Dir> {
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    cap_std::fs::DirBuilderExt::mode(&mut builder, 0o700);
    match parent.create_dir_with(name, &builder) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    parent.open_dir_nofollow(name)
}

pub(crate) fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NONBLOCK);
    }
    options
}

pub(crate) fn lock_file(store: &AutomationStore) -> io::Result<std::fs::File> {
    let home = Dir::open_ambient_dir(store.codex_home(), cap_std::ambient_authority())?;
    let root = private_dir(&home, "ragon-automations")?;
    let file = root.open_with(".lock", private_file().read(true).create(true))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(
            "automation store lock is not a regular file",
        ));
    }
    Ok(file.into_std())
}

struct LimitedWriter<W> {
    inner: W,
    remaining: usize,
}

impl<W: Write> Write for LimitedWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::Error::other("run record exceeds the size limit"));
        }
        let count = self.inner.write(bytes)?;
        self.remaining -= count;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub(crate) fn write_run(store: &AutomationStore, record: &RunRecord) -> Result<()> {
    let home = Dir::open_ambient_dir(store.codex_home(), cap_std::ambient_authority())?;
    let root = home.open_dir_nofollow("ragon-automations")?;
    let runs = private_dir(&private_dir(&root, &record.automation_id)?, "runs")?;
    let name = format!("{}.json", record.run_id);
    let temp = format!(".{}.{:016x}.tmp", record.run_id, rand::random::<u64>());
    let mut file = runs.open_with(&temp, private_file().create_new(true))?;
    let mut buffer = io::BufWriter::new(&mut file);
    let writer = LimitedWriter {
        inner: &mut buffer,
        remaining: RECORD_BYTES,
    };
    let written = serde_json::to_writer_pretty(writer, record)
        .map_err(io::Error::other)
        .and_then(|()| buffer.flush());
    drop(buffer);
    let written = written.and_then(|()| file.sync_all());
    drop(file);
    let publish = || -> Result<()> {
        written?;
        if runs.symlink_metadata(&name).is_ok_and(|m| !m.is_file()) {
            return Err(io::Error::other("invalid run file").into());
        }
        crate::report_index::reserve(&root, record)?;
        runs.rename(&temp, &runs, name)?;
        Ok(())
    };
    if let Err(e) = publish() {
        let _ = runs.remove_file(temp);
        return Err(e);
    }
    Ok(())
}

pub(crate) fn read_run(store: &AutomationStore, id: &str, run_id: &str) -> io::Result<Vec<u8>> {
    let home = Dir::open_ambient_dir(store.codex_home(), cap_std::ambient_authority())?;
    let runs = home
        .open_dir_nofollow("ragon-automations")?
        .open_dir_nofollow(id)?
        .open_dir_nofollow("runs")?;
    read_regular(&runs, Path::new(&format!("{run_id}.json")), RECORD_BYTES)
}

pub struct ReportInputs {
    pub runs: Vec<(i64, RunRecord)>,
    pub continuation: Option<i64>,
    pub head: i64,
    pub automations: BTreeMap<String, (AutomationFile, Sidecar)>,
}

pub(crate) fn read_regular(directory: &Dir, name: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = directory.open_with(name, &options)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return Err(io::Error::other(
            "report input is not a bounded regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::other("report scan byte limit"));
    }
    Ok(bytes)
}

struct Scan {
    entries: usize,
    bytes: usize,
}

impl Scan {
    fn count_entry(&mut self) -> io::Result<()> {
        self.entries = self
            .entries
            .checked_sub(1)
            .ok_or_else(|| io::Error::other("report scan entry limit"))?;
        Ok(())
    }

    fn read(&mut self, directory: &Dir, name: &Path, limit: usize) -> io::Result<Vec<u8>> {
        let bytes = read_regular(directory, name, limit.min(self.bytes))?;
        self.bytes -= bytes.len();
        Ok(bytes)
    }

    fn policy(
        &mut self,
        home: &Dir,
        sidecars: &Dir,
        id: &str,
    ) -> Result<Option<(AutomationFile, Sidecar)>> {
        let definition = home
            .open_dir_nofollow("automations")
            .and_then(|root| root.open_dir_nofollow(id))
            .and_then(|dir| self.read(&dir, Path::new("automation.toml"), CONFIG_BYTES));
        let bytes = match definition {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let text = |e: std::str::Utf8Error| AutomationError::TomlParse(e.to_string());
        let file = AutomationFile::parse(std::str::from_utf8(&bytes).map_err(text)?)?;
        if file.id != id {
            return Err(AutomationError::Validation(
                "report automation id mismatch".into(),
            ));
        }
        let sidecar = match self.read(sidecars, Path::new("ragon.toml"), CONFIG_BYTES) {
            Ok(bytes) => Sidecar::parse(std::str::from_utf8(&bytes).map_err(text)?)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Sidecar::default(),
            Err(e) => return Err(e.into()),
        };
        Ok(Some((file, sidecar)))
    }
}

impl AutomationStore {
    /// Reads the report history and its notification settings. A failed scan yields no batch.
    pub fn report_inputs(&self, after: i64, machine: &str) -> Result<ReportInputs> {
        let _lock = self.acquire_lock()?;
        let home = Dir::open_ambient_dir(self.codex_home(), cap_std::ambient_authority())?;
        let root = home.open_dir_nofollow("ragon-automations")?;
        let (positions, head) = crate::report_index::page(&root, after)?;
        let mut result = ReportInputs {
            runs: Vec::new(),
            automations: BTreeMap::new(),
            continuation: None,
            head,
        };
        let mut scan = Scan {
            bytes: SCAN_BYTES,
            entries: crate::report_index::PAGE,
        };
        let mut previous = after;
        for pos in positions {
            // Reserve room for one maximum-size record and its two policy files.
            // Exhausting an aggregate budget ends a verified page, before the next record.
            if scan.entries == 0 || scan.bytes < RECORD_BYTES + 2 * CONFIG_BYTES {
                result.continuation = Some(previous);
                break;
            }
            scan.count_entry()?;
            previous = pos.cursor;
            let source = root
                .open_dir_nofollow(&pos.automation)
                .and_then(|dir| Ok((dir.open_dir_nofollow("runs")?, dir)))
                .and_then(|(runs, dir)| {
                    Ok((
                        scan.read(&runs, Path::new(&format!("{}.json", pos.run)), RECORD_BYTES)?,
                        dir,
                    ))
                });
            let (bytes, dir) = match source {
                Ok(source) => source,
                // A pruned, deleted or never-published run is absent.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            let record: RunRecord =
                serde_json::from_slice(&bytes).map_err(|e| AutomationError::Json(e.to_string()))?;
            if !crate::engine::run_record_matches(&record, &pos.automation, &pos.run) {
                return Err(AutomationError::Validation(
                    "report run identity mismatch".into(),
                ));
            }
            if crate::report_index::stamp(&record) != pos.stamp
                || record.automation_id == "night-shift"
                || record.night_task_id.is_some()
                || record
                    .machine
                    .as_deref()
                    .is_some_and(|owner| owner != machine)
                || !matches!(
                    record.state,
                    RunState::Done
                        | RunState::Failed
                        | RunState::TimedOut
                        | RunState::NeedsApproval
                        | RunState::Skipped
                )
            {
                continue;
            }
            if record.report_eligible
                && !result.automations.contains_key(&pos.automation)
                && let Some(policy) = scan.policy(&home, &dir, &pos.automation)?
            {
                result.automations.insert(pos.automation, policy);
            }
            result.runs.push((pos.cursor, record));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_scan_refuses_work_past_its_remaining_budget() {
        let temp = tempfile::tempdir().unwrap();
        let dir = Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority()).unwrap();
        dir.write("input", b"123").unwrap();
        let mut scan = Scan {
            bytes: 5,
            entries: 1,
        };
        scan.count_entry().unwrap();
        assert!(scan.count_entry().is_err());
        assert_eq!(scan.read(&dir, Path::new("input"), 3).unwrap(), b"123");
        assert!(scan.read(&dir, Path::new("input"), 3).is_err());
    }
}
