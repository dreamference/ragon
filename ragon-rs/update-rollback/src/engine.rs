use crate::cli::{by_job, told};
use crate::files::{self, Change, Launch, Manifest};
use crate::record::{Attempt, Generation, Moment, Operation, Record, State, check_id};
use crate::{Host, Layout, Result, ours};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const OFF: &str = "Update rollback is off ([features] update_rollback), so no previous version is kept. Nothing was changed.";
pub const NOT_SET_UP: &str = "Update rollback is not set up on this machine, and this version cannot set it up yet. Nothing was changed.";

/// How an operation ended, in [`Record::result`].
const DONE: &str = "done";
const UNHEALTHY: &str = "unhealthy";
const RETURNED: &str = "returned: ";
const NOT_STARTED: &str = "not started: ";

/// The watchdog may go back until this many seconds after an update, and in the last one still.
pub const WATCHDOG_WINDOW_S: u64 = 1800;

/// No generation has this name: see `check_id`.
pub(crate) const STAGE: &str = ".update";

/// Runs updates and rollbacks of one installation.
pub struct Engine<'a, H: Host + ?Sized> {
    pub layout: &'a Layout,
    pub host: &'a mut H,
    /// `[features] update_rollback`.
    pub enabled: bool,
}

/// A new version, unpacked in `source`.
pub struct Update<'a> {
    pub id: &'a str,
    pub version: &'a str,
    pub source: &'a Path,
    pub launch: Launch,
    pub stores: BTreeMap<String, Vec<String>>,
    /// Files outside the generations that the new version changes.
    pub changes: Vec<Change>,
    pub asked_by: &'a str,
}

/// A copy of the installed version that an updater may change, and the locks that keep every other
/// update and rollback out until it is dropped.
pub struct Stage {
    /// Holds the parts by their names in [`Layout::old`]. Below the generations, so that a program in
    /// it is known to belong to this installation.
    pub folder: PathBuf,
    installed: Record,
    _locks: [files::Lock; 2],
}

impl Stage {
    pub fn installed(&self) -> &Generation {
        &self.installed.installed
    }
}

/// What a rollback would do.
#[derive(Clone, Debug)]
pub struct Plan {
    pub installed: Generation,
    pub previous: Generation,
    pub services: Vec<String>,
    pub model_loads: bool,
    pub needs_administrator: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Rollback is prepared; the restart of the machine is missing.
    Restart,
    /// Rollback is set up.
    Adopted,
    /// Rollback is not set up, and the copy of the installed version is kept, for this reason.
    Kept(String),
    /// Nothing was unfinished.
    Nothing,
    /// The target is installed.
    Done,
    /// The version that was installed before is installed again, for this reason.
    Returned(String),
    /// The target is installed although it failed its check: the version before it was no better.
    Unhealthy(String),
}

impl<H: Host + ?Sized> Engine<'_, H> {
    /// For an updater that replaces single programs: everything that can refuse does so here, before a
    /// download. Then the updater works in [`Stage::folder`], and [`Engine::install`] takes the result.
    pub fn stage_update(&mut self) -> Result<Stage> {
        let locks = self.lock()?;
        let mut installed = self.stable()?;
        self.clean_up(&mut installed);
        files::verify(self.layout, &installed.installed)?;
        let folder = self.layout.generations.join(STAGE);
        files::remove_tree(&folder)?;
        // The new version is not known yet, so it counts as large as this one: once for the stage,
        // where a release may replace every program, and once for the generation.
        let bytes = files::tree_bytes(&self.layout.generation(&installed.installed.id))?;
        self.guard_space(2 * bytes, &[], true)?;
        self.host.guards()?;
        self.host.busy()?;
        if let Err(why) = files::stage(self.layout, &installed.installed, &folder) {
            let _ = files::remove_tree(&folder);
            return Err(format!("{why}; nothing was changed"));
        }
        Ok(Stage {
            folder,
            installed,
            _locks: locks,
        })
    }

    /// Install what an updater made of `stage`. The launch record and the models stay those of the
    /// installed version, because such an updater changes programs only. `stores` is what the new version
    /// says that it reads.
    pub fn install(
        &mut self,
        stage: Stage,
        version: &str,
        stores: BTreeMap<String, Vec<String>>,
        asked_by: &str,
    ) -> Result<Outcome> {
        let manifest = files::manifest(self.layout, stage.installed())?;
        // The same version again, to add a program that was missing.
        let mut id = version.to_owned();
        let mut copy = 1;
        while self.layout.generation(&id).exists() {
            copy += 1;
            id = format!("{version}-{copy}");
        }
        let update = Update {
            id: &id,
            version,
            source: &stage.folder,
            launch: manifest.launch,
            stores,
            changes: Vec::new(),
            asked_by,
        };
        let result = self.update_locked(stage.installed.clone(), &update);
        self.discard(stage);
        result
    }

    /// Drop a stage; the installed version stays.
    pub fn discard(&mut self, stage: Stage) {
        // What is left behind is removed by the next `stage_update`.
        let _ = files::remove_tree(&stage.folder);
    }

    /// Install a new version. Without a record the caller runs today's update instead.
    pub fn update(&mut self, update: &Update) -> Result<Outcome> {
        let _locks = self.lock()?;
        let mut record = self.stable()?;
        self.clean_up(&mut record);
        self.update_locked(record, update)
    }

    fn update_locked(&mut self, mut record: Record, update: &Update) -> Result<Outcome> {
        check_id(update.id)?;
        if self.layout.generation(update.id).exists() {
            return Err(format!(
                "the generation {} exists already; nothing was changed",
                update.id
            ));
        }
        files::manifest(self.layout, &record.installed)?;
        self.saved_is_ours()?;
        let paths: Vec<PathBuf> = update
            .changes
            .iter()
            .map(|change| change.path.clone())
            .collect();
        self.guard_space(files::tree_bytes(update.source)?, &paths, true)?;
        self.host.guards()?;

        let target = Generation {
            id: update.id.into(),
            version: update.version.into(),
            manifest: String::new(),
        };
        self.claim(&mut record, Operation::Update, target, update.asked_by)?;
        match self.prepare_update(&record, update, &paths) {
            Ok(target) => record.target = Some(target),
            Err(why) => return Err(self.abandon(record, &why)),
        }
        self.transact(record, Some(&update.changes))
    }

    fn prepare_update(
        &mut self,
        record: &Record,
        update: &Update,
        paths: &[PathBuf],
    ) -> Result<Generation> {
        files::preallocate(&self.layout.reserve(), self.layout.reserve_bytes)?;
        files::save(&self.saved(&record.installed.id)?, paths)?;
        self.host.keep_containers(self.layout, &record.installed)?;
        let target = files::build(
            self.layout,
            update.id,
            update.version,
            update.source,
            &update.launch,
            &update.stores,
        )?;
        self.check(&target, Some(&record.installed))?;
        self.host.open_firewall(
            Some(&self.layout.generation(&record.installed.id)),
            &self.layout.generation(update.id),
        )?;
        Ok(target)
    }

    /// For the watchdog: which update is installed, and whether a rollback may be asked for. For a person
    /// also what the last boot found open. Reads the record and that report only.
    pub(crate) fn status(&self) -> serde_json::Value {
        let record = match Record::read(self.layout) {
            Ok(None) => return serde_json::json!({ "state": "none" }),
            Ok(Some(record)) => record,
            Err(_) => return serde_json::json!({ "state": State::Repair }),
        };
        serde_json::json!({
            "state": record.state,
            "update": record.installed.number(),
            "activated": record.activated,
            // Whole seconds, rounded up; absent if not known.
            "age": self.age_ms(&record).map(|age| age.div_ceil(1000)),
            "untried": self.enabled && record.previous.is_some() && record.watchdog.is_none(),
            "open": crate::open_paths(self.layout, |path| self.host.trusted(path)),
        })
    }

    /// For the button in Admin: whether a rollback is offered, between which two versions, and what stops.
    /// Reads the record and the services only. [`Engine::plan`] checks the files of the previous version
    /// too, which takes too long for a page.
    pub(crate) fn offer(&self) -> serde_json::Value {
        let record = match Record::read(self.layout) {
            Ok(None) => return serde_json::json!({ "state": "none", "enabled": self.enabled }),
            Ok(Some(record)) => record,
            Err(_) => {
                return serde_json::json!({ "state": State::Repair, "enabled": self.enabled });
            }
        };
        let names = |version: &Generation| serde_json::json!({ "id": version.id, "version": version.version });
        let mut offer = serde_json::json!({
            "state": record.state,
            "enabled": self.enabled,
            "installed": names(&record.installed),
            "previous": record.previous.as_ref().map(names),
        });
        if self.enabled
            && record.state == State::Stable
            && let Some(previous) = &record.previous
        {
            offer["stops"] = self.host.services().into();
            // Where it cannot be told, it may.
            offer["model_loads"] = files::manifest(self.layout, previous)
                .map_or(true, |manifest| self.host.model_loads(&manifest.launch))
                .into();
            offer["needs_administrator"] = self.host.needs_administrator().into();
        }
        offer
    }

    /// How the rollback of an Admin job ended, for the page that waits for it. The answer kept by
    /// [`Engine::keep_answer`] counts first; the record tells the end of one that was cut off, because
    /// the next boot finishes it without knowing the job.
    pub(crate) fn answer(&self, job: &str) -> serde_json::Value {
        let path = self.layout.answer();
        let kept = self
            .host
            .trusted(&path)
            .ok()
            .and_then(|()| std::fs::read(&path).ok())
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .filter(|kept| kept["job"] == job);
        if let Some(kept) = kept {
            return serde_json::json!({
                "ended": true,
                "done": kept["done"],
                "changed": kept["changed"],
                "line": kept["line"],
            });
        }
        let ended = Record::read(self.layout)
            .ok()
            .flatten()
            .filter(|record| record.asked_by == by_job(job))
            .and_then(ended);
        let Some(result) = ended else {
            return serde_json::json!({ "ended": false });
        };
        let changed = self.changed(job, &result);
        let (line, code) = told(result);
        serde_json::json!({ "ended": true, "done": code == 0, "changed": changed, "line": line })
    }

    /// Whether the rollback of this job installed the other version, healthy or not. `None` when it is not
    /// known: the job's own rollback stopped halfway, or the record cannot be read.
    fn changed(&self, job: &str, result: &Result<Outcome>) -> Option<bool> {
        if let Ok(outcome) = result {
            return Some(matches!(outcome, Outcome::Done | Outcome::Unhealthy(_)));
        }
        let record = Record::read(self.layout).ok()?;
        let halfway =
            record.is_some_and(|it| it.asked_by == by_job(job) && it.state != State::Stable);
        (!halfway).then_some(false)
    }

    /// Kept until the next Admin job asks: a refusal leaves no trace in the record.
    pub(crate) fn keep_answer(&mut self, job: &str, result: &Result<Outcome>) -> Result<()> {
        let changed = self.changed(job, result);
        let (line, code) = told(result.clone());
        let kept =
            serde_json::json!({ "job": job, "done": code == 0, "changed": changed, "line": line });
        let path = self.layout.answer();
        files::with_room(&self.layout.reserve(), || {
            files::atomic_write(&path, kept.to_string().as_bytes())
        })
        .map_err(|error| files::at(&path, error))
    }

    /// What a rollback would do, or why none is possible. Changes nothing.
    pub fn plan(&self) -> Result<Plan> {
        if !self.enabled {
            return Err(OFF.into());
        }
        let record = self.stable()?;
        let Some(previous) = record.previous else {
            return Err(format!(
                "There is no previous version to go back to: version {} is the only one kept. Nothing was changed.",
                record.installed.version
            ));
        };
        let manifest = self.check(&previous, None)?;
        files::manifest(self.layout, &record.installed)?;
        self.guard_space(0, &self.saved_paths(&previous.id)?, false)?;
        self.host.guards()?;
        self.host.busy()?;
        Ok(Plan {
            installed: record.installed,
            previous,
            services: self.host.services(),
            model_loads: self.host.model_loads(&manifest.launch),
            needs_administrator: self.host.needs_administrator(),
        })
    }

    /// Go back one version, if both versions are still those of the confirmed `plan`.
    pub fn rollback(&mut self, plan: &Plan, asked_by: &str) -> Result<Outcome> {
        let _locks = self.lock()?;
        let now = self.plan()?;
        if (&now.installed, &now.previous) != (&plan.installed, &plan.previous) {
            return Err(
                "the installed version changed since the question; nothing was changed".into(),
            );
        }
        let record = self.stable()?;
        self.start_rollback(record, now, asked_by)
    }

    /// Go back one version for the watchdog (§5, W6 of its spec). `update` is the
    /// [`Generation::number`] of the installed version that never started. Every way in which this ends
    /// without the previous version also alerts.
    pub fn rollback_for_watchdog(&mut self, update: u64) -> Result<Outcome> {
        let result = self.try_for_watchdog(update);
        self.alert_unless_done(&result);
        result
    }

    fn try_for_watchdog(&mut self, update: u64) -> Result<Outcome> {
        let _locks = self.lock()?;
        let plan = self.plan()?;
        let mut record = self.stable()?;
        let refuse = |why: &str| Err(format!("{why}. Nothing was changed."));
        if record.installed.number() != Some(update) {
            return refuse("The installed version is not the one that failed");
        }
        if record.watchdog.is_some() {
            return refuse("The one automatic rollback of this update was tried already");
        }
        // The installed version starts again if the rollback fails.
        let installed = files::manifest(self.layout, &record.installed)?;
        if plan.model_loads || self.host.model_loads(&installed.launch) {
            return refuse("An automatic rollback would load the model");
        }
        if self.host.healthy() {
            return refuse("The installed version is healthy");
        }
        let at = match self.in_window(&record, None) {
            Ok(at) => at,
            Err(why) => return refuse(&why),
        };
        record.watchdog = Some(Attempt { at, running: true });
        self.start_rollback(record, plan, "watchdog")
    }

    pub(crate) fn moment(&self) -> Option<Moment> {
        Some(Moment {
            boot: self.host.boot().ok()?,
            ms: self.host.elapsed_ms()?,
        })
    }

    /// The milliseconds since the installed version was committed, if they are known.
    fn age_ms(&self, record: &Record) -> Option<u64> {
        record.since.as_ref()?.until(&self.moment()?)
    }

    /// The present [`Host::elapsed_ms`], if the time since the update is known and inside the watchdog's
    /// window. `last` is the reading before this one.
    fn in_window(&self, record: &Record, last: Option<u64>) -> Result<u64> {
        let since = record.since.as_ref();
        let now = since
            .zip(self.age_ms(record))
            .map(|(since, age)| (age, since.ms + age))
            .filter(|(_, now)| last.is_none_or(|last| *now >= last));
        match now {
            None => Err("The time since the update is not known".into()),
            Some((age, _)) if age > WATCHDOG_WINDOW_S * 1000 => {
                Err("The time for an automatic rollback is over".into())
            }
            Some((_, now)) => Ok(now),
        }
    }

    fn alert_unless_done(&mut self, result: &Result<Outcome>) {
        match result {
            Ok(Outcome::Returned(why)) | Err(why) => self.host.alert(&format!(
                "no automatic return to the previous version: {why}"
            )),
            Ok(_) => {}
        }
    }

    fn start_rollback(&mut self, mut record: Record, now: Plan, asked_by: &str) -> Result<Outcome> {
        self.clean_up(&mut record);
        record.was_healthy = self.host.healthy();
        self.claim(
            &mut record,
            Operation::Rollback,
            now.previous.clone(),
            asked_by,
        )?;
        let prepared = files::preallocate(&self.layout.reserve(), self.layout.reserve_bytes)
            .and_then(|()| self.saved_paths(&now.previous.id))
            .and_then(|paths| files::save(&self.layout.saved(&now.installed.id), &paths))
            .and_then(|()| self.host.keep_containers(self.layout, &now.installed));
        if let Err(why) = prepared {
            return Err(self.abandon(record, &why));
        }
        self.transact(record, None)
    }

    /// Finish or reverse what was interrupted.
    pub fn resume(&mut self) -> Result<Outcome> {
        let _locks = self.lock()?;
        let record = match Record::read(self.layout) {
            Ok(record) => record.ok_or(NOT_SET_UP)?,
            Err(why) => {
                self.host.alert(&why);
                return Err(why);
            }
        };
        let for_watchdog = record.watchdog.is_some_and(|attempt| attempt.running);
        let result = self.resume_from(record);
        if for_watchdog {
            self.alert_unless_done(&result);
        }
        result
    }

    /// Whether every old path is still closed. What is open is written down too: this runs at a boot, and
    /// nobody reads its output.
    fn report_open_paths(&self) -> Result<()> {
        let report = self.layout.open_report();
        let Err(why) = self.host.fenced(self.layout) else {
            return files::forget(&report);
        };
        match files::atomic_write(&report, why.as_bytes()) {
            Ok(()) => Err(why),
            Err(error) => Err(format!("{why}; {}", files::at(&report, error))),
        }
    }

    fn resume_from(&mut self, mut record: Record) -> Result<Outcome> {
        let interrupted = "it was interrupted";
        match record.state {
            State::Stable => {
                self.host.open();
                self.clean_up(&mut record);
                // The change before this start may have been cut off right after its record.
                self.name_version(&record);
                // Last: no service depends on the old paths any more, so an open one is only reported.
                self.report_open_paths()?;
                Ok(Outcome::Nothing)
            }
            State::Adopting => self.finish_adoption(record),
            State::Leaving | State::Kept => {
                let why = record.result.clone();
                self.withdraw(record, &why)
            }
            State::Fallback => self.fall_back_again(record),
            State::Repair => Err(format!("the installation needs repair: {}", record.result)),
            State::Claimed => {
                let why = self.abandon(record, interrupted);
                // Unless the record says so, the claim is still there.
                self.stable()
                    .map(|_| Outcome::Returned(interrupted.into()))
                    .map_err(|_| why)
            }
            State::Held | State::Checking => {
                if record.returning || record.operation == Some(Operation::Update) {
                    return self.go_back(record, interrupted);
                }
                if unconfirmed(&record) {
                    return self.go_back(
                        record,
                        "it was interrupted before it was known to be in time",
                    );
                }
                let target = target(&record);
                let checked = self.check(&target, None);
                if let Err(why) = checked.and_then(|_| self.can_return_to(&target)) {
                    return self.go_back(record, &why);
                }
                if record.retries == 0 {
                    record.retries = 1;
                    return self.transact(record, None);
                }
                let why = "it was interrupted twice";
                if record.was_healthy {
                    return self.go_back(record, why);
                }
                self.stay(record, why)
            }
        }
    }

    /// The transaction from HELD on (§7). `changes` belong to an update; a rollback restores the
    /// copies saved for its target.
    fn transact(&mut self, mut record: Record, changes: Option<&[Change]>) -> Result<Outcome> {
        let target = target(&record);
        record.state = State::Held;
        self.write(&record)?;
        if let Some(attempt) = record.watchdog.filter(|_| unconfirmed(&record)) {
            // A time inside the record is older than the record. Only a clock read after the write
            // shows that the record was on the disk in time, and nothing has been stopped yet.
            if let Err(why) = self.in_window(&record, Some(attempt.at)) {
                return Err(self.abandon(record, &why));
            }
        }
        if let Err(why) = self.host.hold() {
            // The run before this one may have stopped the services and replaced files outside the
            // versions. Not opened first: that forgets which services were stopped.
            if record.retries > 0 {
                return self.go_back(record, &why);
            }
            self.host.open();
            return Err(self.abandon(record, &why));
        }
        // The stores are compared again now that nothing writes to them.
        let from = changes.map(|_| record.installed.clone());
        let stopped = self.host.stop();
        let stopped = stopped.and_then(|()| self.check_stores(&target, from.as_ref()));
        let manifest = match stopped {
            Ok(manifest) => manifest,
            Err(why) => return self.go_back(record, &why),
        };
        let reserve = self.layout.reserve();
        let moved = match changes {
            Some(changes) => changes
                .iter()
                .try_for_each(|change| files::with_room(&reserve, || files::apply(change)))
                .map_err(|error| error.to_string()),
            None => self.restore(&target.id),
        };
        if let Err(error) = moved {
            let why = format!("a file outside the versions could not be written: {error}");
            // An update still has every old copy to return to; a rollback has failed its restore (§3).
            return if changes.is_some() {
                self.go_back(record, &why)
            } else {
                self.repair(record, &why)
            };
        }
        // Before the new version runs: its own program finishes what it leaves unfinished.
        if changes.is_some() {
            let folder = self.layout.generation(&target.id);
            if let Err(why) = self.host.replace_rescue(&folder) {
                let why = format!("ragon-rescue could not be replaced: {why}");
                return self.go_back(record, &why);
            }
        }
        record.state = State::Checking;
        self.write(&record)?;
        match self.try_start(&target, &manifest) {
            Ok(()) => self.commit(record, None),
            Err(Failed::Started(why))
                if record.operation == Some(Operation::Rollback) && !record.was_healthy =>
            {
                self.commit(record, Some(why))
            }
            Err(Failed::Started(why) | Failed::HandOver(why)) => self.go_back(record, &why),
        }
    }

    /// Write down that the containers of `generation` run from now on, and start it.
    fn try_start(
        &mut self,
        generation: &Generation,
        manifest: &Manifest,
    ) -> std::result::Result<(), Failed> {
        self.host
            .hand_over(self.layout, generation)
            .map_err(|why| {
                Failed::HandOver(format!(
                    "the containers of version {} could not be written down: {why}",
                    generation.version
                ))
            })?;
        self.run(generation, manifest).map_err(Failed::Started)
    }

    /// Start `generation`. No version is left, so the containers stay as they are.
    pub(crate) fn run(&mut self, generation: &Generation, manifest: &Manifest) -> Result<()> {
        self.host
            .start(&self.layout.generation(&generation.id), &manifest.launch)?;
        if self.host.healthy() {
            Ok(())
        } else {
            Err(format!(
                "version {} failed its health check",
                generation.version
            ))
        }
    }

    fn commit(&mut self, mut record: Record, unhealthy: Option<String>) -> Result<Outcome> {
        let new = target(&record);
        let old = std::mem::replace(&mut record.installed, new);
        let before = record.previous.take();
        if record.operation == Some(Operation::Update) {
            record
                .leftovers
                .extend(before.map(|generation| generation.id));
            if self.enabled {
                record.previous = Some(old);
            } else {
                record.leftovers.push(old.id);
            }
        } else {
            record.leftovers.push(old.id);
        }
        record.activated = self.host.now().unwrap_or(0);
        // Before the write, so the age counted from here is never too small.
        record.since = self.moment();
        record.watchdog = None;
        record.result = if unhealthy.is_some() { UNHEALTHY } else { DONE }.into();
        settle(&mut record);
        self.write(&record)?;
        self.name_version(&record);
        self.host.open();
        if let Some(why) = &unhealthy {
            self.host.alert(&format!(
                "version {} stays installed, but {why}",
                record.installed.version
            ));
        }
        self.clean_up(&mut record);
        Ok(unhealthy.map_or(Outcome::Done, Outcome::Unhealthy))
    }

    /// The `VERSION` file beside the client names the installed version. Only install.sh writes one.
    fn name_version(&self, record: &Record) {
        #[cfg(unix)]
        crate::version_file::name(self.layout, &record.installed.version);
        #[cfg(not(unix))]
        let _ = record;
    }

    /// Start the version that was installed before, with its files outside the generations.
    fn go_back(&mut self, mut record: Record, why: &str) -> Result<Outcome> {
        let manifest = match self.can_return_to(&record.installed) {
            Ok(manifest) => manifest,
            Err(error) => return self.repair(record, &format!("{why}; then {error}")),
        };
        record.returning = true;
        record.state = State::Held;
        self.write(&record)?;
        self.stop_for_recovery(why)?;
        if let Err(error) = self.restore(&record.installed.id) {
            return self.repair(
                record,
                &format!("{why}; then a saved file could not be restored: {error}"),
            );
        }
        let started = match self.try_start(&record.installed.clone(), &manifest) {
            Ok(()) => Ok(()),
            Err(Failed::Started(error)) => Err(error),
            // The end of the operation removes the only other copy of the list. So this one has no end yet:
            // the record stays as it is, with both versions, and the next start of the machine is here again.
            Err(Failed::HandOver(error)) => {
                let why = format!(
                    "{why}; then {error}. Nothing was started. Both versions are kept, and this is tried again at the next start of this machine or with ragon-rescue --resume"
                );
                self.host.alert(&why);
                return Err(why);
            }
        };
        if record.operation == Some(Operation::Update) {
            record.leftovers.push(target(&record).id);
        }
        record.result = format!("{RETURNED}{why}");
        settle(&mut record);
        self.write(&record)?;
        self.host.open();
        if let Err(error) = started {
            self.host
                .alert(&format!("went back because {why}, but {error}"));
        }
        self.clean_up(&mut record);
        Ok(Outcome::Returned(why.into()))
    }

    /// An interrupted rollback from a version that was already broken ends on its target.
    fn stay(&mut self, mut record: Record, why: &str) -> Result<Outcome> {
        let target = target(&record);
        let manifest = match self.can_return_to(&target) {
            Ok(manifest) => manifest,
            Err(error) => return self.repair(record, &format!("{why}; then {error}")),
        };
        record.state = State::Held;
        self.write(&record)?;
        self.stop_for_recovery(why)?;
        if let Err(error) = self.restore(&target.id) {
            return self.repair(
                record,
                &format!("{why}; then a saved file could not be restored: {error}"),
            );
        }
        match self.try_start(&target, &manifest) {
            Ok(()) => self.commit(record, None),
            Err(Failed::Started(why)) => self.commit(record, Some(why)),
            Err(Failed::HandOver(why)) => self.go_back(record, &why),
        }
    }

    /// A failed stop is retryable. The durable hold keeps guarded starts blocked.
    fn stop_for_recovery(&mut self, why: &str) -> Result<()> {
        self.host.stop().map_err(|error| {
            let message = format!(
                "{why}; then the services did not stop: {error}. Run ragon-rescue --resume to retry"
            );
            self.host.alert(&message);
            message
        })
    }

    /// Nothing was stopped or changed yet: drop the target. Returns the message.
    fn abandon(&mut self, mut record: Record, why: &str) -> String {
        if record.operation == Some(Operation::Update) {
            record.leftovers.push(target(&record).id);
        }
        record.result = format!("{NOT_STARTED}{why}");
        settle(&mut record);
        match self.write(&record) {
            Ok(()) => self.clean_up(&mut record),
            Err(error) => return format!("{why}; then {error}"),
        }
        stays(why, &record.installed)
    }

    fn repair(&mut self, mut record: Record, why: &str) -> Result<Outcome> {
        record.result = why.into();
        settle(&mut record);
        record.state = State::Repair;
        self.host
            .alert(&format!("the installation needs repair: {why}"));
        self.write(&record)?;
        Err(format!(
            "the installation needs repair, and nothing was started: {why}"
        ))
    }

    fn claim(
        &mut self,
        record: &mut Record,
        operation: Operation,
        target: Generation,
        asked_by: &str,
    ) -> Result<()> {
        let now = seconds();
        record.state = State::Claimed;
        record.operation = Some(operation);
        record.target = Some(target);
        record.operation_id = format!("{now}-{}", std::process::id());
        record.asked_by = asked_by.into();
        record.retries = 0;
        record.returning = false;
        record.result.clear();
        self.write(record)
    }

    pub(crate) fn write(&mut self, record: &Record) -> Result<()> {
        let (bytes, more) = record.to_files(self.layout)?;
        // The record last: until then the one that is there still finds what belongs to it.
        let more = more.map(|more| (self.layout.record_more(), more));
        for (path, bytes) in more.into_iter().chain([(self.layout.record(), bytes)]) {
            files::with_room(&self.layout.reserve(), || {
                self.host.write_record(&path, &bytes)
            })
            .map_err(|error| {
                format!(
                    "the update record {} could not be written: {error}",
                    path.display()
                )
            })?;
        }
        Ok(())
    }

    /// Nobody but an administrator can have written the saved copies, or put a folder in their place.
    fn saved_is_ours(&self) -> Result<()> {
        let trusted = |path: &Path| self.host.trusted(path);
        ours::check(&self.layout.state.join("saved"), &trusted)
    }

    /// Where the copies saved for the version `id` are, for whoever reads or replaces them.
    fn saved(&self, id: &str) -> Result<PathBuf> {
        self.saved_is_ours()?;
        Ok(self.layout.saved(id))
    }

    /// The files that [`Engine::restore`] writes for the version `id`, when every copy of them is good.
    fn saved_paths(&self, id: &str) -> Result<Vec<PathBuf>> {
        files::saved_paths(&self.saved(id)?)
    }

    /// All that is read to start `version` again, with its files outside the generations. Whoever goes back
    /// or stays asks before the stop: what runs then goes on when the answer is no.
    fn can_return_to(&self, version: &Generation) -> Result<Manifest> {
        self.saved_paths(&version.id)
            .map_err(|error| format!("a saved file could not be restored: {error}"))?;
        files::manifest(self.layout, version)
    }

    /// Put the copies saved for the version `id` back.
    fn restore(&self, id: &str) -> Result<()> {
        let saved = self.saved(id)?;
        files::with_room(&self.layout.reserve(), || files::restore(&saved))
            .map_err(|error| error.to_string())
    }

    /// Best effort: what cannot be deleted stays listed and is tried again by the next operation.
    pub(crate) fn clean_up(&mut self, record: &mut Record) {
        let _ = std::fs::remove_file(self.layout.reserve());
        let kept = |id: &str| {
            record.installed.id == id || record.previous.as_ref().is_some_and(|old| old.id == id)
        };
        // Through a link it would be another folder that is emptied.
        let saved = self.saved_is_ours().ok();
        let saved = saved.and_then(|()| std::fs::read_dir(self.layout.state.join("saved")).ok());
        for folder in saved.into_iter().flatten().flatten() {
            let previous = record
                .previous
                .as_ref()
                .is_some_and(|old| folder.file_name() == old.id.as_str());
            if !previous {
                let _ = files::remove_tree(&folder.path());
            }
        }
        self.host
            .forget_containers(self.layout, record.previous.as_ref());
        let before = record.leftovers.len();
        let (_, mut left): (Vec<String>, Vec<String>) =
            record.leftovers.iter().cloned().partition(|id| kept(id));
        if !left.is_empty() {
            let gone: Vec<PathBuf> = left.iter().map(|id| self.layout.generation(id)).collect();
            let installed = self.layout.generation(&record.installed.id);
            // The rules first: later nothing would say which ones they were.
            if self.host.close_firewall(&gone, Some(&installed)).is_ok() {
                left.retain(|id| files::remove_tree(&self.layout.generation(id)).is_err());
            }
        }
        record.leftovers = left;
        if record.leftovers.len() != before {
            let _ = self.write(record);
        }
    }

    fn lock(&self) -> Result<[files::Lock; 2]> {
        // Never adopted: no folder to lock in, and nothing to protect.
        if Record::read(self.layout).is_ok_and(|record| record.is_none()) {
            return Err(if self.enabled { NOT_SET_UP } else { OFF }.into());
        }
        self.locks()
    }

    pub(crate) fn locks(&self) -> Result<[files::Lock; 2]> {
        Ok([
            files::lock(&self.layout.lock())?,
            files::lock(&self.layout.install_lock)?,
        ])
    }

    fn stable(&self) -> Result<Record> {
        settled(Record::read(self.layout)?.ok_or(NOT_SET_UP)?)
    }

    /// Seal, hashes, data, images and models of a target.
    pub(crate) fn check(&self, target: &Generation, from: Option<&Generation>) -> Result<Manifest> {
        let manifest = files::verify(self.layout, target)?;
        // A version that was left has its own, of the moment when it was left.
        let kept = self.host.kept_launch(self.layout, target)?;
        let launch = kept.as_ref().unwrap_or(&manifest.launch);
        for (name, id) in &launch.images {
            if !self.host.image_present(id) {
                return Err(format!(
                    "the image {name} ({id}) of version {} is not on this machine",
                    target.version
                ));
            }
        }
        launch.models.iter().try_for_each(files::check_snapshot)?;
        self.check_stores(target, from)?;
        Ok(manifest)
    }

    /// Whether `target` reads the live data. A store that it does not list stops a rollback. An update
    /// `from` a version that does not list it either goes on: that says nothing about the new version,
    /// and the store was there before.
    fn check_stores(&self, target: &Generation, from: Option<&Generation>) -> Result<Manifest> {
        let manifest = files::manifest(self.layout, target)?;
        let before = from.map(|from| files::manifest(self.layout, from));
        let before = before.transpose()?;
        for (name, live) in self.host.stores()? {
            match manifest.stores.get(&name) {
                None if before
                    .as_ref()
                    .is_some_and(|before| !before.stores.contains_key(&name)) => {}
                None => {
                    return Err(format!(
                        "version {} does not know the store {name}",
                        target.version
                    ));
                }
                Some(formats) => {
                    if let Some(format) = live.iter().find(|format| !formats.contains(format)) {
                        return Err(format!(
                            "version {} cannot read {name} in the format {format}",
                            target.version
                        ));
                    }
                }
            }
        }
        Ok(manifest)
    }

    /// §4: every volume the operation writes to has room for the new generation, the saved copies
    /// and the preallocated part.
    pub(crate) fn guard_space(
        &self,
        generation: u64,
        changed: &[PathBuf],
        builds: bool,
    ) -> Result<()> {
        let copies: u64 = changed
            .iter()
            .filter_map(|path| std::fs::metadata(path).ok())
            .map(|data| data.len().next_multiple_of(4096))
            .sum();
        let needed = generation + copies + self.layout.reserve_bytes;
        let mut volumes = vec![self.layout.state.as_path()];
        volumes.extend(builds.then_some(self.layout.generations.as_path()));
        volumes.extend(changed.iter().filter_map(|path| path.parent()));
        for path in volumes {
            let (name, free) = self.host.free_space(path).map_err(|error| {
                format!(
                    "the free space of {} cannot be read: {error}",
                    path.display()
                )
            })?;
            if free < needed {
                return Err(format!(
                    "Not enough room on {name}: {} needed, {} free. Nothing was changed.",
                    megabytes(needed.div_ceil(1_000_000)),
                    megabytes(free / 1_000_000)
                ));
            }
        }
        Ok(())
    }
}

/// Why a version does not run.
enum Failed {
    /// Before anything of it was started: its containers are not written down.
    HandOver(String),
    /// It was started, or that was tried.
    Started(String),
}

fn megabytes(count: u64) -> String {
    format!("{count} MB")
}

/// The record, if nothing is unfinished.
pub(crate) fn settled(record: Record) -> Result<Record> {
    match record.state {
        State::Stable => Ok(record),
        State::Repair => Err(format!("the installation needs repair: {}", record.result)),
        State::Adopting | State::Leaving => {
            Err("update rollback is being set up; restart this machine to finish that".into())
        }
        State::Kept => Err(format!(
            "update rollback was not set up ({}), and the installed version has not been started since; restart this machine to finish that",
            record.result
        )),
        State::Fallback => Err(format!(
            "the installed files do not start, and the kept copy of version {} runs in their place ({}). It cannot be updated from here yet (tracker #216). If the installed files are repaired, restart this machine: they are then tried again",
            record.installed.version, record.result
        )),
        _ => Err("an update or rollback is unfinished; run ragon-rescue --resume".into()),
    }
}

/// How the last operation of a record ended; `None` while it runs.
fn ended(record: Record) -> Option<Result<Outcome>> {
    match record.state {
        State::Stable => {}
        State::Repair => return Some(settled(record).map(|_| Outcome::Nothing)),
        _ => return None,
    }
    let result = record.result.as_str();
    Some(if result == DONE {
        Ok(Outcome::Done)
    } else if result == UNHEALTHY {
        Ok(Outcome::Unhealthy("it failed its health check".into()))
    } else if let Some(why) = result.strip_prefix(RETURNED) {
        Ok(Outcome::Returned(why.into()))
    } else {
        let why = result.strip_prefix(NOT_STARTED).unwrap_or(result);
        Err(stays(why, &record.installed))
    })
}

fn stays(why: &str, installed: &Generation) -> String {
    format!("{why}. Version {} stays installed.", installed.version)
}

fn target(record: &Record) -> Generation {
    record
        .target
        .clone()
        .expect("Record::read and claim give every unfinished operation a target")
}

/// The watchdog's rollback is held, and no later record shows that this was in time.
fn unconfirmed(record: &Record) -> bool {
    record.state == State::Held
        && record.retries == 0
        && record.watchdog.is_some_and(|attempt| attempt.running)
}

fn settle(record: &mut Record) {
    if let Some(attempt) = &mut record.watchdog {
        attempt.running = false;
    }
    record.state = State::Stable;
    record.operation = None;
    record.target = None;
    record.returning = false;
}

fn seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}
