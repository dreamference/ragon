//! `ragon update` on a Windows node (specs/DREAMFERENCE_WINDOWS_NODE.md section 6, "Update").
//!
//! `install.ps1 -Role node` places the node under `%ProgramFiles%\Ragon`:
//! `current\bin` (the service's `ragon.exe` and its commands), `current\engine` (the unpacked
//! engine zip), and writes `node-install`, a record of the tag, the service and its state folder.
//! An update stages the new tree in `staging`, then, with no job in flight, stops the service,
//! renames `current` to `previous` and `staging` to `current` (the path the service and the
//! program-scoped firewall rule name never changes), starts the service and waits for it to be
//! healthy; when it is not, the old tree is put back and started. `previous` stays as the
//! rollback until the next update.
//!
//! The sidecars (bar W13) ride in the same swap: the release's signed sidecar archive
//! (`ragon-sidecars-<version>-windows-x86_64.zip`, crate `ragon-node-package`) is checked and
//! unpacked into `staging\bin` beside `ragon.exe` (programs and `sidecars\<id>.json`), so the
//! rename rolls them back with the rest; its models go to the node's model store, where a replaced
//! model is kept aside until the new version is healthy and put back on a rollback. Healthy means
//! the engine and every sidecar the started tree describes (`current\bin\sidecars`).
//!
//! The orchestration is generic over [`NodeHost`], so its tests run against a temp prefix and a
//! host that records; [`CommandHost`] is the real one and drives the node's own `ragon server`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};

use ragon_web_server::page_process::node::Page;

/// The record `install.ps1` writes beside `current`.
pub const RECORD: &str = "node-install";

/// What the record says about an installed node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeInstall {
    /// `%ProgramFiles%\Ragon`.
    pub root: PathBuf,
    pub tag: String,
    pub service: String,
    pub port: u16,
    pub state_dir: PathBuf,
    /// The job queue the service runs (`jobs=`, written when the service was installed with
    /// `--jobs-dir`); `None` for one installed without node jobs.
    pub jobs_dir: Option<PathBuf>,
}

impl NodeInstall {
    pub fn current(&self) -> PathBuf {
        self.root.join("current")
    }
    pub fn previous(&self) -> PathBuf {
        self.root.join("previous")
    }
    pub fn staging(&self) -> PathBuf {
        self.root.join("staging")
    }
    pub fn ragon(&self) -> PathBuf {
        self.current().join("bin").join("ragon.exe")
    }
    /// The node's model store, `ProgramData\Ragon\models`: beside the state folder, as the
    /// supervisor's `{models}` (its data root is the state folder's parent).
    pub fn models(&self) -> PathBuf {
        self.state_dir.parent().unwrap_or(&self.state_dir).join("models")
    }
}

/// Reads the record's `key=value` lines. `None` when a field the update needs is missing.
pub fn parse_record(text: &str, root: &Path) -> Option<NodeInstall> {
    let field = |key: &str| {
        text.lines()
            .find_map(|line| line.trim().strip_prefix(key).and_then(|rest| rest.strip_prefix('=')))
            .map(|value| value.trim().to_string())
    };
    Some(NodeInstall {
        root: root.to_path_buf(),
        tag: field("tag")?,
        service: field("service")?,
        port: field("port")?.parse().ok()?,
        state_dir: PathBuf::from(field("state")?),
        jobs_dir: field("jobs").filter(|v| !v.is_empty()).map(PathBuf::from),
    })
}

/// `path` with its junctions and links followed; as it is when it does not exist. Only "not found" says
/// that: whatever else keeps it from being followed is an error (tracker #4313).
pub(crate) fn resolved(path: &Path) -> std::io::Result<PathBuf> {
    match path.canonicalize() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        other => other,
    }
}

/// Whether `exe` is in the node's folder `own`, by the form of both that `spelled` gives.
pub(crate) fn is_in(exe: &Path, own: &Path, spelled: fn(PathBuf) -> PathBuf) -> anyhow::Result<bool> {
    let place = |path: &Path| {
        let place = resolved(path).with_context(|| {
            format!(
                "could not tell whether this ragon ({}) is the node's own copy, so nothing was changed: {}",
                exe.display(),
                path.display()
            )
        });
        place.map(spelled)
    };
    Ok(place(exe)?.starts_with(place(own)?))
}

/// A resolved path in the form two spellings of the same file share: without Windows' `\\?\` prefix, and
/// case-folded on Windows.
fn comparable(resolved: PathBuf) -> PathBuf {
    let text = resolved.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    PathBuf::from(if cfg!(windows) { text.to_lowercase() } else { text.to_string() })
}

/// Whether the launcher resolves into the node distribution, including through its PATH junction.
pub(crate) fn launcher_is_under(exe: &Path, root: &Path) -> bool {
    let place = |path: &Path| comparable(resolved(path).unwrap_or_else(|_| path.to_path_buf()));
    place(exe).starts_with(place(root))
}

/// Refuses when `exe` is one of the node's own files (under `%ProgramFiles%\Ragon`, reached
/// directly or through the `C:\Ragon\bin` junction on the machine PATH). Replacing those from
/// the running service's tree would put a new client beside the old engine with no job check,
/// stop or rollback, so `ragon update` stops here, before anything is downloaded.
pub fn refuse_node_own(exe: &Path, install: &NodeInstall) -> anyhow::Result<()> {
    if is_in(exe, &install.root, comparable)? {
        let client = std::env::var_os("LOCALAPPDATA")
            .map(|base| PathBuf::from(base).join(r"Programs\Ragon\bin\ragon.exe").display().to_string())
            .unwrap_or_else(|| r"%LOCALAPPDATA%\Programs\Ragon\bin\ragon.exe".to_string());
        bail!(
            "this ragon.exe ({}) is the node's own copy (C:\\Ragon\\bin is on the machine PATH, ahead of \
             yours); nothing was changed. Update with the client install, from an elevated shell: \
             & \"{client}\" update",
            exe.display()
        );
    }
    Ok(())
}

/// The installed node, if this machine has one: `RAGON_NODE_PROGRAM_FILES` (a test's prefix) or
/// `%ProgramFiles%`, then `Ragon\node-install`.
pub fn installed() -> Option<NodeInstall> {
    let base = std::env::var_os("RAGON_NODE_PROGRAM_FILES")
        .filter(|v| !v.is_empty())
        .or_else(|| if cfg!(windows) { std::env::var_os("ProgramFiles") } else { None })?;
    let root = PathBuf::from(base).join("Ragon");
    parse_record(&std::fs::read_to_string(root.join(RECORD)).ok()?, &root)
}

/// Rewrites the tag and the completed swap ID together, even for an update to the same tag.
fn write_tag(install: &NodeInstall, tag: &str, swap: Option<&str>) -> anyhow::Result<()> {
    let path = install.root.join(RECORD);
    let text = std::fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    let mut lines: Vec<String> = text
        .lines()
        .filter(|line| !line.starts_with("completed-swap="))
        .map(|line| if line.starts_with("tag=") { format!("tag={tag}") } else { line.to_string() })
        .collect();
    if let Some(swap) = swap {
        lines.push(format!("completed-swap={swap}"));
    }
    ragon_update_rollback::atomic_write(&path, (lines.join("\r\n") + "\r\n").as_bytes())
        .with_context(|| format!("could not replace {}", path.display()))
}

const SWAP_RECORD: &str = ".node-swap";

/// Mark the swap before the first live tree is moved. Publish the whole record in one rename.
fn begin_swap(install: &NodeInstall, advisor: bool) -> anyhow::Result<String> {
    let id = format!("{:032x}", rand::random::<u128>());
    ragon_update_rollback::atomic_write(&install.root.join(SWAP_RECORD), format!("{id}\n{advisor}\n").as_bytes())?;
    Ok(id)
}

/// What an update needs of the machine.
pub trait NodeHost {
    /// Jobs running or queued, from `ragon server job list`.
    fn jobs_in_flight(&self) -> anyhow::Result<usize>;
    fn stop(&self) -> anyhow::Result<()>;
    /// Refuses when a program runs from the node's folder that the update may not end; asked before
    /// anything stops.
    fn check_pages(&self) -> anyhow::Result<()> {
        Ok(())
    }
    /// Ends the web page this user started from the node's folder, before the folders move
    /// (page_process/node.rs of the web crate); `pages` gets it, to be started again.
    fn end_pages(&self, _pages: &mut Vec<Page>) -> anyhow::Result<()> {
        Ok(())
    }
    /// The update is over, however it ended: starts those pages again, or says that they are stopped.
    fn start_pages(&self, _pages: &[Page]) {}
    /// The state of the service of this box's half of an Advisor pair, as the service manager names
    /// it (`running`, `start_pending`, ...); `absent` when there is none. The stop ends it too.
    fn advisor_state(&self) -> anyhow::Result<&'static str> {
        Ok("absent")
    }
    /// Asks the service manager to start it. That it was asked says nothing of how it went:
    /// [`advisor_back`] reads the state after it.
    fn start_advisor(&self) -> anyhow::Result<()> {
        Ok(())
    }
    /// Waits between two looks at a state (a hook so tests do not).
    fn pause(&self, time: Duration) {
        std::thread::sleep(time);
    }
    /// A line for the person beside the outcome.
    fn tell(&self, line: &str) {
        eprintln!("{line}");
    }
    /// Starts the service from `current` and returns once it is healthy; an error when it is not
    /// within the limit.
    fn start_healthy(&self) -> anyhow::Result<()>;
    /// Renames a tree (a hook so tests can make one fail).
    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::rename(from, to)
    }
    /// The new tree is in place and the service stopped: puts the staged models in the store.
    /// An error is handled as an unhealthy start (the old version comes back).
    fn models_in(&self) -> anyhow::Result<()> {
        Ok(())
    }
    /// The old tree is back: puts the replaced models back. Its error is reported, not fatal.
    fn models_back(&self) -> anyhow::Result<()> {
        Ok(())
    }
    /// The new version is healthy: drops the replaced models.
    fn models_done(&self) -> anyhow::Result<()> {
        Ok(())
    }
    /// Nothing is stopped yet: whether the staged version takes this node's sidecars as they are set
    /// up. What it refuses here, [`NodeHost::sidecar_prepare`] would refuse with the node down.
    fn sidecar_check(&self) -> anyhow::Result<()> {
        Ok(())
    }
    /// The new tree is in place and the service stopped: prepares what its sidecars need of the
    /// machine before any of them starts (the supervisor's elevated `server sidecar prepare`: each
    /// sidecar's private folder under the state folder, its access list read back, and the firewall
    /// rules made afresh). Required: an error is handled as an unhealthy start, and the new tree is
    /// never started unprepared.
    fn sidecar_prepare(&self) -> anyhow::Result<()> {
        Ok(())
    }
    /// The old tree is back, `failed` still holds the new one: makes the restored tree's sidecar
    /// rules again, or, for a tree from before the sidecars, removes the rules the failed one made
    /// (with the failed tree's ragon). Required: on an error `failed` is kept (its ragon is the one
    /// that can retry), the error names the command that does, and a restored tree with sidecars is
    /// not started.
    fn sidecar_restore(&self) -> anyhow::Result<()> {
        Ok(())
    }
    /// Keeps every other run off the sidecars' folders. Whoever puts the old tree back holds this from
    /// before `sidecar_restore` until `start_healthy` is over: a preparation that is still at work is
    /// left alone (an error, and nothing is started), and none begins before the service runs.
    fn hold_sidecars(&self) -> anyhow::Result<Option<ragon_supervisor::cli::StateLock>> {
        Ok(None)
    }
}

/// The message for a failed `server job list`: a service from before node jobs does not know
/// the verb, and the update cannot tell whether a job runs on it.
pub fn job_list_error(stderr: &str) -> String {
    if stderr.contains("unknown server command") {
        "this node's service was installed from a release without node jobs (`ragon server job list` \
         is unknown to it), so the update cannot tell whether a job is running and will not move it on. \
         Reinstall the node, from an elevated shell: install.ps1 -Role node -Uninstall, then \
         install.ps1 -Role node (weights and the node's data are kept)"
            .to_string()
    } else {
        format!("ragon server job list failed: {}", stderr.trim())
    }
}

/// Counts the records of `server job list`'s JSON array that are running or queued.
pub fn count_in_flight(listing: &str) -> anyhow::Result<usize> {
    let value: serde_json::Value = serde_json::from_str(listing.trim()).context("the job list is not JSON")?;
    let records = value.as_array().context("the job list is not an array")?;
    Ok(records
        .iter()
        .filter(|record| matches!(record["status"].as_str(), Some("running" | "queued")))
        .count())
}

/// True when every entry of a zip's listing (`tar -tf`) stays inside the folder it is unpacked to.
pub fn entries_safe(listing: &str) -> bool {
    listing.lines().map(str::trim).filter(|line| !line.is_empty()).all(|entry| {
        let entry = entry.replace('\\', "/");
        !entry.starts_with('/')
            && !entry.contains(':')
            && !entry.split('/').any(|part| part == "..")
    })
}

/// How an update ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Updated,
    /// The new tree did not come up healthy; the old one runs again (`restarted`: it came up).
    RolledBack { reason: String, restarted: bool },
}

/// Swaps the staged tree in. `staging` must hold `bin\ragon.exe` and `engine\ragon-serve.exe`.
/// Stops when a job is running or queued on the node. `ragon update` asks before it downloads
/// anything (`refuse_busy_node`), and `swap` asks again right before it stops the service, since a
/// job can arrive while the release downloads.
pub fn refuse_busy(host: &dyn NodeHost) -> anyhow::Result<()> {
    let running = host.jobs_in_flight().context("could not tell whether a job is running; nothing was changed")?;
    if running > 0 {
        bail!("{running} job(s) running or queued on this node; update when they finish (ragon server job list). Nothing was changed");
    }
    Ok(())
}

/// Reads whether a previous swap needs to be recovered.
pub(crate) fn swap_pending(install: &NodeInstall) -> std::io::Result<bool> {
    install.root.join(SWAP_RECORD).try_exists()
}

/// The early check is read-only. If a swap was interrupted, recovery comes after
/// downloading and checking the release, before the next staging tree is written.
pub fn refuse_busy_node(install: &NodeInstall) -> anyhow::Result<()> {
    if swap_pending(install)? {
        return Ok(());
    }
    refuse_busy(&CommandHost { install, wait_s: wait_seconds() })
}

#[cfg(test)]
fn preflight_node(install: &NodeInstall, host: &dyn NodeHost) -> anyhow::Result<()> {
    recover_swap(install, host).context("could not recover the interrupted node update")?;
    refuse_busy(host)
}

/// Settles an interrupted swap. The updater holds the destination lock and verifies the release
/// inputs before calling this.
pub fn recover_swap(install: &NodeInstall, host: &dyn NodeHost) -> anyhow::Result<()> {
    let journal = install.root.join(SWAP_RECORD);
    let text = match std::fs::read_to_string(&journal) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut lines = text.lines();
    let id = lines.next().filter(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())).context("invalid node swap ID")?;
    let advisor: bool = lines.next().context("missing Advisor state in node swap record")?.parse()?;
    let record = std::fs::read_to_string(install.root.join(RECORD))?;
    if record.lines().any(|line| line.strip_prefix("completed-swap=") == Some(id)) {
        anyhow::ensure!(install.ragon().is_file(), "the committed node launcher is missing");
        host.models_done()?;
        std::fs::remove_file(journal)?;
        return Ok(());
    }

    let current = install.current();
    let previous = install.previous();
    let failed = install.root.join("failed");
    let mut pages = Vec::new();
    let recovered = (|| {
        if previous.try_exists()? {
            anyhow::ensure!(previous.join("bin/ragon.exe").is_file(), "the previous node launcher is missing");
            if current.try_exists()? {
                // A restart may have launched the published tree. Use the usual job and page checks.
                refuse_busy(host)?;
                host.check_pages()?;
                host.stop()?;
                host.end_pages(&mut pages)?;
                if failed.try_exists()? {
                    std::fs::remove_dir_all(&failed)?;
                }
                host.rename(&current, &failed)?;
            }
            host.rename(&previous, &current)?;
        }
        anyhow::ensure!(install.ragon().is_file(), "the old node launcher is missing");
        host.models_back()?;
        // Until the end of this: no preparation begins before the service runs.
        let _held = host.hold_sidecars().context("the old version was not started")?;
        if failed.try_exists()? {
            host.sidecar_restore()?;
            std::fs::remove_dir_all(&failed)?;
        }
        let started = host.start_healthy();
        // The record is the only word that the Advisor ran, so it goes only after what becomes of it.
        let said = advisor.then(|| after_failure(install, host, Tree::Old));
        std::fs::remove_file(&journal)?;
        match (started, said) {
            (Err(error), Some(said)) => Err(anyhow::anyhow!("{error:#}; {said}")),
            (started, said) => {
                if let Some(said) = said {
                    host.tell(&said);
                }
                started
            }
        }
    })();
    host.start_pages(&pages);
    recovered
}

pub fn swap(install: &NodeInstall, host: &dyn NodeHost, new_tag: &str) -> anyhow::Result<Outcome> {
    anyhow::ensure!(!install.root.join(SWAP_RECORD).try_exists()?, "an interrupted node update must be recovered first");
    let staging = install.staging();
    for needed in ["bin/ragon.exe", "engine/ragon-serve.exe"] {
        if !staging.join(needed).is_file() {
            bail!("the staged update has no {needed}; nothing was changed");
        }
    }
    refuse_busy(host)?;
    host.check_pages().context("nothing was changed")?;
    host.sidecar_check().context("nothing was changed and the node was not stopped")?;
    // Before anything stops: afterwards nobody can tell a stopped Advisor from one the update stopped.
    let advisor = host
        .advisor_state()
        .context("could not tell whether the Advisor runs; nothing was changed. Look with `sc.exe query RagonAdvisor` from an elevated shell, then update again")?;
    let advisor = !matches!(advisor, "absent" | "stopped" | "stop_pending");
    let mut pages = Vec::new();
    let mut tree = Tree::Old;
    let outcome = swap_stopped(install, host, new_tag, advisor, &mut pages, &mut tree);
    host.start_pages(&pages);
    if !advisor {
        return outcome;
    }
    // The two halves of a pair run one engine program, which setup compares: only a completed update
    // sends the person to the other box, and only the old version's half is started again.
    if matches!(outcome, Ok(Outcome::Updated)) {
        host.tell("The Advisor was stopped for the update. Update the other box too, then run `ragon-admin advisor setup` again on both.");
        return outcome;
    }
    let said = after_failure(install, host, tree);
    match outcome {
        Ok(Outcome::RolledBack { reason, restarted }) => Ok(Outcome::RolledBack { reason: format!("{reason}; {said}"), restarted }),
        Err(e) => Err(anyhow::anyhow!("{e:#}; {said}")),
        updated => updated,
    }
}

/// Which version's folder is `current` when a swap is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tree {
    Old,
    New,
    None,
}

const START_ADVISOR: &str = "`sc.exe start RagonAdvisor` from an elevated shell";

/// What becomes of an Advisor that ran before an update that failed, as the end of the update's
/// message: started again beside the old version, or how the person gets there.
fn after_failure(install: &NodeInstall, host: &dyn NodeHost, tree: Tree) -> String {
    let (current, previous) = (install.current(), install.previous());
    let (current, previous) = (current.display(), previous.display());
    match tree {
        Tree::Old => match advisor_back(host) {
            Ok(()) => "the Advisor was started again".to_string(),
            Err(AdvisorDown::Stopped(why)) => format!("the Advisor is stopped ({why}): start it with {START_ADVISOR}"),
            Err(AdvisorDown::Unknown(why)) => format!(
                "whether the Advisor runs could not be read ({why}): look with `sc.exe query RagonAdvisor`, and when it is stopped start it with {START_ADVISOR}"
            ),
        },
        Tree::New => format!(
            "the Advisor stays stopped. First put the old version back, from an elevated shell: `ragon server stop`, rename {current} to {} and {previous} to {current}, `ragon server start`. Then start the Advisor with {START_ADVISOR}",
            install.root.join("failed").display()
        ),
        Tree::None => format!(
            "the Advisor stays stopped. First put the old version back, from an elevated shell: rename {previous} to {current}, then `ragon server start`. Then start the Advisor with {START_ADVISOR}"
        ),
    }
}

/// Why the Advisor does not run, or that nobody can say.
#[derive(Debug)]
enum AdvisorDown {
    Stopped(String),
    Unknown(String),
}

/// How often and how long apart its state is read: 60 s in all.
const ADVISOR_LOOKS: usize = 240;
const ADVISOR_PAUSE: Duration = Duration::from_millis(250);
/// So long it runs without a break before it counts as started: the service manager calls a service
/// that fails at its start `running` until it has ended.
const ADVISOR_STAYS: Duration = Duration::from_secs(5);
/// The looks at which that time has passed; the first one starts it.
const ADVISOR_HOLDS: usize = (ADVISOR_STAYS.as_millis() / ADVISOR_PAUSE.as_millis()) as usize + 1;

/// Starts the Advisor's service unless it runs, and waits until it does.
fn advisor_back(host: &dyn NodeHost) -> Result<(), AdvisorDown> {
    let (mut asked, mut runs, mut last) = (false, 0, "stopped");
    for look in 0..ADVISOR_LOOKS {
        if look > 0 {
            host.pause(ADVISOR_PAUSE);
        }
        last = host.advisor_state().map_err(|e| AdvisorDown::Unknown(format!("{e:#}")))?;
        runs = if last == "running" { runs + 1 } else { 0 };
        match last {
            "running" if runs == ADVISOR_HOLDS => return Ok(()),
            "absent" => return Err(AdvisorDown::Stopped("its service is no longer installed".into())),
            "stopped" if asked => return Err(AdvisorDown::Stopped("it was started and ended again".into())),
            "stopped" => {
                host.start_advisor().map_err(|e| AdvisorDown::Stopped(format!("{e:#}")))?;
                asked = true;
            }
            _ => {}
        }
    }
    Err(AdvisorDown::Unknown(format!("it was still {last} after 60 s")))
}

/// [`swap`] once the service is stopped.
/// `tree`: which version's folder is `current` at the end.
fn swap_stopped(
    install: &NodeInstall,
    host: &dyn NodeHost,
    new_tag: &str,
    advisor: bool,
    pages: &mut Vec<Page>,
    tree: &mut Tree,
) -> anyhow::Result<Outcome> {
    let staging = install.staging();
    let (current, previous) = (install.current(), install.previous());
    let restart = |why: String| -> anyhow::Error {
        match host.start_healthy() {
            Ok(()) => anyhow::anyhow!("{why}; the old version was started again"),
            Err(e) => anyhow::anyhow!("{why}; and the old version did not start: {e}"),
        }
    };
    // The stop has parts: the model server may be down already when a later one fails.
    if let Err(e) = host.stop() {
        return Err(restart(format!("could not stop the service, so no file was changed: {e:#}")));
    }
    // Before anything is removed: a program that runs cannot be deleted, and `previous` holds the
    // one of a page that was running at the last update.
    if let Err(e) = host.end_pages(pages) {
        return Err(restart(format!("{e:#}")));
    }
    if previous.exists() {
        if let Err(e) = std::fs::remove_dir_all(&previous) {
            return Err(restart(format!("could not remove the older rollback folder: {e}")));
        }
    }
    // Again, for a page that its task started while the older folder was removed.
    if let Err(e) = host.end_pages(pages) {
        return Err(restart(format!("{e:#}")));
    }
    let swap_id = begin_swap(install, advisor).map_err(|error| restart(format!("could not record the node swap: {error:#}")))?;
    let journal = install.root.join(SWAP_RECORD);
    let failed = install.root.join("failed");
    let clear_settled_rollback = || {
        if failed.try_exists().is_ok_and(|exists| !exists) && !ragon_node_package::models::pending(&install.models()) {
            let _ = std::fs::remove_file(&journal);
        }
    };
    if let Err(e) = host.rename(&current, &previous) {
        clear_settled_rollback();
        return Err(restart(format!("could not move the current version aside: {e}")));
    }
    if let Err(e) = host.rename(&staging, &current) {
        if let Err(undo) = host.rename(&previous, &current) {
            *tree = Tree::None;
            bail!(
                "could not put the new version in place ({e}) and the old version {} could not be put back ({undo}); there is \
                 no current version: the service cannot start. The old version is in {}",
                install.tag,
                previous.display()
            );
        }
        clear_settled_rollback();
        return Err(restart(format!("could not put the new version in place: {e}")));
    }
    // The new tree's sidecars are prepared before anything of it runs; unprepared, it is not started.
    let prepare = host.sidecar_prepare().context("the new version's sidecars could not be prepared, so it was not started");
    let prepared = prepare.is_ok();
    // The record's new tag is part of the step that can be undone: a record that cannot be written
    // rolls the tree and the models back, so the record never names a version that is not in place
    // and the model journal is never left pending.
    let record = |()| write_tag(install, new_tag, Some(&swap_id)).context("the install record could not take the new version");
    match prepare.and_then(|()| host.models_in()).and_then(|()| host.start_healthy()).and_then(record) {
        Ok(()) => {
            if let Err(e) = host.models_done().and_then(|()| std::fs::remove_file(&journal).map_err(Into::into)) {
                eprintln!("⚠️  the node update cleanup will be retried on the next update: {e}");
            }
            Ok(Outcome::Updated)
        }
        Err(error) => {
            let _ = host.stop();
            if let Err(e) = host.end_pages(pages) {
                eprintln!("⚠️  {e:#}");
            }
            let _ = std::fs::remove_dir_all(&failed);
            // Whatever happens below, the service is started again from a `current` folder and
            // the error says which version that is.
            let started = |running: &str| {
                if running == new_tag && !prepared {
                    return format!("{running} is in place but was not started, its sidecars being unprepared");
                }
                match host.start_healthy() {
                    Ok(()) => format!("{running} is running"),
                    Err(e) => format!("{running} is in place but did not start ({e}): run `ragon server status`"),
                }
            };
            if let Err(e) = host.rename(&current, &failed) {
                *tree = Tree::New;
                bail!(
                    "the new version {new_tag} was not healthy ({error}) and could not be moved away ({e}); {}; \
                     the old version {} is kept in {}",
                    started(new_tag),
                    install.tag,
                    previous.display()
                );
            }
            if let Err(e) = host.rename(&previous, &current) {
                let running = match host.rename(&failed, &current) {
                    Ok(()) => {
                        *tree = Tree::New;
                        started(new_tag)
                    }
                    Err(undo) => {
                        *tree = Tree::None;
                        format!("there is no current version ({undo}): the service cannot start")
                    }
                };
                bail!(
                    "the new version {new_tag} was not healthy ({error}) and the old version {} could not be \
                     put back ({e}); {running}. The old version is in {}",
                    install.tag,
                    previous.display()
                );
            }
            let models = host.models_back();
            let models_restored = models.is_ok();
            let error = match models {
                Ok(()) => error,
                Err(e) => error.context(format!("and the replaced sidecar models could not all be put back: {e}")),
            };
            // Before `failed` goes: a restored tree from before the sidecars has no command that
            // removes the rules the failed one made, so the failed one's ragon does it. When that
            // fails, `failed` stays for the retry the error names.
            let held = host.hold_sidecars();
            let rules = held.as_ref().map_err(|e| anyhow::anyhow!("{e:#}")).and_then(|_| host.sidecar_restore());
            let rules_restored = rules.is_ok();
            let (error, start) = match rules {
                Ok(()) => {
                    let _ = std::fs::remove_dir_all(&failed);
                    (error, true)
                }
                Err(e) => {
                    // A restored tree from before the sidecars runs none; one with sidecars is not
                    // started unprotected.
                    let bare = described_sidecars(&current.join("bin")).map_or(false, |(ids, _)| ids.is_empty());
                    let then = if bare { "" } else { "; the old version was not started: retry that, then `ragon server start`" };
                    let note = format!(
                        "and the old version's sidecar rules were not made again ({e:#}); {} is kept for the retry{then}",
                        failed.display()
                    );
                    (error.context(note), bare)
                }
            };
            let restarted = start && host.start_healthy().is_ok();
            drop(held);
            if models_restored && rules_restored {
                clear_settled_rollback();
            }
            Ok(Outcome::RolledBack { reason: format!("{error:#}"), restarted })
        }
    }
}

/// Stops this box's half of an Advisor pair: it runs from `current`, and Windows renames no folder
/// with a running program in it. [`swap`] starts it again only when the update did not happen.
#[cfg(windows)]
fn stop_advisor() -> anyhow::Result<()> {
    use ragon_supervisor::{advisor_stage::SERVICE, windows_service};

    if windows_service::query(SERVICE).context("the Advisor's service")?.is_some_and(|found| found.state != "stopped") {
        windows_service::stop(SERVICE, std::time::Duration::from_secs(60)).context("the Advisor's service did not stop")?;
    }
    Ok(())
}

/// The real host: the node's own `ragon server ...` commands, run from `current`.
pub struct CommandHost<'a> {
    pub install: &'a NodeInstall,
    /// Seconds `server start` waits for a healthy engine.
    pub wait_s: u64,
}

impl CommandHost<'_> {
    fn server(&self, args: &[&str]) -> anyhow::Result<std::process::Output> {
        let output = std::process::Command::new(self.install.ragon())
            .arg("server")
            .args(args)
            .output()
            .with_context(|| format!("could not run {}", self.install.ragon().display()))?;
        Ok(output)
    }

    /// Runs `server <args>` and reads its answer. While an interrupted swap is on record, the kept
    /// old launcher is asked when the one in `current` gives none: that one may be why it is settled.
    fn answer<T>(&self, args: &[&str], read: impl Fn(std::process::Output) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let answer = self.server(args).and_then(&read);
        let kept = self.install.previous().join("bin/ragon.exe");
        match answer {
            Err(error) if self.install.root.join(SWAP_RECORD).is_file() && kept.is_file() => std::process::Command::new(&kept)
                .arg("server")
                .args(args)
                .output()
                .map_err(Into::into)
                .and_then(read)
                .map_err(|again| anyhow::anyhow!("{error:#}; and with {}: {again:#}", kept.display())),
            answer => answer,
        }
    }
}

impl CommandHost<'_> {
    /// Does `work` with what runs from the node's folder and this account's own web page.
    #[cfg(windows)]
    fn with_page<T>(&self, work: impl FnOnce(&ragon_web_server::page_process::node::Node) -> T) -> anyhow::Result<T> {
        use ragon_supervisor::windows_service;
        use ragon_web_server::page_process::{node::Node, windows};
        let codex_home = ragon_node_locator::codex_home().context("this account's Ragon folder is not known")?;
        let own = ragon_node_locator::home_dir().is_some_and(|home| ragon_automations_sched::host::is_owner_home(&codex_home, &home));
        let task = if own { ragon_web_server::cli::windows_user_task().ok() } else { None };
        let services = || page_service_pids(&self.install.service, |name| Ok(windows_service::query(name)?.map_or(0, |found| found.pid)));
        Ok(work(&Node {
            root: &self.install.root,
            state: &ragon_web_server::auth::state_dir(&codex_home),
            task: task.as_ref().map(|(_, name)| name.as_str()),
            services: &services,
            own: std::process::id(),
            machine: &windows::Windows,
            shell: &windows::powershell,
            pause: Duration::from_secs(1),
        }))
    }
}

#[cfg(any(windows, test))]
fn page_service_pids(service: &str, query: impl FnMut(&str) -> std::io::Result<u32>) -> std::io::Result<Vec<u32>> {
    use ragon_supervisor::{advisor_stage, job_service, public_service};
    let names = [
        service,
        &job_service::Work::Jobs.name(service),
        &job_service::Work::Night.name(service),
        advisor_stage::SERVICE,
        public_service::SERVICE_NAME,
    ];
    names.into_iter().map(query).collect()
}

impl NodeHost for CommandHost<'_> {
    fn jobs_in_flight(&self) -> anyhow::Result<usize> {
        let jobs = self.install.jobs_dir.as_ref().map(|dir| dir.display().to_string());
        let mut args = vec!["job", "list"];
        if let Some(jobs) = &jobs {
            args.extend(["--jobs-dir", jobs.as_str()]);
        }
        self.answer(&args, |output| {
            if !output.status.success() {
                let said = String::from_utf8_lossy(&output.stderr);
                if said.trim().is_empty() {
                    bail!("ragon server job list failed: it ended with {} and said nothing", output.status);
                }
                bail!("{}", job_list_error(&said));
            }
            count_in_flight(&String::from_utf8_lossy(&output.stdout))
        })
    }

    fn stop(&self) -> anyhow::Result<()> {
        let state = self.install.state_dir.display().to_string();
        self.answer(&["stop", "--name", &self.install.service, "--state-dir", &state], |output| {
            if !output.status.success() && String::from_utf8_lossy(&output.stderr).trim().is_empty() {
                bail!("ragon server stop: it ended with {} and said nothing", output.status);
            }
            succeeded(output).map_err(|error| anyhow::anyhow!("ragon server stop: {error}"))
        })?;
        #[cfg(windows)]
        stop_advisor()?;
        Ok(())
    }

    #[cfg(windows)]
    fn advisor_state(&self) -> anyhow::Result<&'static str> {
        use ragon_supervisor::{advisor_stage::SERVICE, windows_service};
        Ok(windows_service::query(SERVICE)?.map_or("absent", |found| found.state))
    }

    #[cfg(windows)]
    fn start_advisor(&self) -> anyhow::Result<()> {
        use ragon_supervisor::{advisor_stage::SERVICE, windows_service};
        Ok(windows_service::start(SERVICE)?)
    }

    #[cfg(windows)]
    fn check_pages(&self) -> anyhow::Result<()> {
        self.with_page(|node| node.look().map(drop))?.map_err(anyhow::Error::msg)
    }

    #[cfg(windows)]
    fn end_pages(&self, pages: &mut Vec<Page>) -> anyhow::Result<()> {
        self.with_page(|node| node.end(pages))?.map_err(anyhow::Error::msg)
    }

    #[cfg(windows)]
    fn start_pages(&self, pages: &[Page]) {
        for page in pages {
            let said = self.with_page(|node| node.start(page, Duration::from_secs(20)));
            println!("{}", said.unwrap_or_else(|why| format!("⚠️  the web page was stopped for the update ({why:#}): start it with `{}`", page.command())));
        }
    }

    fn start_healthy(&self) -> anyhow::Result<()> {
        let started = std::time::SystemTime::now();
        let state = self.install.state_dir.display().to_string();
        let (wait, port) = (self.wait_s.to_string(), self.install.port.to_string());
        let common = ["--name", self.install.service.as_str(), "--state-dir", state.as_str(), "--port", port.as_str()];
        let mut start = vec!["start", "--wait", wait.as_str()];
        start.extend(common);
        // Healthy is what `status` says; what the start could not do (a firewall rule) is passed on.
        let said = self.server(&start)?.stderr;
        if !said.is_empty() {
            eprintln!("{}", String::from_utf8_lossy(&said).trim());
        }
        let mut status = vec!["status"];
        status.extend(common);
        let output = self.server(&status)?;
        if !output.status.success() {
            bail!("the service is not healthy after {} s: {}", self.wait_s, String::from_utf8_lossy(&output.stdout).replace('\n', " ").trim())
        }
        sidecars_healthy(self.install, started)
    }

    fn models_in(&self) -> anyhow::Result<()> {
        let store = self.install.models();
        let staged = ragon_node_package::models::staged(&store).map_err(anyhow::Error::msg)?;
        ragon_node_package::models::apply(&store, &staged).map_err(anyhow::Error::msg)
    }

    fn models_back(&self) -> anyhow::Result<()> {
        ragon_node_package::models::rollback(&self.install.models()).map(|_| ()).map_err(anyhow::Error::msg)
    }

    fn models_done(&self) -> anyhow::Result<()> {
        ragon_node_package::models::commit(&self.install.models()).map_err(anyhow::Error::msg)
    }

    fn sidecar_check(&self) -> anyhow::Result<()> {
        let bin = self.install.staging().join("bin");
        if described_sidecars(&bin)?.0.is_empty() {
            return Ok(());
        }
        let (exe, state) = (bin.join("ragon.exe"), self.install.state_dir.display().to_string());
        let args = ["server", "sidecar", "check", "--name", self.install.service.as_str(), "--state-dir", state.as_str()];
        let output = std::process::Command::new(&exe).args(args).output().with_context(|| format!("could not run {}", exe.display()))?;
        // A version from before the check answers with the usage: it is updated to as before.
        if output.status.code() == Some(2) && output.stderr.starts_with(b"usage:") {
            return Ok(());
        }
        succeeded(output).with_context(|| {
            let settings = self.install.state_dir.with_file_name(ragon_supervisor::sidecar::SETTINGS_FILE);
            format!("the new version refuses this node's sidecars as they are set up; correct {} and run `ragon update` again", settings.display())
        })
    }

    fn sidecar_prepare(&self) -> anyhow::Result<()> {
        if described_sidecars(&self.install.current().join("bin"))?.0.is_empty() {
            return Ok(());
        }
        let state = self.install.state_dir.display().to_string();
        let args = ["sidecar", "prepare", "--name", self.install.service.as_str(), "--state-dir", state.as_str()];
        succeeded(self.server(&args)?).with_context(|| {
            format!("{} server {} (from an elevated shell) prepares them", self.install.ragon().display(), args.join(" "))
        })
    }

    fn hold_sidecars(&self) -> anyhow::Result<Option<ragon_supervisor::cli::StateLock>> {
        ragon_supervisor::cli::hold_folders(&self.install.state_dir).map(Some).map_err(anyhow::Error::msg)
    }

    fn sidecar_restore(&self) -> anyhow::Result<()> {
        // Here and not by the restored tree's ragon, which may be from before this: the failed tree's
        // `prepare` may have been cut off, and a sidecar that starts makes its folder again, empty.
        let prepared = self.install.root.join("failed").join("bin").join("sidecars");
        if prepared.join(ragon_node_package::manifest::POLICY).is_file() {
            let back = ragon_supervisor::sidecar_run::put_folders_back(&self.install.service, &self.install.state_dir, &prepared);
            for line in back.map_err(anyhow::Error::msg).context("a sidecar's folder that the update had set aside could not be put back")? {
                self.tell(&line);
            }
        }
        let state = self.install.state_dir.display().to_string();
        if !described_sidecars(&self.install.current().join("bin"))?.0.is_empty() {
            let args = ["sidecar", "firewall", "--name", self.install.service.as_str(), "--state-dir", state.as_str()];
            return succeeded(self.server(&args)?).with_context(|| {
                format!("{} server {} (from an elevated shell) makes them", self.install.ragon().display(), args.join(" "))
            });
        }
        // A tree from before the sidecars: its ragon has no `server sidecar firewall`. Put back
        // after a tree that had sidecars (in `failed` until this has succeeded), that tree's ragon
        // removes the rules it made, through the supervisor's own command: given a descriptor folder
        // that holds its policy alone, it makes no rule and removes every one under the service's
        // sidecar prefix. A launcher that does not work may be why that tree failed: then this program,
        // the updater, runs the same command. When both fail the folder stays with `failed`, for the retry.
        let newer = self.install.root.join("failed").join("bin");
        let policy = newer.join("sidecars").join(ragon_node_package::manifest::POLICY);
        if !policy.is_file() {
            return Ok(());
        }
        let none = self.install.root.join("sidecars-none");
        let _ = std::fs::remove_dir_all(&none);
        std::fs::create_dir_all(&none).with_context(|| format!("could not make {}", none.display()))?;
        std::fs::copy(&policy, none.join(ragon_node_package::manifest::POLICY)).with_context(|| format!("could not copy {}", policy.display()))?;
        let (exe, dir) = (newer.join("ragon.exe"), none.display().to_string());
        let args = ["server", "sidecar", "firewall", "--name", self.install.service.as_str(), "--state-dir", state.as_str(), "--sidecars-dir", dir.as_str()];
        let retry = || format!("{} {} (from an elevated shell) removes them", exe.display(), args.join(" "));
        let run = |exe: &Path| {
            let output = std::process::Command::new(exe).args(args).output();
            output.with_context(|| format!("could not run {}", exe.display())).and_then(succeeded)
        };
        run(&exe)
            .or_else(|error| {
                let own = std::env::current_exe().unwrap_or_default();
                run(&own).map_err(|again| anyhow::anyhow!("{error:#}; and with {}: {again:#}", own.display()))
            })
            .with_context(retry)?;
        let _ = std::fs::remove_dir_all(&none);
        Ok(())
    }
}

/// A command's exit: its stderr as the error when it failed.
fn succeeded(output: std::process::Output) -> anyhow::Result<()> {
    if output.status.success() { Ok(()) } else { bail!("{}", String::from_utf8_lossy(&output.stderr).trim()) }
}

/// The sidecars a tree describes (`bin\sidecars\<id>.json`, the node policy aside): their ids and
/// the wait their starts allow. None for a tree from before the sidecars (no such folder); a folder
/// that cannot be read is an error, never an empty list.
pub fn described_sidecars(bin: &Path) -> anyhow::Result<(Vec<String>, std::time::Duration)> {
    let found = sidecar_descriptors(bin)?;
    let limit = ragon_node_package::health::limit_for(&found);
    Ok((found.into_iter().map(|d| d.id).collect(), limit))
}

/// Whether the tree with the programs `bin` describes sidecars and has the program of each: a
/// description without its program starts nothing. A program outside the tree is the system's own.
/// The archive's list in the tree also names a sidecar that is gone with its description. A tree
/// without the list, from an updater that did not keep it, cannot be told whole: the archive of its
/// release is installed once more, which writes it (tracker #3731).
pub fn sidecars_whole(bin: &Path) -> anyhow::Result<bool> {
    let found = sidecar_descriptors(bin)?;
    let tree = bin.parent().unwrap_or(bin);
    if ragon_node_package::manifest::whole(tree).map_err(anyhow::Error::msg)? != Some(true) {
        return Ok(false);
    }
    Ok(programs_there(tree, &found))
}

fn programs_there(tree: &Path, found: &[ragon_node_package::manifest::DescriptorRef]) -> bool {
    !found.is_empty() && found.iter().all(|d| d.program_path().map_or(true, |program| tree.join(program).is_file()))
}

fn sidecar_descriptors(bin: &Path) -> anyhow::Result<Vec<ragon_node_package::manifest::DescriptorRef>> {
    let dir = bin.join("sidecars");
    let mut found = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => Some(entries),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("could not read the sidecar descriptors in {}", dir.display())),
    };
    for entry in entries.into_iter().flatten() {
        let entry = entry.with_context(|| format!("could not read the sidecar descriptors in {}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".json") || name == ragon_node_package::manifest::POLICY {
            continue;
        }
        let text = std::fs::read_to_string(entry.path()).with_context(|| format!("could not read {}", entry.path().display()))?;
        found.push(ragon_node_package::manifest::DescriptorRef::parse(&text, &name).map_err(anyhow::Error::msg)?);
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(found)
}

/// Every sidecar of the running tree healthy in the supervisor's state file, written after
/// `started` (a file the stopped version left behind does not count).
fn sidecars_healthy(install: &NodeInstall, started: std::time::SystemTime) -> anyhow::Result<()> {
    let probe = ragon_node_package::health::NodeProbe::new(&install.state_dir, &install.ragon());
    sidecars_healthy_with(install, &probe, started)
}

/// [`sidecars_healthy`] through `probe` (the tests pass a scripted supervisor).
fn sidecars_healthy_with(install: &NodeInstall, probe: &dyn ragon_node_package::health::Probe, started: std::time::SystemTime) -> anyhow::Result<()> {
    let (ids, limit) = described_sidecars(&install.current().join("bin"))?;
    if ids.is_empty() {
        return Ok(());
    }
    ragon_node_package::health::wait_healthy(probe, &ids, started, limit).map_err(|e| anyhow::anyhow!("sidecars {e}"))
}

/// The system's `tar` (bsdtar reads zip): the one in System32, not whatever is first on PATH.
fn system_tar() -> std::io::Result<ragon_safegit::programs::Given> {
    if cfg!(windows) { ragon_safegit::programs::given(ragon_safegit::programs::system("tar.exe")) } else { Ok(ragon_safegit::programs::start("tar")) }
}

/// Seconds the new version has to be healthy: `RAGON_NODE_UPDATE_WAIT_S`, else ten minutes, the
/// supervisor's own limit for an engine that loads a model (core.rs).
pub fn wait_seconds() -> u64 {
    std::env::var("RAGON_NODE_UPDATE_WAIT_S").ok().and_then(|v| v.parse().ok()).filter(|&s| s > 0).unwrap_or(600)
}

/// Unpacks a zip with the system's `tar` (bsdtar reads zip), after checking its listing.
pub fn extract_zip(zip: &Path, dest: &Path) -> anyhow::Result<()> {
    let listing = system_tar().and_then(|mut tar| tar.arg("-tf").arg(zip).output()).context("could not run tar")?;
    if !listing.status.success() {
        bail!("{} is not a readable zip", zip.display());
    }
    if !entries_safe(&String::from_utf8_lossy(&listing.stdout)) {
        bail!("{} has an entry outside its folder; nothing was installed", zip.display());
    }
    std::fs::create_dir_all(dest)?;
    let status = system_tar().and_then(|mut tar| tar.arg("-xf").arg(zip).arg("-C").arg(dest).status()).context("could not run tar")?;
    if !status.success() {
        bail!("could not unpack {}", zip.display());
    }
    Ok(())
}

/// The node's engine asset in a release: `ragon-engine-<version>-windows-gfx1151.zip`.
pub fn engine_asset(tag: &str) -> String {
    format!("ragon-engine-{}-windows-gfx1151.zip", tag.trim_start_matches('v'))
}

/// The node's sidecar archive in a release: `ragon-sidecars-<version>-windows-x86_64.zip`.
pub fn sidecar_asset(tag: &str) -> String {
    ragon_node_package::manifest::archive_name(tag, "windows-x86_64")
}

/// Whether the update to `tag` takes the release's sidecar archive, decided before anything is
/// downloaded or stopped: an archive the signed sums list must be in the release, an archive in the
/// release must be in the sums, and a release with neither may not replace a tree that runs
/// sidecars (the update would drop them with nothing left to prove healthy).
pub fn sidecar_plan(install: &NodeInstall, tag: &str, carried: bool, listed: bool) -> anyhow::Result<bool> {
    let asset = sidecar_asset(tag);
    match (carried, listed) {
        (true, true) => Ok(true),
        (false, true) => bail!("SHA256SUMS lists {asset}, but release {tag} does not carry it; the node was not updated"),
        (true, false) => bail!("SHA256SUMS has no checksum for {asset}; the node was not updated"),
        (false, false) => {
            let (running, _) = described_sidecars(&install.current().join("bin"))?;
            if !running.is_empty() {
                bail!(
                    "release {tag} carries no sidecar archive ({asset}), and this node runs sidecars ({}): the update \
                     would remove them, so the node was not updated",
                    running.join(", ")
                );
            }
            Ok(false)
        }
    }
}

/// A node already on `tag` whose tree describes no sidecars, or lacks a file of one, while the release has its sidecar
/// archive (`carried`: in its assets or listed in its signed sums; `ragon update` asks before the
/// sums with `true` and decides after them): the state the updater from before the sidecars leaves (it staged the client and the
/// engine and recorded the tag). `ragon update` then updates the node to the same tag, which adds
/// the signed archive through the same checks and swap. A descriptor folder that cannot be read
/// counts as lacking them, so the update runs and reports the error.
pub fn lacks_release_sidecars(install: &NodeInstall, tag: &str, carried: bool) -> bool {
    carried
        && install.tag.trim_start_matches('v') == tag.trim_start_matches('v')
        && sidecars_whole(&install.current().join("bin")).map_or(true, |whole| !whole)
}

/// Keeps the models of a fresh install whose journal is still pending: `install.ps1` settled it only once the
/// engine was healthy, and a new node has no weights yet (tracker #6455). Only a journal with nothing to put back
/// and every added model in place is settled, over a tree that has its sidecars and beside no version of an
/// interrupted or failed update (`previous`, `failed`). Any other journal stays, and [`check_sidecars`] refuses
/// the update. [`update`] holds the node's destination lock here: without it the journal read and the one removed,
/// with the models beside it, could be two different updates'.
fn settle_fresh_models(install: &NodeInstall) -> anyhow::Result<()> {
    let (store, tree) = (install.models(), install.current());
    let updated = [install.previous(), install.root.join("failed")].iter().any(|dir| dir.try_exists().unwrap_or(true));
    if updated || !ragon_node_package::models::only_added(&store) {
        return Ok(());
    }
    // A tree from before the archive's list was kept has none; its programs are there or not.
    let listed = matches!(ragon_node_package::manifest::whole(&tree), Ok(None | Some(true)));
    if listed && sidecar_descriptors(&tree.join("bin")).is_ok_and(|found| programs_there(&tree, &found)) {
        ragon_node_package::models::commit(&store).map_err(|e| anyhow::anyhow!("{e}; the node was not updated"))?;
    }
    Ok(())
}

/// Checks the sidecar archive (its bytes at `zip`) whole, writing nothing: no earlier update's
/// models pending, its checksum in the signed sums, its listing against its manifest, and a release
/// payload (at least one sidecar and the node policy, so an empty archive cannot replace a tree's
/// sidecars with none).
pub fn check_sidecars(install: &NodeInstall, zip: &Path, asset: &str, all_sums: &[u8]) -> anyhow::Result<()> {
    if ragon_node_package::models::pending(&install.models()) {
        bail!(
            "an earlier update's sidecar models were neither kept nor rolled back ({}); the node was not updated",
            install.models().display()
        );
    }
    ragon_node_package::archive::check_sums(zip, &String::from_utf8_lossy(all_sums), asset)
        .map_err(|e| anyhow::anyhow!("{e}; the node was not updated"))?;
    ragon_node_package::archive::open(zip).map(|_| ()).map_err(|e| anyhow::anyhow!("{asset}: {e}; the node was not updated"))
}

/// [`check_sidecars`], then unpacks the archive: programs and descriptors into `staging\bin`, new
/// or changed models into the store's `.incoming`. On an error nothing but the staging tree has
/// changed.
pub fn stage_sidecars(install: &NodeInstall, zip: &Path, asset: &str, all_sums: &[u8]) -> anyhow::Result<()> {
    check_sidecars(install, zip, asset, all_sums)?;
    unpack_sidecars(install, zip)
}

fn unpack_sidecars(install: &NodeInstall, zip: &Path) -> anyhow::Result<()> {
    ragon_node_package::archive::stage(zip, &install.staging(), &install.models())
        .map(|staged| {
            println!(
                "  sidecars {}: {} model(s) to put in place, {} already there",
                staged.manifest.sidecars.join(", "),
                staged.incoming.len(),
                staged.unchanged.len()
            )
        })
        .map_err(|e| anyhow::anyhow!("{e}; the node was not updated"))
}

/// Puts release `tag` into [`NodeInstall::staging`], and new or changed models of its sidecars into the
/// store's `.incoming`: the engine zip is checked against the release's signed `SHA256SUMS`
/// (`all_sums`), `binaries` are the release's own command binaries for this machine (downloaded and
/// checked against the signed sums by the caller, never copied from a client folder the user can
/// write). An error leaves neither. Needs an elevated shell, since `%ProgramFiles%` is not writable by
/// users.
async fn stage_release<F, Fut>(
    install: &NodeInstall,
    tag: &str,
    assets: &std::collections::HashMap<&str, &str>,
    download: &F,
    all_sums: &[u8],
    binaries: &[(String, Vec<u8>)],
    before_staging: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    if !binaries.iter().any(|(name, _)| name == "ragon.exe") {
        bail!("release {tag} carries no ragon.exe for this machine; the node was not updated");
    }
    let asset = engine_asset(tag);
    if !assets.contains_key(asset.as_str()) {
        bail!("release {tag} carries no {asset}; the node was not updated");
    }
    let mut sums = crate::update::parse_sums(&String::from_utf8_lossy(all_sums));
    let sidecars = sidecar_asset(tag);
    let with_sidecars = sidecar_plan(install, tag, assets.contains_key(sidecars.as_str()), sums.contains_key(&sidecars))?;
    let expected = sums
        .remove(&asset)
        .with_context(|| format!("SHA256SUMS has no checksum for {asset}; the node was not updated"))?;
    let zip_bytes = download(asset.clone()).await.with_context(|| {
        format!("could not read {asset} for release {tag}, so check the connection and retry")
    })?;
    if crate::update::hex_sha256(&zip_bytes) != expected {
        bail!("{asset} does not match its checksum in SHA256SUMS; the node was not updated");
    }
    // A release from before the sidecars carries no archive: a node without sidecars is updated
    // without them (sidecar_plan refused the rest).
    let sidecar_bytes = match with_sidecars {
        true => {
            let bytes = download(sidecars.clone()).await.with_context(|| {
                format!("could not read {sidecars} for release {tag}, so check the connection and retry")
            })?;
            let expected = sums.get(&sidecars).context("the signed sums lost the sidecar checksum")?;
            anyhow::ensure!(
                crate::update::hex_sha256(&bytes) == *expected,
                "{sidecars} does not match its checksum in SHA256SUMS; the node was not updated"
            );
            Some(bytes)
        }
        false => None,
    };
    before_staging()?;
    let staging = install.staging();
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(staging.join("bin")).with_context(|| {
        format!("could not write under {}: run `ragon update` from an elevated shell (Run as administrator)", install.root.display())
    })?;
    let zip_path = install.root.join("staging.zip");
    std::fs::write(&zip_path, &zip_bytes)?;
    let sidecar_path = install.root.join("staging-sidecars.zip");
    let staged = (|| -> anyhow::Result<()> {
        // The sidecar archive is checked whole first: an empty or incomplete one stops here,
        // before anything is unpacked and long before the service is stopped.
        if let Some(bytes) = &sidecar_bytes {
            std::fs::write(&sidecar_path, bytes)?;
            settle_fresh_models(install)?;
            check_sidecars(install, &sidecar_path, &sidecars, all_sums)?;
        }
        for (name, binary) in binaries {
            std::fs::write(staging.join("bin").join(name), binary)?;
        }
        extract_zip(&zip_path, &staging.join("engine"))?;
        if sidecar_bytes.is_some() {
            unpack_sidecars(install, &sidecar_path)?;
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(&zip_path);
    let _ = std::fs::remove_file(&sidecar_path);
    if let Err(error) = staged {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    Ok(())
}

/// Puts release `tag` into `copy`, the copy of the installed version that `ragon update` works in on a
/// machine that keeps its previous version: its folder `node` is then the tree of that release. `live` is
/// the node of this machine. Stops and starts nothing.
pub async fn put_into_copy<F, Fut>(
    copy: &Path,
    live: &NodeInstall,
    tag: &str,
    assets: &std::collections::HashMap<&str, &str>,
    download: &F,
    all_sums: &[u8],
    binaries: &[(String, Vec<u8>)],
) -> anyhow::Result<()>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    // The same folders as in an installed node, so the same checks and the same unpacking. The model
    // store among them holds only the models of this version's sidecars: the live one belongs to no
    // version, and the installed version still needs its own.
    let root = copy.join(".node");
    let install = NodeInstall { state_dir: root.join("state"), root, ..live.clone() };
    let (node, kept, store) = (copy.join("node"), copy.join(ragon_update_rollback::SIDECAR_MODELS), install.models());
    std::fs::create_dir(&install.root)?;
    std::fs::rename(&node, install.current())?;
    if kept.exists() {
        std::fs::rename(&kept, &store)?;
    }
    stage_release(&install, tag, assets, download, all_sums, binaries, || Ok(())).await?;
    let new = ragon_node_package::models::staged(&store).map_err(anyhow::Error::msg)?;
    ragon_node_package::models::apply(&store, &new).map_err(anyhow::Error::msg)?;
    ragon_node_package::models::commit(&store).map_err(anyhow::Error::msg)?;
    std::fs::rename(install.staging(), &node)?;
    // A model that no sidecar of the release names stays behind.
    let mut wanted = ragon_update_rollback::sidecar_models(&node.join("bin").join("sidecars"));
    wanted.extend(new.iter().filter_map(|model| model.split('/').next()).map(str::to_string));
    for item in std::fs::read_dir(&store).into_iter().flatten() {
        let item = item?;
        if wanted.iter().any(|name| item.file_name() == name.as_str()) {
            std::fs::create_dir_all(&kept)?;
            std::fs::rename(item.path(), kept.join(item.file_name()))?;
        }
    }
    std::fs::remove_dir_all(&install.root)?;
    Ok(())
}

/// Updates the node to release `tag`: [`stage_release`] puts it beside the live tree, and [`swap`] does
/// the rest.
pub async fn update<F, Fut>(
    install: &NodeInstall,
    tag: &str,
    assets: &std::collections::HashMap<&str, &str>,
    download: &F,
    all_sums: &[u8],
    binaries: &[(String, Vec<u8>)],
) -> anyhow::Result<()>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    refuse_node_own(&std::env::current_exe()?, install)?;
    let _lock = crate::update::acquire_destination_lock(&install.root)?;
    let record = std::fs::read_to_string(install.root.join(RECORD))?;
    anyhow::ensure!(
        parse_record(&record, &install.root).as_ref() == Some(install),
        "the node installation changed during update preflight; run `ragon update` again"
    );
    let host = CommandHost { install, wait_s: wait_seconds() };
    stage_release(install, tag, assets, download, all_sums, binaries, || {
        recover_swap(install, &host).context("could not recover the interrupted node update")
    }).await?;
    let outcome = swap(install, &host, tag);
    if outcome.is_err() {
        let _ = std::fs::remove_dir_all(install.staging());
        let _ = std::fs::remove_dir_all(install.models().join(ragon_node_package::models::INCOMING));
    }
    match outcome? {
        Outcome::Updated => {
            println!("✅ node updated to {tag}; the previous version is kept in {}", install.previous().display());
            Ok(())
        }
        Outcome::RolledBack { reason, restarted } => bail!(
            "the node did not come up healthy on {tag} ({reason}); rolled back to {}{}",
            install.tag,
            if restarted { ", running again" } else { ", but it did not start: run `ragon server status`" }
        ),
    }
}

#[cfg(all(test, windows))]
mod native_proof;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn check_pages_recognizes_running_night_worker() {
        use ragon_web_server::page_process::{Answer, Held, Listed, Machine, node::Node};
        use std::{collections::BTreeSet, io};

        struct Processes(Vec<u32>);

        impl Machine for Processes {
            fn hold(&self, _: u32) -> io::Result<Option<Box<dyn Held>>> {
                // A service process may be listed even when this open is refused.
                Err(io::ErrorKind::PermissionDenied.into())
            }

            fn processes(&self) -> io::Result<Vec<Listed>> {
                Ok(self.0.iter().map(|&pid| Listed { pid, parent: 0, started: 0, name: "ragon.exe".into() }).collect())
            }

            fn account(&self) -> io::Result<String> {
                Ok("fixture".into())
            }

            fn listens(&self, _: u32, _: u16) -> io::Result<bool> {
                unreachable!("no web server record")
            }

            fn answers(&self, _: &Path, _: u16) -> Option<Answer> {
                unreachable!("no web server record")
            }

            fn programs(&self, _: &Path) -> io::Result<BTreeSet<String>> {
                Ok(BTreeSet::from(["ragon.exe".into()]))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let services = || page_service_pids("ragon-node", |name| {
            Ok(match name {
                "ragon-node" => 10,
                "ragon-node-jobs" => 11,
                "ragon-node-night" => 12,
                _ => 0,
            })
        });
        let known = Processes(vec![10, 11, 12]);
        let node = Node {
            root: dir.path(),
            state: dir.path(),
            task: None,
            services: &services,
            own: 1,
            machine: &known,
            shell: &|_| unreachable!("no web task"),
            pause: Duration::ZERO,
        };
        let unknown = Processes(vec![10, 11, 12, 13]);
        let why = Node { machine: &unknown, ..node }.look().err().expect("unrelated process blocks the update");
        assert!(why.contains("process 13"), "{why}");
        assert!(node.look().is_ok(), "{:?}", node.look().err());
    }

    struct FakeHost<'a> {
        install: &'a NodeInstall,
        jobs: usize,
        /// Starts that fail, by call number (1-based).
        failing_starts: Vec<usize>,
        /// The model server is stopped and a later part of the stop fails, as the Advisor's service.
        failing_stop: bool,
        /// Renames that fail, by call number (1-based).
        failing_renames: Vec<usize>,
        interrupt_after_rename: Option<usize>,
        interrupt_at: Option<&'static str>,
        renames: RefCell<usize>,
        calls: RefCell<Vec<String>>,
        /// The model hooks, run for real against the install's store when `real_models`.
        real_models: bool,
        failing_models_in: bool,
        model_calls: RefCell<Vec<&'static str>>,
        /// Whether `failed` was there at each restore call.
        failed_at_restore: RefCell<Vec<bool>>,
        failing_prepare: bool,
        failing_restore: bool,
        failing_end: bool,
        /// Another account's program runs from the folder.
        foreign_program: bool,
        /// What runs on the machine, as the web crate's own rule looks at it.
        running: Option<Running>,
        /// The state of the Advisor's service, None when it cannot be read.
        advisor: std::cell::Cell<Option<&'static str>>,
        /// The states it goes through once its start was accepted; None: the start is refused.
        advisor_start: Option<Vec<Option<&'static str>>>,
        /// What is still to come of them.
        advisor_next: RefCell<Vec<Option<&'static str>>>,
        /// The lines for the person beside the outcome.
        told: RefCell<Vec<String>>,
        /// What was done to the web pages, each after the last call before it.
        page_calls: RefCell<Vec<String>>,
        /// At which steps no other run could begin on the sidecars' folders.
        kept_off: RefCell<Vec<String>>,
    }

    use ragon_web_server::page_process::{Answer, Facts, Held, Listed, Machine, node::Node};

    /// A machine on which one program runs, from this path; its links are the disk's own.
    #[derive(Clone)]
    struct Running(PathBuf);

    impl Held for Running {
        fn facts(&self) -> std::io::Result<Facts> {
            Ok(Facts { started: 500, parent: 1, owner: "S-1-5-21-1".into(), image: self.0.clone() })
        }
        fn gone(&self) -> bool {
            false
        }
        fn end(&self, _wait: Duration) -> std::io::Result<()> {
            panic!("it was ended")
        }
    }

    impl Machine for Running {
        fn hold(&self, pid: u32) -> std::io::Result<Option<Box<dyn Held>>> {
            Ok((pid == 10).then(|| Box::new(self.clone()) as Box<dyn Held>))
        }
        fn processes(&self) -> std::io::Result<Vec<Listed>> {
            Ok(vec![Listed { pid: 10, parent: 1, started: 500, name: "ragon.exe".into() }])
        }
        fn account(&self) -> std::io::Result<String> {
            Ok("S-1-5-21-1".into())
        }
        fn listens(&self, _pid: u32, _port: u16) -> std::io::Result<bool> {
            Ok(false)
        }
        fn answers(&self, _state: &Path, _port: u16) -> Option<Answer> {
            None
        }
        fn programs(&self, _root: &Path) -> std::io::Result<std::collections::BTreeSet<String>> {
            Ok(["ragon.exe".to_string()].into())
        }
    }

    impl Running {
        fn look(&self, install: &NodeInstall) -> anyhow::Result<()> {
            let node = Node {
                root: &install.root,
                state: &install.root.join("web"),
                task: None,
                services: &|| Ok(Vec::new()),
                own: 1,
                machine: self,
                shell: &|_| panic!("no task is asked about"),
                pause: Duration::ZERO,
            };
            node.look().map(drop).map_err(anyhow::Error::msg)
        }
    }

    impl FakeHost<'_> {
        fn look_at_the_folders(&self, step: &str) {
            if ragon_supervisor::cli::hold_folders(&self.install.state_dir).is_err() {
                self.kept_off.borrow_mut().push(step.to_string());
            }
        }
        fn note(&self, what: &str) {
            let after = self.calls.borrow().last().cloned().unwrap_or_default();
            self.page_calls.borrow_mut().push(format!("{what} after {after}"));
        }
    }

    impl NodeHost for FakeHost<'_> {
        fn jobs_in_flight(&self) -> anyhow::Result<usize> {
            self.calls.borrow_mut().push("jobs".into());
            Ok(self.jobs)
        }
        fn stop(&self) -> anyhow::Result<()> {
            self.calls.borrow_mut().push("stop".into());
            if self.failing_stop {
                bail!("the Advisor's service did not stop");
            }
            if self.advisor.get() != Some("absent") {
                self.advisor.set(Some("stopped"));
            }
            Ok(())
        }
        fn check_pages(&self) -> anyhow::Result<()> {
            if let Some(running) = &self.running {
                return running.look(self.install);
            }
            if self.foreign_program { bail!("programs run from the node's folder") } else { Ok(()) }
        }
        fn end_pages(&self, pages: &mut Vec<Page>) -> anyhow::Result<()> {
            self.note("end pages");
            if self.failing_end {
                bail!("the process 10 could not be ended");
            }
            if pages.is_empty() {
                pages.push(Page { lan: true, port: 3100, task: None });
            }
            Ok(())
        }
        fn advisor_state(&self) -> anyhow::Result<&'static str> {
            let mut next = self.advisor_next.borrow_mut();
            if !next.is_empty() {
                self.advisor.set(next.remove(0));
            }
            self.advisor.get().context("the service manager does not answer")
        }
        fn start_advisor(&self) -> anyhow::Result<()> {
            let version = std::fs::read_to_string(self.install.current().join("bin/ragon.exe")).unwrap_or_default();
            self.note(&format!("advisor from {version}"));
            *self.advisor_next.borrow_mut() = self.advisor_start.clone().context("access is denied")?;
            Ok(())
        }
        fn pause(&self, _time: Duration) {}
        fn tell(&self, line: &str) {
            self.told.borrow_mut().push(line.to_string());
        }
        fn start_pages(&self, pages: &[Page]) {
            self.note(&format!("pages again {}", pages.len()));
        }
        fn start_healthy(&self) -> anyhow::Result<()> {
            let number = self.calls.borrow().iter().filter(|c| c.starts_with("start")).count() + 1;
            let version = std::fs::read_to_string(self.install.current().join("bin/ragon.exe")).unwrap_or_default();
            self.calls.borrow_mut().push(format!("start {version}"));
            self.look_at_the_folders(&format!("start {version}"));
            if self.failing_starts.contains(&number) { bail!("not healthy") } else { Ok(()) }
        }
        fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
            *self.renames.borrow_mut() += 1;
            if self.failing_renames.contains(&self.renames.borrow()) {
                return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "in use"));
            }
            std::fs::rename(from, to)?;
            if self.interrupt_after_rename == Some(*self.renames.borrow()) {
                std::panic::resume_unwind(Box::new("fixture interrupted the swap"));
            }
            Ok(())
        }
        fn models_in(&self) -> anyhow::Result<()> {
            self.model_calls.borrow_mut().push("in");
            if self.failing_models_in {
                bail!("a model is in use");
            }
            if self.real_models {
                let store = self.install.models();
                let staged = ragon_node_package::models::staged(&store).map_err(anyhow::Error::msg)?;
                ragon_node_package::models::apply(&store, &staged).map_err(anyhow::Error::msg)?;
            }
            if self.interrupt_at == Some("models published") {
                std::panic::resume_unwind(Box::new("fixture interrupted the swap"));
            }
            Ok(())
        }
        fn models_back(&self) -> anyhow::Result<()> {
            self.model_calls.borrow_mut().push("back");
            if self.real_models {
                ragon_node_package::models::rollback(&self.install.models()).map_err(anyhow::Error::msg)?;
            }
            Ok(())
        }
        fn sidecar_prepare(&self) -> anyhow::Result<()> {
            self.model_calls.borrow_mut().push("prepare");
            if self.failing_prepare { bail!("C:\\ProgramData\\Ragon\\voice: the access list is not private") } else { Ok(()) }
        }
        fn sidecar_restore(&self) -> anyhow::Result<()> {
            self.model_calls.borrow_mut().push("restore");
            self.failed_at_restore.borrow_mut().push(self.install.root.join("failed").exists());
            self.look_at_the_folders("restore");
            if self.failing_restore { bail!("the firewall service is not running") } else { Ok(()) }
        }
        fn hold_sidecars(&self) -> anyhow::Result<Option<ragon_supervisor::cli::StateLock>> {
            ragon_supervisor::cli::hold_folders(&self.install.state_dir).map(Some).map_err(anyhow::Error::msg)
        }
        fn models_done(&self) -> anyhow::Result<()> {
            self.model_calls.borrow_mut().push("done");
            if self.interrupt_at == Some("tag committed") {
                std::panic::resume_unwind(Box::new("fixture interrupted the swap"));
            }
            if self.real_models {
                ragon_node_package::models::commit(&self.install.models()).map_err(anyhow::Error::msg)?;
            }
            Ok(())
        }
    }

    fn node(name: &str) -> NodeInstall {
        let root = std::env::temp_dir().join(format!("ragon-node-update-{name}-{}", std::process::id())).join("Ragon");
        let _ = std::fs::remove_dir_all(&root);
        let install = NodeInstall {
            root: root.clone(),
            tag: "v0.9.9".into(),
            service: "ragon-node".into(),
            port: 8000,
            state_dir: root.join("state"),
            jobs_dir: None,
        };
        for (dir, version) in [(install.current(), "old"), (install.staging(), "new")] {
            std::fs::create_dir_all(dir.join("bin")).unwrap();
            std::fs::create_dir_all(dir.join("engine")).unwrap();
            std::fs::write(dir.join("bin/ragon.exe"), version).unwrap();
            std::fs::write(dir.join("engine/ragon-serve.exe"), version).unwrap();
        }
        std::fs::write(
            root.join(RECORD),
            format!(
                "tag=v0.9.9\r\nservice=ragon-node\r\ncreated=user:RagonJob\r\nport=8000\r\nstate={}\r\n",
                install.state_dir.display()
            ),
        )
        .unwrap();
        install
    }

    fn host<'a>(install: &'a NodeInstall, jobs: usize, failing: &[usize]) -> FakeHost<'a> {
        FakeHost {
            install,
            jobs,
            failing_starts: failing.to_vec(),
            failing_stop: false,
            failing_renames: Vec::new(),
            interrupt_after_rename: None,
            interrupt_at: None,
            renames: RefCell::new(0),
            calls: RefCell::new(Vec::new()),
            real_models: false,
            failing_models_in: false,
            model_calls: RefCell::new(Vec::new()),
            failed_at_restore: RefCell::new(Vec::new()),
            failing_prepare: false,
            failing_restore: false,
            failing_end: false,
            foreign_program: false,
            running: None,
            advisor: std::cell::Cell::new(Some("absent")),
            advisor_start: None,
            advisor_next: RefCell::default(),
            told: RefCell::default(),
            page_calls: RefCell::default(),
            kept_off: RefCell::default(),
        }
    }

    #[test]
    fn retry_clears_swap_journal_when_restored_old_version_cannot_start() {
        for (name, renames, starts) in [
            ("old-version-unhealthy", &[][..], &[1, 2][..]),
            ("first-rename-failed", &[1][..], &[1][..]),
            ("second-rename-failed", &[2][..], &[1][..]),
        ] {
            let install = node(name);
            let mut updating = host(&install, 0, starts);
            updating.failing_renames = renames.to_vec();
            let outcome = swap(&install, &updating, "v0.9.10");
            if renames.is_empty() {
                assert!(matches!(outcome.unwrap(), Outcome::RolledBack { restarted: false, .. }));
            } else {
                assert!(outcome.unwrap_err().to_string().contains("the old version did not start"));
            }
            assert_eq!(std::fs::read(install.ragon()).unwrap(), b"old");
            assert!(!install.root.join("failed").exists());
            assert!(!install.root.join(SWAP_RECORD).exists(), "{name}: swap journal still present");
            let retry = host(&install, 0, &[1]);
            preflight_node(&install, &retry).unwrap();
            assert_eq!(*retry.calls.borrow(), ["jobs"]);
        }
    }

    #[test]
    fn interrupted_recovery_clears_swap_journal_even_when_the_old_service_stays_down() {
        let install = node("interrupted-unhealthy-old-version");
        let mut updating = host(&install, 0, &[]);
        updating.interrupt_after_rename = Some(2);
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| swap(&install, &updating, "v0.9.10")));
        assert_eq!(interrupted.unwrap_err().downcast_ref::<&str>(), Some(&"fixture interrupted the swap"));

        let retry = host(&install, 0, &[1]);
        let error = preflight_node(&install, &retry).unwrap_err();
        assert!(format!("{error:#}").contains("not healthy"));
        assert_eq!(std::fs::read(install.ragon()).unwrap(), b"old");
        assert!(!install.root.join("failed").exists());
        assert!(!install.root.join(SWAP_RECORD).exists(), "swap journal still present");
        preflight_node(&install, &retry).unwrap();
        assert_eq!(retry.calls.borrow().iter().filter(|call| *call == "start old").count(), 1);
    }

    #[test]
    fn interrupted_recovery_does_not_start_the_node_until_its_sidecars_are_restored() {
        // As when a sidecar's folder is still set aside (`put_folders_back`): a start would make it
        // again, empty.
        let install = node("interrupted-sidecars-not-restored");
        let mut updating = host(&install, 0, &[]);
        updating.interrupt_after_rename = Some(2);
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| swap(&install, &updating, "v0.9.10")));
        assert_eq!(interrupted.unwrap_err().downcast_ref::<&str>(), Some(&"fixture interrupted the swap"));

        let mut stopped = host(&install, 0, &[]);
        stopped.failing_restore = true;
        for _ in 0..2 {
            let error = format!("{:#}", preflight_node(&install, &stopped).unwrap_err());
            assert!(error.contains("the firewall service is not running"), "{error}");
            assert!(!stopped.calls.borrow().iter().any(|call| call.starts_with("start")), "{:?}", stopped.calls.borrow());
            assert!(install.root.join("failed").exists() && install.root.join(SWAP_RECORD).exists(), "the retry needs both");
        }

        let retry = host(&install, 0, &[]);
        preflight_node(&install, &retry).unwrap();
        assert!(retry.calls.borrow().iter().any(|call| call == "start old"));
        assert!(!install.root.join("failed").exists() && !install.root.join(SWAP_RECORD).exists());
    }

    #[test]
    fn nobody_makes_a_sidecar_folder_anew_from_the_restoration_until_the_old_version_has_started() {
        // An update that was cut off and is recovered.
        let install = node("held-recovery");
        let mut updating = host(&install, 0, &[]);
        updating.interrupt_after_rename = Some(2);
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| swap(&install, &updating, "v0.9.10")));
        assert_eq!(interrupted.unwrap_err().downcast_ref::<&str>(), Some(&"fixture interrupted the swap"));
        let recovering = host(&install, 0, &[]);
        preflight_node(&install, &recovering).unwrap();
        assert_eq!(*recovering.kept_off.borrow(), ["restore", "start old"]);

        // One that is undone at once: its own preparation and start need the folders free.
        let install = node("held-rollback");
        let undoing = host(&install, 0, &[1]);
        let outcome = swap(&install, &undoing, "v0.9.10").unwrap();
        assert!(matches!(outcome, Outcome::RolledBack { restarted: true, .. }), "{outcome:?}");
        assert_eq!(*undoing.kept_off.borrow(), ["restore", "start old"]);
        ragon_supervisor::cli::hold_folders(&install.state_dir).expect("it is over");
    }

    #[test]
    fn a_sidecar_preparation_that_is_still_at_work_is_left_alone_and_the_old_version_is_not_started() {
        let busy = "another install or update is at work";
        let install = node("busy-recovery");
        let mut updating = host(&install, 0, &[]);
        updating.interrupt_after_rename = Some(2);
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| swap(&install, &updating, "v0.9.10")));
        assert_eq!(interrupted.unwrap_err().downcast_ref::<&str>(), Some(&"fixture interrupted the swap"));
        let at_work = ragon_supervisor::cli::hold_folders(&install.state_dir).unwrap();
        let recovering = host(&install, 0, &[]);
        for _ in 0..2 {
            let recovered = preflight_node(&install, &recovering);
            assert!(!recovering.calls.borrow().iter().any(|call| call.starts_with("start")), "{:?}", recovering.calls.borrow());
            let error = format!("{:#}", recovered.unwrap_err());
            assert!(error.contains(busy), "{error}");
            assert!(!recovering.model_calls.borrow().contains(&"restore"), "its folder was looked at");
            assert!(install.root.join("failed").exists() && install.root.join(SWAP_RECORD).exists(), "the retry needs both");
        }
        drop(at_work);
        preflight_node(&install, &recovering).unwrap();
        assert!(recovering.calls.borrow().iter().any(|call| call == "start old"));
        assert!(!install.root.join("failed").exists() && !install.root.join(SWAP_RECORD).exists());

        let install = node("busy-rollback");
        std::fs::create_dir_all(install.current().join("bin/sidecars")).unwrap();
        std::fs::write(install.current().join("bin/sidecars/voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
        let _at_work = ragon_supervisor::cli::hold_folders(&install.state_dir).unwrap();
        let undoing = host(&install, 0, &[1]);
        let Ok(Outcome::RolledBack { reason, restarted }) = swap(&install, &undoing, "v0.9.10") else { panic!("not undone") };
        assert!(!restarted && reason.contains(busy), "{reason}");
        assert!(!undoing.calls.borrow().iter().any(|call| call == "start old"), "{:?}", undoing.calls.borrow());
        assert!(install.root.join("failed").exists(), "the retry needs it");
    }

    #[cfg(unix)]
    #[test]
    fn the_installed_nodes_own_recovery_stops_before_the_start_while_a_sidecar_preparation_is_at_work() {
        // The real host, with launchers that log what they are asked.
        let install = running_node("busy-real-host");
        let log = install.root.join("calls.log");
        logging_ragon(&install.ragon(), &log);
        std::fs::create_dir_all(install.root.join("failed/bin")).unwrap();
        logging_ragon(&install.root.join("failed/bin/ragon.exe"), &log);
        std::fs::write(install.root.join(SWAP_RECORD), format!("{}\nfalse\n", "a".repeat(32))).unwrap();
        let host = CommandHost { install: &install, wait_s: 1 };
        let at_work = ragon_supervisor::cli::hold_folders(&install.state_dir).unwrap();
        let recovered = recover_swap(&install, &host);
        assert!(!log.exists(), "{}", std::fs::read_to_string(&log).unwrap());
        let error = format!("{:#}", recovered.unwrap_err());
        assert!(error.contains("another install or update is at work"), "{error}");
        drop(at_work);
        let _ = recover_swap(&install, &host);
        assert!(std::fs::read_to_string(&log).unwrap().starts_with("server start "));
    }

    #[test]
    fn interrupted_recovery_restarts_a_running_advisor_when_the_old_service_stays_down() {
        let install = node("interrupted-unhealthy-old-version-advisor");
        let mut updating = host(&install, 0, &[]);
        updating.advisor.set(Some("running"));
        updating.interrupt_after_rename = Some(2);
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| swap(&install, &updating, "v0.9.10")));
        assert_eq!(interrupted.unwrap_err().downcast_ref::<&str>(), Some(&"fixture interrupted the swap"));

        let mut retry = host(&install, 0, &[1]);
        retry.advisor.set(Some("stopped"));
        retry.advisor_start = Some(vec![Some("running")].into());
        let error = format!("{:#}", preflight_node(&install, &retry).unwrap_err());
        assert!(error.contains("not healthy"), "{error}");
        assert!(error.contains("the Advisor was started again"), "nothing says what became of the Advisor: {error}");
        let noted = retry.page_calls.borrow();
        assert!(noted.iter().any(|call| call.starts_with("advisor from old")), "{noted:?}");
        assert!(!install.root.join(SWAP_RECORD).exists(), "swap journal still present");
    }

    #[test]
    fn retry_recovers_interrupted_swap_before_refuse_busy() {
        let cases = [("interrupted-first-rename", 1), ("interrupted-publication", 2)];
        let receipts: Vec<_> = cases.into_iter().map(|(name, cut)| {
            let install = node(name);
            let mut updating = host(&install, 0, &[]);
            updating.interrupt_after_rename = Some(cut);
            let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| swap(&install, &updating, "v0.9.10")));
            assert_eq!(interrupted.unwrap_err().downcast_ref::<&str>(), Some(&"fixture interrupted the swap"));
            assert_eq!(std::fs::read(install.previous().join("bin/ragon.exe")).unwrap(), b"old");
            let retry = host(&install, 0, &[]);
            preflight_node(&install, &retry).unwrap();
            let version = std::fs::read(install.ragon()).ok();
            let calls = retry.calls.into_inner();
            std::fs::remove_dir_all(install.root.parent().unwrap()).unwrap();
            (cut, version, calls)
        }).collect();

        for (cut, version, calls) in receipts {
            assert_eq!(version.as_deref(), Some(&b"old"[..]), "last healthy tree restored after rename {cut}");
            assert_eq!(calls.last().map(String::as_str), Some("jobs"));
            assert!(calls.contains(&"start old".to_string()));
        }
    }

    #[test]
    fn retry_settles_the_model_journal_based_on_the_same_tag_swap_commit() {
        for (cut, tree, expected_model) in [
            ("models published", &b"old"[..], &b"model v1"[..]),
            ("tag committed", &b"new"[..], &b"model v2"[..]),
        ] {
            let install = node(cut);
            let store = install.models();
            let relative = "whisper/ggml-small.bin";
            let live = store.join(relative);
            let incoming = store.join(ragon_node_package::models::INCOMING).join(relative);
            for (file, model) in [(&live, b"model v1"), (&incoming, b"model v2")] {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, model).unwrap();
            }
            let mut updating = host(&install, 0, &[]);
            updating.real_models = true;
            updating.interrupt_at = Some(cut);
            let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| swap(&install, &updating, &install.tag)));
            assert_eq!(interrupted.unwrap_err().downcast_ref::<&str>(), Some(&"fixture interrupted the swap"));
            assert!(ragon_node_package::models::pending(&store));
            let mut retry = host(&install, 0, &[]);
            retry.real_models = true;
            preflight_node(&install, &retry).unwrap();
            assert_eq!(std::fs::read(install.ragon()).unwrap(), tree, "{cut}");
            assert_eq!(std::fs::read(live).unwrap(), expected_model, "{cut}");
            assert!(!ragon_node_package::models::pending(&store), "{cut}");
            assert!(!install.root.join(SWAP_RECORD).exists(), "{cut}");
            std::fs::remove_dir_all(install.root.parent().unwrap()).unwrap();
        }
    }

    /// A sidecar archive of one sidecar (`voice`) with one model whose bytes are `model`, packed
    /// by the release's own packer; returns its path.
    fn sidecar_archive(dir: &Path, model: &[u8]) -> PathBuf {
        let input = dir.join("in");
        let _ = std::fs::remove_dir_all(&input);
        for (rel, bytes) in [
            ("bin/sidecars/voice.json", &br#"{"schema":1,"id":"voice","label":"Voice","program":"voice\\ragon-voice.exe","start_timeout_s":40}"#[..]),
            ("bin/sidecars/policy.json", b"{}"),
            ("bin/voice/ragon-voice.exe", b"MZ voice"),
            ("models/whisper/ggml-small.bin", model),
        ] {
            let path = input.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let (bin, models) = (input.join("bin"), input.join("models"));
        let mut inputs = ragon_node_package::pack::Inputs::new("v0.9.11", "windows-x86_64", &bin);
        inputs.models = Some(&models);
        let zip = dir.join(sidecar_asset("v0.9.11"));
        ragon_node_package::pack::pack(&inputs, &zip).unwrap();
        zip
    }

    #[test]
    fn the_sidecar_archive_is_checked_against_sums_signed_with_a_test_key_and_staged() {
        use crate::release_signature::{self as sig, testing};
        let install = node("sidecars");
        let zip = sidecar_archive(&install.root, b"model v2");
        let asset = sidecar_asset("v0.9.11");
        let sums = format!("{}  {asset}\n", ragon_node_package::sha256_file(&zip).unwrap());
        // The release's sums signed as the release build signs them, with a key made here.
        let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let signature = testing::sign(sums.as_bytes(), &key, sig::RELEASE_NAMESPACE);
        let trusted = sig::parse_keys(&testing::key_line(&key)).unwrap();
        sig::verify_release(sums.as_bytes(), &signature, None, &trusted).unwrap();
        let other = ed25519_dalek::SigningKey::from_bytes(&[8u8; 32]);
        assert!(sig::verify_release(sums.as_bytes(), &signature, None, &sig::parse_keys(&testing::key_line(&other)).unwrap()).is_err());

        stage_sidecars(&install, &zip, &asset, sums.as_bytes()).unwrap();
        let bin = install.staging().join("bin");
        assert_eq!(std::fs::read(bin.join("voice/ragon-voice.exe")).unwrap(), b"MZ voice");
        assert_eq!(std::fs::read_to_string(bin.join("ragon.exe")).unwrap(), "new", "the release's own binary stays");
        assert_eq!(std::fs::read(install.models().join(".incoming/whisper/ggml-small.bin")).unwrap(), b"model v2");
        let (ids, limit) = described_sidecars(&bin).unwrap();
        assert_eq!((ids, limit.as_secs()), (vec!["voice".to_string()], 70));
        assert_eq!(described_sidecars(&install.current().join("bin")).unwrap().0, Vec::<String>::new());
    }

    #[test]
    fn a_sidecar_archive_that_does_not_match_the_signed_sums_changes_nothing() {
        let install = node("sidecars-bad");
        let zip = sidecar_archive(&install.root, b"model v2");
        let asset = sidecar_asset("v0.9.11");
        let error = stage_sidecars(&install, &zip, &asset, format!("{}  {asset}\n", "0".repeat(64)).as_bytes()).unwrap_err().to_string();
        assert!(error.contains("does not match its checksum") && error.contains("not updated"), "{error}");
        assert!(!install.staging().join("bin/sidecars").exists());
        assert!(!install.models().exists());
        let error = stage_sidecars(&install, &zip, &asset, b"").unwrap_err().to_string();
        assert!(error.contains("no checksum"), "{error}");
    }

    fn sidecar_update(name: &str, failing: &[usize]) -> (NodeInstall, Outcome) {
        let install = node(name);
        std::fs::create_dir_all(install.models().join("whisper")).unwrap();
        std::fs::write(install.models().join("whisper/ggml-small.bin"), b"model v1").unwrap();
        let zip = sidecar_archive(&install.root, b"model v2");
        let asset = sidecar_asset("v0.9.11");
        let sums = format!("{}  {asset}\n", ragon_node_package::sha256_file(&zip).unwrap());
        stage_sidecars(&install, &zip, &asset, sums.as_bytes()).unwrap();
        let mut host = host(&install, 0, failing);
        host.real_models = true;
        let outcome = swap(&install, &host, "v0.9.11").unwrap();
        // The new tree is prepared before its models and its start; the old one's rules come back on
        // a rollback.
        let expected: &[&str] = if failing.is_empty() { &["prepare", "in", "done"] } else { &["prepare", "in", "back", "restore"] };
        assert_eq!(*host.model_calls.borrow(), expected);
        (install, outcome)
    }

    #[test]
    fn a_healthy_sidecar_update_keeps_the_new_models_and_drops_the_old() {
        let (install, outcome) = sidecar_update("sidecars-good", &[]);
        assert_eq!(outcome, Outcome::Updated);
        assert_eq!(std::fs::read(install.models().join("whisper/ggml-small.bin")).unwrap(), b"model v2");
        assert!(!install.models().join(".rollback").exists() && !install.models().join(".incoming").exists());
        assert!(install.current().join("bin/sidecars/voice.json").is_file());
    }

    /// A page a user started runs the node's own program: it is ended before anything is removed
    /// or moved, and started again when the update is over (#3741).
    #[test]
    fn an_update_ends_the_web_page_before_the_folders_move_and_starts_it_again() {
        let install = node("pages");
        let host = host(&install, 0, &[]);
        assert_eq!(swap(&install, &host, "v0.9.11").unwrap(), Outcome::Updated);
        assert_eq!(*host.page_calls.borrow(), ["end pages after stop", "end pages after stop", "pages again 1 after start new"]);
    }

    #[test]
    fn a_rolled_back_update_ends_the_new_page_too_and_starts_it_again() {
        let install = node("pages-back");
        let host = host(&install, 0, &[1]);
        assert!(matches!(swap(&install, &host, "v0.9.11").unwrap(), Outcome::RolledBack { restarted: true, .. }));
        assert_eq!(
            *host.page_calls.borrow(),
            ["end pages after stop", "end pages after stop", "end pages after stop", "pages again 1 after start old"]
        );
    }

    #[test]
    fn a_program_the_update_may_not_end_stops_it_before_anything_stops() {
        let install = node("pages-foreign");
        let mut host = host(&install, 0, &[]);
        host.foreign_program = true;
        let why = format!("{:#}", swap(&install, &host, "v0.9.11").unwrap_err());
        assert_eq!(why, "nothing was changed: programs run from the node's folder");
        assert_eq!(*host.calls.borrow(), ["jobs"], "the service runs on");
        assert!(host.page_calls.borrow().is_empty() && install.staging().is_dir());
    }

    /// A page runs from the node's folder through a link that cannot be followed, so that nobody can say
    /// whether it is the node's: the update stops before the service does.
    #[cfg(unix)]
    #[test]
    fn a_page_behind_a_link_that_cannot_be_followed_stops_the_update_before_anything_stops() {
        let install = node("pages-alias");
        // Beside the node's folder: the path itself names none of it.
        let link = install.root.with_extension("link");
        for (target, goes_on) in [(install.current(), false), (link.clone(), false), (install.root.with_extension("apart"), true)] {
            let _ = std::fs::remove_file(&link);
            std::fs::create_dir_all(install.root.with_extension("apart").join("bin")).unwrap();
            std::fs::write(install.root.with_extension("apart").join("bin/ragon.exe"), "").unwrap();
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let mut host = host(&install, 0, &[]);
            host.running = Some(Running(link.join("bin/ragon.exe")));
            let outcome = swap(&install, &host, "v0.9.11");
            assert_eq!(outcome.is_ok(), goes_on, "{outcome:?}");
            if let Err(why) = outcome {
                let why = format!("{why:#}");
                assert!(why.starts_with("nothing was changed: ") && why.contains("process 10 ("), "{why}");
                assert_eq!(why.contains("it may be one of the folder: the real place of"), target == link, "{why}");
                assert_eq!(*host.calls.borrow(), ["jobs"], "the service runs on");
                assert!(host.page_calls.borrow().is_empty() && install.staging().is_dir());
            }
        }
    }

    #[test]
    fn a_page_that_does_not_end_leaves_both_folders_and_the_old_version_runs() {
        let install = node("pages-stuck");
        std::fs::create_dir_all(install.previous()).unwrap();
        let mut host = host(&install, 0, &[]);
        host.failing_end = true;
        let why = format!("{:#}", swap(&install, &host, "v0.9.11").unwrap_err());
        assert!(why.contains("could not be ended") && why.contains("the old version was started again"), "{why}");
        assert!(install.previous().is_dir());
        assert_eq!(std::fs::read_to_string(install.current().join("bin/ragon.exe")).unwrap(), "old");
    }

    #[test]
    fn an_unhealthy_sidecar_update_puts_the_old_tree_and_models_back() {
        let (install, outcome) = sidecar_update("sidecars-unhealthy", &[1]);
        assert_eq!(outcome, Outcome::RolledBack { reason: "not healthy".into(), restarted: true });
        assert_eq!(std::fs::read(install.models().join("whisper/ggml-small.bin")).unwrap(), b"model v1");
        assert!(!install.models().join(".rollback").exists());
        assert!(!install.current().join("bin/sidecars").exists(), "the old tree has no sidecars");
    }

    #[test]
    fn a_stop_that_fails_half_way_starts_the_old_version_again() {
        let install = node("stop-half-way");
        let mut host = host(&install, 0, &[]);
        host.failing_stop = true;
        let error = format!("{:#}", swap(&install, &host, "v0.9.11").unwrap_err());
        assert_eq!(*host.calls.borrow(), vec!["jobs", "stop", "start old"], "the model server was stopped already");
        assert!(error.contains("the Advisor's service did not stop") && error.contains("the old version was started again"), "{error}");
        assert!(!error.contains("nothing was changed"), "{error}");
        assert!(install.staging().is_dir(), "nothing was swapped");
    }

    /// Every way an update of a box with an Advisor ends (#3786): the Advisor's state afterwards, the
    /// version its service was started from, and what the person reads.
    struct Ending {
        /// The update's own message: `Updated` has none.
        message: String,
        told: Vec<String>,
        advisor: Option<&'static str>,
        /// The version it was started from; None when no start was asked for.
        from: Option<String>,
    }

    const PEER: &str = "Update the other box too";
    const LOCAL: &str = "`sc.exe start RagonAdvisor` from an elevated shell";

    fn ending(name: &str, state: Option<&'static str>, set: impl FnOnce(&mut FakeHost<'_>)) -> Ending {
        let install = node(name);
        let mut host = host(&install, 0, &[]);
        host.advisor.set(state);
        host.advisor_start = Some(vec![Some("start_pending"), Some("running")]);
        set(&mut host);
        let message = match swap(&install, &host, "v0.9.11") {
            Ok(Outcome::Updated) => String::new(),
            Ok(Outcome::RolledBack { reason, .. }) => reason,
            Err(e) => format!("{e:#}"),
        };
        let pages = host.page_calls.borrow();
        let from = pages.iter().find_map(|call| call.strip_prefix("advisor from ")).map(|rest| rest.split(' ').next().unwrap().to_string());
        Ending { message, told: host.told.take(), advisor: host.advisor.get(), from }
    }

    #[test]
    fn a_completed_update_leaves_the_advisor_stopped_and_names_the_other_box() {
        let end = ending("advisor-updated", Some("running"), |_| {});
        assert_eq!((end.advisor, end.from), (Some("stopped"), None));
        assert_eq!(end.told, ["The Advisor was stopped for the update. Update the other box too, then run `ragon-admin advisor setup` again on both."]);
    }

    #[test]
    fn an_update_says_nothing_of_an_advisor_that_did_not_run() {
        for (name, state) in [("advisor-none", "absent"), ("advisor-off", "stopped")] {
            let done = ending(name, Some(state), |_| {});
            assert_eq!((done.advisor, done.from, done.told.len()), (Some(state), None, 0));
            let back = ending(name, Some(state), |host| host.failing_starts = vec![1]);
            assert_eq!((back.advisor, back.from, back.message.as_str()), (Some(state), None, "not healthy"));
        }
    }

    #[test]
    fn an_advisor_whose_state_cannot_be_read_stops_the_update_before_anything_stops() {
        let install = node("advisor-unread");
        let host = host(&install, 0, &[]);
        host.advisor.set(None);
        let why = format!("{:#}", swap(&install, &host, "v0.9.11").unwrap_err());
        assert!(why.contains("could not tell whether the Advisor runs; nothing was changed") && why.contains("does not answer"), "{why}");
        assert_eq!(*host.calls.borrow(), ["jobs"], "nothing was stopped");
        assert!(host.page_calls.borrow().is_empty());
    }

    #[test]
    fn a_stop_that_failed_leaves_the_advisor_running() {
        // The model server's stop failed first: the Advisor was never stopped.
        let end = ending("advisor-stop-failed", Some("running"), |host| host.failing_stop = true);
        assert_eq!((end.advisor, end.from), (Some("running"), None));
        assert!(end.message.ends_with("the old version was started again; the Advisor was started again"), "{}", end.message);
        // It was on its way down when the stop gave up: it is started once it has ended.
        let end = ending("advisor-stop-late", Some("running"), |host| {
            host.failing_stop = true;
            host.advisor_next = RefCell::new(vec![Some("running"), Some("stop_pending"), Some("stopped")]);
        });
        assert_eq!((end.advisor, end.from.as_deref()), (Some("running"), Some("old")));
    }

    #[test]
    fn a_failed_update_on_the_old_version_starts_the_advisor_again() {
        let end = ending("advisor-failed", Some("running"), |host| host.failing_renames = vec![2]);
        assert_eq!((end.advisor, end.from.as_deref()), (Some("running"), Some("old")));
        assert!(end.message.contains("could not put the new version in place") && end.message.ends_with("; the Advisor was started again"), "{}", end.message);
        assert!(end.told.is_empty(), "{:?}", end.told);
    }

    #[test]
    fn a_rolled_back_update_starts_the_advisor_from_the_old_version() {
        let end = ending("advisor-back", Some("running"), |host| host.failing_starts = vec![1]);
        assert_eq!((end.advisor, end.from.as_deref()), (Some("running"), Some("old")));
        assert_eq!(end.message, "not healthy; the Advisor was started again");
        assert!(end.told.is_empty(), "{:?}", end.told);
    }

    #[test]
    fn a_new_version_that_stays_in_place_names_the_way_back_before_the_advisor() {
        // Neither moves: the unhealthy new version cannot be moved away.
        let stuck = ending("advisor-new-stuck", Some("running"), |host| {
            host.failing_starts = vec![1];
            host.failing_renames = vec![3];
        });
        // It was moved away, the old one would not come back, and it was put in place again.
        let again = ending("advisor-new-again", Some("running"), |host| {
            host.failing_starts = vec![1];
            host.failing_renames = vec![4];
        });
        for end in [stuck, again] {
            assert_eq!((end.advisor, end.from), (Some("stopped"), None), "{}", end.message);
            let (tree, start) = (end.message.find("First put the old version back").unwrap(), end.message.find(LOCAL).unwrap());
            assert!(tree < start && end.message.contains("`ragon server stop`, rename "), "{}", end.message);
            assert!(!end.message.contains(PEER) && end.told.is_empty(), "{} {:?}", end.message, end.told);
        }
    }

    #[test]
    fn a_node_left_without_a_version_names_the_way_back_before_the_advisor() {
        let rolling = ending("advisor-no-tree", Some("running"), |host| {
            host.failing_starts = vec![1];
            host.failing_renames = vec![4, 5];
        });
        let placing = ending("advisor-no-tree-placing", Some("running"), |host| host.failing_renames = vec![2, 3]);
        for end in [rolling, placing] {
            assert_eq!((end.advisor, end.from), (Some("stopped"), None), "{}", end.message);
            assert!(end.message.contains("there is no current version"), "{}", end.message);
            let (tree, start) = (end.message.find("First put the old version back").unwrap(), end.message.find(LOCAL).unwrap());
            assert!(tree < start && !end.message.contains(PEER) && end.told.is_empty(), "{}", end.message);
        }
    }

    #[test]
    fn an_advisor_whose_start_is_refused_is_said_to_be_stopped() {
        let end = ending("advisor-refused", Some("running"), |host| {
            host.failing_starts = vec![1];
            host.advisor_start = None;
        });
        assert_eq!(end.advisor, Some("stopped"));
        assert!(end.message.ends_with(&format!("the Advisor is stopped (access is denied): start it with {LOCAL}")), "{}", end.message);
    }

    #[test]
    fn an_advisor_that_ends_after_its_start_was_accepted_is_said_to_be_stopped() {
        let ended_at = |looks: usize| [vec![Some("running"); looks], vec![Some("stopped")]].concat();
        for (name, states) in [
            // At the last look of the time it has to stay up.
            ("advisor-ends-at-the-end", ended_at(ADVISOR_HOLDS - 1)),
            ("advisor-ends", vec![Some("start_pending"), Some("stopped")]),
            ("advisor-ends-late", vec![Some("running"), Some("running"), Some("stopped")]),
            // A second after it said it runs, as the service of tests/windows/web-page-native.ps1 does.
            ("advisor-ends-after-a-second", vec![Some("running"), Some("running"), Some("running"), Some("running"), Some("running"), Some("stopped")]),
        ] {
            let end = ending(name, Some("running"), |host| {
                host.failing_starts = vec![1];
                host.advisor_start = Some(states);
            });
            assert_eq!(end.advisor, Some("stopped"));
            assert!(end.message.ends_with(&format!("the Advisor is stopped (it was started and ended again): start it with {LOCAL}")), "{}", end.message);
        }
    }

    #[test]
    fn an_advisor_that_ran_for_the_whole_time_is_started() {
        assert_eq!(ADVISOR_PAUSE * (ADVISOR_HOLDS as u32 - 1), ADVISOR_STAYS);
        let end = ending("advisor-stays", Some("running"), |host| {
            host.failing_starts = vec![1];
            host.advisor_start = Some([vec![Some("running"); ADVISOR_HOLDS], vec![Some("stopped")]].concat());
        });
        assert_eq!(end.message, "not healthy; the Advisor was started again");
    }

    #[test]
    fn an_advisor_whose_state_after_the_start_is_unknown_is_not_said_to_be_stopped() {
        for (name, states, why) in [
            ("advisor-unknown", vec![Some("start_pending"), None], "the service manager does not answer"),
            ("advisor-pending", vec![Some("start_pending")], "it was still start_pending after 60 s"),
        ] {
            let end = ending(name, Some("running"), |host| {
                host.failing_starts = vec![1];
                host.advisor_start = Some(states);
            });
            assert!(end.message.contains(&format!("whether the Advisor runs could not be read ({why}): look with `sc.exe query RagonAdvisor`")), "{}", end.message);
            assert!(!end.message.contains("the Advisor is stopped") && !end.message.contains("started again"), "{}", end.message);
        }
    }

    #[test]
    fn models_that_cannot_be_put_in_place_roll_the_update_back() {
        let install = node("models-in-use");
        let mut host = host(&install, 0, &[]);
        host.failing_models_in = true;
        let outcome = swap(&install, &host, "v0.9.11").unwrap();
        assert_eq!(outcome, Outcome::RolledBack { reason: "a model is in use".into(), restarted: true });
        assert_eq!(*host.calls.borrow(), vec!["jobs", "stop", "stop", "start old"]);
        assert_eq!(*host.model_calls.borrow(), vec!["prepare", "in", "back", "restore"]);
        assert_eq!(std::fs::read_to_string(install.current().join("bin/ragon.exe")).unwrap(), "old");
    }

    #[test]
    fn a_record_that_cannot_take_the_new_tag_rolls_the_healthy_update_back() {
        // Review rv3: the new tree and models answered, then the record could not be written. The
        // tree, the models and the record all stay on the old version; no model journal is left.
        let install = node("record-fails");
        std::fs::create_dir_all(install.models().join("whisper")).unwrap();
        std::fs::write(install.models().join("whisper/ggml-small.bin"), b"model v1").unwrap();
        let zip = sidecar_archive(&install.root, b"model v2");
        let asset = sidecar_asset("v0.9.11");
        let sums = format!("{}  {asset}\n", ragon_node_package::sha256_file(&zip).unwrap());
        stage_sidecars(&install, &zip, &asset, sums.as_bytes()).unwrap();
        // A folder where the new record is written: the write fails for real.
        std::fs::create_dir_all(install.root.join(format!("{RECORD}.new"))).unwrap();
        let mut host = host(&install, 0, &[]);
        host.real_models = true;
        let outcome = swap(&install, &host, "v0.9.11").unwrap();
        let Outcome::RolledBack { reason, restarted } = outcome else { panic!("{outcome:?}") };
        assert!(reason.contains("the install record could not take the new version"), "{reason}");
        assert!(restarted);
        assert_eq!(*host.calls.borrow(), vec!["jobs", "stop", "start new", "stop", "start old"]);
        assert_eq!(*host.model_calls.borrow(), vec!["prepare", "in", "back", "restore"]);
        assert_eq!(std::fs::read_to_string(install.current().join("bin/ragon.exe")).unwrap(), "old");
        assert_eq!(std::fs::read(install.models().join("whisper/ggml-small.bin")).unwrap(), b"model v1");
        assert!(!ragon_node_package::models::pending(&install.models()), "no model journal is left pending");
        let record = std::fs::read_to_string(install.root.join(RECORD)).unwrap();
        assert!(record.starts_with("tag=v0.9.9\r\n"), "{record}");
        // The next update finds a clean store and stages again.
        std::fs::remove_dir_all(install.root.join(format!("{RECORD}.new"))).unwrap();
        std::fs::create_dir_all(install.staging().join("bin")).unwrap();
        stage_sidecars(&install, &zip, &asset, sums.as_bytes()).unwrap();
    }

    #[test]
    fn a_written_record_replaces_the_tag_and_keeps_the_rest() {
        let install = node("record-ok");
        write_tag(&install, "v0.9.11", None).unwrap();
        let record = std::fs::read_to_string(install.root.join(RECORD)).unwrap();
        assert_eq!(
            record,
            format!(
                "tag=v0.9.11\r\nservice=ragon-node\r\ncreated=user:RagonJob\r\nport=8000\r\nstate={}\r\n",
                install.state_dir.display()
            )
        );
        assert!(!install.root.join(format!("{RECORD}.new")).exists());
    }

    #[test]
    fn a_rollback_runs_the_restore_hook_while_the_failed_tree_is_still_there() {
        // Review rv3: the hook for the restored tree runs before `failed` is removed, so a tree from
        // before the sidecars can have the failed tree's ragon remove the rules it made.
        let install = node("firewall-order");
        let host = host(&install, 0, &[1]);
        let outcome = swap(&install, &host, "v0.9.11").unwrap();
        assert!(matches!(outcome, Outcome::RolledBack { .. }), "{outcome:?}");
        assert_eq!(*host.failed_at_restore.borrow(), vec![true]);
        assert!(!install.root.join("failed").exists(), "and it goes afterwards");
    }

    #[test]
    fn a_first_adoption_whose_sidecars_cannot_be_prepared_never_starts_them_and_goes_back() {
        // Review rv4 (I2): over a tree from before the sidecars, the new tree's private folders and
        // rules are prepared before any of it runs; when the supervisor cannot (here: an access
        // list that does not read back private), the new tree is never started, its models never
        // go in, and the old tree runs again.
        let install = node("prepare-fails");
        std::fs::create_dir_all(install.models().join("whisper")).unwrap();
        std::fs::write(install.models().join("whisper/ggml-small.bin"), b"model v1").unwrap();
        let zip = sidecar_archive(&install.root, b"model v2");
        let asset = sidecar_asset("v0.9.11");
        let sums = format!("{}  {asset}\n", ragon_node_package::sha256_file(&zip).unwrap());
        stage_sidecars(&install, &zip, &asset, sums.as_bytes()).unwrap();
        assert!(!install.current().join("bin/sidecars").exists(), "the running tree is from before the sidecars");
        let mut host = host(&install, 0, &[]);
        host.real_models = true;
        host.failing_prepare = true;
        let outcome = swap(&install, &host, "v0.9.11").unwrap();
        let Outcome::RolledBack { reason, restarted } = outcome else { panic!("{outcome:?}") };
        assert!(reason.contains("could not be prepared, so it was not started") && reason.contains("not private"), "{reason}");
        assert!(restarted);
        assert_eq!(*host.calls.borrow(), vec!["jobs", "stop", "stop", "start old"], "the new tree never started");
        assert_eq!(*host.model_calls.borrow(), vec!["prepare", "back", "restore"], "its models never went in");
        assert_eq!(std::fs::read(install.models().join("whisper/ggml-small.bin")).unwrap(), b"model v1");
        assert!(!ragon_node_package::models::pending(&install.models()));
        assert_eq!(std::fs::read_to_string(install.current().join("bin/ragon.exe")).unwrap(), "old");
        assert!(std::fs::read_to_string(install.root.join(RECORD)).unwrap().starts_with("tag=v0.9.9\r\n"));
    }

    #[test]
    fn an_unprepared_new_tree_is_not_started_even_when_the_old_one_cannot_come_back() {
        // Renames: 1 current->previous, 2 staging->current, 3 current->failed (fails).
        let install = node("prepare-fails-stuck");
        let mut host = host(&install, 0, &[]);
        host.failing_prepare = true;
        host.failing_renames = vec![3];
        let error = swap(&install, &host, "v0.9.11").unwrap_err().to_string();
        assert!(error.contains("was not started, its sidecars being unprepared"), "{error}");
        assert_eq!(*host.calls.borrow(), vec!["jobs", "stop", "stop"]);
    }

    #[test]
    fn a_restore_that_fails_keeps_the_failed_tree_for_the_retry() {
        // Review rv4 (I1): after a rollback to a tree from before the sidecars, removing the rules
        // the failed tree made fails. The failed tree (whose ragon is the one that can retry) is
        // kept, the reason says so, and the restored tree, which runs no sidecar, starts.
        let install = node("restore-fails-legacy");
        let mut first = host(&install, 0, &[1]);
        first.failing_restore = true;
        let outcome = swap(&install, &first, "v0.9.11").unwrap();
        let Outcome::RolledBack { reason, restarted } = outcome else { panic!("{outcome:?}") };
        assert!(reason.contains("sidecar rules were not made again") && reason.contains("kept for the retry"), "{reason}");
        assert!(reason.contains("the firewall service is not running"), "{reason}");
        assert!(restarted);
        assert_eq!(std::fs::read_to_string(install.root.join("failed/bin/ragon.exe")).unwrap(), "new");
        assert_eq!(*first.calls.borrow(), vec!["jobs", "stop", "start new", "stop", "start old"]);

        // A restored tree with sidecars is not started without its rules.
        let install = node("restore-fails-sidecars");
        std::fs::create_dir_all(install.current().join("bin/sidecars")).unwrap();
        std::fs::write(install.current().join("bin/sidecars/voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
        let mut host = host(&install, 0, &[1]);
        host.failing_restore = true;
        let outcome = swap(&install, &host, "v0.9.11").unwrap();
        let Outcome::RolledBack { reason, restarted } = outcome else { panic!("{outcome:?}") };
        assert!(!restarted);
        assert!(reason.contains("the old version was not started"), "{reason}");
        assert_eq!(*host.calls.borrow(), vec!["jobs", "stop", "start new", "stop"]);
        assert!(install.root.join("failed").exists());
    }

    /// A `ragon.exe` that logs its arguments and the files of its `--sidecars-dir`.
    #[cfg(unix)]
    fn logging_ragon(path: &Path, log: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{log}'\nwhile [ $# -gt 0 ]; do if [ \"$1\" = --sidecars-dir ]; then ls \"$2\" >> '{log}'; fi; shift; done\n",
            log = log.display()
        );
        std::fs::write(path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_tree_without_sidecars_put_back_has_the_failed_trees_ragon_remove_its_rules() {
        // Review rv3, the real host: the restored tree (from before the sidecars) describes none;
        // the failed tree's ragon runs the supervisor's `server sidecar firewall` with a folder of
        // its policy alone, which removes every rule under the service's sidecar prefix.
        let install = running_node("firewall-legacy");
        let log = install.root.join("calls.log");
        let failed = install.root.join("failed/bin");
        std::fs::create_dir_all(failed.join("sidecars")).unwrap();
        std::fs::write(failed.join("sidecars/policy.json"), "{}").unwrap();
        std::fs::write(failed.join("sidecars/voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
        logging_ragon(&failed.join("ragon.exe"), &log);
        logging_ragon(&install.ragon(), &install.root.join("restored.log"));
        let host = CommandHost { install: &install, wait_s: 1 };
        host.sidecar_restore().unwrap();
        let none = install.root.join("sidecars-none");
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            format!(
                "server sidecar firewall --name ragon-node --state-dir {} --sidecars-dir {}\npolicy.json\n",
                install.state_dir.display(),
                none.display()
            )
        );
        assert!(!install.root.join("restored.log").exists(), "the restored tree's ragon has no such command");
        assert!(!none.exists(), "the policy-only folder is removed again");

        // A failed tree without sidecars made no rules: nothing runs.
        std::fs::remove_file(&log).unwrap();
        std::fs::remove_dir_all(failed.join("sidecars")).unwrap();
        host.sidecar_restore().unwrap();
        assert!(!log.exists());

        // A restored tree with sidecars makes its own rules with its own ragon.
        let described = install.current().join("bin/sidecars");
        std::fs::create_dir_all(&described).unwrap();
        std::fs::write(described.join("voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
        host.sidecar_restore().unwrap();
        assert_eq!(
            std::fs::read_to_string(install.root.join("restored.log")).unwrap(),
            format!("server sidecar firewall --name ragon-node --state-dir {}\n", install.state_dir.display())
        );
        assert!(!log.exists());
    }

    /// A `ragon.exe` that logs its arguments, lists `jobs` and does everything else.
    #[cfg(unix)]
    fn working_ragon(path: &Path, log: &Path, jobs: &str) {
        use std::os::unix::fs::PermissionsExt;
        let script = format!("#!/bin/sh\necho \"$@\" >> '{}'\nif [ \"$2\" = job ]; then echo '{jobs}'; fi\n", log.display());
        std::fs::write(path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Tracker #6610, the real host: an update was cut off with its new tree in `current`.
    #[cfg(unix)]
    #[test]
    fn an_interrupted_update_is_recovered_when_the_new_launcher_does_not_work() {
        let cut_off = |name: &str, kept_jobs: &str| {
            let install = running_node(name);
            std::fs::rename(install.current(), install.previous()).unwrap();
            std::fs::create_dir_all(install.current().join("bin")).unwrap();
            begin_swap(&install, false).unwrap();
            working_ragon(&install.previous().join("bin/ragon.exe"), &install.root.join("kept.log"), kept_jobs);
            install
        };
        let recover = |install: &NodeInstall| preflight_node(install, &CommandHost { install, wait_s: 1 });
        let kept_log = |install: &NodeInstall| std::fs::read_to_string(install.root.join("kept.log")).unwrap_or_default();
        let breaks: [(&str, fn(&NodeInstall)); 3] = [
            ("recover-launcher-fails", |install| failing_ragon(&install.ragon(), &install.root.join("new.log"), "it does not work")),
            ("recover-launcher-no-program", |install| std::fs::write(install.ragon(), "new").unwrap()),
            ("recover-launcher-missing", |_| ()),
        ];
        for (name, break_it) in breaks {
            let install = cut_off(name, "[]");
            break_it(&install);
            recover(&install).unwrap_or_else(|error| panic!("{name}: {error:#}"));
            let calls = kept_log(&install);
            assert!(calls.find("server stop").expect(name) < calls.find("server start").expect(name), "{name}: {calls}");
            assert!(std::fs::read_to_string(install.ragon()).unwrap().contains("kept.log"), "{name}: the old version is not back");
            for gone in [install.previous(), install.root.join("failed"), install.root.join(SWAP_RECORD)] {
                assert!(!gone.exists(), "{name}: {}", gone.display());
            }
        }

        // A job still stops the recovery, whichever launcher names it.
        let busy = r#"[{"status":"running"}]"#;
        let install = cut_off("recover-launcher-busy-kept", busy);
        let error = format!("{:#}", recover(&install).unwrap_err());
        assert!(error.contains("1 job(s) running"), "{error}");
        assert!(install.previous().exists() && !kept_log(&install).contains("server stop"));
        let install = cut_off("recover-launcher-busy-new", "[]");
        working_ragon(&install.ragon(), &install.root.join("new.log"), busy);
        let error = format!("{:#}", recover(&install).unwrap_err());
        assert!(error.contains("1 job(s) running"), "{error}");
        assert!(install.previous().exists() && kept_log(&install).is_empty());
    }

    /// A `ragon.exe` that logs its arguments and fails with `message` on stderr.
    #[cfg(unix)]
    fn failing_ragon(path: &Path, log: &Path, message: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let script = format!("#!/bin/sh\necho \"$@\" >> '{}'\necho '{message}' >&2\nexit 1\n", log.display());
        std::fs::write(path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_new_trees_ragon_prepares_its_sidecars_through_the_supervisor_and_a_refusal_is_an_error() {
        // Review rv4 (I2), the real host: the tree just put in place describes sidecars, so its own
        // ragon runs the supervisor's elevated `server sidecar prepare` (private folders read back,
        // rules made afresh); its refusal is the hook's error, with the command that retries.
        let install = running_node("prepare-real");
        let log = install.root.join("calls.log");
        let host = CommandHost { install: &install, wait_s: 1 };
        // A tree from before the sidecars: nothing to prepare, nothing runs.
        logging_ragon(&install.ragon(), &log);
        host.sidecar_prepare().unwrap();
        assert!(!log.exists());
        // Its ragon still runs `server start`, which makes the paired node's firewall rules (#1432).
        host.start_healthy().unwrap();
        assert!(std::fs::read_to_string(&log).unwrap().starts_with("server start --wait 1 --name ragon-node "));
        std::fs::remove_file(&log).unwrap();
        let described = install.current().join("bin/sidecars");
        std::fs::create_dir_all(&described).unwrap();
        std::fs::write(described.join("policy.json"), "{}").unwrap();
        std::fs::write(described.join("voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
        host.sidecar_prepare().unwrap();
        let state = install.state_dir.display();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), format!("server sidecar prepare --name ragon-node --state-dir {state}\n"));
        std::fs::remove_file(&log).unwrap();
        failing_ragon(&install.ragon(), &log, "voice: the access list of the private folder is not private");
        let error = format!("{:#}", host.sidecar_prepare().unwrap_err());
        assert!(error.contains("not private"), "{error}");
        assert!(error.contains(&format!("server sidecar prepare --name ragon-node --state-dir {state} (from an elevated shell)")), "{error}");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), format!("server sidecar prepare --name ragon-node --state-dir {state}\n"));
    }

    #[cfg(unix)]
    #[test]
    fn a_staged_version_is_refused_by_every_answer_but_yes_and_the_usage_of_one_without_the_check() {
        use std::os::unix::fs::PermissionsExt;
        let install = node("check-answers");
        let bin = install.staging().join("bin");
        let host = CommandHost { install: &install, wait_s: 1 };
        host.sidecar_check().expect("a version without sidecars is not asked");
        std::fs::create_dir_all(bin.join("sidecars")).unwrap();
        std::fs::write(bin.join("sidecars/voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
        let error = format!("{:#}", host.sidecar_check().unwrap_err());
        assert!(error.contains("could not run"), "{error}");
        for (code, said, accepted) in [
            (0, "", true),
            (2, "usage: server sidecar <start|stop> <id> [--state-dir D]", true),
            (1, "usage: server sidecar <start|stop> <id> [--state-dir D]", false),
            (2, "no sidecars folder: pass --sidecars-dir", false),
            (1, "sidecars.json: voice has no port", false),
        ] {
            std::fs::write(bin.join("ragon.exe"), format!("#!/bin/sh\necho '{said}' >&2\nexit {code}\n")).unwrap();
            std::fs::set_permissions(bin.join("ragon.exe"), std::fs::Permissions::from_mode(0o755)).unwrap();
            let answer = host.sidecar_check();
            assert_eq!(answer.is_ok(), accepted, "{code} {said}: {answer:?}");
        }
    }

    /// The arguments of a node's `server sidecar`, one on each line, for [`the_supervisors_own_sidecar_command`].
    #[cfg(unix)]
    const SIDECAR_ARGS: &str = "RAGON_TEST_SIDECAR_ARGS";

    /// No test by itself: the supervisor's real `server sidecar`, run by the node of [`node_with_a_sidecar`].
    #[cfg(unix)]
    #[test]
    fn the_supervisors_own_sidecar_command() {
        if let Ok(args) = std::env::var(SIDECAR_ARGS) {
            let args: Vec<String> = args.lines().map(String::from).collect();
            std::process::exit(ragon_supervisor::sidecar_run::request_cli(&args, PathBuf::new()));
        }
    }

    /// A running node and its staged update, each describing one sidecar, with `settings` as the person's
    /// `sidecars.json`. Their `ragon.exe` keeps the service's state in the file `running`, logs to `calls.log`
    /// and hands `server sidecar` to the supervisor's own command, as a case of its own in this one's home
    /// (test_home.rs). The start takes a moment: a file written at once can seem older than the start.
    #[cfg(unix)]
    fn node_with_a_sidecar(name: &str, settings: &str) -> NodeInstall {
        use std::os::unix::fs::PermissionsExt;
        let install = node(name);
        std::fs::create_dir_all(&install.state_dir).unwrap();
        std::fs::write(install.root.join("running"), "").unwrap();
        std::fs::write(install.root.join("sidecars.json"), settings).unwrap();
        let supervisor = format!("{}::the_supervisors_own_sidecar_command", module_path!().split_once("::").unwrap().1);
        for (tree, version) in [(install.current(), "old"), (install.staging(), "new")] {
            let sidecars = tree.join("bin/sidecars");
            std::fs::create_dir_all(&sidecars).unwrap();
            std::fs::write(sidecars.join("policy.json"), include_str!("../supervisor/sidecars/policy.json")).unwrap();
            std::fs::write(
                sidecars.join("standin.json"),
                r#"{"schema": 1, "id": "standin", "program": "standin.exe", "ports": [{"name": "http", "port": 18431}]}"#,
            )
            .unwrap();
            let script = format!(
                r#"#!/bin/sh
echo "{version}: $*" >> '{root}/calls.log'
shift
case "$1" in
job) echo '[]' ;;
stop) rm -f '{root}/running' ;;
start) sleep 0.1; : > '{root}/running'; echo '[{{"id": "standin", "state": "running"}}]' > '{state}/sidecars-state.json' ;;
status) test -e '{root}/running' ;;
sidecar)
    shift
    {SIDECAR_ARGS}=$(printf '%s\n' "$@" --sidecars-dir "$(dirname "$0")/sidecars")
    RAGON_TEST_CASE_FILE=$HOME/supervisor-case
    printf %s '{supervisor}' > "$RAGON_TEST_CASE_FILE"
    export {SIDECAR_ARGS} RAGON_TEST_CASE_FILE
    exec '{exe}' --exact '{supervisor}' --nocapture ;;
esac
"#,
                root = install.root.display(),
                state = install.state_dir.display(),
                exe = std::env::current_exe().unwrap().display(),
            );
            let ragon = tree.join("bin/ragon.exe");
            std::fs::write(&ragon, script).unwrap();
            std::fs::set_permissions(&ragon, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        install
    }

    #[cfg(unix)]
    #[test]
    fn an_update_whose_sidecar_settings_are_accepted_goes_through() {
        let install = node_with_a_sidecar("settings-accepted", r#"{"standin": {"ports": {"http": 18432}}}"#);
        let outcome = swap(&install, &CommandHost { install: &install, wait_s: 1 }, "v0.9.10").unwrap();
        assert!(matches!(outcome, Outcome::Updated), "{outcome:?}");
        assert!(install.root.join("running").exists());
        assert!(std::fs::read_to_string(install.root.join("calls.log")).unwrap().contains("new: server sidecar prepare "));
    }

    #[cfg(unix)]
    #[test]
    fn an_update_that_refuses_the_sidecar_settings_leaves_the_node_running() {
        let install = node_with_a_sidecar("settings-refused", r#"{"standin": {"ports": {"web": 18432}}}"#);
        let outcome = swap(&install, &CommandHost { install: &install, wait_s: 1 }, "v0.9.10");
        let calls = std::fs::read_to_string(install.root.join("calls.log")).unwrap();
        assert!(install.root.join("running").exists(), "the healthy node was stopped and stays down: {outcome:?}\n{calls}");
        assert!(!calls.contains("server stop"), "{calls}");
        assert!(std::fs::read_to_string(install.ragon()).unwrap().contains("old: "), "the old version is still in place");
        assert!(!install.root.join(SWAP_RECORD).exists());
        let error = format!("{:#}", outcome.unwrap_err());
        let settings = install.root.join("sidecars.json").display().to_string();
        for part in ["nothing was changed", settings.as_str(), "standin has no port \"web\"", "`ragon update`"] {
            assert!(error.contains(part), "{part}: {error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_rule_removal_after_a_legacy_restore_keeps_what_the_retry_needs() {
        // Review rv4 (I1), the real host: the failed tree's ragon cannot remove its rules. The error
        // names the exact command, and the policy-only folder it needs stays.
        let install = running_node("restore-real-fails");
        let log = install.root.join("calls.log");
        let failed = install.root.join("failed/bin");
        std::fs::create_dir_all(failed.join("sidecars")).unwrap();
        std::fs::write(failed.join("sidecars/policy.json"), "{}").unwrap();
        failing_ragon(&failed.join("ragon.exe"), &log, "the firewall service is not running");
        let host = CommandHost { install: &install, wait_s: 1 };
        let error = format!("{:#}", host.sidecar_restore().unwrap_err());
        let none = install.root.join("sidecars-none");
        let command = format!(
            "{} server sidecar firewall --name ragon-node --state-dir {} --sidecars-dir {}",
            failed.join("ragon.exe").display(),
            install.state_dir.display(),
            none.display()
        );
        assert!(error.contains(&command) && error.contains("not running"), "{error}");
        assert!(none.join("policy.json").is_file(), "the retry's folder stays");
    }

    #[test]
    fn the_model_store_is_beside_the_state_folder() {
        let install = node("store");
        assert_eq!(install.models(), install.root.join("models"));
    }

    #[test]
    fn a_failed_restore_puts_the_new_version_back_and_starts_it() {
        // Renames: 1 current->previous, 2 staging->current, 3 current->failed, 4 previous->current.
        let install = node("restore");
        let mut host = host(&install, 0, &[1]);
        host.failing_renames = vec![4];
        let error = swap(&install, &host, "v0.9.10").unwrap_err().to_string();
        assert!(error.contains("could not be put back") && error.contains("v0.9.10 is running"), "{error}");
        assert_eq!(std::fs::read_to_string(install.current().join("bin/ragon.exe")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(install.previous().join("bin/ragon.exe")).unwrap(), "old");
        assert_eq!(*host.calls.borrow(), vec!["jobs", "stop", "start new", "stop", "start new"]);
    }

    #[test]
    fn a_failed_move_away_still_starts_a_service_and_says_which() {
        let install = node("moveaway");
        let mut host = host(&install, 0, &[1]);
        host.failing_renames = vec![3];
        let error = swap(&install, &host, "v0.9.10").unwrap_err().to_string();
        assert!(error.contains("could not be moved away") && error.contains("old version v0.9.9 is kept"), "{error}");
        assert_eq!(*host.calls.borrow(), vec!["jobs", "stop", "start new", "stop", "start new"]);
    }

    #[test]
    fn the_nodes_own_ragon_is_refused_through_a_link_and_the_client_is_not() {
        let install = node("own");
        let exe = install.current().join("bin/ragon.exe");
        assert!(refuse_node_own(&exe, &install).unwrap_err().to_string().contains("node's own copy"));
        // The machine PATH reaches it through a junction (C:\Ragon\bin -> current\bin).
        let link = install.root.parent().unwrap().join("link-bin");
        let _ = std::fs::remove_dir_all(&link);
        #[cfg(unix)]
        std::os::unix::fs::symlink(install.current().join("bin"), &link).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(install.current().join("bin"))
            .output()
            .unwrap()
            .status
            .success());
        assert!(refuse_node_own(&link.join("ragon.exe"), &install).is_err());
        #[cfg(windows)]
        {
            let upper = PathBuf::from(link.join("RAGON.EXE").display().to_string().to_uppercase());
            assert!(refuse_node_own(&upper, &install).is_err());
        }
        let client = install.root.parent().unwrap().join("client/bin");
        std::fs::create_dir_all(&client).unwrap();
        std::fs::write(client.join("ragon.exe"), "client").unwrap();
        assert!(refuse_node_own(&client.join("ragon.exe"), &install).is_ok());
    }

    /// Tracker #4313: a place that cannot be looked at may be the node's own, so it is not taken for the
    /// client's.
    #[cfg(unix)]
    #[test]
    fn a_ragon_that_cannot_be_looked_at_is_refused_with_the_reason() {
        let install = node("own-unknown");
        let circle = install.root.parent().unwrap().join("circle");
        let _ = std::fs::remove_file(&circle);
        std::os::unix::fs::symlink(&circle, &circle).unwrap();
        let client = install.root.parent().unwrap().join("ragon.exe");
        std::fs::write(&client, "client").unwrap();
        let behind = NodeInstall { root: circle.join("Ragon"), ..install.clone() };
        for (exe, node) in [(circle.join("ragon.exe"), &install), (client.clone(), &behind)] {
            let answer = refuse_node_own(&exe, node).map_err(|error| format!("{error:#}"));
            let why = answer.expect_err("a place nobody could look at was taken for another");
            assert!(why.contains(&circle.display().to_string()) && why.contains("nothing was changed"), "{why}");
        }
        let gone = install.root.parent().unwrap().join("gone/ragon.exe");
        assert!(refuse_node_own(&gone, &install).is_ok(), "what is not there is not the node's");
    }

    #[test]
    fn a_release_without_its_own_ragon_exe_is_refused_before_any_download() {
        let install = node("nobinaries");
        let assets = std::collections::HashMap::from([(engine_asset("v0.9.10").leak() as &str, "unused")]);
        let download = |name: String| async move {
            assert!(name.is_empty(), "downloaded {name}");
            anyhow::Ok(Vec::<u8>::new())
        };
        let only_host = vec![("codex-code-mode-host.exe".to_string(), b"host".to_vec())];
        let error = futures::executor::block_on(update(&install, "v0.9.10", &assets, &download, b"", &only_host))
            .unwrap_err()
            .to_string();
        assert!(error.contains("no ragon.exe"), "{error}");
        assert_eq!(std::fs::read_to_string(install.staging().join("bin/ragon.exe")).unwrap(), "new");
    }

    /// On a machine that keeps its previous version the release goes into a copy, and the installed tree
    /// stays as it is. Windows' own `tar` reads the archives, so this runs there.
    #[cfg(windows)]
    #[test]
    fn a_node_in_a_copy_becomes_the_release_with_the_models_of_its_sidecars() {
        let live = node("in-a-copy");
        let tag = "v0.9.11";
        let sidecars = sidecar_archive(&live.root, b"model v2");
        std::fs::write(live.root.join("server.exe"), "engine").unwrap();
        let engine = live.root.join("engine.zip");
        let packed = system_tar().unwrap().arg("-caf").arg(&engine).arg("-C").arg(&live.root).arg("server.exe").status();
        assert!(packed.unwrap().success());
        let files = [(engine_asset(tag), engine), (sidecar_asset(tag), sidecars)];
        let sums: String = files.iter().map(|(name, path)| format!("{}  {name}\n", ragon_node_package::sha256_file(path).unwrap())).collect();
        let assets = files.iter().map(|(name, _)| (name.as_str(), "unused")).collect();
        let download = |name: String| {
            let bytes = std::fs::read(&files.iter().find(|(file, _)| *file == name).unwrap().1);
            async move { anyhow::Ok(bytes?) }
        };
        let binaries = [("ragon.exe".to_string(), b"release".to_vec())];
        let copy = live.root.join("generations").join(".stage");
        // The model of the installed version: in the copy it is another name of the same file.
        let sealed = live.root.join("sealed.bin");
        std::fs::write(&sealed, "model v1").unwrap();
        let put = || {
            let _ = std::fs::remove_dir_all(&copy);
            std::fs::create_dir_all(copy.join("node/bin")).unwrap();
            std::fs::write(copy.join("node/bin/ragon.exe"), "installed").unwrap();
            std::fs::write(copy.join("node/bin/only-old.exe"), "installed").unwrap();
            std::fs::create_dir_all(copy.join("sidecar-models/whisper")).unwrap();
            std::fs::hard_link(&sealed, copy.join("sidecar-models/whisper/ggml-small.bin")).unwrap();
            std::fs::write(copy.join("sidecar-models/only-old.bin"), "installed").unwrap();
            futures::executor::block_on(put_into_copy(&copy, &live, tag, &assets, &download, sums.as_bytes(), &binaries))
        };
        let before = std::fs::read(live.ragon()).unwrap();

        put().unwrap();
        // The new model is in the new version alone.
        assert_eq!(std::fs::read(copy.join("sidecar-models/whisper/ggml-small.bin")).unwrap(), b"model v2");
        assert!(!copy.join("sidecar-models/only-old.bin").exists());
        assert_eq!(std::fs::read(&sealed).unwrap(), b"model v1");
        assert!(!live.models().exists());
        let read = |file: &str| std::fs::read_to_string(copy.join("node").join(file)).unwrap();
        assert_eq!((read("bin/ragon.exe").as_str(), read("engine/server.exe").as_str()), ("release", "engine"));
        assert_eq!(read("bin/voice/ragon-voice.exe"), "MZ voice");
        assert!(!copy.join("node/bin/only-old.exe").exists());
        let left: Vec<_> = std::fs::read_dir(&copy).unwrap().map(|item| item.unwrap().file_name()).collect();
        assert_eq!(left, ["node", "sidecar-models"]);
        assert_eq!(std::fs::read(live.ragon()).unwrap(), before);
    }

    #[test]
    fn the_supervisor_looks_for_the_models_of_a_kept_version_where_the_update_puts_them() {
        assert_eq!(ragon_supervisor::sidecar::KEPT_MODELS, ragon_update_rollback::SIDECAR_MODELS);
    }

    #[test]
    fn a_service_without_node_jobs_gets_a_reinstall_message() {
        let message = job_list_error("ragon: unknown server command \"job\"\n");
        assert!(message.contains("install.ps1 -Role node -Uninstall"), "{message}");
        assert_eq!(job_list_error("disk full\n"), "ragon server job list failed: disk full");
    }

    #[test]
    fn the_record_reads_back_and_a_short_one_is_refused() {
        let root = Path::new("C:/Program Files/Ragon");
        let parsed = parse_record("tag=v0.9.9\nservice=ragon-node\nport=8000\nstate=C:\\ProgramData\\Ragon\\node\n", root).unwrap();
        assert_eq!((parsed.tag.as_str(), parsed.port), ("v0.9.9", 8000));
        assert_eq!(parsed.state_dir, PathBuf::from("C:\\ProgramData\\Ragon\\node"));
        assert_eq!(parsed.jobs_dir, None);
        assert_eq!(parse_record("tag=v0.9.9\nservice=ragon-node\n", root), None);
        let jobs = parse_record("tag=v1\nservice=s\nport=8000\nstate=C:\\s\njobs=C:\\ProgramData\\Ragon\\jobs\n", root).unwrap();
        assert_eq!(jobs.jobs_dir, Some(PathBuf::from("C:\\ProgramData\\Ragon\\jobs")));
    }

    #[test]
    fn a_job_in_flight_stops_the_update_before_anything_changes() {
        let install = node("jobs");
        let host = host(&install, 2, &[]);
        let error = swap(&install, &host, "v0.9.10").unwrap_err().to_string();
        assert!(error.contains("2 job(s) running"), "{error}");
        assert_eq!(std::fs::read_to_string(install.current().join("bin/ragon.exe")).unwrap(), "old");
        assert!(install.staging().exists());
        assert_eq!(*host.calls.borrow(), vec!["jobs"]);
    }

    #[test]
    fn a_busy_node_is_refused_before_anything_is_downloaded_and_an_idle_one_passes() {
        let install = node("busy");
        let busy = host(&install, 1, &[]);
        let error = refuse_busy(&busy).unwrap_err().to_string();
        assert!(error.contains("1 job(s) running or queued"), "{error}");
        assert_eq!(*busy.calls.borrow(), vec!["jobs"]);
        let idle = host(&install, 0, &[]);
        refuse_busy(&idle).unwrap();
        assert_eq!(*idle.calls.borrow(), vec!["jobs"]);
    }

    #[test]
    fn a_good_update_swaps_the_trees_keeps_the_old_one_and_records_the_tag() {
        let install = node("good");
        let host = host(&install, 0, &[]);
        assert_eq!(swap(&install, &host, "v0.9.10").unwrap(), Outcome::Updated);
        assert_eq!(std::fs::read_to_string(install.current().join("bin/ragon.exe")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(install.previous().join("bin/ragon.exe")).unwrap(), "old");
        assert!(!install.staging().exists());
        assert_eq!(*host.calls.borrow(), vec!["jobs", "stop", "start new"]);
        let record = parse_record(&std::fs::read_to_string(install.root.join(RECORD)).unwrap(), &install.root).unwrap();
        assert_eq!(record.tag, "v0.9.10");
        assert!(std::fs::read_to_string(install.root.join(RECORD)).unwrap().contains("created=user:RagonJob"));
    }

    #[test]
    fn a_bad_update_is_rolled_back_and_the_old_version_runs_again() {
        let install = node("bad");
        let host = host(&install, 0, &[1]);
        let outcome = swap(&install, &host, "v0.9.10").unwrap();
        assert_eq!(outcome, Outcome::RolledBack { reason: "not healthy".into(), restarted: true });
        assert_eq!(std::fs::read_to_string(install.current().join("bin/ragon.exe")).unwrap(), "old");
        assert!(!install.previous().exists());
        assert!(!install.root.join("failed").exists());
        assert_eq!(*host.calls.borrow(), vec!["jobs", "stop", "start new", "stop", "start old"]);
        assert!(std::fs::read_to_string(install.root.join(RECORD)).unwrap().contains("tag=v0.9.9"));
    }

    #[test]
    fn a_staged_tree_without_the_engine_is_refused_untouched() {
        let install = node("noengine");
        std::fs::remove_file(install.staging().join("engine/ragon-serve.exe")).unwrap();
        let host = host(&install, 0, &[]);
        assert!(swap(&install, &host, "v0.9.10").unwrap_err().to_string().contains("engine/ragon-serve.exe"));
        assert!(host.calls.borrow().is_empty());
    }

    #[test]
    fn an_older_rollback_folder_is_replaced_by_the_one_just_made() {
        let install = node("older");
        std::fs::create_dir_all(install.previous().join("bin")).unwrap();
        std::fs::write(install.previous().join("bin/ragon.exe"), "older").unwrap();
        let host = host(&install, 0, &[]);
        swap(&install, &host, "v0.9.10").unwrap();
        assert_eq!(std::fs::read_to_string(install.previous().join("bin/ragon.exe")).unwrap(), "old");
    }

    #[test]
    fn running_and_queued_jobs_count_and_finished_ones_do_not() {
        let listing = r#"[{"id":"a","status":"done"},{"id":"b","status":"running"},{"id":"c","status":"queued"},{"id":"d","status":"failed"}]"#;
        assert_eq!(count_in_flight(listing).unwrap(), 2);
        assert_eq!(count_in_flight("[]").unwrap(), 0);
        assert!(count_in_flight("not json").is_err());
    }

    #[test]
    fn a_zip_listing_that_leaves_its_folder_is_unsafe() {
        assert!(entries_safe("ragon-serve.exe\nkernels/a.co\nkernels\\b.co\n"));
        assert!(!entries_safe("ragon-serve.exe\n../evil.txt\n"));
        assert!(!entries_safe("kernels\\..\\..\\evil.txt\n"));
        assert!(!entries_safe("/etc/passwd\n"));
        assert!(!entries_safe("C:/Windows/x.dll\n"));
    }

    /// Runs `update` itself, with a scripted download that records what it was asked for.
    fn run_update(install: &NodeInstall, carried: &[&str], sums: &str) -> (anyhow::Result<()>, Vec<String>) {
        let asked = RefCell::new(Vec::new());
        let assets: std::collections::HashMap<&str, &str> = carried.iter().map(|name| (*name, "https://example.invalid/a")).collect();
        let download = |name: String| {
            asked.borrow_mut().push(name);
            async { anyhow::Ok(b"zip bytes".to_vec()) }
        };
        let binaries = vec![("ragon.exe".to_string(), b"new".to_vec())];
        let result = futures::executor::block_on(update(install, "v0.9.11", &assets, &download, sums.as_bytes(), &binaries));
        (result, asked.into_inner())
    }

    /// A node as `update` finds it: the running tree, no staging tree.
    fn running_node(name: &str) -> NodeInstall {
        let install = node(name);
        std::fs::remove_dir_all(install.staging()).unwrap();
        install
    }

    fn unchanged(install: &NodeInstall) {
        assert!(!install.staging().exists(), "nothing was staged");
        assert_eq!(std::fs::read_to_string(install.current().join("bin/ragon.exe")).unwrap(), "old");
    }

    const BOTH_LISTED: &str = "aa  ragon-engine-0.9.11-windows-gfx1151.zip\nbb  ragon-sidecars-0.9.11-windows-x86_64.zip\n";
    const ENGINE_LISTED: &str = "aa  ragon-engine-0.9.11-windows-gfx1151.zip\n";

    #[test]
    fn a_sidecar_archive_the_signed_sums_list_but_the_release_lacks_stops_the_update_before_anything() {
        let install = running_node("listed-missing");
        let (result, asked) = run_update(&install, &[&engine_asset("v0.9.11")], BOTH_LISTED);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("SHA256SUMS lists ragon-sidecars-0.9.11-windows-x86_64.zip, but release v0.9.11 does not carry it"), "{error}");
        assert!(asked.is_empty(), "nothing was downloaded: {asked:?}");
        unchanged(&install);
    }

    #[test]
    fn a_sidecar_archive_missing_from_the_signed_sums_stops_the_update_before_anything() {
        let install = running_node("unlisted");
        let (result, asked) = run_update(&install, &[&engine_asset("v0.9.11"), &sidecar_asset("v0.9.11")], ENGINE_LISTED);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("SHA256SUMS has no checksum for ragon-sidecars-0.9.11-windows-x86_64.zip"), "{error}");
        assert!(asked.is_empty(), "{asked:?}");
        unchanged(&install);
    }

    #[test]
    fn a_release_without_sidecars_does_not_replace_a_node_that_runs_them() {
        let install = running_node("drop-sidecars");
        let described = install.current().join("bin/sidecars");
        std::fs::create_dir_all(&described).unwrap();
        std::fs::write(described.join("voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
        std::fs::write(described.join("policy.json"), "{}").unwrap();
        let (result, asked) = run_update(&install, &[&engine_asset("v0.9.11")], ENGINE_LISTED);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("this node runs sidecars (voice)") && error.contains("the node was not updated"), "{error}");
        assert!(asked.is_empty(), "{asked:?}");
        unchanged(&install);
    }

    #[test]
    fn unreadable_release_does_not_recover_a_pending_swap() {
        let install = running_node("unreadable-release");
        let journal = install.root.join(SWAP_RECORD);
        let swap_record = "0123456789abcdef0123456789abcdef\nfalse\n";
        // An interrupted swap whose journal is already marked committed can be completed without
        // asking a service, making recovery itself observable in this stand-in.
        let record = install.root.join(RECORD);
        let original = std::fs::read_to_string(&record).unwrap();
        let committed = format!("{original}completed-swap=0123456789abcdef0123456789abcdef\n");
        std::fs::write(&record, &committed).unwrap();
        std::fs::write(&journal, swap_record).unwrap();
        let engine = engine_asset("v0.9.11");
        let assets = std::collections::HashMap::from([(engine.as_str(), "https://example.invalid/a")]);
        let asked = std::cell::Cell::new(false);
        let download = |_: String| {
            asked.set(true);
            async { bail!("release download refused") }
        };
        let binaries = vec![("ragon.exe".to_string(), b"new".to_vec())];
        let error = futures::executor::block_on(update(
            &install, "v0.9.11", &assets, &download, ENGINE_LISTED.as_bytes(), &binaries,
        )).unwrap_err();
        assert!(asked.get() && format!("{error:#}").contains("release download refused"), "{error:#}");
        assert_eq!(std::fs::read_to_string(&journal).unwrap(), swap_record);
        assert_eq!(std::fs::read_to_string(&record).unwrap(), committed);
        unchanged(&install);
    }

    #[test]
    fn a_release_without_sidecars_still_updates_a_node_without_them() {
        // It goes on to the engine zip (which fails its checksum here, before anything is staged).
        let install = running_node("legacy");
        let (result, asked) = run_update(&install, &[&engine_asset("v0.9.11")], ENGINE_LISTED);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("does not match its checksum in SHA256SUMS"), "{error}");
        assert_eq!(asked, vec![engine_asset("v0.9.11")]);
        unchanged(&install);
    }

    /// The node the updater from before the sidecars leaves: tree and record on v0.9.11, no sidecars.
    fn node_left_by_the_old_updater(name: &str) -> NodeInstall {
        let mut install = running_node(name);
        write_tag(&install, "v0.9.11", None).unwrap();
        install.tag = "v0.9.11".into();
        install
    }

    #[test]
    fn a_node_left_on_the_release_without_its_sidecars_is_due_for_them() {
        // Review rv3: the gate `ragon update` uses before it reads the release's manifest.
        let legacy = node_left_by_the_old_updater("adopt-gate");
        assert!(lacks_release_sidecars(&legacy, "v0.9.11", true));
        assert!(!lacks_release_sidecars(&legacy, "v0.9.11", false), "the release carries none");
        assert!(!lacks_release_sidecars(&legacy, "v0.9.12", true), "another tag is an ordinary update");
        let described = legacy.current().join("bin/sidecars");
        std::fs::create_dir_all(&described).unwrap();
        std::fs::write(described.join("voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
        assert!(lacks_release_sidecars(&legacy, "v0.9.11", true), "the program of one is gone");
        std::fs::create_dir_all(legacy.current().join("bin/voice")).unwrap();
        std::fs::write(legacy.current().join("bin/voice/ragon-voice.exe"), "voice").unwrap();
        assert!(lacks_release_sidecars(&legacy, "v0.9.11", true), "no list says that these are all");
        std::fs::write(legacy.current().join(ragon_node_package::manifest::MANIFEST), r#"{"schema":1,"version":"0.9.11","target":"windows-x86_64","sidecars":[],"files":[]}"#).unwrap();
        assert!(!lacks_release_sidecars(&legacy, "v0.9.11", true), "it has them");
    }

    /// Tracker #3731: a sidecar that is gone with its descriptor leaves a tree that describes only the others. The
    /// archive's own list, which staging leaves in the tree, says what belongs there.
    #[test]
    fn a_node_that_lost_a_whole_sidecar_or_a_part_of_one_is_due_for_the_archive_again() {
        let install = node_left_by_the_old_updater("lost-sidecar");
        let input = install.current().with_file_name("sidecars-in");
        for (file, text) in [
            ("bin/sidecars/policy.json", "{}"),
            ("bin/sidecars/voice.json", r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#),
            ("bin/voice/ragon-voice.exe", "voice"),
            ("bin/voice/ggml.dll", "library"),
            ("bin/sidecars/index.json", r#"{"schema":1,"id":"index","program":"index/ragon-index.exe"}"#),
            ("bin/index/ragon-index.exe", "index"),
            ("notices/voice.txt", "MIT"),
        ] {
            let path = input.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let (bin, notices, zip) = (input.join("bin"), input.join("notices"), input.join("sidecars.zip"));
        let mut inputs = ragon_node_package::pack::Inputs::new("0.9.11", "windows-x86_64", &bin);
        inputs.notices = Some(&notices);
        ragon_node_package::pack::pack(&inputs, &zip).unwrap();
        ragon_node_package::archive::stage(&zip, &install.current(), &install.models()).unwrap();
        let due = || lacks_release_sidecars(&install, "v0.9.11", true);
        assert!(!due(), "the whole archive is there");

        let at = |file: &str| install.current().join(file);
        for lost in [
            &["bin/sidecars/index.json", "bin/index/ragon-index.exe"][..],
            &["bin/voice/ggml.dll"],
            &["bin/sidecars/policy.json"],
            &["notices/voice.txt"],
        ] {
            let kept: Vec<_> = lost.iter().map(|file| std::fs::read(at(file)).unwrap()).collect();
            lost.iter().for_each(|file| std::fs::remove_file(at(file)).unwrap());
            assert!(due(), "without {lost:?}");
            lost.iter().zip(&kept).for_each(|(file, bytes)| std::fs::write(at(file), bytes).unwrap());
            assert!(!due(), "{lost:?} is back");
        }
        // A tree from before the archive's list was kept: nothing says what should be there.
        let list = at(ragon_node_package::manifest::MANIFEST);
        let kept = std::fs::read(&list).unwrap();
        std::fs::remove_file(&list).unwrap();
        assert!(due(), "without the list");
        let pair = ["bin/sidecars/index.json", "bin/index/ragon-index.exe"];
        let bytes = pair.map(|file| std::fs::read(at(file)).unwrap());
        pair.iter().for_each(|file| std::fs::remove_file(at(file)).unwrap());
        assert!(due(), "without the list and one of two sidecars");
        pair.iter().zip(&bytes).for_each(|(file, bytes)| std::fs::write(at(file), bytes).unwrap());
        std::fs::write(&list, &kept).unwrap();
        assert!(!due(), "the list is back");
        // One that was cut short.
        std::fs::write(at("bin/voice/ggml.dll"), "lib").unwrap();
        assert!(due(), "a library that is not whole");
    }

    #[test]
    fn updating_that_node_to_its_own_tag_takes_the_signed_sidecar_archive() {
        // The engine zip and the sidecar archive are both fetched (the engine's bytes are checked
        // and then fail to unpack here, before the swap).
        let install = node_left_by_the_old_updater("adopt-update");
        let engine = engine_asset("v0.9.11");
        let sums = format!("{}  {engine}\nbb  {}\n", crate::update::hex_sha256(b"zip bytes"), sidecar_asset("v0.9.11"));
        let (result, asked) = run_update(&install, &[&engine, &sidecar_asset("v0.9.11")], &sums);
        assert!(result.is_err());
        assert_eq!(asked, vec![engine, sidecar_asset("v0.9.11")]);
        unchanged(&install);
    }

    /// A sidecar archive not made by the packer, with a manifest that agrees with these entries.
    fn raw_sidecar_zip(path: &Path, files: &[(&str, &[u8])]) -> Vec<u8> {
        use ragon_node_package::manifest::{Entry, MANIFEST, Manifest};
        use std::io::Write;
        let manifest = Manifest {
            version: "0.9.11".into(),
            target: "windows-x86_64".into(),
            sidecars: files
                .iter()
                .filter_map(|(p, _)| p.strip_prefix("bin/sidecars/").and_then(|n| n.strip_suffix(".json")))
                .filter(|n| *n != "policy")
                .map(str::to_string)
                .collect(),
            files: files.iter().map(|(p, b)| Entry { path: p.to_string(), sha256: ragon_node_package::hex_sha256(b), size: b.len() as u64 }).collect(),
        };
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file(MANIFEST, opts).unwrap();
        zip.write_all(manifest.to_json().as_bytes()).unwrap();
        for (p, b) in files {
            zip.start_file(*p, opts).unwrap();
            zip.write_all(b).unwrap();
        }
        zip.finish().unwrap();
        std::fs::read(path).unwrap()
    }

    #[test]
    fn a_validly_checksummed_empty_sidecar_package_is_refused_before_the_service_is_touched() {
        // Review rv4: a node that runs voice; the release carries a sidecar archive with no
        // sidecar, listed in the signed sums with its true checksum. update() refuses it before
        // anything is unpacked (the engine zip is never opened, the service never stopped).
        let install = running_node("empty-package");
        let described = install.current().join("bin/sidecars");
        std::fs::create_dir_all(&described).unwrap();
        std::fs::write(described.join("voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
        std::fs::write(described.join("policy.json"), "{}").unwrap();
        let empty = raw_sidecar_zip(&install.root.join("empty.zip"), &[("models/whisper/ggml-small.bin", b"model")]);
        let (engine, sidecars) = (engine_asset("v0.9.11"), sidecar_asset("v0.9.11"));
        let sums = format!(
            "{}  {engine}\n{}  {sidecars}\n",
            crate::update::hex_sha256(b"zip bytes"),
            crate::update::hex_sha256(&empty)
        );
        let asked = RefCell::new(Vec::new());
        let assets: std::collections::HashMap<&str, &str> = [(engine.as_str(), "https://example.invalid/a"), (sidecars.as_str(), "https://example.invalid/b")].into();
        let download = |name: String| {
            asked.borrow_mut().push(name.clone());
            let bytes = if name == sidecars { empty.clone() } else { b"zip bytes".to_vec() };
            async move { anyhow::Ok(bytes) }
        };
        let binaries = vec![("ragon.exe".to_string(), b"new".to_vec())];
        let result = futures::executor::block_on(update(&install, "v0.9.11", &assets, &download, sums.as_bytes(), &binaries));
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("describes no sidecar") && error.contains("the node was not updated"), "{error}");
        assert_eq!(*asked.borrow(), vec![engine.clone(), sidecars.clone()]);
        unchanged(&install);
        assert!(described.join("voice.json").is_file(), "the running tree keeps its sidecars");
        assert!(!install.root.join("staging-sidecars.zip").exists() && !install.root.join("staging.zip").exists());
        // A descriptor without the node policy is refused the same way.
        let no_policy = raw_sidecar_zip(
            &install.root.join("no-policy.zip"),
            &[("bin/sidecars/voice.json", br#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#), ("bin/voice/ragon-voice.exe", b"MZ")],
        );
        let path = install.root.join("no-policy.zip");
        let sums = format!("{}  {sidecars}\n", crate::update::hex_sha256(&no_policy));
        let error = format!("{:#}", check_sidecars(&install, &path, &sidecars, sums.as_bytes()).unwrap_err());
        assert!(error.contains("lacks bin/sidecars/policy.json"), "{error}");
    }

    /// A node as `install.ps1` leaves it while the engine has no weights: the archive's sidecars in the
    /// running tree, its model in the store and the journal of that still pending.
    fn freshly_installed(name: &str) -> NodeInstall {
        let install = running_node(name);
        let zip = sidecar_archive(&install.root, b"model v1");
        let staged = ragon_node_package::archive::stage(&zip, &install.current(), &install.models()).unwrap();
        ragon_node_package::models::apply(&install.models(), &staged.incoming).unwrap();
        install
    }

    /// `update` with the true sidecar archive of the release. The engine zip has its checksum and is no zip, so
    /// the update ends there at the latest, before the service is touched.
    fn update_to_a_true_sidecar_archive(install: &NodeInstall) -> String {
        let archive = std::fs::read(sidecar_archive(&install.root, b"model v2")).unwrap();
        update_with_sidecar_archive(install, archive)
    }

    /// `update` with `archive` as the release's sidecar archive, listed with its own checksum.
    fn update_with_sidecar_archive(install: &NodeInstall, archive: Vec<u8>) -> String {
        let (engine, sidecars) = (engine_asset("v0.9.11"), sidecar_asset("v0.9.11"));
        let sums = format!(
            "{}  {engine}\n{}  {sidecars}\n",
            crate::update::hex_sha256(b"zip bytes"),
            crate::update::hex_sha256(&archive)
        );
        let assets: std::collections::HashMap<&str, &str> =
            [(engine.as_str(), "https://example.invalid/a"), (sidecars.as_str(), "https://example.invalid/b")].into();
        let download = |name: String| {
            let bytes = if name == sidecars { archive.clone() } else { b"zip bytes".to_vec() };
            async move { anyhow::Ok(bytes) }
        };
        let binaries = vec![("ragon.exe".to_string(), b"new".to_vec())];
        let result = futures::executor::block_on(update(install, "v0.9.11", &assets, &download, sums.as_bytes(), &binaries));
        unchanged(install);
        format!("{:#}", result.unwrap_err())
    }

    const MODELS_PENDING: &str = "sidecar models were neither kept nor rolled back";

    #[test]
    fn an_update_after_an_uncommitted_fresh_install_settles_the_model_journal() {
        // A tree from before the archive's list was kept (0.9.11) is as stuck as a newer one.
        for (name, listed) in [("fresh-journal", true), ("fresh-journal-unlisted", false)] {
            let install = freshly_installed(name);
            let store = install.models();
            if !listed {
                std::fs::remove_file(install.current().join(ragon_node_package::manifest::MANIFEST)).unwrap();
            }
            assert!(ragon_node_package::models::pending(&store));

            let error = update_to_a_true_sidecar_archive(&install);
            assert!(!error.contains(MODELS_PENDING), "{name}: {error}");
            assert!(error.contains("zip"), "{name}: it went on to the engine zip: {error}");
            assert!(!store.join(ragon_node_package::models::ROLLBACK).exists(), "{name}");
            assert_eq!(std::fs::read(store.join("whisper/ggml-small.bin")).unwrap(), b"model v1", "{name}");

            // The rest of the update, with an engine and a service that starts.
            for file in ["bin/ragon.exe", "engine/ragon-serve.exe"] {
                let path = install.staging().join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "new").unwrap();
            }
            let zip = sidecar_archive(&install.root, b"model v2");
            let asset = sidecar_asset("v0.9.11");
            let sums = format!("{}  {asset}\n", ragon_node_package::sha256_file(&zip).unwrap());
            stage_sidecars(&install, &zip, &asset, sums.as_bytes()).unwrap();
            let mut host = host(&install, 0, &[]);
            host.real_models = true;
            assert_eq!(swap(&install, &host, "v0.9.11").unwrap(), Outcome::Updated, "{name}");
            assert_eq!(std::fs::read(store.join("whisper/ggml-small.bin")).unwrap(), b"model v2", "{name}");
            assert!(!ragon_node_package::models::pending(&store), "{name}");
            std::fs::remove_dir_all(install.root.parent().unwrap()).unwrap();
        }
    }

    #[test]
    fn a_model_journal_that_may_still_be_needed_stops_the_update() {
        type Change = fn(&NodeInstall);
        let journal = |install: &NodeInstall| install.models().join(".rollback/journal.json");
        let cases: [(&str, Change); 7] = [
            ("replaced", |i| std::fs::write(i.models().join(".rollback/journal.json"), r#"{"replaced":["whisper/ggml-small.bin"],"added":[]}"#).unwrap()),
            ("kept-model", |i| std::fs::write(i.models().join(".rollback/old.bin"), "old").unwrap()),
            ("torn", |i| std::fs::write(i.models().join(".rollback/journal.json"), r#"{"replaced":[],"#).unwrap()),
            // The version before the interrupted update, and the one that a rollback could not finish with.
            ("previous", |i| std::fs::create_dir(i.previous()).unwrap()),
            ("failed", |i| std::fs::create_dir(i.root.join("failed")).unwrap()),
            ("lost-program", |i| std::fs::remove_file(i.current().join("bin/voice/ragon-voice.exe")).unwrap()),
            ("lost-descriptor", |i| std::fs::remove_dir_all(i.current().join("bin/sidecars")).unwrap()),
        ];
        for (name, change) in cases {
            let install = freshly_installed(&format!("needed-journal-{name}"));
            change(&install);
            let before = std::fs::read(journal(&install)).unwrap();
            let error = update_to_a_true_sidecar_archive(&install);
            assert!(error.contains(MODELS_PENDING), "{name}: {error}");
            assert_eq!(std::fs::read(journal(&install)).unwrap(), before, "{name}");
            std::fs::remove_dir_all(install.root.parent().unwrap()).unwrap();
        }
    }

    #[test]
    fn an_interrupted_add_keeps_its_models_when_the_incoming_update_fails() {
        // `install.ps1` was cut short between publishing the journal and moving the model into place.
        let install = freshly_installed("interrupted-add");
        let (store, model) = (install.models(), "whisper/ggml-small.bin");
        let waiting = store.join(ragon_node_package::models::INCOMING).join(model);
        std::fs::create_dir_all(waiting.parent().unwrap()).unwrap();
        std::fs::rename(store.join(model), &waiting).unwrap();
        let journal = store.join(".rollback/journal.json");
        let before = std::fs::read(&journal).unwrap();

        let error = update_with_sidecar_archive(&install, b"not a zip".to_vec());
        assert_eq!(std::fs::read(&waiting).ok().as_deref(), Some(&b"model v1"[..]), "the staged model is kept: {error}");
        assert_eq!(std::fs::read(&journal).ok(), Some(before), "{error}");
        assert!(error.contains(MODELS_PENDING), "{error}");
        std::fs::remove_dir_all(install.root.parent().unwrap()).unwrap();
    }

    /// Two updates of one fresh node: the second looks at the journal only when the first has let go of the node,
    /// so it never drops the models that the first has staged or moved aside since.
    #[test]
    fn an_update_waits_for_another_before_it_settles_the_model_journal() {
        let install = freshly_installed("second-updater");
        let (store, model) = (install.models(), "whisper/ggml-small.bin");
        let journal = store.join(".rollback/journal.json");
        let fresh = std::fs::read(&journal).unwrap();
        let archive = std::fs::read(sidecar_archive(&install.root, b"model v3")).unwrap();

        let (done, second) = std::sync::mpsc::channel();
        std::thread::scope(|threads| {
            // Hold the first update's lock here so unwinding releases it before the worker is joined.
            let first = crate::update::acquire_destination_lock(&install.root).unwrap();
            let install = &install;
            threads.spawn(move || done.send(update_with_sidecar_archive(install, archive)).unwrap());
            let early = second.recv_timeout(std::time::Duration::from_secs(2));
            let waits = Err(std::sync::mpsc::RecvTimeoutError::Timeout);
            assert_eq!(early, waits, "the second update ran beside the first");
            assert_eq!(std::fs::read(&journal).ok(), Some(fresh), "the second update settled the journal beside the first");

            // The first settles it, puts its own model in place and is cut short with another one still staged.
            ragon_node_package::models::commit(&store).unwrap();
            let zip = sidecar_archive(&install.root, b"model v2");
            let staged = ragon_node_package::archive::stage(&zip, &install.root.join("first"), &store).unwrap();
            ragon_node_package::models::apply(&store, &staged.incoming).unwrap();
            let waiting = store.join(ragon_node_package::models::INCOMING).join("clip/vit.onnx");
            std::fs::create_dir_all(waiting.parent().unwrap()).unwrap();
            std::fs::write(&waiting, b"staged").unwrap();
            let applied = std::fs::read(&journal).unwrap();
            drop(first);

            let error = second.recv().unwrap();
            assert!(error.contains(MODELS_PENDING), "{error}");
            assert_eq!(std::fs::read(&journal).ok(), Some(applied), "{error}");
            assert_eq!(std::fs::read(store.join(".rollback").join(model)).ok().as_deref(), Some(&b"model v1"[..]), "{error}");
            assert_eq!(std::fs::read(&waiting).ok().as_deref(), Some(&b"staged"[..]), "{error}");
        });
        std::fs::remove_dir_all(install.root.parent().unwrap()).unwrap();
    }

    /// The journal is settled before the replacement archive is looked at: with every added model in place
    /// that loses nothing when the archive turns out to be unusable.
    #[test]
    fn an_applied_journal_settled_before_an_unusable_archive_loses_no_model() {
        let install = freshly_installed("applied-unusable-archive");
        let store = install.models();

        let error = update_with_sidecar_archive(&install, b"not a zip".to_vec());
        assert!(!error.contains(MODELS_PENDING) && error.contains(&sidecar_asset("v0.9.11")), "{error}");
        assert!(!ragon_node_package::models::pending(&store));
        assert_eq!(std::fs::read(store.join("whisper/ggml-small.bin")).unwrap(), b"model v1");
        std::fs::remove_dir_all(install.root.parent().unwrap()).unwrap();
    }

    /// The supervisor's state file, scripted: one snapshot per read (the last repeats).
    struct Supervisor {
        snapshots: RefCell<Vec<String>>,
        starts: RefCell<Vec<String>>,
        clock: std::cell::Cell<u64>,
    }

    impl ragon_node_package::health::Probe for Supervisor {
        fn state(&self) -> Result<Option<ragon_node_package::health::StateFile>, String> {
            let mut all = self.snapshots.borrow_mut();
            let text = if all.len() > 1 { all.remove(0) } else { all[0].clone() };
            Ok(Some(ragon_node_package::health::StateFile { written: std::time::SystemTime::now(), text }))
        }
        fn request_start(&self, id: &str) -> Result<(), String> {
            self.starts.borrow_mut().push(id.into());
            Ok(())
        }
        fn elapsed(&self) -> std::time::Duration {
            std::time::Duration::from_secs(self.clock.get())
        }
        fn pause(&self) {
            self.clock.set(self.clock.get() + 10);
        }
    }

    /// Starts are healthy only when the tree in place passes the production sidecar check against
    /// the scripted supervisor; the model hooks run for real.
    struct AdoptHost<'a> {
        install: &'a NodeInstall,
        supervisor: Supervisor,
        calls: RefCell<Vec<String>>,
    }

    impl NodeHost for AdoptHost<'_> {
        fn jobs_in_flight(&self) -> anyhow::Result<usize> {
            Ok(0)
        }
        fn stop(&self) -> anyhow::Result<()> {
            self.calls.borrow_mut().push("stop".into());
            Ok(())
        }
        fn start_healthy(&self) -> anyhow::Result<()> {
            self.calls.borrow_mut().push("start".into());
            sidecars_healthy_with(self.install, &self.supervisor, std::time::SystemTime::now() - std::time::Duration::from_secs(1))
        }
        fn models_in(&self) -> anyhow::Result<()> {
            let store = self.install.models();
            let staged = ragon_node_package::models::staged(&store).map_err(anyhow::Error::msg)?;
            ragon_node_package::models::apply(&store, &staged).map_err(anyhow::Error::msg)
        }
        fn models_back(&self) -> anyhow::Result<()> {
            ragon_node_package::models::rollback(&self.install.models()).map(|_| ()).map_err(anyhow::Error::msg)
        }
        fn models_done(&self) -> anyhow::Result<()> {
            ragon_node_package::models::commit(&self.install.models()).map_err(anyhow::Error::msg)
        }
    }

    fn adopt(name: &str, snapshots: &[&str]) -> (NodeInstall, AdoptHost<'static>, anyhow::Result<Outcome>) {
        // The node the old updater left: tree and record on v0.9.11, no sidecars. The release's
        // archive is staged on it as update() stages it, then swapped in.
        let install: &'static NodeInstall = Box::leak(Box::new(node_left_by_the_old_updater(name)));
        std::fs::create_dir_all(install.staging().join("bin")).unwrap();
        std::fs::create_dir_all(install.staging().join("engine")).unwrap();
        std::fs::write(install.staging().join("bin/ragon.exe"), "new").unwrap();
        std::fs::write(install.staging().join("engine/ragon-serve.exe"), "new").unwrap();
        let zip = sidecar_archive(&install.root, b"model v2");
        let asset = sidecar_asset("v0.9.11");
        let sums = format!("{}  {asset}\n", ragon_node_package::sha256_file(&zip).unwrap());
        stage_sidecars(install, &zip, &asset, sums.as_bytes()).unwrap();
        let host = AdoptHost {
            install,
            supervisor: Supervisor { snapshots: RefCell::new(snapshots.iter().map(|s| s.to_string()).collect()), starts: RefCell::new(Vec::new()), clock: std::cell::Cell::new(0) },
            calls: RefCell::new(Vec::new()),
        };
        let outcome = swap(install, &host, "v0.9.11");
        (install.clone(), host, outcome)
    }

    const VOICE_ON_DEMAND: &str = r#"[{"id":"voice","state":"stopped","running":false,"enabled":true,"reason":"on demand: not running","line":"Voice (voice): on demand: not running"}]"#;
    const VOICE_RUNNING: &str = r#"[{"id":"voice","state":"running","running":true,"enabled":true,"reason":null,"line":"Voice (voice): running"}]"#;

    #[test]
    fn the_first_adoption_is_healthy_only_once_every_sidecar_of_the_archive_has_started() {
        // Review rv4: the adoption goes through the swap and the production sidecar check: voice
        // (the archive's sidecar) is asked to start and must answer.
        let (install, host, outcome) = adopt("adopt-healthy", &[VOICE_ON_DEMAND, VOICE_RUNNING]);
        assert_eq!(outcome.unwrap(), Outcome::Updated);
        assert_eq!(*host.supervisor.starts.borrow(), vec!["voice".to_string()]);
        assert!(install.current().join("bin/sidecars/voice.json").is_file());
        assert!(install.current().join("bin/sidecars/policy.json").is_file());
        assert_eq!(std::fs::read(install.models().join("whisper/ggml-small.bin")).unwrap(), b"model v2");
        assert!(!ragon_node_package::models::pending(&install.models()));
    }

    #[test]
    fn a_first_adoption_whose_sidecar_never_answers_goes_back_to_the_tree_without_sidecars() {
        let (install, host, outcome) = adopt("adopt-silent", &[VOICE_ON_DEMAND]);
        let Outcome::RolledBack { reason, restarted } = outcome.unwrap() else { panic!("not rolled back") };
        assert!(reason.contains("sidecars not healthy") && reason.contains("voice: started on demand, not answering yet"), "{reason}");
        assert!(restarted, "the tree without sidecars needs none to answer");
        assert_eq!(*host.calls.borrow(), vec!["stop", "start", "stop", "start"]);
        assert_eq!(std::fs::read_to_string(install.current().join("bin/ragon.exe")).unwrap(), "old");
        assert!(!install.current().join("bin/sidecars").exists());
        assert!(!ragon_node_package::models::pending(&install.models()));
    }

    #[test]
    fn an_unreadable_descriptor_folder_is_an_error_not_a_node_without_sidecars() {
        let install = running_node("unreadable");
        // A file where the folder should be: reading it fails, and must not read as "no sidecars".
        std::fs::write(install.current().join("bin/sidecars"), "not a folder").unwrap();
        assert!(described_sidecars(&install.current().join("bin")).is_err());
        let (result, asked) = run_update(&install, &[&engine_asset("v0.9.11")], ENGINE_LISTED);
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("could not read the sidecar descriptors"), "{error}");
        assert!(asked.is_empty(), "{asked:?}");
        unchanged(&install);
        let empty = running_node("no-sidecar-folder");
        assert!(described_sidecars(&empty.current().join("bin")).unwrap().0.is_empty());
    }
}
