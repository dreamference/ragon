//! `$CODEX_HOME/ragon-skills.toml`: what the user decided with `ragon skill`, and what the
//! launcher has already told them (spec §3, §4, §8.6).
//!
//! ```toml
//! glossary = true                 # the tool glossary of §5, on or off
//! enabled = ["deploy"]            # offered although the preflight says otherwise
//! disabled = ["terse-stats"]    # never offered
//!
//! [sources]
//! hermes = false                  # a linked source switched off
//!
//! [announced]
//! pdf = "9f2c…"                   # content hash last reported as added or changed
//! ```

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::path::PathBuf;

pub const FILE_NAME: &str = "ragon-skills.toml";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    /// `None` leaves the launcher's default.
    pub glossary: Option<bool>,
    /// Skill names or paths the user wants offered whatever the preflight or a collision says.
    pub enabled: BTreeSet<String>,
    /// Skill names or paths the user wants withheld.
    pub disabled: BTreeSet<String>,
    /// Agents whose skills folder is not linked.
    pub sources_off: BTreeSet<String>,
    /// Skill name to the content hash that was announced as added or changed outside
    /// `ragon skill add`.
    pub announced: BTreeMap<String, String>,
}

impl Settings {
    pub fn path(codex_home: &Path) -> PathBuf {
        codex_home.join(FILE_NAME)
    }

    /// Reads the file; a missing or unreadable one is the defaults.
    pub fn load(codex_home: &Path) -> Settings {
        let Ok(text) = std::fs::read_to_string(Self::path(codex_home)) else {
            return Settings::default();
        };
        Self::from_toml(&text)
    }

    pub fn from_toml(text: &str) -> Settings {
        let Ok(table) = text.parse::<toml::Table>() else { return Settings::default() };
        let list = |key: &str| -> BTreeSet<String> {
            table
                .get(key)
                .and_then(toml::Value::as_array)
                .map(|items| items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect())
                .unwrap_or_default()
        };
        Settings {
            glossary: table.get("glossary").and_then(toml::Value::as_bool),
            enabled: list("enabled"),
            disabled: list("disabled"),
            sources_off: table
                .get("sources")
                .and_then(toml::Value::as_table)
                .map(|sources| {
                    sources
                        .iter()
                        .filter(|(_, on)| on.as_bool() == Some(false))
                        .map(|(agent, _)| agent.clone())
                        .collect()
                })
                .unwrap_or_default(),
            announced: table
                .get("announced")
                .and_then(toml::Value::as_table)
                .map(|announced| {
                    announced
                        .iter()
                        .filter_map(|(name, hash)| Some((name.clone(), hash.as_str()?.to_string())))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    pub fn to_toml(&self) -> String {
        let strings = |set: &BTreeSet<String>| toml::Value::Array(set.iter().cloned().map(toml::Value::String).collect());
        let mut table = toml::Table::new();
        if let Some(glossary) = self.glossary {
            table.insert("glossary".to_string(), toml::Value::Boolean(glossary));
        }
        if !self.enabled.is_empty() {
            table.insert("enabled".to_string(), strings(&self.enabled));
        }
        if !self.disabled.is_empty() {
            table.insert("disabled".to_string(), strings(&self.disabled));
        }
        if !self.sources_off.is_empty() {
            let sources = self.sources_off.iter().map(|agent| (agent.clone(), toml::Value::Boolean(false))).collect();
            table.insert("sources".to_string(), toml::Value::Table(sources));
        }
        if !self.announced.is_empty() {
            let announced = self
                .announced
                .iter()
                .map(|(name, hash)| (name.clone(), toml::Value::String(hash.clone())))
                .collect();
            table.insert("announced".to_string(), toml::Value::Table(announced));
        }
        toml::to_string(&table).unwrap_or_default()
    }

    /// Makes one change to the file, under its lock, so two commands at once lose neither's change.
    /// The file is found once: what `edit` changes was read from the file that is then written, also
    /// when a link is moved meanwhile. It is replaced whole, and a link stays a link. Nothing is
    /// written when `edit` fails or changes nothing.
    ///
    /// A file that cannot be read, or is not TOML, reads as the defaults elsewhere; here it is an
    /// error, as is a link that leads nowhere, and it is left for the user to fix.
    pub fn change<T>(codex_home: &Path, edit: impl FnOnce(&mut Settings) -> Result<T, String>) -> Result<T, String> {
        let failed = |error: io::Error| error.to_string();
        std::fs::create_dir_all(codex_home).map_err(failed)?;
        let kept = crate::kept::Kept::find(&Self::path(codex_home)).map_err(failed)?;
        let _lock = kept.lock().map_err(failed)?;
        let text = kept.read_for_update().map_err(failed)?;
        text.parse::<toml::Table>().map_err(|error| format!("it is not TOML, so it is left as it is: {error}"))?;
        let mut settings = Self::from_toml(&text);
        let before = settings.clone();
        let done = edit(&mut settings)?;
        if settings != before {
            kept.write(settings.to_toml().as_bytes()).map_err(failed)?;
        }
        Ok(done)
    }

    /// Puts these settings in the file, whatever it held.
    #[cfg(test)]
    pub fn save(&self, codex_home: &Path) -> Result<(), String> {
        Self::change(codex_home, |settings| {
            *settings = self.clone();
            Ok(())
        })
    }

    /// Whether `name`, or any of `paths`, is in `set`.
    pub fn names(set: &BTreeSet<String>, name: &str, paths: &[&Path]) -> bool {
        set.contains(name) || paths.iter().any(|path| set.contains(&*path.to_string_lossy()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_defaults_write_nothing() {
        assert_eq!(Settings::default().to_toml(), "");
        let settings = Settings {
            glossary: Some(false),
            enabled: ["deploy".to_string()].into(),
            disabled: ["terse-stats".to_string(), "/x/SKILL.md".to_string()].into(),
            sources_off: ["hermes".to_string()].into(),
            announced: [("pdf".to_string(), "abc".to_string())].into(),
        };
        assert_eq!(Settings::from_toml(&settings.to_toml()), settings);
        assert_eq!(Settings::from_toml("this is = not [toml"), Settings::default());
        // `on` is the default, so only `false` is a decision.
        assert!(Settings::from_toml("[sources]\nclaude = true\n").sources_off.is_empty());
    }

    #[test]
    fn they_are_saved_and_loaded_from_codex_home() {
        let home = crate::testing::scratch("settings");
        assert_eq!(Settings::load(&home), Settings::default());
        let settings = Settings { sources_off: ["gemini".to_string()].into(), ..Settings::default() };
        assert!(settings.save(&home).is_ok());
        assert_eq!(Settings::load(&home), settings);
    }

    #[test]
    fn a_file_that_is_not_toml_is_not_written_over() {
        // A typo makes the file read as the defaults; saving them would lose the user's lists.
        let home = crate::testing::scratch("settings-typo");
        let typo = "disabled = [\"terse-stats\"\n";
        std::fs::write(Settings::path(&home), typo).unwrap();
        let settings = Settings { announced: [("pdf".to_string(), "abc".to_string())].into(), ..Settings::load(&home) };
        assert!(settings.save(&home).is_err());
        assert_eq!(std::fs::read_to_string(Settings::path(&home)).unwrap(), typo);
    }

    /// #6204: a dotfiles folder keeps its link, and the shared file gets the change.
    #[cfg(unix)]
    #[test]
    fn a_linked_file_stays_a_link_and_its_target_is_written() {
        let dir = crate::testing::scratch("settings-linked");
        let (home, shared) = (dir.join("home"), dir.join("shared.toml"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(&shared, "disabled = [\"pdf\"]\n").unwrap();
        std::os::unix::fs::symlink(&shared, Settings::path(&home)).unwrap();
        let mut settings = Settings::load(&home);
        settings.disabled.insert("deploy".to_string());
        settings.save(&home).unwrap();
        assert!(Settings::path(&home).is_symlink(), "the link was replaced");
        assert_eq!(Settings::from_toml(&std::fs::read_to_string(&shared).unwrap()), settings);
    }

    /// #6204: text that is not UTF-8 reads as the defaults; writing them would lose what is there.
    #[test]
    fn a_file_that_cannot_be_read_is_not_written_over() {
        let home = crate::testing::scratch("settings-not-utf8");
        let bytes = b"disabled = [\"pdf\"] # caf\xe9\n";
        std::fs::write(Settings::path(&home), bytes).unwrap();
        let settings = Settings { glossary: Some(true), ..Settings::default() };
        let saved = settings.save(&home);
        assert_eq!(std::fs::read(Settings::path(&home)).unwrap(), bytes, "the file was written over");
        assert!(saved.is_err());
    }

    /// The same through a link: the shared file stays as it is, and the link stays.
    #[cfg(unix)]
    #[test]
    fn a_linked_file_that_cannot_be_read_is_not_written_over() {
        let dir = crate::testing::scratch("settings-linked-not-utf8");
        let (home, shared) = (dir.join("home"), dir.join("shared.toml"));
        std::fs::create_dir_all(&home).unwrap();
        let bytes = b"disabled = [\"pdf\"] # caf\xe9\n";
        std::fs::write(&shared, bytes).unwrap();
        std::os::unix::fs::symlink(&shared, Settings::path(&home)).unwrap();
        let changed = Settings::change(&home, |settings| {
            settings.glossary = Some(true);
            Ok(())
        });
        assert_eq!(std::fs::read(&shared).unwrap(), bytes, "the shared file was written over");
        assert!(changed.is_err());
        assert!(Settings::path(&home).is_symlink());
    }

    /// #6204: a link moved during a change does not carry one file's settings into the other.
    #[cfg(unix)]
    #[test]
    fn a_link_moved_during_a_change_does_not_move_the_write() {
        let dir = crate::testing::scratch("settings-retargeted");
        let (home, first, second) = (dir.join("home"), dir.join("first.toml"), dir.join("second.toml"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(&first, "disabled = [\"pdf\"]\n").unwrap();
        std::fs::write(&second, "disabled = [\"other\"]\n").unwrap();
        let link = Settings::path(&home);
        std::os::unix::fs::symlink(&first, &link).unwrap();
        Settings::change(&home, |settings| {
            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&second, &link).unwrap();
            settings.disabled.insert("deploy".to_string());
            Ok(())
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "disabled = [\"other\"]\n", "the other file was written");
        let written = Settings::from_toml(&std::fs::read_to_string(&first).unwrap());
        assert_eq!(written.disabled, ["deploy".to_string(), "pdf".to_string()].into());
    }

    /// #6204: a change made while another one is under way waits for it, so neither is lost.
    #[test]
    fn two_changes_at_once_are_both_kept() {
        let home = crate::testing::scratch("settings-two-changes");
        std::fs::write(Settings::path(&home), "").unwrap();
        let disable = |name: &str| {
            Settings::change(&home, |settings| {
                settings.disabled.insert(name.to_string());
                Ok(())
            })
        };
        std::thread::scope(|scope| {
            let (done, second_done) = std::sync::mpsc::channel();
            Settings::change(&home, |settings| {
                scope.spawn(move || {
                    disable("second").unwrap();
                    // Nobody listens any more when this had to wait.
                    let _ = done.send(());
                });
                // Without a lock the second change is through by now; with one it is still waiting.
                let _ = second_done.recv_timeout(std::time::Duration::from_secs(2));
                settings.disabled.insert("first".to_string());
                Ok(())
            })
            .unwrap();
        });
        assert_eq!(Settings::load(&home).disabled, ["first".to_string(), "second".to_string()].into(), "one change was lost");
    }
}
