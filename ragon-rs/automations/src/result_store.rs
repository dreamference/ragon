//! Persistence and bridge reads for run results. All descendants of the store root are
//! opened relative to directory handles so replacing a name cannot redirect an operation.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::Path;

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, OpenOptions};

use crate::{
    AutomationError, AutomationFile, AutomationStore, Result, RunRecord, RunState, Sidecar,
    validate_automation_id,
};

const RECORD_BYTES: usize = 8 * 1024 * 1024;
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

fn private_file() -> OpenOptions {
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
    if let Err(e) = written.and_then(|()| runs.rename(&temp, &runs, name)) {
        let _ = runs.remove_file(temp);
        return Err(e.into());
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
    pub runs: Vec<RunRecord>,
    pub automations: BTreeMap<String, (AutomationFile, Sidecar)>,
}

fn read_regular(directory: &Dir, name: &Path, limit: usize) -> io::Result<Vec<u8>> {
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
        let mut result = ReportInputs {
            runs: Vec::new(),
            automations: BTreeMap::new(),
        };
        let home = match Dir::open_ambient_dir(self.codex_home(), cap_std::ambient_authority()) {
            Ok(home) => home,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(result),
            Err(e) => return Err(e.into()),
        };
        let root = match home.open_dir_nofollow("ragon-automations") {
            Ok(root) => root,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(result),
            Err(e) => return Err(e.into()),
        };
        let mut scan = Scan {
            bytes: SCAN_BYTES,
            entries: SCAN_ENTRIES,
        };
        for entry in root.entries()? {
            scan.count_entry()?;
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Ok(id) = entry.file_name().into_string() else {
                continue;
            };
            if validate_automation_id(&id).is_err() {
                continue;
            }
            let dir = root.open_dir_nofollow(&id)?;
            let runs = match dir.open_dir_nofollow("runs") {
                Ok(runs) => runs,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            let mut policy_checked = false;
            for entry in runs.entries()? {
                scan.count_entry()?;
                let entry = entry?;
                let name = entry.file_name();
                let path = Path::new(&name);
                if path.extension().and_then(|e| e.to_str()) != Some("json")
                    || !entry.file_type()?.is_file()
                {
                    continue;
                }
                let bytes = scan.read(&runs, path, RECORD_BYTES)?;
                let record: RunRecord = serde_json::from_slice(&bytes)
                    .map_err(|e| AutomationError::Json(e.to_string()))?;
                let stamp = record
                    .ended_at_ms
                    .or(record.started_at_ms)
                    .unwrap_or(record.scheduled_at_ms);
                if stamp <= after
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
                    || !crate::engine::run_record_matches(
                        &record,
                        &id,
                        path.file_stem().and_then(|s| s.to_str()).unwrap_or(""),
                    )
                {
                    continue;
                }
                if record.report_eligible && !policy_checked {
                    if let Some(policy) = scan.policy(&home, &dir, &id)? {
                        result.automations.insert(id.clone(), policy);
                    }
                    policy_checked = true;
                }
                result.runs.push(record);
            }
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
