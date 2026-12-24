//! Setting rollback up on a machine, and undoing that (R1, §7 of the spec).
//!
//! Set-up only adds. It copies the installed version into the first generation, makes every start ask
//! the record, and closes the old paths to old updaters. It never writes, moves or restores a file at
//! an old path, so at every point there is one version to start, whole. Closing a path does not stop a
//! writer that already runs; the restart does. So the first generation becomes the installed one only
//! after a restart, and only if the old paths still hold what was copied.

use crate::cli::{self, Io, agreed, say};
use crate::engine::{Engine, NOT_SET_UP, OFF, Outcome};
use crate::files;
use crate::record::{FORMAT, Generation, Record, State, check_id};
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
    /// finishes it with [`Engine::resume`]. An error leaves the machine as it was.
    pub fn adopt(&mut self, adopt: &Adopt) -> Result<Outcome> {
        check_id(adopt.id)?;
        self.may_adopt()?;
        files::create_folders([&self.layout.state, &self.layout.generations])?;
        let _locks = self.locks()?;
        self.may_adopt()?;
        let mut bytes = 0;
        for old in &self.layout.old {
            bytes += files::tree_bytes(&old.path)?;
        }
        self.guard_space(bytes, &[], true)?;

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
            operation: None,
            target: None,
            operation_id: String::new(),
            asked_by: adopt.asked_by.into(),
            was_healthy: true,
            returning: false,
            retries: 0,
            result: String::new(),
            leftovers: Vec::new(),
            boot: None,
            watchdog: None,
        };
        self.host.prepare_rescue(self.layout)?;
        // Before the first guard: a guard that finds no record starts nothing.
        self.write(&record)?;
        match self.prepare_adoption(&mut record, adopt) {
            Ok(()) => Ok(Outcome::Restart),
            Err(why) => Err(match self.leave(record, &why) {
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
        record.installed = files::build_from_old(
            self.layout,
            adopt.id,
            adopt.version,
            &adopt.launch,
            &adopt.stores,
        )?;
        self.write(record)?;
        self.host
            .open_firewall(None, &self.layout.generation(adopt.id))?;
        self.host.guard_starts(true)?;
        self.host.guards()?;
        self.host.fence(self.layout, true)?;
        self.host.fenced(self.layout)?;
        record.boot = Some(self.host.boot()?);
        self.write(record)
    }

    /// The boot job's part.
    pub(crate) fn finish_adoption(&mut self, mut record: Record) -> Result<Outcome> {
        let checked = match &record.boot {
            None => Err("the set-up was interrupted".into()),
            Some(_) if !self.enabled => Err("the switch was turned off".into()),
            Some(boot) => match self.host.boot() {
                Ok(now) if now == *boot => return Ok(Outcome::Restart),
                Ok(_) => self.check_adoption(&record),
                Err(why) => Err(why),
            },
        };
        if let Err(why) = checked {
            return self.leave(record, &why);
        }
        record.state = State::Stable;
        record.boot = None;
        record.activated = self.host.now().unwrap_or(0);
        record.result = "set up".into();
        self.write(&record)?;
        self.clean_up(&mut record);
        Ok(Outcome::Adopted)
    }

    /// No writer from before the restart is left, and none can start: now the comparison counts.
    fn check_adoption(&self, record: &Record) -> Result<()> {
        self.host.fenced(self.layout)?;
        self.host.guards()?;
        files::verify(self.layout, &record.installed)?;
        files::compare_old(self.layout, &record.installed)
    }

    /// Take the set-up back on a machine that uses it, before Ragon is removed: the start settings return
    /// to the old paths, the fence is lifted, and every kept version is deleted. The programs at the old
    /// paths are still those of the set-up. It does not ask for the switch, which may be off by now.
    pub fn undo(&mut self) -> Result<Outcome> {
        let unfinished = |record: &Record| {
            matches!(record.state, State::Claimed | State::Held | State::Checking)
        };
        // Asked first, because a lock would create the folder.
        Record::read(self.layout)?.ok_or(NOT_SET_UP)?;
        let _locks = self.locks()?;
        let record = Record::read(self.layout)?.ok_or(NOT_SET_UP)?;
        if unfinished(&record) {
            return Err("an update or rollback is unfinished; run ragon-rescue --resume first. Nothing was changed.".into());
        }
        self.leave(record, "it was undone")
    }

    /// Undo the set-up. Every step can be repeated, and the record goes last, so an interrupted undo
    /// is finished by the next [`Engine::resume`].
    pub(crate) fn leave(&mut self, mut record: Record, why: &str) -> Result<Outcome> {
        record.state = State::Leaving;
        record.result = why.into();
        let undone = self.write(&record).and_then(|()| {
            self.host.guard_starts(false)?;
            self.host.fence(self.layout, false)?;
            let kept = [Some(&record.installed), record.previous.as_ref()];
            let kept = kept.into_iter().flatten().map(|version| &version.id);
            let gone: Vec<_> = kept
                .chain(&record.leftovers)
                .map(|id| self.layout.generation(id))
                .collect();
            self.host.close_firewall(&gone, None)?;
            gone.iter()
                .try_for_each(|folder| files::remove_tree(folder))?;
            files::remove_tree(&self.layout.state.join("saved"))?;
            files::forget(&self.layout.reserve())?;
            files::forget(&self.layout.open_report())?;
            files::forget(&self.layout.answer())?;
            files::forget(&self.layout.record())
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
