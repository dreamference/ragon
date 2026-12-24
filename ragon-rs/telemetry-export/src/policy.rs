//! Whether export is allowed now, read from the files each time.

use std::path::PathBuf;
use std::time::SystemTime;

use ragon_airgapped::{Level, Source};

use crate::settings::{self, Settings};
use crate::wire::MOVED;

/// The state of the files a permission was read from. Another state is another permission, even if
/// it says the same: it may have been withdrawn in between.
pub type Stamp = Vec<Option<(SystemTime, u64, u64)>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Closed {
    /// The switch or the collector is gone: there is nothing to wait for.
    Off(String),
    /// Air gap, or a policy that cannot be read: export may come back.
    Held(String),
}

impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Closed::Off(why) | Closed::Held(why)) = self;
        f.write_str(why)
    }
}

pub trait Policy: Send + Sync {
    fn read(&self) -> Result<(Settings, Stamp), Closed>;

    /// The collector's name leads elsewhere than its owner approved: `settings` count no more until
    /// they are approved again.
    fn moved(&self, _settings: &Settings) {}
}

/// Why nothing is exported while an air gap that was set on waits for an export's answer.
pub const NO_ANSWER_YET: &str =
    "the air gap is not confirmed: no telemetry export has answered yet";

/// The policy of the account this program runs as.
pub struct Files {
    /// The user's `config.toml`, for the switches.
    pub config: PathBuf,
    /// Where the collector's settings are.
    pub dir: PathBuf,
}

impl Files {
    pub fn of_the_user() -> Option<Files> {
        Some(Files {
            config: ragon_log::telemetry::default_config()?,
            dir: settings::default_dir()?,
        })
    }

    /// Both switches are on, or why not.
    pub fn switched_on(&self) -> Result<(), Closed> {
        let text = std::fs::read_to_string(&self.config)
            .map_err(|_| Closed::Off("the configuration cannot be read".into()))?;
        let table: toml::Table = text
            .parse()
            .map_err(|_| Closed::Off("the configuration is not TOML".into()))?;
        for switch in ["telemetry", settings::SWITCH] {
            if table.get("features").and_then(|f| f.get(switch)?.as_bool()) != Some(true) {
                return Err(Closed::Off(format!("[features] {switch} is off")));
            }
        }
        Ok(())
    }

    /// Why this process does not read the air gap as on, or `None` when it does. An environment
    /// variable is named, because it beats what Admin writes.
    pub fn air_gap_is_off(&self) -> Option<String> {
        self.network_allowed().ok()?;
        Some(match ragon_airgapped::resolve(&[]).source {
            Source::Environment => format!(
                "an environment value keeps the export on: {} says off where the telemetry export \
                 runs, and it overrides this setting; remove it there, restart Ragon and set the \
                 air gap to on again",
                ragon_airgapped::ENV_VAR
            ),
            _ => "the telemetry export still reads the air gap as off".into(),
        })
    }

    /// The policy files say off, and not only a variable of this process's environment.
    pub fn files_allow_network(&self) -> bool {
        self.network_allowed().is_ok()
            && ragon_airgapped::resolve(&[]).source != Source::Environment
    }

    /// The air gap is off, and nothing about it was unclear.
    pub fn network_allowed(&self) -> Result<(), Closed> {
        let resolved = ragon_airgapped::resolve(&[]);
        if resolved.level != Level::Off {
            return Err(Closed::Held("the machine is air-gapped".into()));
        }
        if !resolved.invalid.is_empty() {
            return Err(Closed::Held("the air-gap policy cannot be read".into()));
        }
        Ok(())
    }

    fn stamp(&self) -> Stamp {
        let cwd = std::env::current_dir().unwrap_or_default();
        let mut files = ragon_airgapped::config_files(&cwd);
        files.push(self.config.clone());
        files.push(self.dir.join(settings::FILE));
        files
            .iter()
            .map(|file| {
                let meta = std::fs::metadata(file).ok()?;
                #[cfg(unix)]
                let id = std::os::unix::fs::MetadataExt::ino(&meta);
                #[cfg(not(unix))]
                let id = 0;
                Some((meta.modified().ok()?, meta.len(), id))
            })
            .collect()
    }
}

impl Policy for Files {
    fn read(&self) -> Result<(Settings, Stamp), Closed> {
        // Before the files, so that a change while they are read shows at the next reading.
        let stamp = self.stamp();
        self.switched_on()?;
        self.network_allowed()?;
        let settings = Settings::read(&self.dir).map_err(Closed::Off)?;
        if let Some(why) = settings::not_confirmed(&self.dir) {
            return Err(Closed::Held(format!("the air gap is not confirmed: {why}")));
        }
        if settings::unanswered(&self.dir) {
            return Err(Closed::Held(NO_ANSWER_YET.into()));
        }
        match std::fs::read_to_string(self.dir.join(settings::MOVED_FILE)) {
            Ok(approval) if approval != settings.approval => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(Closed::Held(MOVED.into())),
        }
        Ok((settings, stamp))
    }

    fn moved(&self, settings: &Settings) {
        // If this fails, the next export asks the resolver again and refuses again.
        let _ = settings::replace(&self.dir, settings::MOVED_FILE, &settings.approval);
    }
}
