//! The real Mac or Windows machine under the transaction, for `ragon` and for `ragon-rescue`.
//!
//! `ragon-rescue` runs without the launcher, at boot as root or SYSTEM, and so without a user's home.
//! The set-up therefore writes down beside the record where the installation is and whose switch counts
//! ([`Place`]). What is still missing refuses: see [`MISSING`].

use crate::{Folders, Host, Installed, Launch, Layout, Result, files, os};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What the set-up needs on a real machine and this version does not have (§7 of the spec). The last
/// part is here because an update stops on a machine that is set up.
pub const MISSING: &str = "guarded service entries, the fence for the old programs, the boot job and an update through the record";
/// Why a rollback goes no further than its checks.
pub const NOT_YET: &str = "This version cannot check yet which services and data a rollback would touch, so it does not go back. Nothing was changed.";

pub(crate) const PLACE: &str = "place.json";
const PLACE_FORMAT: u32 = 1;
/// No real configuration file comes near this.
const MAX_CONFIG: u64 = 1 << 20;

/// Where one installation is, and the configuration file with its owner's switch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    format: u32,
    pub installed: Installed,
    pub config: Option<PathBuf>,
}

impl Place {
    /// Links in the folder of `config` are resolved here, by the set-up. None is followed later.
    pub fn new(installed: Installed, config: Option<PathBuf>) -> Self {
        let config = config.and_then(|path| {
            let folder = path.parent()?.canonicalize().ok()?;
            Some(folder.join(path.file_name()?))
        });
        Self {
            format: PLACE_FORMAT,
            installed,
            config,
        }
    }

    pub fn layout(&self, folders: &Folders) -> Layout {
        if cfg!(windows) {
            Layout::windows(folders, &self.installed)
        } else {
            Layout::mac(folders, &self.installed)
        }
    }

    /// Read at every start: the owner can turn the switch off at any time. The file is the user's, so
    /// it gives this one answer and nothing else; whatever is not a plain file is off.
    pub fn enabled(&self) -> bool {
        self.config
            .as_ref()
            .and_then(|path| files::read_foreign(path, MAX_CONFIG).ok())
            .is_some_and(|text| switched_on(&text))
    }

    /// What the set-up wrote into the folder of a record.
    pub fn read(state: &Path) -> Result<Self> {
        let path = state.join(PLACE);
        let bytes = fs::read(&path).map_err(|error| files::at(&path, error))?;
        let place: Self =
            serde_json::from_slice(&bytes).map_err(|error| files::at(&path, error))?;
        if place.format != PLACE_FORMAT {
            return Err(files::at(
                &path,
                format!("has the unknown format {}", place.format),
            ));
        }
        Ok(place)
    }

    fn write(&self, state: &Path) -> Result<()> {
        let path = state.join(PLACE);
        let bytes = serde_json::to_vec_pretty(self).map_err(|error| files::at(&path, error))?;
        files::atomic_write(&path, &bytes).map_err(|error| files::at(&path, error))
    }
}

/// `[features] update_rollback` of a configuration file; malformed or not `true` is off.
pub fn switched_on(config: &str) -> bool {
    config
        .parse::<toml::Table>()
        .ok()
        .and_then(|config| config.get("features")?.get("update_rollback")?.as_bool())
        .unwrap_or(false)
}

/// This machine, as far as this version knows it. The engine asks for [`Host::stores`] and
/// [`Host::guards`] before every rollback. Both refuse, so nothing that would change the machine is
/// reached.
pub struct Machine<'a> {
    pub folders: &'a Folders,
    pub place: &'a Place,
    /// Whether nobody but an administrator can change a folder.
    pub trusted: fn(&Path) -> Result<()>,
}

impl<'a> Machine<'a> {
    pub fn new(folders: &'a Folders, place: &'a Place) -> Self {
        Self {
            folders,
            place,
            trusted: os::only_administrators_write,
        }
    }
}

fn unknown<T>() -> Result<T> {
    Err(NOT_YET.into())
}

impl Host for Machine<'_> {
    fn free_space(&self, path: &Path) -> io::Result<(String, u64)> {
        Ok((path.display().to_string(), os::free_bytes(path)?))
    }
    fn services(&self) -> Vec<String> {
        Vec::new()
    }
    fn model_loads(&self, _launch: &Launch) -> bool {
        true
    }
    fn needs_administrator(&self) -> bool {
        true
    }
    fn guards(&self) -> Result<()> {
        unknown()
    }
    /// Refuses as long as one part is missing, so no record is written that could not be undone.
    fn can_set_up(&self) -> Result<()> {
        Err(format!(
            "This version cannot set update rollback up yet: it lacks {MISSING}. Nothing was changed."
        ))
    }
    fn prepare_rescue(&mut self, layout: &Layout) -> Result<()> {
        // Whoever can write here decides what runs at boot with every right.
        for folder in [
            &self.folders.state,
            &self.folders.generations,
            &layout.state,
            &layout.generations,
        ] {
            os::close_folder(folder).map_err(|error| files::at(folder, error))?;
            (self.trusted)(folder)?;
        }
        let to = self.folders.rescue();
        // The client's own copy: signed with the release, and checked by whoever installed it.
        let client = self.place.installed.client.as_ref();
        let from = client.ok_or("no client is installed, so there is no ragon-rescue to use")?;
        let from = from.join(to.file_name().unwrap_or_default());
        let bytes = fs::read(&from).map_err(|error| files::at(&from, error))?;
        files::install_program(&to, &bytes).map_err(|error| files::at(&to, error))?;
        self.place.write(&layout.state)
    }
    fn guard_starts(&mut self, _on: bool) -> Result<()> {
        unknown()
    }
    fn fence(&mut self, _layout: &Layout, _on: bool) -> Result<()> {
        unknown()
    }
    fn fenced(&self, _layout: &Layout) -> Result<()> {
        unknown()
    }
    fn now(&self) -> Option<u64> {
        None
    }
    fn boot(&self) -> Result<String> {
        unknown()
    }
    /// Not looked up: `false` would name an image as missing. The refusal comes from `stores`.
    fn image_present(&self, _id: &str) -> bool {
        true
    }
    fn stores(&self) -> Result<BTreeMap<String, String>> {
        unknown()
    }
    fn hold(&mut self) -> Result<()> {
        unknown()
    }
    fn stop(&mut self) -> Result<()> {
        unknown()
    }
    fn start(&mut self, _folder: &Path, _launch: &Launch) -> Result<()> {
        unknown()
    }
    fn healthy(&mut self) -> bool {
        false
    }
    fn open(&mut self) {}
    fn alert(&mut self, message: &str) {
        eprintln!("⚠️  {message}");
    }
}
