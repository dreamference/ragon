//! `ragon update` on a Mac node (specs/DREAMFERENCE_MAC_NODE.md §6).
//!
//! The node installer (`install.sh --role node`) leaves a root-owned tree under
//! `/usr/local/lib/ragon`: `bin/ragon` (what the daemon runs) and `engine-<version>` linked as
//! `engine`, and the LaunchDaemon `ai.dreamference.ragon-node`. The client update only replaces the
//! binaries beside the running executable, so without this module the daemon's ragon, its engine
//! and the daemon stay on the old release.
//!
//! The update is one transaction under an exclusive lock: the prefix and its ancestors must be
//! root-owned and not writable by others, the release's engine tarball is checked against the signed
//! sums and unpacked into a private staging folder, the daemon is stopped, `bin/ragon` is replaced
//! by an atomic rename (the old one kept as a hard link) and the `engine` link by an atomic rename.
//! The new version must serve: a new supervisor process whose engine child is the new release's
//! `ragon-serve`, which holds the node's port and answers `/v1/models`. Otherwise every step is
//! undone and the old version started again, and any step that cannot be undone is reported.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

/// The node installer's prefix.
pub const DEFAULT_PREFIX: &str = "/usr/local/lib/ragon";
pub const LABEL: &str = "ai.dreamference.ragon-node";
const ENGINE_PREFIX: &str = "engine-";

/// An installed Mac node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacNode {
    pub prefix: PathBuf,
    /// The engine version `engine` links to (`engine-<version>`).
    pub version: String,
    pub label: String,
    pub port: u16,
}

impl MacNode {
    pub fn ragon(&self) -> PathBuf {
        self.prefix.join("bin").join("ragon")
    }
    pub fn engine_link(&self) -> PathBuf {
        self.prefix.join("engine")
    }
    pub fn engine_dir(&self, version: &str) -> PathBuf {
        self.prefix.join(format!("{ENGINE_PREFIX}{version}"))
    }
    pub fn engine_exe(&self, version: &str) -> PathBuf {
        self.engine_dir(version).join("bin").join("ragon-serve")
    }
}

#[cfg(test)]
thread_local! {
    /// A test's prefix for [`installed`]: production discovery never reads the environment.
    pub static TEST_PREFIX: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// The installed Mac node: on macOS only, at the installer's fixed prefix.
pub fn installed() -> Option<MacNode> {
    #[cfg(test)]
    if let Some(prefix) = TEST_PREFIX.with(|p| p.borrow().clone()) {
        return at(&prefix);
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    at(Path::new(DEFAULT_PREFIX))
}

/// A node at `prefix`: `bin/ragon` and an `engine` link to `engine-<version>`. The tests' entry.
pub fn at(prefix: &Path) -> Option<MacNode> {
    if !prefix.join("bin").join("ragon").is_file() {
        return None;
    }
    let target = std::fs::read_link(prefix.join("engine")).ok()?;
    let version = target.file_name()?.to_str()?.strip_prefix(ENGINE_PREFIX)?.to_string();
    Some(MacNode { prefix: prefix.to_path_buf(), version, label: LABEL.to_string(), port: 8000 })
}

/// Whether the node's engine is older than release `tag`.
pub fn older(node: &MacNode, tag: &str) -> bool {
    matches!(
        crate::update::decide(Some(node.version.trim_start_matches('v')), tag.trim_start_matches('v')),
        crate::update::Decision::Install
    )
}

/// Whether the running launcher is the node's own `bin/ragon`: then the client install must not
/// replace it, the node transaction owns that destination (and its rollback copy).
pub fn is_node_own(exe: &Path, node: &MacNode) -> bool {
    match (exe.canonicalize(), node.ragon().canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => exe == node.ragon(),
    }
}

pub fn engine_asset(tag: &str) -> String {
    format!("ragon-engine-macos-arm64-{}.tar.gz", tag.trim_start_matches('v'))
}

/// Who must own the trusted tree and where the ancestor walk ends: root and `/` in production, a
/// test's own uid and folder in the tests.
#[derive(Clone, Debug)]
pub struct Trust {
    pub owner: u32,
    pub top: PathBuf,
}

impl Trust {
    pub fn root() -> Trust {
        Trust { owner: 0, top: PathBuf::from("/") }
    }
}

/// The prefix, every ancestor, `bin` and the node's ragon must be owned by `owner`, not writable by
/// group or others, not links; the ragon is a regular executable file. Nothing from a tree another
/// user can change is executed.
#[cfg(unix)]
pub fn verify_trusted(node: &MacNode, trust: &Trust) -> anyhow::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let check = |path: &Path| -> anyhow::Result<std::fs::Metadata> {
        let meta = std::fs::symlink_metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
        if meta.uid() != trust.owner {
            bail!("{} is not owned by root; the node was not updated", path.display());
        }
        if meta.mode() & 0o022 != 0 {
            bail!("{} is writable by others; the node was not updated", path.display());
        }
        Ok(meta)
    };
    let real = node.prefix.canonicalize().with_context(|| format!("cannot resolve {}", node.prefix.display()))?;
    let top = trust.top.canonicalize().unwrap_or_else(|_| trust.top.clone());
    if !real.starts_with(&top) {
        bail!("{} is not under {}; the node was not updated", real.display(), top.display());
    }
    for dir in real.ancestors() {
        let meta = check(dir)?;
        if !meta.is_dir() {
            bail!("{} is not a folder; the node was not updated", dir.display());
        }
        if dir == top {
            break;
        }
    }
    let bin = check(&real.join("bin"))?;
    if !bin.is_dir() {
        bail!("{} is not a folder", real.join("bin").display());
    }
    let ragon = check(&real.join("bin").join("ragon"))?;
    if !ragon.is_file() || ragon.permissions().mode() & 0o111 == 0 {
        bail!("{} is not an executable file; the node was not updated", node.ragon().display());
    }
    Ok(())
}
#[cfg(not(unix))]
pub fn verify_trusted(_node: &MacNode, _trust: &Trust) -> anyhow::Result<()> {
    bail!("a Mac node needs a unix host")
}

/// Before anything is downloaded: the tree is trusted and this process may write it (root).
pub fn preflight(node: &MacNode) -> anyhow::Result<()> {
    verify_trusted(node, &Trust::root())?;
    let path = std::ffi::CString::new(node.prefix.as_os_str().as_encoded_bytes())?;
    if unsafe { libc::access(path.as_ptr(), libc::W_OK) } != 0 {
        bail!("the node under {} is root-owned; nothing was changed. Update it with `sudo ragon update`", node.prefix.display());
    }
    Ok(())
}

/// The exclusive transaction lock (`<prefix>/.update.lock`): a second `ragon update` waits for no
/// one, it stops.
#[derive(Debug)]
pub struct Lock(std::fs::File);

pub fn lock(node: &MacNode) -> anyhow::Result<Lock> {
    use std::fs::OpenOptions;
    let path = node.prefix.join(".update.lock");
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(&path).with_context(|| {
        format!("could not open {}: run `sudo ragon update` (the node's folder is root-owned); nothing was changed", path.display())
    })?;
    file.try_lock().map_err(|_| anyhow::anyhow!("another ragon update of this node is running; nothing was changed"))?;
    Ok(Lock(file))
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// What a started daemon must be: its supervisor is a new process, whose child is `engine_exe`,
/// which holds the node's port.
#[derive(Clone, Debug)]
pub struct Expected {
    pub old_supervisor: Option<u32>,
    pub engine_exe: PathBuf,
}

/// One row of the process table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub exe: PathBuf,
}

/// Parses `ps -axo pid=,ppid=,comm=` (the command is the rest of the line).
pub fn parse_procs(text: &str) -> Vec<Proc> {
    text.lines()
        .filter_map(|line| {
            let mut it = line.trim_start().splitn(3, char::is_whitespace);
            let pid = it.next()?.parse().ok()?;
            let ppid = it.next()?.trim().parse().ok()?;
            Some(Proc { pid, ppid, exe: PathBuf::from(it.next()?.trim()) })
        })
        .collect()
}

/// The listener must be the engine child of the new supervisor, running the new release's binary.
pub fn listener_is_new_engine(procs: &[Proc], supervisor: u32, listener: u32, expected: &Expected) -> anyhow::Result<()> {
    if Some(supervisor) == expected.old_supervisor {
        bail!("the daemon's process {supervisor} is the one that was stopped");
    }
    let Some(engine) = procs.iter().find(|p| p.pid == listener) else {
        bail!("the process {listener} that holds the port is not running");
    };
    if engine.ppid != supervisor {
        bail!("the process {listener} that holds the port is not the daemon's child (its parent is {})", engine.ppid);
    }
    if engine.exe != expected.engine_exe {
        bail!("the process {listener} that holds the port runs {}, not {}", engine.exe.display(), expected.engine_exe.display());
    }
    Ok(())
}

/// What the swap needs from the machine: a recording fake in the tests, [`CommandHost`] for real.
pub trait MacHost {
    fn jobs_in_flight(&self) -> anyhow::Result<usize>;
    fn stop(&self) -> anyhow::Result<()>;
    /// Starts the daemon and returns once the expected engine serves.
    fn start_serving(&self, expected: &Expected) -> anyhow::Result<()>;
    fn supervisor_pid(&self) -> Option<u32>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Updated,
    /// `restored`: every step was undone; `restarted`: the old version serves again.
    RolledBack { reason: String, restored: bool, restarted: bool },
}

fn relink(link: &Path, target: &str) -> anyhow::Result<()> {
    let tmp = link.with_file_name(".engine.link.new");
    let _ = std::fs::remove_file(&tmp);
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, &tmp)?;
    #[cfg(not(unix))]
    bail!("a Mac node link needs a unix host ({target})");
    std::fs::rename(&tmp, link)?;
    Ok(())
}

/// Swaps in `engine_staged` (a folder holding the release's engine) as `engine-<version>` and
/// `ragon_new` as `bin/ragon`, with the daemon stopped; undoes it all when the new version does not
/// serve. The caller holds the [`Lock`].
pub fn swap(node: &MacNode, host: &dyn MacHost, version: &str, engine_staged: &Path, ragon_new: &Path) -> anyhow::Result<Outcome> {
    if !engine_staged.join("bin").join("ragon-serve").is_file() {
        bail!("the staged engine has no bin/ragon-serve; nothing was changed");
    }
    let running = host.jobs_in_flight().context("could not tell whether a job is running; nothing was changed")?;
    if running > 0 {
        bail!("{running} job(s) running or queued on this node; update when they finish. Nothing was changed");
    }
    let ragon = node.ragon();
    let ragon_old = node.prefix.join("bin").join(".ragon.previous");
    let (dir, link) = (node.engine_dir(version), node.engine_link());
    let old_link = std::fs::read_link(&link).context("the engine link is gone; nothing was changed")?.to_string_lossy().into_owned();
    let aside = node.prefix.join(format!(".engine-{version}.previous"));
    let expected = Expected { old_supervisor: host.supervisor_pid(), engine_exe: node.engine_exe(version) };
    // The old ragon is kept as a hard link, so `bin/ragon` is never absent: the new one replaces it
    // by one rename.
    let _ = std::fs::remove_file(&ragon_old);
    std::fs::hard_link(&ragon, &ragon_old).context("could not keep the old ragon for the rollback; nothing was changed")?;
    let _ = std::fs::remove_dir_all(&aside);
    host.stop().context("could not stop the daemon; nothing was changed")?;
    let had_dir = dir.exists();
    let mut done: Vec<&str> = Vec::new();
    let placed = (|| -> anyhow::Result<()> {
        if had_dir {
            std::fs::rename(&dir, &aside)?;
            done.push("aside");
        }
        std::fs::rename(engine_staged, &dir)?;
        done.push("engine");
        std::fs::rename(ragon_new, &ragon)?;
        done.push("ragon");
        relink(&link, &format!("{ENGINE_PREFIX}{version}"))?;
        done.push("link");
        Ok(())
    })();
    let result = placed.and_then(|()| host.start_serving(&expected));
    match result {
        Ok(()) => {
            let _ = std::fs::remove_file(&ragon_old);
            if had_dir {
                let _ = std::fs::remove_dir_all(&aside);
            }
            Ok(Outcome::Updated)
        }
        Err(error) => {
            let mut failures: Vec<String> = Vec::new();
            fn note(failures: &mut Vec<String>, what: &str, r: std::io::Result<()>) {
                if let Err(e) = r {
                    failures.push(format!("{what}: {e}"));
                }
            }
            if let Err(e) = host.stop() {
                failures.push(format!("could not stop the new daemon: {e:#}"));
            }
            note(&mut failures, "the old engine link was not put back", relink(&link, &old_link).map_err(std::io::Error::other));
            note(&mut failures, "the old ragon was not put back", std::fs::rename(&ragon_old, &ragon));
            let _ = std::fs::remove_file(&ragon_old);
            if done.contains(&"engine") {
                note(&mut failures, "the new engine folder was not removed", std::fs::remove_dir_all(&dir));
            }
            if had_dir {
                note(&mut failures, "the old engine folder was not put back", std::fs::rename(&aside, &dir));
            }
            let restored = failures.is_empty();
            let mut reason = format!("{error:#}");
            if !restored {
                reason.push_str(&format!("; and the rollback was incomplete ({})", failures.join("; ")));
            }
            let restarted = restored && host.start_serving(&Expected { old_supervisor: None, engine_exe: node.engine_exe(&node.version) }).is_ok();
            Ok(Outcome::RolledBack { reason, restored, restarted })
        }
    }
}

/// Whether `launchctl bootout` failed because the service was not loaded (already stopped).
pub fn not_loaded(code: Option<i32>, stderr: &str) -> bool {
    code == Some(113) || code == Some(3) || stderr.contains("Could not find service") || stderr.contains("No such process")
}

/// The real host: `ragon server job list` from the node's own (verified) ragon, `launchctl` for the
/// daemon, `ps` and `lsof` for who serves the port, and an HTTP GET of `/v1/models`.
pub struct CommandHost<'a> {
    pub node: &'a MacNode,
    pub wait_s: u64,
}

fn parse_pid(print: &str) -> Option<u32> {
    print.lines().find_map(|l| l.trim().strip_prefix("pid = ").and_then(|v| v.trim().parse().ok()))
}

fn models_answer(port: u16) -> bool {
    use std::io::{Read, Write};
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], port)), std::time::Duration::from_secs(3)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    if s.write_all(b"GET /v1/models HTTP/1.0\r\nHost: localhost\r\n\r\n").is_err() {
        return false;
    }
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out.starts_with("HTTP/1.0 200") || out.starts_with("HTTP/1.1 200")
}

fn listener_pid(port: u16) -> Option<u32> {
    let out = std::process::Command::new("lsof")
        .args(["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-Fp"])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).lines().find_map(|l| l.strip_prefix('p')?.parse().ok())
}

fn process_table() -> Vec<Proc> {
    std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,comm="])
        .output()
        .map(|o| parse_procs(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}

impl MacHost for CommandHost<'_> {
    fn jobs_in_flight(&self) -> anyhow::Result<usize> {
        // Executed only from a tree that is root-owned and closed to others.
        verify_trusted(self.node, &Trust::root())?;
        let output = std::process::Command::new(self.node.ragon())
            .args(["server", "job", "list"])
            .output()
            .with_context(|| format!("could not run {}", self.node.ragon().display()))?;
        if !output.status.success() {
            bail!("{}", crate::node_update::job_list_error(&String::from_utf8_lossy(&output.stderr)));
        }
        crate::node_update::count_in_flight(&String::from_utf8_lossy(&output.stdout))
    }

    fn stop(&self) -> anyhow::Result<()> {
        let output = std::process::Command::new("launchctl")
            .args(["bootout", &format!("system/{}", self.node.label)])
            .output()
            .context("could not run launchctl")?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        if output.status.success() || not_loaded(output.status.code(), &stderr) {
            return Ok(());
        }
        bail!("launchctl bootout: {}", stderr.trim())
    }

    fn start_serving(&self, expected: &Expected) -> anyhow::Result<()> {
        let plist = format!("/Library/LaunchDaemons/{}.plist", self.node.label);
        let output = std::process::Command::new("launchctl")
            .args(["bootstrap", "system", &plist])
            .output()
            .context("could not run launchctl")?;
        if !output.status.success() {
            bail!("launchctl bootstrap: {}", String::from_utf8_lossy(&output.stderr).trim());
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(self.wait_s);
        let mut last = String::from("the daemon has not started");
        loop {
            if let (Some(supervisor), Some(listener)) = (self.supervisor_pid(), listener_pid(self.node.port)) {
                match listener_is_new_engine(&process_table(), supervisor, listener, expected) {
                    Ok(()) if models_answer(self.node.port) => return Ok(()),
                    Ok(()) => last = "the engine holds the port but /v1/models does not answer".into(),
                    Err(e) => last = format!("{e:#}"),
                }
            }
            if std::time::Instant::now() >= deadline {
                bail!("the daemon did not serve the new engine on port {} within {} s ({last})", self.node.port, self.wait_s);
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }

    fn supervisor_pid(&self) -> Option<u32> {
        let out = std::process::Command::new("launchctl").args(["print", &format!("system/{}", self.node.label)]).output().ok()?;
        parse_pid(&String::from_utf8_lossy(&out.stdout))
    }
}

/// A private, exclusive staging folder under the prefix (mode 0700, never an existing path).
fn private_dir(node: &MacNode) -> anyhow::Result<PathBuf> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = node.prefix.join(format!(".staging-{}-{nanos}", std::process::id()));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    Ok(dir)
}

/// A new file that did not exist and is not followed through a link (`O_EXCL`), mode `mode`.
fn exclusive_file(path: &Path, mode: u32, bytes: &[u8]) -> anyhow::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode).custom_flags(libc::O_NOFOLLOW);
    }
    let _ = mode;
    let mut file = options.open(path).with_context(|| format!("could not create {}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Unpacks the engine tarball (members checked relative and link-free by the listing) into `dest`.
pub fn extract_engine(tarball: &Path, dest: &Path) -> anyhow::Result<()> {
    let listing = std::process::Command::new("tar").arg("-tvzf").arg(tarball).output().context("could not run tar")?;
    if !listing.status.success() {
        bail!("{} is not a readable tarball", tarball.display());
    }
    let text = String::from_utf8_lossy(&listing.stdout);
    if text.lines().any(|l| l.starts_with('l') || l.starts_with('h')) {
        bail!("{} has a link member; nothing was installed", tarball.display());
    }
    let names = std::process::Command::new("tar").arg("-tzf").arg(tarball).output().context("could not run tar")?;
    if !crate::node_update::entries_safe(&String::from_utf8_lossy(&names.stdout)) {
        bail!("{} has an entry outside its folder; nothing was installed", tarball.display());
    }
    std::fs::create_dir_all(dest)?;
    if !std::process::Command::new("tar").arg("-xzf").arg(tarball).arg("-C").arg(dest).status().context("could not run tar")?.success() {
        bail!("could not unpack {}", tarball.display());
    }
    Ok(())
}

/// The whole update with the real machine.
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
    let host = CommandHost { node, wait_s: crate::node_update::wait_seconds() };
    update_with(node, &host, &Trust::root(), tag, assets, download, all_sums, binaries).await
}

/// [`update`] with the machine and the trusted owner injected: the entry the tests drive.
#[allow(clippy::too_many_arguments)]
pub async fn update_with<F, Fut>(
    node: &MacNode,
    host: &dyn MacHost,
    trust: &Trust,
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
    let version = tag.trim_start_matches('v');
    let Some((_, ragon_bytes)) = binaries.iter().find(|(name, _)| name == "ragon") else {
        bail!("release {tag} carries no ragon for this machine; the node was not updated");
    };
    verify_trusted(node, trust)?;
    let asset = engine_asset(tag);
    if !assets.contains_key(asset.as_str()) {
        bail!("release {tag} carries no {asset}; the node was not updated");
    }
    let mut sums = crate::update::parse_sums(&String::from_utf8_lossy(all_sums));
    let expected = sums.remove(&asset).with_context(|| format!("SHA256SUMS has no checksum for {asset}; the node was not updated"))?;
    let bytes = download(asset.clone()).await?;
    if crate::update::hex_sha256(&bytes) != expected {
        bail!("{asset} does not match its checksum in SHA256SUMS; the node was not updated");
    }
    let _lock = lock(node)?;
    verify_trusted(node, trust)?;
    let running = host.jobs_in_flight().context("could not tell whether a job is running; nothing was changed")?;
    if running > 0 {
        bail!("{running} job(s) running or queued on this node; update when they finish (ragon server job list). Nothing was changed");
    }
    let work = private_dir(node)?;
    let staged = work.join("engine");
    let ragon_new = work.join("ragon");
    let prepared = (|| -> anyhow::Result<()> {
        let tarball = work.join("engine.tar.gz");
        exclusive_file(&tarball, 0o600, &bytes)?;
        extract_engine(&tarball, &staged)?;
        let _ = std::fs::remove_file(&tarball);
        exclusive_file(&ragon_new, 0o755, ragon_bytes)
    })();
    let outcome = prepared.and_then(|()| {
        // The staged ragon and engine move onto the prefix by rename, so they sit beside it.
        let engine_dest = node.prefix.join(format!(".engine-{version}.new"));
        let ragon_dest = node.prefix.join("bin").join(".ragon.new");
        let _ = std::fs::remove_dir_all(&engine_dest);
        let _ = std::fs::remove_file(&ragon_dest);
        std::fs::rename(&staged, &engine_dest)?;
        std::fs::rename(&ragon_new, &ragon_dest)?;
        let out = swap(node, host, version, &engine_dest, &ragon_dest);
        if out.is_err() {
            let _ = std::fs::remove_dir_all(&engine_dest);
            let _ = std::fs::remove_file(&ragon_dest);
        }
        out
    });
    let _ = std::fs::remove_dir_all(&work);
    match outcome? {
        Outcome::Updated => {
            println!("✅ node updated to {version}: engine, ragon and the daemon (the new engine serves)");
            Ok(())
        }
        Outcome::RolledBack { reason, restored, restarted } => bail!(
            "the node did not serve on {version} ({reason}); {}{}",
            if restored { format!("rolled back to {}", node.version) } else { "the rollback is incomplete, check /usr/local/lib/ragon".to_string() },
            if restarted { ", running again" } else { ", but it did not start: run `launchctl print system/ai.dreamference.ragon-node`" }
        ),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::os::unix::fs::MetadataExt;

    struct Fake {
        jobs: usize,
        serves: bool,
        stop_fails_after: Option<usize>,
        calls: RefCell<Vec<String>>,
        node: MacNode,
    }
    impl Fake {
        fn new(node: &MacNode, serves: bool) -> Fake {
            Fake { jobs: 0, serves, stop_fails_after: None, calls: RefCell::new(vec![]), node: node.clone() }
        }
    }
    impl MacHost for Fake {
        fn jobs_in_flight(&self) -> anyhow::Result<usize> {
            Ok(self.jobs)
        }
        fn stop(&self) -> anyhow::Result<()> {
            let n = self.calls.borrow().iter().filter(|c| *c == "stop").count();
            self.calls.borrow_mut().push("stop".into());
            if self.stop_fails_after.is_some_and(|k| n >= k) { bail!("stuck") } else { Ok(()) }
        }
        fn start_serving(&self, expected: &Expected) -> anyhow::Result<()> {
            // What the daemon would run: the link's target at the moment of the start.
            let running = std::fs::read_link(self.node.engine_link()).unwrap().to_string_lossy().into_owned();
            self.calls.borrow_mut().push(format!("start {running} old={:?} exe={}", expected.old_supervisor, expected.engine_exe.file_name().is_some()));
            if running.ends_with("0.9.11") && !self.serves { bail!("engine did not serve") } else { Ok(()) }
        }
        fn supervisor_pid(&self) -> Option<u32> {
            Some(41)
        }
    }

    fn node_at(prefix: &Path) -> MacNode {
        std::fs::set_permissions(prefix, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::set_permissions(prefix.join("bin"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::write(prefix.join("bin/ragon"), "old ragon").unwrap();
        std::fs::set_permissions(prefix.join("bin/ragon"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(prefix.join("engine-0.9.10/bin")).unwrap();
        std::fs::write(prefix.join("engine-0.9.10/bin/ragon-serve"), "old serve").unwrap();
        std::os::unix::fs::symlink("engine-0.9.10", prefix.join("engine")).unwrap();
        at(prefix).unwrap()
    }

    fn trust(prefix: &Path) -> Trust {
        let uid = std::fs::metadata(prefix).unwrap().uid();
        Trust { owner: uid, top: prefix.to_path_buf() }
    }

    fn staged(prefix: &Path) -> (PathBuf, PathBuf) {
        let (e, r) = (prefix.join(".engine-0.9.11.new"), prefix.join("bin/.ragon.new"));
        std::fs::create_dir_all(e.join("bin")).unwrap();
        std::fs::write(e.join("bin/ragon-serve"), "new serve").unwrap();
        std::fs::write(&r, "new ragon").unwrap();
        (e, r)
    }

    fn link(prefix: &Path) -> String {
        std::fs::read_link(prefix.join("engine")).unwrap().to_str().unwrap().to_string()
    }

    #[test]
    fn production_discovery_is_the_installers_prefix_on_macos_only_and_tests_inject_theirs() {
        let dir = tempfile::tempdir().unwrap();
        let node = node_at(dir.path());
        assert_eq!(node.version, "0.9.10");
        assert!(older(&node, "v0.9.11") && !older(&node, "v0.9.10"));
        assert!(at(&dir.path().join("bin")).is_none());
        assert_eq!(installed(), None, "no environment variable or Linux path makes a node");
        TEST_PREFIX.with(|p| *p.borrow_mut() = Some(dir.path().to_path_buf()));
        assert_eq!(installed().unwrap().prefix, dir.path());
        TEST_PREFIX.with(|p| *p.borrow_mut() = None);
    }

    #[test]
    fn a_tree_another_user_owns_or_can_write_is_not_trusted_and_nothing_runs() {
        let dir = tempfile::tempdir().unwrap();
        let node = node_at(dir.path());
        let mut t = trust(dir.path());
        verify_trusted(&node, &t).unwrap();
        t.owner += 1;
        assert!(verify_trusted(&node, &t).unwrap_err().to_string().contains("not owned by root"));
        let t = trust(dir.path());
        std::fs::set_permissions(dir.path().join("bin"), std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
        assert!(verify_trusted(&node, &t).unwrap_err().to_string().contains("writable by others"));
        std::fs::set_permissions(dir.path().join("bin"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::set_permissions(dir.path().join("bin/ragon"), std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        assert!(verify_trusted(&node, &t).unwrap_err().to_string().contains("not an executable"));
    }

    #[test]
    fn the_swap_replaces_engine_and_ragon_keeps_no_leftovers_and_starts_the_new_engine() {
        let dir = tempfile::tempdir().unwrap();
        let node = node_at(dir.path());
        let (e, r) = staged(dir.path());
        let host = Fake::new(&node, true);
        assert_eq!(swap(&node, &host, "0.9.11", &e, &r).unwrap(), Outcome::Updated);
        assert_eq!(link(dir.path()), "engine-0.9.11");
        assert_eq!(std::fs::read_to_string(dir.path().join("bin/ragon")).unwrap(), "new ragon");
        assert!(!dir.path().join("bin/.ragon.previous").exists());
        assert_eq!(host.calls.borrow()[0], "stop");
        assert!(host.calls.borrow()[1].starts_with("start engine-0.9.11 old=Some(41)"));
    }

    #[test]
    fn an_engine_that_does_not_serve_is_rolled_back_with_ragon_link_and_engine_and_started_again() {
        let dir = tempfile::tempdir().unwrap();
        let node = node_at(dir.path());
        let inode = std::fs::metadata(dir.path().join("bin/ragon")).unwrap().ino();
        let (e, r) = staged(dir.path());
        let host = Fake::new(&node, false);
        match swap(&node, &host, "0.9.11", &e, &r).unwrap() {
            Outcome::RolledBack { restored, restarted, .. } => assert!(restored && restarted),
            other => panic!("{other:?}"),
        }
        assert_eq!(link(dir.path()), "engine-0.9.10");
        assert_eq!(std::fs::read_to_string(dir.path().join("bin/ragon")).unwrap(), "old ragon");
        assert_eq!(std::fs::metadata(dir.path().join("bin/ragon")).unwrap().ino(), inode, "the same old file is back");
        assert!(!dir.path().join("engine-0.9.11").exists() && !dir.path().join("bin/.ragon.previous").exists());
        assert!(host.calls.borrow().last().unwrap().starts_with("start engine-0.9.10 old=None"));
    }

    #[test]
    fn a_rollback_that_could_not_stop_the_new_daemon_is_reported_not_restored() {
        let dir = tempfile::tempdir().unwrap();
        let node = node_at(dir.path());
        let (e, r) = staged(dir.path());
        let mut host = Fake::new(&node, false);
        host.stop_fails_after = Some(1);
        match swap(&node, &host, "0.9.11", &e, &r).unwrap() {
            Outcome::RolledBack { reason, restored, restarted } => {
                assert!(!restored && !restarted, "{reason}");
                assert!(reason.contains("could not stop the new daemon"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_job_in_flight_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let node = node_at(dir.path());
        let (e, r) = staged(dir.path());
        let mut host = Fake::new(&node, true);
        host.jobs = 2;
        assert!(swap(&node, &host, "0.9.11", &e, &r).is_err());
        assert!(host.calls.borrow().is_empty());
        assert_eq!(std::fs::read_to_string(dir.path().join("bin/ragon")).unwrap(), "old ragon");
    }

    #[test]
    fn only_the_new_supervisors_engine_child_running_the_new_binary_counts_as_serving() {
        let exe = PathBuf::from("/usr/local/lib/ragon/engine-0.9.11/bin/ragon-serve");
        let want = Expected { old_supervisor: Some(10), engine_exe: exe.clone() };
        let table = parse_procs(&format!("  1 0 /sbin/launchd
 20 1 /usr/local/lib/ragon/bin/ragon
 21 20 {}
 22 20 /usr/local/lib/ragon/engine-0.9.10/bin/ragon-serve
 30 1 /usr/bin/python3", exe.display()));
        assert_eq!(table.len(), 5);
        listener_is_new_engine(&table, 20, 21, &want).unwrap();
        assert!(listener_is_new_engine(&table, 20, 22, &want).unwrap_err().to_string().contains("runs"), "the old engine on the port");
        assert!(listener_is_new_engine(&table, 20, 30, &want).unwrap_err().to_string().contains("not the daemon's child"));
        assert!(listener_is_new_engine(&table, 10, 21, &want).unwrap_err().to_string().contains("was stopped"));
        assert!(listener_is_new_engine(&table, 20, 99, &want).is_err());
    }

    #[test]
    fn a_service_that_is_not_loaded_is_stopped_but_a_failed_bootout_is_not() {
        assert!(not_loaded(Some(113), "Could not find service \"x\" in domain"));
        assert!(not_loaded(Some(3), "Boot-out failed: 3: No such process"));
        assert!(!not_loaded(Some(5), "Boot-out failed: 5: Input/output error"));
        assert_eq!(parse_pid("system/x = {\n\tpid = 812\n\tstate = running\n}"), Some(812));
    }

    #[test]
    fn the_running_launcher_is_the_nodes_own_when_it_resolves_to_its_ragon() {
        let dir = tempfile::tempdir().unwrap();
        let node = node_at(dir.path());
        assert!(is_node_own(&node.ragon(), &node));
        let other = dir.path().join("other");
        std::fs::write(&other, "x").unwrap();
        assert!(!is_node_own(&other, &node));
        let via = dir.path().join("via");
        std::os::unix::fs::symlink(node.ragon(), &via).unwrap();
        assert!(is_node_own(&via, &node));
    }

    fn release(dir: &Path) -> (Vec<u8>, Vec<u8>) {
        let src = dir.join("tarsrc");
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::write(src.join("bin/ragon-serve"), "new serve").unwrap();
        let tar = dir.join("engine.tar.gz");
        assert!(std::process::Command::new("tar").arg("-czf").arg(&tar).arg("-C").arg(&src).arg("bin").status().unwrap().success());
        let bytes = std::fs::read(&tar).unwrap();
        let sums = format!("{}  {}\n", crate::update::hex_sha256(&bytes), engine_asset("v0.9.11")).into_bytes();
        (bytes, sums)
    }

    /// The entry the launcher calls, with a release whose engine never serves: the old ragon, link
    /// and engine are all back, including the file `bin/ragon` that the client install must not have
    /// replaced first.
    #[test]
    fn a_failed_update_through_the_entry_point_leaves_the_old_ragon_link_and_engine() {
        let scratch = tempfile::tempdir().unwrap();
        let prefix = tempfile::tempdir().unwrap();
        let node = node_at(prefix.path());
        let (tarball, sums) = release(scratch.path());
        let asset = engine_asset("v0.9.11");
        let assets: std::collections::HashMap<&str, &str> = [(asset.as_str(), "url")].into();
        let download = |_name: String| {
            let b = tarball.clone();
            async move { anyhow::Ok(b) }
        };
        let binaries = vec![("ragon".to_string(), b"new ragon".to_vec())];
        let host = Fake::new(&node, false);
        let run = |host: &Fake| {
            let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
            runtime.block_on(update_with(&node, host, &trust(prefix.path()), "v0.9.11", &assets, &download, &sums, &binaries))
        };
        let error = run(&host).unwrap_err().to_string();
        assert!(error.contains("rolled back to 0.9.10") && error.contains("running again"), "{error}");
        assert_eq!(std::fs::read_to_string(prefix.path().join("bin/ragon")).unwrap(), "old ragon");
        assert_eq!(link(prefix.path()), "engine-0.9.10");
        assert_eq!(std::fs::read_to_string(prefix.path().join("engine/bin/ragon-serve")).unwrap(), "old serve");
        let leftovers: Vec<_> = std::fs::read_dir(prefix.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with('.') && n != ".update.lock").collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        // The same release serving: the new ragon and engine are in place.
        let ok = Fake::new(&node, true);
        run(&ok).unwrap();
        assert_eq!(std::fs::read_to_string(prefix.path().join("bin/ragon")).unwrap(), "new ragon");
        assert_eq!(std::fs::read_to_string(prefix.path().join("engine/bin/ragon-serve")).unwrap(), "new serve");
        // An untrusted tree stops before anything is downloaded or run.
        let mut distrust = trust(prefix.path());
        distrust.owner += 1;
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let denied = runtime.block_on(update_with(&node, &ok, &distrust, "v0.9.11", &assets, &download, &sums, &binaries));
        assert!(denied.unwrap_err().to_string().contains("not owned by root"));
    }

    #[test]
    fn a_second_update_while_one_runs_stops() {
        let dir = tempfile::tempdir().unwrap();
        let node = node_at(dir.path());
        let first = lock(&node).unwrap();
        assert!(lock(&node).unwrap_err().to_string().contains("another ragon update"));
        drop(first);
        lock(&node).unwrap();
    }
}
