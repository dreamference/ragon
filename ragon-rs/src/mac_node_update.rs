//! `ragon update` on a Mac node (specs/DREAMFERENCE_MAC_NODE.md section 6, "Update").
//!
//! `install.sh --role node` places the node under `/usr/local/lib/ragon` (root-owned): the
//! daemon's `bin/ragon` with `bin/ragon-telemetry-export` beside it (from 0.9.12; the daemon's Admin and
//! supervisor look for it there, and a release or an install may be without it), one `engine-<version>` folder per unpacked engine tarball and `engine`,
//! the symlink the LaunchDaemon `ai.dreamference.ragon-node` runs through. The installed version is the
//! folder `engine` points at. What an update puts there goes into the install record too
//! (`install_record.rs`), so that `ragon uninstall --node` knows it.
//!
//! An update, from a root shell, downloads the release's engine tarball and its own `ragon`
//! (checked against the signed `SHA256SUMS`), stages both beside the live tree, and then, with no
//! job in flight, stops the daemon (`ragon server stop`, `launchctl bootout`), puts the new `ragon`
//! in place (the old one kept as `bin/ragon.previous`), unpacks the engine folder and re-points
//! `engine`, and starts the daemon (`ragon server start`, `launchctl bootstrap`) and waits for it
//! to be healthy. When it is not, the old `ragon` and the old `engine` link are put back, the failed
//! engine folder is removed and the old version is started again. The previous engine folder stays
//! as the rollback until the next update.
//!
//! The orchestration is generic over [`MacHost`], so its tests run against a temp prefix and a host
//! that records; [`CommandHost`] is the real one and drives the node's own `ragon server`.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use crate::mac_engine::ENGINE_BIN;
use crate::update::EXPORT_COMMAND;

/// The install prefix `install.sh` uses (`RAGON_MAC_PREFIX` there too).
pub const DEFAULT_PREFIX: &str = "/usr/local/lib/ragon";
const ENGINE_PREFIX: &str = "engine-";
pub(crate) const PENDING_UPDATE: &str = ".engine-update-pending";
/// Who owns an installed node's files (`install.sh`'s `chown -R root:wheel`).
const OWNER: &str = "root:wheel";

/// An installed Mac node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacNode {
    pub prefix: PathBuf,
    /// The engine version the `engine` link names, e.g. `0.9.10`.
    pub version: String,
    /// The `user:group` a new engine folder is given: `root:wheel`, which only root can set. A test
    /// names its own user here.
    pub owner: String,
}

impl MacNode {
    pub fn ragon(&self) -> PathBuf {
        self.prefix.join("bin").join("ragon")
    }
    pub fn previous_ragon(&self) -> PathBuf {
        self.prefix.join("bin").join("ragon.previous")
    }
    pub fn staged_ragon(&self) -> PathBuf {
        self.prefix.join("bin").join(".ragon.new")
    }
    pub fn exporter(&self) -> PathBuf {
        self.prefix.join("bin").join(EXPORT_COMMAND)
    }
    pub fn previous_exporter(&self) -> PathBuf {
        self.prefix.join("bin").join(format!("{EXPORT_COMMAND}.previous"))
    }
    pub fn staged_exporter(&self) -> PathBuf {
        self.prefix.join("bin").join(format!(".{EXPORT_COMMAND}.new"))
    }
    pub fn engine_link(&self) -> PathBuf {
        self.prefix.join("engine")
    }
    pub fn engine_dir(&self, version: &str) -> PathBuf {
        self.prefix.join(format!("{ENGINE_PREFIX}{version}"))
    }
    pub fn staged_engine(&self, version: &str) -> PathBuf {
        self.prefix.join(format!(".{ENGINE_PREFIX}{version}.new"))
    }
    /// The engine folder that had the new version's name, moved aside while the new one takes it.
    pub fn aside_engine(&self, version: &str) -> PathBuf {
        self.prefix.join(format!(".{ENGINE_PREFIX}{version}.old"))
    }
}

/// The version an `engine` link's target names: `engine-0.9.10` gives `0.9.10`.
pub fn version_of_link(target: &Path) -> Option<String> {
    let name = target.file_name()?.to_str()?;
    name.strip_prefix(ENGINE_PREFIX).filter(|v| !v.is_empty()).map(str::to_string)
}

/// The node under `prefix`: its `bin/ragon` and an `engine` link to an `engine-<version>` folder.
pub fn node_at(prefix: &Path) -> Option<MacNode> {
    if !prefix.join("bin").join("ragon").is_file() {
        return None;
    }
    let version = version_of_link(&std::fs::read_link(prefix.join("engine")).ok()?)?;
    Some(MacNode { prefix: prefix.to_path_buf(), version, owner: OWNER.to_string() })
}

/// The installed Mac node, if this machine has one: `RAGON_MAC_PREFIX` (a test's prefix) or, on
/// macOS, `/usr/local/lib/ragon`.
pub fn installed() -> Option<MacNode> {
    installed_from(std::env::var_os("RAGON_MAC_PREFIX"), cfg!(target_os = "macos"))
}

/// [`installed`] with its two inputs: the variable and whether this is macOS.
pub fn installed_from(var: Option<std::ffi::OsString>, macos: bool) -> Option<MacNode> {
    let base = var.filter(|v| !v.is_empty()).or_else(|| if macos { Some(DEFAULT_PREFIX.into()) } else { None })?;
    node_at(Path::new(&base))
}

/// The engine tarball of a release: `ragon-engine-macos-arm64-<version>.tar.gz`.
pub fn engine_asset(tag: &str) -> String {
    format!("ragon-engine-macos-arm64-{}.tar.gz", tag.trim_start_matches('v'))
}

/// Refuses when `exe` is the node's own `bin/ragon`: it must not replace itself (the daemon's copy
/// is updated from the client's `ragon`, with `sudo -H ragon update`).
pub fn refuse_node_own(exe: &Path, node: &MacNode) -> anyhow::Result<()> {
    let resolved = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    if resolved(exe).starts_with(resolved(&node.prefix)) {
        bail!(
            "this ragon ({}) is the node daemon's own copy; nothing was changed. Update with the client's: \
             sudo -H ragon update (the one your shell finds, installed for your user)",
            exe.display()
        );
    }
    Ok(())
}

/// `refuse_busy` against the installed node's own `ragon server job list`, before any download.
pub fn refuse_busy_node(node: &MacNode) -> anyhow::Result<()> {
    let host = CommandHost { node, wait_s: crate::node_update::wait_seconds() };
    let running = host.jobs_in_flight().context("could not tell whether a job is running; nothing was changed")?;
    if running > 0 {
        bail!("{running} job(s) running or queued on this node; update when they finish (ragon server job list). Nothing was changed");
    }
    Ok(())
}

/// What an update needs of the machine.
pub trait MacHost {
    /// Jobs running or queued, from `ragon server job list`.
    fn jobs_in_flight(&self) -> anyhow::Result<usize>;
    /// Stops and unloads the daemon (`launchctl bootout`).
    fn stop(&self) -> anyhow::Result<()>;
    /// Loads and starts the daemon from the tree now in place and returns once it is healthy; an
    /// error when it is not within the limit.
    fn start_healthy(&self) -> anyhow::Result<()>;
    /// Starts the candidate version and verifies that it can also complete a request.
    fn start_verified(&self) -> anyhow::Result<()> {
        self.start_healthy()
    }
    /// The new engine folder is in place and the daemon stopped: installs what the engine carries
    /// for the machine (the sidecar daemons). An error is handled as an unhealthy start.
    fn engine_installed(&self, _engine: &Path) -> anyhow::Result<()> {
        Ok(())
    }
}

/// How an update ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Updated,
    /// The new version did not come up healthy; the old one runs again (`restarted`: it came up).
    RolledBack { reason: String, restarted: bool },
}

/// Makes `link` point at `target` in one rename, so the daemon never sees no link.
fn point_link(link: &Path, target: &str) -> anyhow::Result<()> {
    let tmp = link.with_file_name(".engine.link.new");
    let _ = std::fs::remove_file(&tmp);
    symlink(target, &tmp).with_context(|| format!("could not make {}", tmp.display()))?;
    std::fs::rename(&tmp, link).with_context(|| format!("could not replace {}", link.display()))
}

#[cfg(unix)]
fn symlink(target: &str, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn symlink(_target: &str, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "a Mac node exists on macOS only"))
}

/// What a swap has moved so far: what [`undo`] puts back.
#[derive(Clone, Copy, Default, serde::Deserialize, serde::Serialize)]
struct Moved {
    ragon: bool,
    /// The exporter that was there is now `.previous`.
    old_exporter: bool,
    /// The release's exporter is in place.
    new_exporter: bool,
    /// The engine folder that had the new version's name is moved aside: the live one when the version is
    /// the same.
    old_engine: bool,
    /// The release's engine folder is in place.
    new_engine: bool,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct PendingUpdate {
    previous: String,
    target: String,
    moved: Moved,
}

/// Holds the prefix while an operation can change the installed node's swap files.
#[cfg(unix)]
pub(crate) fn lock_prefix(directory: &std::fs::File) -> anyhow::Result<()> {
    match directory.try_lock() {
        Ok(()) => Ok(()),
        Err(std::fs::TryLockError::WouldBlock) => bail!("another update is in progress on this node"),
        Err(std::fs::TryLockError::Error(error)) => Err(error).context("could not lock the node prefix"),
    }
}

/// Completes a swap interrupted after placing the new files, before checking the daemon.
pub fn resume_pending(node: &MacNode) -> anyhow::Result<()> {
    let path = node.prefix.join(PENDING_UPDATE);
    if !path.try_exists()? {
        return Ok(());
    }
    #[cfg(unix)]
    let _prefix_lock = {
        let directory = std::fs::File::open(&node.prefix).context("could not open the node prefix")?;
        lock_prefix(&directory)?;
        directory
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context("could not read the interrupted Mac node update"),
    };
    let PendingUpdate { previous, target, moved } = serde_json::from_slice(&bytes)
        .context("could not read the interrupted Mac node update")?;
    let version_is_safe = |version: &str| !version.is_empty() && !version.contains(['/', '\\']);
    if !version_is_safe(&target) || !version_is_safe(&previous)
        || (node.version != target && node.version != previous)
        || !node.engine_dir(&target).join(ENGINE_BIN).is_file()
        || !node.previous_ragon().is_file()
        || (moved.old_exporter && !node.previous_exporter().is_file())
    {
        bail!("the interrupted Mac node update no longer matches the files on disk; check the node before retrying");
    }
    let old = MacNode { version: previous, ..node.clone() };
    let host = CommandHost { node, wait_s: crate::node_update::wait_seconds() };
    if node.version != target {
        point_link(&node.engine_link(), &format!("{ENGINE_PREFIX}{target}"))?;
    }
    match finish_swap(&old, &host, &target, moved)? {
        Outcome::Updated => println!("✅ Finished the interrupted Mac node update to {target}"),
        Outcome::RolledBack { reason, restarted } => bail!(
            "the interrupted Mac node update was not healthy ({reason}); rolled back to {}{}",
            old.version,
            if restarted { ", running again" } else { ", but it did not start: run `ragon server status`" }
        ),
    }
    Ok(())
}

/// Puts the old version back after a failed swap. Best effort and in order; returns what could not
/// be undone.
fn undo(node: &MacNode, new_version: &str, moved: Moved) -> Vec<String> {
    let mut left = Vec::new();
    let mut step = |what: &str, result: anyhow::Result<()>| {
        if let Err(e) = result {
            left.push(format!("{what}: {e:#}"));
        }
    };
    let old_target = format!("{ENGINE_PREFIX}{}", node.version);
    step("engine link", point_link(&node.engine_link(), &old_target));
    if moved.ragon {
        step("ragon", std::fs::rename(node.previous_ragon(), node.ragon()).map_err(Into::into));
    }
    if moved.old_exporter {
        step(EXPORT_COMMAND, std::fs::rename(node.previous_exporter(), node.exporter()).map_err(Into::into));
    } else if moved.new_exporter {
        // The node had none, so the version that runs again has none either.
        step(EXPORT_COMMAND, std::fs::remove_file(node.exporter()).map_err(Into::into));
    }
    // Until the new folder is in place, one of that name is the node's own: the engine that runs, when the
    // version is the same.
    if moved.new_engine {
        let _ = std::fs::remove_dir_all(node.engine_dir(new_version));
    }
    if moved.old_engine {
        step("engine folder", std::fs::rename(node.aside_engine(new_version), node.engine_dir(new_version)).map_err(Into::into));
    }
    left
}

/// Notes in the install record what [`swap`] is about to put in place; the engine folder has its own. An
/// install of before the record gets one here. All of it is noted, or nothing when this fails.
fn note_update(node: &MacNode, new_version: &str) -> std::io::Result<()> {
    let record = node.prefix.join(crate::install_record::NAME);
    let (new, old) = (crate::install_record::sha256(&node.staged_ragon())?, crate::install_record::sha256(&node.ragon())?);
    let file = |sum: &str, path: PathBuf| ("file", sum.to_string(), path.display().to_string());
    let target = format!("{ENGINE_PREFIX}{new_version}");
    let prefix = node.prefix.display().to_string();
    let first = [
        ("older", "-".into(), prefix.clone()),
        ("root", "prefix".into(), prefix),
        // A rollback puts the old one back.
        file(&old, node.ragon()),
    ];
    let mut lines = vec![
        file(&new, node.staged_ragon()),
        file(&new, node.ragon()),
        file(&old, node.previous_ragon()),
        ("link", target, node.engine_link().display().to_string()),
    ];
    if node.staged_exporter().is_file() {
        let new = crate::install_record::sha256(&node.staged_exporter())?;
        lines.extend([file(&new, node.staged_exporter()), file(&new, node.exporter())]);
        if node.exporter().is_file() {
            let old = crate::install_record::sha256(&node.exporter())?;
            lines.extend([file(&old, node.exporter()), file(&old, node.previous_exporter())]);
        }
    }
    crate::install_record::begin_and_note(&record, &first, &lines)
}

/// Swaps the staged `ragon`, exporter (when the release has one) and engine folder in. The staging is `bin/.ragon.new` and
/// `.engine-<new_version>.new` (as the release packs it, with [`ENGINE_BIN`]). Stops when a job is running or queued.
pub fn swap(node: &MacNode, host: &dyn MacHost, new_version: &str) -> anyhow::Result<Outcome> {
    if !node.staged_ragon().is_file() {
        bail!("the staged update has no ragon; nothing was changed");
    }
    if !node.staged_engine(new_version).join(ENGINE_BIN).is_file() {
        bail!("the staged update has no engine/{ENGINE_BIN}; nothing was changed");
    }
    let running = host.jobs_in_flight().context("could not tell whether a job is running; nothing was changed")?;
    if running > 0 {
        bail!("{running} job(s) running or queued on this node; update when they finish (ragon server job list). Nothing was changed");
    }
    let restart = |why: String| -> anyhow::Error {
        match host.start_healthy() {
            Ok(()) => anyhow::anyhow!("{why}; the old version was started again"),
            Err(e) => anyhow::anyhow!("{why}; and the old version did not start: {e:#}"),
        }
    };
    // Nothing of the node is written before the daemon is stopped, the record included. A stop that fails
    // may have taken the daemon down all the same.
    if let Err(e) = host.stop() {
        return Err(restart(format!("could not stop the node daemon, so nothing of the node was changed: {e:#}")));
    }
    if let Err(e) = note_update(node, new_version) {
        return Err(restart(format!("could not write the install record, so nothing of the node was changed: {e:#}")));
    }
    let mut moved = Moved::default();
    let placed = (|| -> anyhow::Result<()> {
        let _ = std::fs::remove_file(node.previous_ragon());
        std::fs::rename(node.ragon(), node.previous_ragon()).context("could not move the current ragon aside")?;
        moved.ragon = true;
        std::fs::rename(node.staged_ragon(), node.ragon()).context("could not put the new ragon in place")?;
        // A release without the exporter leaves the one that is there, as the client's update does.
        if node.staged_exporter().is_file() {
            let _ = std::fs::remove_file(node.previous_exporter());
            if node.exporter().is_file() {
                std::fs::rename(node.exporter(), node.previous_exporter())
                    .context("could not move the current telemetry exporter aside")?;
                moved.old_exporter = true;
            }
            std::fs::rename(node.staged_exporter(), node.exporter())
                .context("could not put the new telemetry exporter in place")?;
            moved.new_exporter = true;
        }
        // The live engine when the version is the same, else a kept rollback or one of a run cut short.
        if node.engine_dir(new_version).exists() {
            let _ = std::fs::remove_dir_all(node.aside_engine(new_version));
            std::fs::rename(node.engine_dir(new_version), node.aside_engine(new_version))
                .context("could not move the current engine folder aside")?;
            moved.old_engine = true;
        }
        std::fs::rename(node.staged_engine(new_version), node.engine_dir(new_version))
            .context("could not put the new engine folder in place")?;
        moved.new_engine = true;
        let pending = PendingUpdate { previous: node.version.clone(), target: new_version.to_string(), moved };
        // Mode 0644 whatever the umask: the uninstaller refuses a journal that others can write.
        crate::install_record::put(&node.prefix.join(PENDING_UPDATE), &serde_json::to_string(&pending)?)?;
        point_link(&node.engine_link(), &format!("{ENGINE_PREFIX}{new_version}"))
    })();
    if let Err(e) = placed {
        let left = undo(node, new_version, moved);
        let _ = std::fs::remove_file(node.staged_ragon());
        let _ = std::fs::remove_file(node.staged_exporter());
        if !left.is_empty() {
            bail!("{e:#}; and the old version could not be put back ({}); the daemon was not started", left.join("; "));
        }
        let error = restart(format!("{e:#}"));
        clear_pending(node)?;
        return Err(error);
    }
    finish_swap(node, host, new_version, moved)
}

fn clear_pending(node: &MacNode) -> anyhow::Result<()> {
    match std::fs::remove_file(node.prefix.join(PENDING_UPDATE)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("could not clear the interrupted Mac node update"),
    }
}

fn finish_swap(node: &MacNode, host: &dyn MacHost, new_version: &str, moved: Moved) -> anyhow::Result<Outcome> {
    let outcome = host
        .engine_installed(&node.engine_dir(new_version))
        .and_then(|()| host.start_verified());
    match outcome {
        Ok(()) => {
            clear_pending(node)?;
            prune(node, new_version);
            Ok(Outcome::Updated)
        }
        Err(error) => {
            let _ = host.stop();
            let left = undo(node, new_version, moved);
            if !left.is_empty() {
                bail!(
                    "the new version {new_version} was not healthy ({error:#}) and the old one could not be put back ({}); \
                     the daemon was not started",
                    left.join("; ")
                );
            }
            // The old engine's sidecar daemons are installed again from its own folder.
            let restarted = host.engine_installed(&node.engine_dir(&node.version)).is_ok() && host.start_healthy().is_ok();
            clear_pending(node)?;
            Ok(Outcome::RolledBack { reason: format!("{error:#}"), restarted })
        }
    }
}

/// After a healthy update: the engine folder of the version before stays as the rollback, any
/// older one goes.
fn prune(node: &MacNode, new_version: &str) {
    let Ok(entries) = std::fs::read_dir(&node.prefix) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(version) = name.strip_prefix(ENGINE_PREFIX) else { continue };
        if version != new_version && version != node.version {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let _ = std::fs::remove_dir_all(node.aside_engine(new_version));
}

/// The real host: the node's own `ragon server ...` commands, run from `bin/ragon`.
pub struct CommandHost<'a> {
    pub node: &'a MacNode,
    /// Seconds `server start` waits for a healthy engine.
    pub wait_s: u64,
}

impl CommandHost<'_> {
    fn server(&self, args: &[&str]) -> anyhow::Result<std::process::Output> {
        std::process::Command::new(self.node.ragon())
            .arg("server")
            .args(args)
            .output()
            .with_context(|| format!("could not run {}", self.node.ragon().display()))
    }

    fn start_status(&self) -> anyhow::Result<String> {
        let wait = self.wait_s.to_string();
        let _ = self.server(&["start", "--wait", wait.as_str()])?;
        let output = self.server(&["status"])?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            bail!("the node daemon is not healthy after {} s: {}", self.wait_s, String::from_utf8_lossy(&output.stdout).replace('\n', " ").trim())
        }
    }
}

/// Where the canary reaches the engine of `ragon server status`, whose url is the daemon's `--host` as it
/// was given. On a loopback name the engine listens on every IPv4 interface (`mac_engine::listen_host`).
fn canary_address(status: &str) -> Option<(&str, u16)> {
    let address = status.lines().find_map(|line| line.strip_prefix("url: http://"))?.strip_suffix("/v1/models")?;
    let (host, port) = address.rsplit_once(':')?;
    let host = match host.trim_start_matches('[').trim_end_matches(']') {
        "" => return None,
        "0.0.0.0" | "::" | "localhost" | "::1" => "127.0.0.1",
        other => other,
    };
    Some((host, port.parse().ok()?))
}

/// What a command that failed wrote to stderr, or how it ended when it wrote nothing.
fn failure(output: &std::process::Output) -> String {
    let said = String::from_utf8_lossy(&output.stderr);
    match said.trim() {
        "" => format!("it ended with {} and said nothing", output.status),
        said => said.to_string(),
    }
}

impl MacHost for CommandHost<'_> {
    fn jobs_in_flight(&self) -> anyhow::Result<usize> {
        let output = self.server(&["job", "list"])?;
        if !output.status.success() {
            bail!("ragon server job list failed: {}", failure(&output));
        }
        crate::node_update::count_in_flight(&String::from_utf8_lossy(&output.stdout))
    }

    fn stop(&self) -> anyhow::Result<()> {
        let output = self.server(&["stop"])?;
        if output.status.success() { Ok(()) } else { bail!("ragon server stop: {}", failure(&output)) }
    }

    fn start_healthy(&self) -> anyhow::Result<()> {
        self.start_status().map(|_| ())
    }

    fn start_verified(&self) -> anyhow::Result<()> {
        use ragon_supervisor::canary;
        let status = self.start_status()?;
        let (host, port) = canary_address(&status).context("server status did not report a model endpoint for the canary")?;
        canary::run(host, port, std::time::Duration::from_secs(canary::TIMEOUT_S))
            .map(|_| ())
            .map_err(|why| anyhow::anyhow!("the node completion canary failed: {why}"))
    }

    /// `install.sh`'s own step: releases carrying packed sidecars install their daemons from the
    /// engine folder's runtime.
    fn engine_installed(&self, engine: &Path) -> anyhow::Result<()> {
        let sidecars = engine.join("sidecars");
        if !sidecars.is_dir() {
            return Ok(());
        }
        let python = sidecars.join("python").join("bin").join("python3");
        let mut cmd = std::process::Command::new(&python);
        // -B: no .pyc files, which would be in the engine's folder and in no record.
        cmd.args(["-I", "-B", "-m", "dreamference.chat.mac_sidecars", "install", "--bundle"]).arg(&sidecars);
        let platform = sidecars.join("platform.json");
        if platform.is_file() {
            cmd.arg("--entry").arg(&platform);
        }
        let output = cmd.output().with_context(|| format!("could not run {}", python.display()))?;
        if output.status.success() { Ok(()) } else { bail!("the sidecar daemons could not be installed: {}", String::from_utf8_lossy(&output.stderr).trim()) }
    }
}

/// Unpacks a `.tar.gz` into `dest` with the system `tar`, after checking its listing, and on a Mac
/// gives the files to `owner` (`user:group`).
pub fn extract_engine(tarball: &Path, dest: &Path, owner: &str) -> anyhow::Result<()> {
    let listing = ragon_safegit::programs::start("tar").arg("-tzf").arg(tarball).output().context("could not run tar")?;
    if !listing.status.success() {
        bail!("{} is not a readable tar.gz", tarball.display());
    }
    if !crate::node_update::entries_safe(&String::from_utf8_lossy(&listing.stdout)) {
        bail!("{} has an entry outside its folder; nothing was installed", tarball.display());
    }
    std::fs::create_dir_all(dest)?;
    let status = ragon_safegit::programs::start("tar").arg("-xzf").arg(tarball).arg("-C").arg(dest).status().context("could not run tar")?;
    if !status.success() {
        bail!("could not unpack {}", tarball.display());
    }
    if cfg!(target_os = "macos") {
        let status = std::process::Command::new("/usr/sbin/chown").arg("-R").arg(owner).arg(dest).status().context("could not run chown")?;
        if !status.success() {
            bail!("could not give {} to {owner}", dest.display());
        }
    }
    crate::install_record::write_engine(dest).with_context(|| format!("could not write the record of {}", dest.display()))?;
    Ok(())
}

/// The engine of release `tag`, checked against the release's signed `SHA256SUMS` (`all_sums`).
pub async fn fetch_engine<F, Fut>(
    tag: &str,
    assets: &std::collections::HashMap<&str, &str>,
    download: &F,
    all_sums: &[u8],
) -> anyhow::Result<Vec<u8>>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    let asset = engine_asset(tag);
    if !assets.contains_key(asset.as_str()) {
        bail!("release {tag} carries no {asset}; the node was not updated");
    }
    let mut sums = crate::update::parse_sums(&String::from_utf8_lossy(all_sums));
    let expected = sums.remove(&asset).with_context(|| format!("SHA256SUMS has no checksum for {asset}; the node was not updated"))?;
    let tarball = download(asset.clone()).await?;
    if crate::update::hex_sha256(&tarball) != expected {
        bail!("{asset} does not match its checksum in SHA256SUMS; the node was not updated");
    }
    Ok(tarball)
}

/// Puts a release into `copy`, the copy of an installed node that `ragon update` works in on a machine
/// that keeps its previous version: `node/ragon`, the exporter beside it when the release has one
/// (`binaries`, as in [`update`]) and `engine`. The files there are links to the installed ones, so each is replaced and none is written over. Stops and starts nothing.
pub fn put_into_copy(copy: &Path, ragon: &[u8], binaries: &[(String, Vec<u8>)], engine: &[u8]) -> anyhow::Result<()> {
    let (new_ragon, tarball, folder) = (copy.join(".ragon.new"), copy.join(".engine.new.tar.gz"), copy.join("engine"));
    std::fs::write(&new_ragon, ragon)?;
    #[cfg(unix)]
    let owner = {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        std::fs::set_permissions(&new_ragon, std::fs::Permissions::from_mode(0o755))?;
        // The copy belongs to whoever may change the installation, on a node to root.
        let data = std::fs::metadata(copy)?;
        format!("{}:{}", data.uid(), data.gid())
    };
    #[cfg(not(unix))]
    let owner = OWNER.to_string();
    std::fs::rename(&new_ragon, copy.join("node").join("ragon"))?;
    if let Some(exporter) = exporter_in(binaries) {
        let new = copy.join(format!(".{EXPORT_COMMAND}.new"));
        write_program(&new, exporter)?;
        std::fs::rename(&new, copy.join("node").join(EXPORT_COMMAND))?;
    }
    if folder.exists() {
        std::fs::remove_dir_all(&folder)?;
    }
    std::fs::write(&tarball, engine)?;
    extract_engine(&tarball, &folder, &owner)?;
    std::fs::remove_file(&tarball)?;
    if folder.join("sidecars").is_dir() {
        println!("ℹ️  A sidecar service that is new in this release is not set up yet on a machine that keeps its previous version.");
    }
    Ok(())
}

/// The release's telemetry exporter among its downloaded `binaries`, when it carries one.
fn exporter_in(binaries: &[(String, Vec<u8>)]) -> Option<&[u8]> {
    binaries.iter().find(|(name, _)| name == EXPORT_COMMAND).map(|(_, bytes)| bytes.as_slice())
}

/// Writes a program that everyone may run and only its owner may change.
fn write_program(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Updates the node to release `tag`: the engine tarball is checked against the release's signed
/// `SHA256SUMS` (`all_sums`), `binaries` are the release's own command binaries for this machine
/// (downloaded and checked by the caller; the first is `ragon`), both are staged beside the live
/// tree, and [`swap`] does the rest. Needs a root shell (`sudo -H ragon update`).
pub async fn update<F, Fut>(
    node: &MacNode,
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
    refuse_node_own(&std::env::current_exe()?, node)?;
    let Some((_, ragon)) = binaries.iter().find(|(name, _)| name == "ragon") else {
        bail!("release {tag} carries no ragon for this machine; the node was not updated");
    };
    let version = tag.trim_start_matches('v').to_string();
    let tarball = fetch_engine(tag, assets, download, all_sums).await?;
    // Lock the prefix itself: all versions share the same staging files, and no lock file
    // needs to be added to the install record. Keep the descriptor until staging and swap end.
    #[cfg(unix)]
    let _prefix_lock = {
        let directory = std::fs::File::open(&node.prefix).context("could not open the node prefix")?;
        lock_prefix(&directory)?;
        directory
    };
    let installed = node_at(&node.prefix).context("the node is no longer installed")?;
    if installed.version != node.version {
        bail!("the node changed version during the download; run the update again");
    }
    let staged_engine = node.staged_engine(&version);
    let staged_ragon = node.staged_ragon();
    let staged_exporter = node.staged_exporter();
    let clean = || {
        let _ = std::fs::remove_dir_all(&staged_engine);
        let _ = std::fs::remove_file(&staged_ragon);
        let _ = std::fs::remove_file(&staged_exporter);
    };
    clean();
    let tar_path = node.prefix.join(".engine.new.tar.gz");
    let staged = (|| -> anyhow::Result<()> {
        std::fs::write(&tar_path, &tarball).with_context(|| {
            format!("could not write under {}: run `sudo -H ragon update` (the node's files are root-owned)", node.prefix.display())
        })?;
        extract_engine(&tar_path, &staged_engine, &node.owner)?;
        write_program(&staged_ragon, ragon)?;
        if let Some(exporter) = exporter_in(binaries) {
            write_program(&staged_exporter, exporter)?;
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(&tar_path);
    if let Err(error) = staged {
        clean();
        return Err(error);
    }
    let host = CommandHost { node, wait_s: crate::node_update::wait_seconds() };
    let outcome = swap(node, &host, &version);
    if outcome.is_err() {
        clean();
    }
    match outcome? {
        Outcome::Updated => {
            println!("✅ node updated to {tag}; the previous engine is kept in {}", node.engine_dir(&node.version).display());
            Ok(())
        }
        Outcome::RolledBack { reason, restarted } => bail!(
            "the node did not come up healthy on {tag} ({reason}); rolled back to {}{}",
            node.version,
            if restarted { ", running again" } else { ", but it did not start: run `ragon server status`" }
        ),
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Who the tests give a new engine folder to: the user they run as, since giving files to root
    /// needs root. Run as root (gate row G18), they keep the product's own owner.
    fn owner_for_tests() -> String {
        let id = |flag| String::from_utf8(std::process::Command::new("id").arg(flag).output().unwrap().stdout).unwrap().trim().to_string();
        let user = id("-u");
        if user == "0" { OWNER.to_string() } else { format!("{user}:{}", id("-g")) }
    }

    /// A node at 0.9.10 with a staged 0.9.11 (`ragon` "new", engine folder holding `bin/ragon-serve`).
    fn node(name: &str) -> (tempfile::TempDir, MacNode) {
        let dir = tempfile::Builder::new().prefix(name).tempdir().unwrap();
        let prefix = dir.path().to_path_buf();
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::write(prefix.join("bin/ragon"), "old").unwrap();
        std::fs::create_dir_all(prefix.join("engine-0.9.10/bin")).unwrap();
        std::fs::write(prefix.join("engine-0.9.10/bin/ragon-serve"), "old").unwrap();
        symlink("engine-0.9.10", &prefix.join("engine")).unwrap();
        let node = node_at(&prefix).unwrap();
        assert_eq!(node.owner, "root:wheel", "an installed node's engine belongs to root");
        stage(&node, "0.9.11");
        (dir, node)
    }

    fn stage(node: &MacNode, version: &str) {
        std::fs::write(node.staged_ragon(), "new").unwrap();
        std::fs::create_dir_all(node.staged_engine(version).join("bin")).unwrap();
        std::fs::write(node.staged_engine(version).join("bin/ragon-serve"), "new").unwrap();
    }

    struct Fake<'a> {
        node: &'a MacNode,
        jobs: usize,
        calls: RefCell<Vec<String>>,
        failing_starts: Vec<usize>,
        failing_install: bool,
        failing_stop: bool,
        /// The mode of the pending-update journal while the new version is installed.
        journal_mode: std::cell::Cell<Option<u32>>,
    }

    impl<'a> Fake<'a> {
        fn new(node: &'a MacNode) -> Self {
            Fake { node, jobs: 0, calls: RefCell::new(Vec::new()), failing_starts: Vec::new(), failing_install: false, failing_stop: false, journal_mode: Default::default() }
        }
    }

    impl MacHost for Fake<'_> {
        fn jobs_in_flight(&self) -> anyhow::Result<usize> {
            self.calls.borrow_mut().push("jobs".into());
            Ok(self.jobs)
        }
        fn stop(&self) -> anyhow::Result<()> {
            self.calls.borrow_mut().push("stop".into());
            if self.failing_stop { bail!("bootout failed") } else { Ok(()) }
        }
        fn start_healthy(&self) -> anyhow::Result<()> {
            let number = self.calls.borrow().iter().filter(|c| c.starts_with("start")).count() + 1;
            // What the daemon would run: the ragon in bin and the engine the link names.
            let ragon = std::fs::read_to_string(self.node.ragon()).unwrap_or_default();
            let engine = std::fs::read_link(self.node.engine_link()).map(|p| p.display().to_string()).unwrap_or_default();
            let serve = std::fs::read_to_string(self.node.engine_link().join("bin/ragon-serve")).unwrap_or_default();
            self.calls.borrow_mut().push(format!("start {ragon} {engine} {serve}"));
            if self.failing_starts.contains(&number) { bail!("not healthy") } else { Ok(()) }
        }
        fn engine_installed(&self, engine: &Path) -> anyhow::Result<()> {
            use std::os::unix::fs::PermissionsExt;
            let journal = std::fs::metadata(self.node.prefix.join(PENDING_UPDATE));
            self.journal_mode.set(journal.ok().map(|meta| meta.permissions().mode() & 0o7777));
            self.calls.borrow_mut().push(format!("install {}", engine.file_name().unwrap().to_string_lossy()));
            if self.failing_install { bail!("sidecars") } else { Ok(()) }
        }
    }

    fn calls(host: &Fake) -> Vec<String> {
        host.calls.borrow().clone()
    }

    #[test]
    fn a_daemon_that_does_not_stop_is_started_again_and_the_record_stays_as_it_was() {
        let (_dir, node) = node("mac-no-stop");
        let record = node.prefix.join(crate::install_record::NAME);
        let before = format!("{}\n", crate::install_record::HEADER);
        std::fs::write(&record, &before).unwrap();
        let mut host = Fake::new(&node);
        host.failing_stop = true;
        let error = format!("{:#}", swap(&node, &host, "0.9.11").unwrap_err());
        assert!(error.contains("could not stop the node daemon") && error.contains("bootout failed"), "{error}");
        assert!(error.contains("nothing of the node was changed") && error.contains("started again"), "{error}");
        assert_eq!(std::fs::read_to_string(&record).unwrap(), before);
        assert_eq!(std::fs::read_to_string(node.ragon()).unwrap(), "old");
        assert_eq!(calls(&host), ["jobs", "stop", "start old engine-0.9.10 old"]);
    }

    /// The record is written whole or not at all, so the sentence that nothing was changed is true (#3787).
    #[test]
    fn a_record_that_cannot_be_written_is_as_it_was_and_the_daemon_runs_again() {
        use std::os::unix::fs::PermissionsExt;
        let rights = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        // An install of before the record has none; its first one must not be left behind half made.
        for (legacy, unreadable) in [(true, true), (false, true), (true, false), (false, false)] {
            let (_dir, node) = node("mac-no-record");
            let record = node.prefix.join(crate::install_record::NAME);
            let before = (!legacy).then(|| format!("{}\n", crate::install_record::HEADER));
            if let Some(text) = &before {
                std::fs::write(&record, text).unwrap();
            }
            // Either a file it is to name cannot be read, or the folder takes no new file.
            if unreadable {
                std::fs::write(node.staged_exporter(), "new").unwrap();
                rights(&node.staged_exporter(), 0o000);
                assert!(std::fs::File::open(node.staged_exporter()).is_err(), "this test does not run as root");
            } else {
                rights(&node.prefix, 0o555);
            }
            let host = Fake::new(&node);
            let result = swap(&node, &host, "0.9.11");
            rights(&node.prefix, 0o755);
            let error = format!("{:#}", result.unwrap_err());
            assert!(error.contains("could not write the install record") && error.contains("nothing of the node was changed"), "{error}");
            assert_eq!(std::fs::read_to_string(&record).ok(), before, "legacy {legacy}, unreadable {unreadable}");
            assert_eq!(std::fs::read_to_string(node.ragon()).unwrap(), "old");
            assert_eq!(calls(&host), ["jobs", "stop", "start old engine-0.9.10 old"]);
        }
    }

    /// The record is replaced by a new file, which must be open to nobody that the old one was closed to,
    /// and no more trusted by the uninstaller (dreamference/ragon-tracker#4298).
    #[test]
    fn an_update_leaves_the_records_rights_as_they_were() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // A second group of the user the test runs as, where there is one: only that can be given without root.
        let groups = std::process::Command::new("id").arg("-G").output().unwrap().stdout;
        let groups: Vec<u32> = String::from_utf8(groups).unwrap().split_whitespace().map(|id| id.parse().unwrap()).collect();
        for mode in [None, Some(0o600), Some(0o640), Some(0o644), Some(0o400), Some(0o440), Some(0o444), Some(0o604), Some(0o664), Some(0o666)] {
            let (_dir, node) = node("mac-rights");
            let record = node.prefix.join(crate::install_record::NAME);
            let before = mode.map(|mode| {
                std::fs::write(&record, format!("{}\n", crate::install_record::HEADER)).unwrap();
                std::os::unix::fs::chown(&record, None, groups.last().copied()).unwrap();
                std::fs::set_permissions(&record, std::fs::Permissions::from_mode(mode)).unwrap();
                std::fs::metadata(&record).unwrap()
            });
            assert_eq!(swap(&node, &Fake::new(&node), "0.9.11").unwrap(), Outcome::Updated);
            let after = std::fs::metadata(&record).unwrap();
            // The first record of an install is for all to read.
            assert_eq!(after.mode() & 0o7777, mode.unwrap_or(0o644), "{mode:?} became {:o}", after.mode() & 0o7777);
            if let Some(before) = before {
                assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()), "{mode:?}");
            }
            let text = std::fs::read_to_string(&record).unwrap();
            assert!(text.contains(&format!("link\tengine-0.9.11\t{}\n", node.engine_link().display())), "{mode:?}: {text}");
        }
    }

    #[test]
    fn the_installed_node_is_read_from_its_engine_link() {
        let (_dir, node) = node("mac-read");
        assert_eq!(node.version, "0.9.10");
        assert_eq!(version_of_link(Path::new("engine-0.9.11")).as_deref(), Some("0.9.11"));
        assert_eq!(version_of_link(Path::new("engine")), None);
        let empty = tempfile::tempdir().unwrap();
        assert!(node_at(empty.path()).is_none());
    }

    #[test]
    fn a_mac_node_is_found_through_the_prefix_variable_and_a_machine_without_one_is_not() {
        // The old macOS-less lookup is what made `ragon update` skip a Mac node altogether.
        let (_dir, node) = node("mac-env");
        assert_eq!(installed_from(Some(node.prefix.clone().into_os_string()), false), Some(node.clone()));
        assert_eq!(installed_from(Some(node.prefix.clone().into_os_string()), true), Some(node));
        assert_eq!(installed_from(None, false), None);
        assert_eq!(installed_from(Some("".into()), false), None);
    }

    #[test]
    fn a_good_update_runs_the_new_ragon_and_engine_and_keeps_the_old_engine_for_a_rollback() {
        let (_dir, node) = node("mac-good");
        let host = Fake::new(&node);
        assert_eq!(swap(&node, &host, "0.9.11").unwrap(), Outcome::Updated);
        assert_eq!(calls(&host), ["jobs", "stop", "install engine-0.9.11", "start new engine-0.9.11 new"]);
        assert_eq!(std::fs::read_to_string(node.ragon()).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(node.previous_ragon()).unwrap(), "old");
        assert_eq!(std::fs::read_link(node.engine_link()).unwrap(), Path::new("engine-0.9.11"));
        assert!(node.engine_dir("0.9.10").join("bin/ragon-serve").is_file(), "the old engine is the rollback");
        assert_eq!(node_at(&node.prefix).unwrap().version, "0.9.11");
    }

    /// The uninstaller refuses a journal that others can write, so no umask may make it one (#6612).
    #[test]
    fn the_update_journal_is_not_writable_by_others() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, node) = node("mac-journal-mode");
        // What a umask of 0002 left behind: a rewrite that keeps or takes such a mode is refused too.
        let journal = node.prefix.join(PENDING_UPDATE);
        std::fs::write(&journal, "{}").unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o664)).unwrap();
        let host = Fake::new(&node);
        assert_eq!(swap(&node, &host, "0.9.11").unwrap(), Outcome::Updated);
        assert_eq!(host.journal_mode.get(), Some(0o644));
    }

    #[test]
    fn an_unhealthy_update_puts_the_old_ragon_and_engine_back_and_starts_them() {
        let (_dir, node) = node("mac-bad");
        let mut host = Fake::new(&node);
        host.failing_starts = vec![1];
        match swap(&node, &host, "0.9.11").unwrap() {
            Outcome::RolledBack { restarted, reason } => {
                assert!(restarted);
                assert!(reason.contains("not healthy"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(calls(&host).last().unwrap(), "start old engine-0.9.10 old");
        assert_eq!(std::fs::read_to_string(node.ragon()).unwrap(), "old");
        assert_eq!(std::fs::read_link(node.engine_link()).unwrap(), Path::new("engine-0.9.10"));
        assert!(!node.engine_dir("0.9.11").exists(), "the failed engine folder is removed");
        assert!(!node.previous_ragon().exists());
    }

    #[test]
    fn sidecar_daemons_that_cannot_be_installed_roll_the_update_back() {
        let (_dir, node) = node("mac-sidecar");
        let mut host = Fake::new(&node);
        host.failing_install = true;
        // The new engine's install fails, so the new tree is never started.
        let outcome = swap(&node, &host, "0.9.11").unwrap();
        assert!(matches!(outcome, Outcome::RolledBack { .. }));
        assert!(!calls(&host).iter().any(|c| c.starts_with("start new")), "{:?}", calls(&host));
        assert_eq!(std::fs::read_to_string(node.ragon()).unwrap(), "old");
    }

    #[test]
    fn a_job_in_flight_stops_the_update_before_the_daemon_is_stopped() {
        let (_dir, node) = node("mac-busy");
        let mut host = Fake::new(&node);
        host.jobs = 2;
        let error = swap(&node, &host, "0.9.11").unwrap_err().to_string();
        assert!(error.contains("2 job(s)"), "{error}");
        assert_eq!(calls(&host), ["jobs"]);
        assert_eq!(std::fs::read_to_string(node.ragon()).unwrap(), "old");
        assert_eq!(std::fs::read_link(node.engine_link()).unwrap(), Path::new("engine-0.9.10"));
    }

    #[test]
    fn a_staged_tree_without_the_engine_is_refused_untouched() {
        let (_dir, node) = node("mac-nostage");
        std::fs::remove_file(node.staged_engine("0.9.11").join("bin/ragon-serve")).unwrap();
        let host = Fake::new(&node);
        assert!(swap(&node, &host, "0.9.11").is_err());
        assert!(calls(&host).is_empty());
    }

    #[test]
    fn updating_to_the_installed_version_replaces_its_folder_and_a_failure_puts_it_back() {
        let (_dir, node) = node("mac-same");
        std::fs::remove_dir_all(node.staged_engine("0.9.11")).unwrap();
        stage(&node, "0.9.10");
        let mut host = Fake::new(&node);
        host.failing_starts = vec![1];
        assert!(matches!(swap(&node, &host, "0.9.10").unwrap(), Outcome::RolledBack { restarted: true, .. }));
        assert_eq!(std::fs::read_to_string(node.engine_dir("0.9.10").join("bin/ragon-serve")).unwrap(), "old");
        assert!(!node.aside_engine("0.9.10").exists());
    }

    /// The same-version repair of a node without its exporter deleted the engine it runs when it failed before
    /// that engine was moved aside (dreamference/ragon-tracker#4757).
    #[test]
    fn a_same_version_update_that_fails_before_the_engine_is_moved_leaves_the_live_engine() {
        // Something in the way of what is moved aside ends the swap at the `ragon`, the exporter or the engine.
        for at in ["ragon", "exporter", "engine"] {
            let (_dir, node) = node("mac-same-early");
            std::fs::remove_dir_all(node.staged_engine("0.9.11")).unwrap();
            stage(&node, "0.9.10");
            std::fs::write(node.staged_exporter(), "new").unwrap();
            match at {
                "ragon" => std::fs::create_dir(node.previous_ragon()).unwrap(),
                "exporter" => {
                    std::fs::write(node.exporter(), "old").unwrap();
                    std::fs::create_dir(node.previous_exporter()).unwrap();
                }
                _ => std::fs::write(node.aside_engine("0.9.10"), "a file").unwrap(),
            }
            let host = Fake::new(&node);
            let error = format!("{:#}", swap(&node, &host, "0.9.10").unwrap_err());
            assert_eq!(std::fs::read_to_string(node.engine_link().join(ENGINE_BIN)).ok().as_deref(), Some("old"), "{at}: {error}");
            assert!(error.contains("aside") && error.contains("the old version was started again"), "{at}: {error}");
            assert_eq!(calls(&host), ["jobs", "stop", "start old engine-0.9.10 old"], "{at}");
            assert_eq!(std::fs::read_to_string(node.exporter()).ok().as_deref(), (at == "exporter").then_some("old"), "{at}");
        }
    }

    /// An engine folder that already has the new version's name, a kept rollback or one of a run cut short, is
    /// put back when the update fails and does not stand in the way of one that works.
    #[test]
    fn an_engine_folder_that_was_there_under_the_new_versions_name_survives_a_failed_update() {
        for (blocked, unhealthy) in [(true, false), (false, true), (false, false)] {
            let (_dir, node) = node("mac-kept");
            std::fs::create_dir_all(node.engine_dir("0.9.11").join("bin")).unwrap();
            let kept = node.engine_dir("0.9.11").join(ENGINE_BIN);
            std::fs::write(&kept, "kept").unwrap();
            if blocked {
                std::fs::create_dir(node.previous_ragon()).unwrap();
            }
            let mut host = Fake::new(&node);
            host.failing_starts = if unhealthy { vec![1] } else { Vec::new() };
            let updated = matches!(swap(&node, &host, "0.9.11"), Ok(Outcome::Updated));
            let case = format!("blocked: {blocked}, unhealthy: {unhealthy}");
            assert_eq!(updated, !blocked && !unhealthy, "{case}");
            assert_eq!(std::fs::read_to_string(&kept).ok().as_deref(), Some(if updated { "new" } else { "kept" }), "{case}");
            assert!(!node.aside_engine("0.9.11").exists(), "{case}");
            let running = if updated { "start new engine-0.9.11 new" } else { "start old engine-0.9.10 old" };
            assert_eq!(calls(&host).last().unwrap(), running, "{case}");
        }
    }

    #[test]
    fn engines_older_than_the_rollback_are_pruned_after_a_healthy_update() {
        let (_dir, node) = node("mac-prune");
        std::fs::create_dir_all(node.engine_dir("0.9.8")).unwrap();
        let host = Fake::new(&node);
        swap(&node, &host, "0.9.11").unwrap();
        assert!(!node.engine_dir("0.9.8").exists());
        assert!(node.engine_dir("0.9.10").exists() && node.engine_dir("0.9.11").exists());
    }

    #[test]
    fn the_nodes_own_ragon_is_refused_and_the_clients_is_not() {
        let (_dir, node) = node("mac-own");
        assert!(refuse_node_own(&node.ragon(), &node).is_err());
        assert!(refuse_node_own(Path::new("/definitely/elsewhere/ragon"), &node).is_ok());
    }

    /// Tracker #4313: a place that cannot be looked at may be the node's own, so it is not taken for the
    /// client's.
    #[test]
    fn a_ragon_that_cannot_be_looked_at_is_refused_with_the_reason() {
        let (dir, node) = node("mac-own-unknown");
        let circle = dir.path().join("circle");
        symlink(&circle, &circle).unwrap();
        let answer = refuse_node_own(&circle.join("ragon"), &node).map_err(|error| format!("{error:#}"));
        let why = answer.expect_err("a place nobody could look at was taken for the client's");
        assert!(why.contains(&circle.display().to_string()) && why.contains("nothing was changed"), "{why}");
    }

    #[test]
    fn the_engine_asset_is_the_tarball_install_sh_unpacks() {
        assert_eq!(engine_asset("v0.9.11"), "ragon-engine-macos-arm64-0.9.11.tar.gz");
    }

    /// `update` end to end against a fake release: a real tarball checked against signed sums
    /// (here: plain sums), staged, swapped with a recording host's twin, the real `tar` used.
    #[test]
    fn a_release_tarball_that_does_not_match_its_sum_changes_nothing() {
        let (_dir, node) = node("mac-sum");
        for stale in [node.staged_ragon()] {
            let _ = std::fs::remove_file(stale);
        }
        let _ = std::fs::remove_dir_all(node.staged_engine("0.9.11"));
        let assets: std::collections::HashMap<&str, &str> =
            [("ragon-engine-macos-arm64-0.9.11.tar.gz", "https://example.invalid/a")].into_iter().collect();
        let download = |_name: String| async { anyhow::Ok(b"not what was signed".to_vec()) };
        let binaries = vec![("ragon".to_string(), b"new".to_vec())];
        let sums = "aa  ragon-engine-macos-arm64-0.9.11.tar.gz\n";
        let error = futures::executor::block_on(update(&node, "v0.9.11", &assets, &download, sums.as_bytes(), &binaries))
            .unwrap_err()
            .to_string();
        assert!(error.contains("does not match"), "{error}");
        assert_eq!(std::fs::read_to_string(node.ragon()).unwrap(), "old");
        assert!(!node.staged_engine("0.9.11").exists());
        assert!(!node.staged_ragon().exists());
    }

    #[test]
    fn a_release_without_the_engine_tarball_or_the_ragon_is_refused_before_a_download() {
        let (_dir, node) = node("mac-assets");
        let asked = RefCell::new(0);
        let download = |_name: String| {
            *asked.borrow_mut() += 1;
            async { anyhow::Ok(Vec::new()) }
        };
        let none: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
        let with_ragon = vec![("ragon".to_string(), b"new".to_vec())];
        let error = futures::executor::block_on(update(&node, "v0.9.11", &none, &download, b"", &with_ragon)).unwrap_err().to_string();
        assert!(error.contains("carries no ragon-engine-macos-arm64-0.9.11.tar.gz"), "{error}");
        let error = futures::executor::block_on(update(&node, "v0.9.11", &none, &download, b"", &[])).unwrap_err().to_string();
        assert!(error.contains("carries no ragon"), "{error}");
        assert_eq!(*asked.borrow(), 0);
    }

    /// A `ragon` stand-in that answers `server job list|stop|start|status` like the daemon's own,
    /// logging each call; `status` is the given exit.
    fn script(log: &Path, status_exit: i32, tag: &str) -> Vec<u8> {
        format!(
            "#!/bin/sh\n# {tag}\nshift\necho \"{tag} $*\" >> '{}'\ncase \"$1 $2\" in\n\"job list\") echo '[]';;\n\"status \") url=${{0%/*}}/../canary-url; if [ -f \"$url\" ]; then cat \"$url\"; fi; exit {status_exit};;\nesac\nexit 0\n",
            log.display()
        )
        .into_bytes()
    }

    /// A real engine tarball, its signed-sums line, and the assets of a release carrying it.
    fn release(dir: &Path) -> (Vec<u8>, String) {
        let src = dir.join("tarsrc");
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::write(src.join("bin/ragon-serve"), "new").unwrap();
        let tarball = dir.join("e.tar.gz");
        assert!(std::process::Command::new("tar").arg("-czf").arg(&tarball).arg("-C").arg(&src).arg("bin").status().unwrap().success());
        let bytes = std::fs::read(&tarball).unwrap();
        let sums = format!("{}  {}\n", crate::update::hex_sha256(&bytes), engine_asset("v0.9.11"));
        (bytes, sums)
    }

    fn put_script(path: &Path, text: Vec<u8>) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A `ragon` that ends in silence leaves only its exit to tell; what one says is told as before.
    #[test]
    fn a_job_list_or_a_stop_that_fails_in_silence_is_reported_with_its_exit() {
        let (_dir, node) = node("mac-silent");
        let host = CommandHost { node: &node, wait_s: 1 };
        for (script, reason) in [("exit 43", "43"), ("kill -9 $$", "signal: 9"), ("echo no daemon >&2; exit 43", "no daemon")] {
            put_script(&node.ragon(), format!("#!/bin/sh\n{script}\n").into_bytes());
            for (command, error) in [("job list", host.jobs_in_flight().unwrap_err()), ("stop", host.stop().unwrap_err())] {
                let error = format!("{error:#}");
                assert!(error.contains(&format!("ragon server {command}")) && error.contains(reason), "{command}, {script}: {error}");
                assert_eq!(error.contains("said nothing"), reason != "no daemon", "{command}, {script}: {error}");
            }
        }
    }

    fn run_update(node: &MacNode, new_ragon: Vec<u8>) -> anyhow::Result<()> {
        run_update_with(node, vec![("ragon".to_string(), new_ragon)])
    }

    fn run_update_with(node: &MacNode, binaries: Vec<(String, Vec<u8>)>) -> anyhow::Result<()> {
        let node = &MacNode { owner: owner_for_tests(), ..node.clone() };
        let work = tempfile::tempdir().unwrap();
        let (bytes, sums) = release(work.path());
        let name = engine_asset("v0.9.11");
        let assets: std::collections::HashMap<&str, &str> = [(name.as_str(), "https://example.invalid/a")].into_iter().collect();
        let download = |_name: String| {
            let bytes = bytes.clone();
            async move { anyhow::Ok(bytes) }
        };
        serve_canary(node, true, || {
            futures::executor::block_on(update(node, "v0.9.11", &assets, &download, sums.as_bytes(), &binaries))
        }).0
    }

    #[test]
    fn a_second_update_cannot_remove_the_first_ones_staged_files() {
        let (dir, node) = node("mac-concurrent-update");
        let log = dir.path().join("calls.log");
        put_script(&node.ragon(), script(&log, 0, "old"));
        let lock = std::fs::File::open(&node.prefix).unwrap();
        lock.try_lock().unwrap();
        std::fs::write(node.staged_ragon(), "first update").unwrap();
        std::fs::write(node.staged_exporter(), "first exporter").unwrap();

        let result = run_update(&node, script(&log, 0, "second"));
        assert_eq!(std::fs::read_to_string(node.staged_ragon()).ok().as_deref(), Some("first update"));
        assert_eq!(std::fs::read_to_string(node.staged_exporter()).ok().as_deref(), Some("first exporter"));
        assert!(node.staged_engine("0.9.11").join(ENGINE_BIN).is_file());
        assert!(result.unwrap_err().to_string().contains("another update"));
        assert!(!log.exists());
    }

    #[test]
    fn a_real_update_stops_swaps_starts_and_leaves_the_node_on_the_new_release() {
        let (dir, node) = node("mac-real");
        let log = dir.path().join("calls.log");
        put_script(&node.ragon(), script(&log, 0, "old"));
        std::fs::remove_file(node.staged_ragon()).unwrap();
        std::fs::remove_dir_all(node.staged_engine("0.9.11")).unwrap();
        run_update(&node, script(&log, 0, "new")).unwrap();
        let calls = std::fs::read_to_string(&log).unwrap();
        let calls: Vec<&str> = calls.lines().collect();
        // The old ragon asks for jobs, then stops the daemon; the new one starts it and checks it.
        assert_eq!(calls[..2], ["old job list", "old stop"]);
        assert!(calls[2].starts_with("new start") && calls[3] == "new status", "{calls:?}");
        assert_eq!(std::fs::read_link(node.engine_link()).unwrap(), Path::new("engine-0.9.11"));
        assert_eq!(std::fs::read_to_string(node.engine_dir("0.9.11").join("bin/ragon-serve")).unwrap(), "new");
        assert!(std::fs::read_to_string(node.previous_ragon()).unwrap().contains("# old"));
        assert!(!node.staged_ragon().exists() && !node.staged_engine("0.9.11").exists());
    }

    /// Review 3 of #269, point 5: a file of another package's stays as it is, and the update goes on.
    #[test]
    fn an_update_leaves_a_record_of_another_package_alone() {
        for name in ["install-record", crate::install_record::NAME] {
            let (dir, node) = node("mac-foreign-record");
            let log = dir.path().join("calls.log");
            let record = node.prefix.join(name);
            put_script(&node.ragon(), script(&log, 0, "old"));
            std::fs::write(&record, "another package's\n").unwrap();
            run_update(&node, script(&log, 0, "new")).unwrap();
            assert_eq!(std::fs::read_to_string(&record).unwrap(), "another package's\n", "{name}");
        }
    }

    /// An install of before the record gets one from its first update, for what that puts in place.
    #[test]
    fn an_update_of_a_node_without_an_install_record_begins_one() {
        use crate::install_record::{self, Made, Record};
        use std::os::unix::fs::PermissionsExt;
        for healthy in [true, false] {
            let (dir, node) = node("mac-first-record");
            let log = dir.path().join("calls.log");
            let record = node.prefix.join(install_record::NAME);
            put_script(&node.ragon(), script(&log, 0, "old"));
            let beside = node.prefix.join("ragon-install-record.new");
            std::fs::write(&beside, "a person's").unwrap();
            let updated = run_update(&node, script(&log, if healthy { 0 } else { 1 }, "new"));
            assert_eq!(updated.is_ok(), healthy, "{updated:?}");
            assert_eq!(std::fs::read_to_string(&beside).unwrap(), "a person's");
            let text = std::fs::read_to_string(&record).expect("the update began a record");
            let begun = Record::parse(&text).unwrap();
            assert!(begun.value_of("older").is_some(), "it does not speak for the rest of the install: {text}");
            assert_eq!(begun.path_of("root", "prefix"), Some(node.prefix.to_str().unwrap()));
            assert_eq!(std::fs::metadata(&record).unwrap().permissions().mode() & 0o777, 0o644);
            let made = begun.made(Path::new("/"));
            let mut names: Vec<_> = made.keys().cloned().collect();
            names.sort();
            let mut wanted = vec![node.staged_ragon(), node.ragon(), node.previous_ragon(), node.engine_link()];
            wanted.sort();
            assert_eq!(names, wanted, "only what the update puts in place");
            let sum = install_record::sha256(&node.ragon()).unwrap();
            assert!(matches!(&made[&node.ragon()], Made::File(sums) if sums.contains(&sum)), "healthy: {healthy}: {text}");
            // The next update adds to it.
            if healthy {
                put_script(&node.staged_ragon(), b"next".to_vec());
                note_update(&node, "0.9.12").unwrap();
                // Lines, not words: a Mac's temporary folder is below `/var/folders`.
                assert_eq!(std::fs::read_to_string(&record).unwrap().lines().filter(|line| line.starts_with("older")).count(), 1);
            }
        }
    }

    /// The uninstaller goes by the record: it knows the new files after an update, and the old ones after one
    /// that was rolled back.
    #[test]
    fn an_update_and_a_rollback_leave_files_that_the_install_record_names() {
        use crate::install_record::{self, Made, Record};
        for healthy in [true, false] {
            let (dir, node) = node("mac-record");
            let log = dir.path().join("calls.log");
            let record = node.prefix.join(install_record::NAME);
            put_script(&node.ragon(), script(&log, 0, "old"));
            let old = install_record::sha256(&node.ragon()).unwrap();
            let (ragon, link) = (node.ragon().display().to_string(), node.engine_link().display().to_string());
            std::fs::write(&record, format!("{}\nfile\t{old}\t{ragon}\nlink\tengine-0.9.10\t{link}\n", install_record::HEADER)).unwrap();
            let updated = run_update(&node, script(&log, if healthy { 0 } else { 1 }, "new"));
            assert_eq!(updated.is_ok(), healthy, "{updated:?}");
            let made = Record::parse(&std::fs::read_to_string(&record).unwrap()).unwrap().made(Path::new("/"));
            let named = |path: PathBuf| match &made[&path] {
                Made::File(sums) => sums.contains(&install_record::sha256(&path).unwrap()),
                Made::Link(targets) => targets.contains(&std::fs::read_link(&path).unwrap().display().to_string()),
                other => panic!("{other:?}"),
            };
            assert!(named(node.ragon()) && named(node.engine_link()), "healthy: {healthy}");
            assert!(!healthy || named(node.previous_ragon()));
            assert_eq!(node.engine_dir("0.9.11").join(install_record::ENGINE_NAME).is_file(), healthy);
        }
    }

    #[test]
    fn an_engine_that_cannot_complete_is_rolled_back() {
        let (dir, node) = node("mac-canary");
        let log = dir.path().join("calls.log");
        put_script(&node.ragon(), script(&log, 0, "old"));
        put_script(&node.staged_ragon(), script(&log, 0, "new"));
        let (outcome, requests) = serve_canary(&node, false, || {
            let host = CommandHost { node: &node, wait_s: 1 };
            swap(&node, &host, "0.9.11").unwrap()
        });
        assert!(matches!(outcome, Outcome::RolledBack { reason, restarted: true }
            if reason.contains("/v1/responses answered 503")));
        assert_eq!(requests, ["GET /v1/models HTTP/1.1", "POST /v1/responses HTTP/1.1"]);
        assert_eq!(std::fs::read_link(node.engine_link()).unwrap(), Path::new("engine-0.9.10"));
    }

    /// The status address is the daemon's `--host`, which may be every interface or a name.
    #[test]
    fn the_canary_reaches_the_engine_at_every_listen_address() {
        for host in ["0.0.0.0", "localhost", "::", "::1", "[::1]"] {
            let (dir, node) = node("mac-canary-host");
            let log = dir.path().join("calls.log");
            put_script(&node.ragon(), script(&log, 0, "old"));
            put_script(&node.staged_ragon(), script(&log, 0, "new"));
            let (outcome, requests) = serve_canary(&node, true, || {
                let url = node.prefix.join("canary-url");
                let status = std::fs::read_to_string(&url).unwrap();
                std::fs::write(&url, status.replace("127.0.0.1", host)).unwrap();
                let host = CommandHost { node: &node, wait_s: 1 };
                swap(&node, &host, "0.9.11").unwrap()
            });
            assert_eq!(outcome, Outcome::Updated, "{host}");
            assert_eq!(requests.len(), 2, "{host}");
        }
        assert_eq!(canary_address("url: http://node.example:8000/v1/models\n"), Some(("node.example", 8000)));
        assert_eq!(canary_address("url: http://nowhere/v1/models\n"), None);
    }

    fn serve_canary<T>(node: &MacNode, complete: bool, action: impl FnOnce() -> T) -> (T, Vec<String>) {
        serve_canary_at(&node.prefix.join("canary-url"), complete, action)
    }

    /// Runs `action` beside an engine whose address, as `ragon server status` prints it, is in `url`.
    pub(crate) fn serve_canary_at<T>(url: &Path, complete: bool, action: impl FnOnce() -> T) -> (T, Vec<String>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        std::fs::write(url, format!("url: http://{address}/v1/models\n")).unwrap();
        let worker = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for mut stream in listener.incoming().flatten() {
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let request = line.trim_end().to_owned();
                let mut length = 0;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("Content-Length: ") {
                        length = value.trim().parse().unwrap();
                    }
                }
                reader.read_exact(&mut vec![0; length]).unwrap();
                let (status, body) = if request.starts_with("GET ") {
                    ("200 OK", r#"{"data":[{"id":"fixture"}]}"#)
                } else if complete {
                    ("200 OK", concat!(
                        "data: ",
                        r#"{"type":"response.completed","response":{"output":[{"type":"function_call","name":"get_weather","call_id":"c1","arguments":"{\"city\":\"Paris\"}"}]}}"#,
                        "\n\n"
                    ))
                } else {
                    ("503 Service Unavailable", "fixture completion failed")
                };
                write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
                requests.push(request);
            }
            requests
        });
        let result = action();
        drop(std::net::TcpStream::connect(address).unwrap());
        (result, worker.join().unwrap())
    }

    #[test]
    fn a_real_update_whose_new_daemon_is_not_healthy_is_rolled_back_to_the_old_release() {
        let (dir, node) = node("mac-real-bad");
        let log = dir.path().join("calls.log");
        put_script(&node.ragon(), script(&log, 0, "old"));
        std::fs::remove_file(node.staged_ragon()).unwrap();
        std::fs::remove_dir_all(node.staged_engine("0.9.11")).unwrap();
        let error = run_update(&node, script(&log, 1, "new")).unwrap_err().to_string();
        assert!(error.contains("rolled back to 0.9.10, running again"), "{error}");
        assert!(std::fs::read_to_string(node.ragon()).unwrap().contains("# old"));
        assert_eq!(std::fs::read_link(node.engine_link()).unwrap(), Path::new("engine-0.9.10"));
        assert!(!node.engine_dir("0.9.11").exists());
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(calls.trim_end().ends_with("old status"), "the old version was started again: {calls}");
    }
    /// The daemon's Admin and supervisor look for the telemetry exporter beside `bin/ragon` (#2526). An
    /// update brings it, and records it for the uninstaller; a rollback leaves what was there before,
    /// which on a node of an older release is nothing.
    #[test]
    fn an_update_brings_the_telemetry_exporter_and_a_rollback_takes_it_back() {
        use crate::install_record::{self, Made, Record};
        for (had, carried, healthy) in
            [(false, true, true), (false, true, false), (true, true, true), (true, true, false), (true, false, true), (false, false, true)]
        {
            let case = format!("had: {had}, carried: {carried}, healthy: {healthy}");
            let (dir, node) = node("mac-export");
            let log = dir.path().join("calls.log");
            let exporter = node.prefix.join("bin").join("ragon-telemetry-export");
            put_script(&node.ragon(), script(&log, 0, "old"));
            std::fs::remove_file(node.staged_ragon()).unwrap();
            std::fs::remove_dir_all(node.staged_engine("0.9.11")).unwrap();
            if had {
                put_script(&exporter, b"old exporter".to_vec());
            }
            // Left by a run that was cut short: not this release's, so never put in place.
            std::fs::write(node.prefix.join("bin/.ragon-telemetry-export.new"), "stale").unwrap();
            let mut binaries = vec![("ragon".to_string(), script(&log, if healthy { 0 } else { 1 }, "new"))];
            if carried {
                binaries.push(("ragon-telemetry-export".to_string(), b"new exporter".to_vec()));
            }
            let updated = run_update_with(&node, binaries);
            assert_eq!(updated.is_ok(), healthy, "{case}: {updated:?}");
            let wanted = if carried && healthy { Some("new exporter") } else { had.then_some("old exporter") };
            assert_eq!(std::fs::read_to_string(&exporter).ok().as_deref(), wanted, "{case}");
            assert!(!node.prefix.join("bin/.ragon-telemetry-export.new").exists(), "{case}");
            if wanted.is_some() && carried {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(std::fs::metadata(&exporter).unwrap().permissions().mode() & 0o777, 0o755, "{case}");
                let text = std::fs::read_to_string(node.prefix.join(install_record::NAME)).unwrap();
                let made = Record::parse(&text).unwrap().made(Path::new("/"));
                let sum = install_record::sha256(&exporter).unwrap();
                assert!(matches!(made.get(&exporter), Some(Made::File(sums)) if sums.contains(&sum)), "{case}: {text}");
            }
        }
    }

    /// A machine that keeps its previous version updates a copy whose files are links to the installed
    /// ones: the exporter goes in beside `node/ragon`, and nothing is written over.
    #[test]
    fn a_copy_for_a_rollback_gets_the_releases_telemetry_exporter() {
        use std::os::unix::fs::PermissionsExt;
        for (had, carried) in [(false, true), (true, true), (true, false), (false, false)] {
            let case = format!("had: {had}, carried: {carried}");
            let work = tempfile::tempdir().unwrap();
            let (bytes, _) = release(work.path());
            let (copy, installed) = (work.path().join("copy"), work.path().join("installed-exporter"));
            std::fs::create_dir_all(copy.join("node")).unwrap();
            let exporter = copy.join("node").join("ragon-telemetry-export");
            if had {
                std::fs::write(&installed, "old exporter").unwrap();
                symlink(installed.to_str().unwrap(), &exporter).unwrap();
            }
            let mut binaries = vec![("ragon".to_string(), b"new".to_vec())];
            if carried {
                binaries.push(("ragon-telemetry-export".to_string(), b"new exporter".to_vec()));
            }
            put_into_copy(&copy, b"new", &binaries, &bytes).unwrap();
            let wanted = if carried { Some("new exporter") } else { had.then_some("old exporter") };
            assert_eq!(std::fs::read_to_string(&exporter).ok().as_deref(), wanted, "{case}");
            if had {
                assert_eq!(std::fs::read_to_string(&installed).unwrap(), "old exporter", "{case}");
            }
            if carried {
                assert_eq!(std::fs::metadata(&exporter).unwrap().permissions().mode() & 0o777, 0o755, "{case}");
            }
        }
    }

}
