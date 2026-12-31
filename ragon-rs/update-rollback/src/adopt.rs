//! Setting rollback up on a machine, and undoing that (R1, §7 of the spec).
//!
//! Set-up only adds. It copies the installed version into the first generation, makes every start ask
//! the record, and closes the old paths to old updaters. It never writes, moves or restores a file at
//! an old path, so at every point there is one version to start, whole. Closing a path does not stop a
//! writer that already runs; the restart does. So the first generation becomes the installed one only
//! after a restart, and only if the old paths still hold what was copied, and it answers.
//!
//! A writer may have replaced half of the old version before the copy, or after it. So one rule holds:
//! a copy is sealed only if all its programs are of the installed version ([`Host::one_version`]), and a
//! sealed copy is deleted only when no old writer is left ([`Engine::writers_ended`]) and the version at
//! the old paths has started and answered since. A comparison never permits it.

use crate::cli::{self, Io, agreed, say};
use crate::engine::{Engine, NOT_SET_UP, OFF, Outcome};
use crate::files;
use crate::record::{FORMAT, FirstCopy, Generation, Record, State, check_id};
use crate::{Host, Launch, Result};
use std::collections::BTreeMap;

const UNPROVEN: &str = "Update rollback is unproven: its set-up has not been tested on real machines yet (tracker #219). Use it only on a machine that you can reinstall.";

/// The installed version, for [`Engine::adopt`].
pub struct Adopt<'a> {
    pub id: &'a str,
    pub version: &'a str,
    pub launch: Launch,
    pub stores: BTreeMap<String, Vec<String>>,
    pub asked_by: &'a str,
}

/// The set-up command: say what it does and that it is unproven, ask the person at the terminal, and
/// return the exit code. There is no way to answer beforehand.
pub fn set_up<H: Host + ?Sized>(engine: &mut Engine<H>, adopt: &Adopt, io: &mut Io) -> i32 {
    let (line, code) = match ask_and_adopt(engine, adopt, io) {
        // The other outcomes belong to the boot job.
        Ok(_) => (cli::PREPARED.into(), 0),
        Err(why) => (why, 1),
    };
    say(io, &line);
    code
}

fn ask_and_adopt<H: Host + ?Sized>(
    engine: &mut Engine<H>,
    adopt: &Adopt,
    io: &mut Io,
) -> Result<Outcome> {
    // Before the question: nobody should agree to what cannot be done.
    engine.may_adopt()?;
    if !io.terminal {
        return Err(
            "Only a person at a terminal can set update rollback up. Nothing was changed.".into(),
        );
    }
    say(io, UNPROVEN);
    say(
        io,
        &format!(
            "Installed: {}. It is copied to {}. The installed programs are closed to older updaters, every service starts through the update record, and this machine has to restart once.",
            adopt.version,
            engine.layout.generation(adopt.id).display()
        ),
    );
    if !agreed(io, "Set update rollback up on this machine? [y/N] ") {
        return Err("Nothing was changed.".into());
    }
    engine.adopt(adopt)
}

impl<H: Host + ?Sized> Engine<'_, H> {
    /// Set rollback up for the version at the old paths. Ends in [`Outcome::Restart`]; the boot job
    /// finishes it with [`Engine::resume`]. An error leaves the machine as it was, but for a finished copy:
    /// that is kept until the restart.
    pub fn adopt(&mut self, adopt: &Adopt) -> Result<Outcome> {
        check_id(adopt.id)?;
        self.may_adopt()?;
        self.host.take_folders(self.layout)?;
        let _locks = self.locks()?;
        self.may_adopt()?;
        let mut bytes = 0;
        for old in &self.layout.old {
            bytes += files::tree_bytes(&old.path)?;
        }
        self.guard_space(bytes, &[], true)?;
        let boot = self.host.boot()?;

        let mut record = Record {
            format: FORMAT,
            state: State::Adopting,
            installed: Generation {
                id: adopt.id.into(),
                version: adopt.version.into(),
                manifest: String::new(),
            },
            previous: None,
            activated: 0,
            since: None,
            operation: None,
            target: None,
            operation_id: String::new(),
            asked_by: adopt.asked_by.into(),
            was_healthy: true,
            returning: false,
            retries: 0,
            result: String::new(),
            leftovers: Vec::new(),
            boot: Some(boot),
            copy: FirstCopy::Unsealed,
            prepared: false,
            tried: None,
            watchdog: None,
        };
        self.host.prepare_rescue(self.layout)?;
        // Before the first guard: a guard that finds no record starts nothing.
        self.write(&record)?;
        match self.prepare_adoption(&mut record, adopt) {
            Ok(()) => Ok(Outcome::Restart),
            Err(why) => Err(match self.withdraw(record, &why) {
                Ok(Outcome::Kept(why)) => format!("{why}."),
                Ok(_) => format!("{why}. Update rollback was not set up."),
                Err(error) => error,
            }),
        }
    }

    /// Asked before the question, and again under the locks.
    fn may_adopt(&self) -> Result<()> {
        if !self.enabled {
            return Err(OFF.into());
        }
        if Record::read(self.layout)?.is_some() {
            return Err("update rollback is set up already; nothing was changed".into());
        }
        if self.layout.old.is_empty() {
            return Err("no installed version was found; nothing was changed".into());
        }
        self.host.can_set_up()
    }

    fn prepare_adoption(&mut self, record: &mut Record, adopt: &Adopt) -> Result<()> {
        files::preallocate(&self.layout.reserve(), self.layout.reserve_bytes)?;
        // Before the copy: from the moment it is whole, the boot job must be there to start it.
        self.host.guard_starts(true)?;
        self.host.guards()?;
        // A writer that is at work now may have replaced some of the programs already.
        let layout = self.layout;
        let installed = files::build_from_old(
            layout,
            adopt.id,
            adopt.version,
            &adopt.launch,
            &adopt.stores,
            |copy| {
                self.host.one_version(copy, adopt.version)?;
                // Before the seal, so a refusal is undone at once, and a kept copy can be started.
                self.host.open_firewall(None, copy)?;
                let sealed = Record {
                    copy: FirstCopy::Sealed,
                    ..record.clone()
                };
                self.write(&sealed)?;
                *record = sealed;
                Ok(())
            },
        )?;
        record.installed = installed;
        self.write(record)?;
        self.host.fence(self.layout, true)?;
        self.host.fenced(self.layout)?;
        record.boot = Some(self.host.boot()?);
        record.prepared = true;
        self.write(record)
    }

    /// The boot job's part.
    pub(crate) fn finish_adoption(&mut self, mut record: Record) -> Result<Outcome> {
        let checked = if !record.prepared {
            Err("the set-up was interrupted".into())
        } else if !self.enabled {
            Err("the switch was turned off".into())
        } else {
            match self.host.boot() {
                Ok(now) if record.boot.as_ref() == Some(&now) => return Ok(Outcome::Restart),
                Ok(_) => self.check_adoption(&record),
                Err(why) => Err(why),
            }
        };
        if let Err(why) = checked {
            return self.withdraw(record, &why);
        }
        record.state = State::Stable;
        record.boot = None;
        record.prepared = false;
        record.activated = self.host.now().unwrap_or(0);
        record.since = self.moment();
        record.result = "set up".into();
        self.write(&record)?;
        self.clean_up(&mut record);
        Ok(Outcome::Adopted)
    }

    /// No writer from before the restart is left, and none can start: now the comparison counts. If the
    /// version at the old paths answers, so do the same files in the copy.
    fn check_adoption(&mut self, record: &Record) -> Result<()> {
        self.host.fenced(self.layout)?;
        self.host.guards()?;
        files::verify(self.layout, &record.installed)?;
        files::compare_old(self.layout, &record.installed)?;
        // The boot job may be there before the services.
        if !self.host.healthy() {
            self.restart_old()
                .flatten()
                .map_err(|error| format!("the installed version did not start: {error}"))?;
        }
        self.host.open();
        Ok(())
    }

    /// Take the set-up back on a machine that uses it, before Ragon is removed: the start settings return
    /// to the old paths, the fence is lifted, and every kept version is deleted. The programs at the old
    /// paths are still those of the set-up. It does not ask for the switch, which may be off by now.
    pub fn undo(&mut self) -> Result<Outcome> {
        let unfinished = |record: &Record| {
            matches!(record.state, State::Claimed | State::Held | State::Checking)
        };
        // The old version has not answered since the copy, so the copy may be the only whole one.
        let only_copy = |record: &Record| {
            record.copy == FirstCopy::Sealed
                && matches!(
                    record.state,
                    State::Adopting | State::Kept | State::Fallback | State::Leaving
                )
        };
        // Asked first, because a lock would create the folder.
        Record::read(self.layout)?.ok_or(NOT_SET_UP)?;
        let _locks = self.locks()?;
        let record = Record::read(self.layout)?.ok_or(NOT_SET_UP)?;
        if unfinished(&record) {
            return Err("an update or rollback is unfinished; run ragon-rescue --resume first. Nothing was changed.".into());
        }
        if only_copy(&record) {
            return Err(format!(
                "the set-up of update rollback is not finished, and the copy of version {} may be the only one that starts; restart this machine first. Nothing was changed.",
                record.installed.version
            ));
        }
        self.leave(record, "it was undone")
    }

    /// Stop the services and start them from the old paths. The outer error: they did not stop. The inner
    /// one: they do not start or do not answer.
    fn restart_old(&mut self) -> Result<Result<()>> {
        self.host.hold()?;
        self.host.stop()?;
        Ok(self.host.start_old().and_then(|()| {
            if self.host.healthy() {
                Ok(())
            } else {
                Err("it failed its health check".into())
            }
        }))
    }

    /// Whether every program that could write to the old paths is gone: this is a later boot than the
    /// last one in which such a program may have run, and the paths are closed. The record names that boot
    /// before a path is closed, so a closed path alone proves nothing. A boot without a name may be the
    /// same one.
    fn writers_ended(&self, record: &Record) -> bool {
        let later = match (self.host.boot(), &record.boot) {
            (Ok(now), Some(last)) => now != *last,
            _ => false,
        };
        later && self.host.fenced(self.layout).is_ok()
    }

    /// The set-up failed. Undo it at once only if the record says that the copy was never sealed, or that
    /// an undo was allowed to delete it already; otherwise the version at the old paths has to start and
    /// answer first, after a restart.
    pub(crate) fn withdraw(&mut self, mut record: Record, why: &str) -> Result<Outcome> {
        if record.installed.manifest.is_empty()
            && let Ok(found) =
                files::sealed(self.layout, &record.installed.id, &record.installed.version)
        {
            // Finished, but the record did not get its hash any more.
            record.installed = found;
        }
        if record.copy != FirstCopy::Sealed {
            return self.leave(record, why);
        }
        let boot = self.host.boot().ok();
        if boot.is_none() || boot != record.boot {
            return self.try_old(record, why);
        }
        // A writer from before the set-up may still run. So a start proves nothing yet, and files that are
        // the same now may be others in a moment. The record names this boot, so the paths can be closed,
        // if that was cut off or failed; the next boot looks whether they are.
        let record = self.keep(record, why)?;
        let _ = self.host.fence(self.layout, true);
        Ok(Outcome::Kept(format!(
            "{why}. Update rollback was not set up. A copy of version {} is kept until the installed version has started after a restart; restart this machine",
            record.installed.version
        )))
    }

    /// Start the version at the old paths, unless it runs already, and undo the set-up if it answers. If
    /// it does not, start the copy.
    fn try_old(&mut self, mut record: Record, why: &str) -> Result<Outcome> {
        // Asked before the start. Otherwise a writer may be at work, and may go on after the check.
        let ended = self.writers_ended(&record);
        let fallback = record.state == State::Fallback;
        // Until the copy ran for the first time the guards start the old paths, so what runs now was
        // started from there since the restart. Later it could be the copy that answers.
        let runs = record.tried.is_none() && self.host.healthy();
        record = self.keep(record, why)?;
        if !runs {
            let started = match self.restart_old() {
                Ok(started) => started,
                Err(error) => {
                    // Something works with them, so nothing is tried now.
                    self.host.open();
                    if fallback {
                        record.state = State::Fallback;
                        self.write(&record)?;
                    }
                    return Ok(self.kept(format!(
                        "{why}; then the services did not stop: {error}. A copy of version {} is kept",
                        record.installed.version
                    )));
                }
            };
            if let Err(error) = started {
                record.result = format!("{why}; then the installed version did not start: {error}");
                // Without a digest every later state of the files counts as another one.
                record.tried = Some(files::digest_old(self.layout).unwrap_or_default());
                return self.fall_back(record);
            }
        }
        self.host.open();
        if ended {
            return self.leave(record, why);
        }
        // First the boot, then the fence: whoever finds the paths closed must also find that a writer
        // from before may still run.
        let closing = match self.host.boot() {
            Ok(boot) => {
                record.boot = Some(boot);
                self.write(&record)?;
                self.host
                    .fence(self.layout, true)
                    .and_then(|()| self.host.fenced(self.layout))
            }
            Err(error) => Err(error),
        };
        let version = &record.installed.version;
        Ok(match closing {
            Ok(()) => Outcome::Kept(format!(
                "{why}. The installed version runs. A copy of version {version} is kept until it has started once more; restart this machine"
            )),
            Err(error) => self.kept(format!(
                "{why}. The installed version runs, but its files cannot be closed ({error}), so a copy of version {version} is kept"
            )),
        })
    }

    /// The old paths do not start, so the first generation does, and stays.
    fn fall_back(&mut self, mut record: Record) -> Result<Outcome> {
        let version = record.installed.version.clone();
        let why = record.result.clone();
        let manifest = match self.check(&record.installed, None) {
            Ok(manifest) => manifest,
            Err(error) => {
                self.write(&record)?;
                return Ok(self.kept(format!(
                    "{why}; then the copy of version {version} could not be started: {error}. Nothing was deleted"
                )));
            }
        };
        record.state = State::Fallback;
        // Without a name for this boot the last known one stays: only a later one counts.
        record.boot = self.host.boot().ok().or(record.boot);
        // From here on every guarded start is one of the copy.
        self.write(&record)?;
        let guarded = self
            .host
            .guards()
            .or_else(|_| self.host.guard_starts(true))
            .err()
            .map_or(String::new(), |error| {
                format!(", but it does not start on its own: {error}")
            });
        let installed = record.installed.clone();
        let started = self
            .host
            .stop()
            .and_then(|()| self.run(&installed, &manifest));
        self.host.open();
        Ok(self.kept(match started {
            Ok(()) => format!("{why}. The kept copy of version {version} runs instead{guarded}"),
            Err(error) => format!(
                "{why}; then the kept copy did not start either: {error}. Nothing was deleted"
            ),
        }))
    }

    /// The next start after [`Self::fall_back`]. The old paths get another try after a restart, and only
    /// if their files are others now or those of the copy: a mixture that failed is not started again.
    pub(crate) fn fall_back_again(&mut self, mut record: Record) -> Result<Outcome> {
        let boot = self.host.boot().ok();
        let later = boot.is_some() && boot != record.boot;
        let other = files::digest_old(self.layout).is_ok_and(|now| Some(now) != record.tried)
            || files::compare_old(self.layout, &record.installed).is_ok();
        if later && other {
            let why = record.result.clone();
            return self.try_old(record, &why);
        }
        if later {
            // Whoever changes the files from now on may still be at work until the next restart.
            record.boot = boot;
            self.write(&record)?;
        }
        if !self.host.healthy() {
            return self.fall_back(record);
        }
        self.host.open();
        Ok(self.kept(format!(
            "{}. The kept copy of version {} runs instead",
            record.result, record.installed.version
        )))
    }

    /// Mark the first generation as kept and not in use.
    fn keep(&mut self, mut record: Record, why: &str) -> Result<Record> {
        record.state = State::Kept;
        record.result = why.into();
        self.write(&record)?;
        Ok(record)
    }

    fn kept(&mut self, message: String) -> Outcome {
        self.host.alert(&message);
        Outcome::Kept(message)
    }

    /// Undo the set-up; for a copy that was never sealed, after [`Self::writers_ended`] and an answer of
    /// the old version, or because a person removes Ragon. Every step can be repeated. The kept versions go
    /// first, while no writer can reach the old paths, and the record last, so an interrupted undo is
    /// finished by the next [`Engine::resume`].
    fn leave(&mut self, mut record: Record, why: &str) -> Result<Outcome> {
        record.state = State::Leaving;
        // On the disk before the first file goes: see `withdraw`.
        record.copy = FirstCopy::Removing;
        record.result = why.into();
        let undone = self.write(&record).and_then(|()| {
            let kept = [Some(&record.installed), record.previous.as_ref()];
            let kept = kept.into_iter().flatten().map(|version| &version.id);
            let gone: Vec<_> = kept
                .chain(&record.leftovers)
                .map(|id| self.layout.generation(id))
                .collect();
            self.host.close_firewall(&gone, None)?;
            gone.iter()
                .try_for_each(|folder| files::remove_tree(folder))?;
            // What a cut-off update left there is no version and is not in the record.
            files::remove_tree(&self.layout.generations.join(crate::engine::STAGE))?;
            self.host.guard_starts(false)?;
            self.host.fence(self.layout, false)?;
            #[cfg(unix)]
            crate::version_file::give_back(self.layout)?;
            files::remove_tree(&self.layout.state.join("saved"))?;
            files::forget(&self.layout.reserve())?;
            files::forget(&self.layout.open_report())?;
            files::forget(&self.layout.answer())?;
            files::forget(&self.layout.record())?;
            files::forget(&self.layout.record_more())
        });
        if let Err(error) = undone {
            let message = format!(
                "{why}; then the set-up of update rollback could not be undone: {error}. The installed version keeps running; ragon-rescue --resume tries again"
            );
            self.host.alert(&message);
            return Err(message);
        }
        if let Err(error) = self.host.left() {
            self.host.alert(&format!(
                "the set-up of update rollback is undone, but not for every container: {error}. The next start of Docker tries again"
            ));
        }
        Ok(Outcome::Returned(why.into()))
    }
}
