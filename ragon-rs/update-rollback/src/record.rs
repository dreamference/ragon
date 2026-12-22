use crate::{Layout, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The spec fixes the field names only with R1 to R3, so this is a draft: no released version reads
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Stable,
    Claimed,
    Held,
    Checking,
    Repair,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Operation {
    Update,
    Rollback,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub format: u32,
    pub state: State,
    pub installed: Generation,
    pub previous: Option<Generation>,
    /// Seconds since 1970 at which `installed` was committed.
    pub activated: u64,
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
}

impl Record {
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
        let record: Self = serde_json::from_slice(&bytes).map_err(|error| {
            format!(
                "the update record {} cannot be read: {error}",
                path.display()
            )
        })?;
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

/// The generation folder a guarded entry of an adopted machine may start, or why it starts nothing.
pub fn entry(layout: &Layout) -> Result<PathBuf> {
    let record =
        Record::read(layout)?.ok_or("the update record is missing, so nothing is started")?;
    match record.state {
        State::Stable | State::Claimed => Ok(layout.generation(&record.installed.id)),
        State::Held | State::Checking => {
            Err("an update or rollback is unfinished; run ragon-rescue --resume".into())
        }
        State::Repair => Err("the installation needs repair, so nothing is started".into()),
    }
}
