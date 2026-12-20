//! `ragon update` on a Mac node (specs/DREAMFERENCE_MAC_NODE.md §6).
//!
//! The node installer (`install.sh --role node`) leaves a root-owned tree under
//! `/usr/local/lib/ragon`: `bin/ragon` (what the daemon runs) and `engine-<version>` linked as
//! `engine`, and the LaunchDaemon `ai.dreamference.ragon-node`. The client update only replaces the
//! binaries beside the running executable, so without this module the daemon's ragon, its engine
//! and the daemon stay on the old release. Here the release's engine tarball is checked, staged,
//! swapped in with the daemon stopped, and the new version must serve (a daemon with a new pid that
//! answers `/v1/models`) or the old ragon and engine link are put back and started again.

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
}

/// The installed Mac node: `RAGON_MAC_PREFIX` (a test's prefix) or, on macOS, the installer's
/// `/usr/local/lib/ragon`; it needs `bin/ragon` and an `engine` link to `engine-<version>`.
pub fn installed() -> Option<MacNode> {
    let prefix = std::env::var_os("RAGON_MAC_PREFIX")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| cfg!(target_os = "macos").then(|| PathBuf::from(DEFAULT_PREFIX)))?;
    at(&prefix)
}

pub fn at(prefix: &Path) -> Option<MacNode> {
    if !prefix.join("bin").join("ragon").is_file() {
        return None;
    }
    let target = std::fs::read_link(prefix.join("engine")).ok()?;
    let version = target.file_name()?.to_str()?.strip_prefix(ENGINE_PREFIX)?.to_string();
    let port = std::env::var("RAGON_MAC_NODE_PORT").ok().and_then(|v| v.parse().ok()).unwrap_or(8000);
    Some(MacNode { prefix: prefix.to_path_buf(), version, label: LABEL.to_string(), port })
}

/// Whether the node's engine is older than release `tag`.
pub fn older(node: &MacNode, tag: &str) -> bool {
    matches!(
        crate::update::decide(Some(node.version.trim_start_matches('v')), tag.trim_start_matches('v')),
        crate::update::Decision::Install
    )
}

pub fn engine_asset(tag: &str) -> String {
    format!("ragon-engine-macos-arm64-{}.tar.gz", tag.trim_start_matches('v'))
}

/// Before anything is downloaded: the prefix is root-owned, so an update from a user shell stops
/// here with the command to run, and a job in flight stops it too.
pub fn preflight(node: &MacNode, host: &dyn MacHost) -> anyhow::Result<()> {
    if !writable(&node.prefix) {
        bail!(
            "the node under {} is root-owned; nothing was changed. Update it with `sudo ragon update`",
            node.prefix.display()
        );
    }
    let running = host.jobs_in_flight().context("could not tell whether a job is running; nothing was changed")?;
    if running > 0 {
        bail!("{running} job(s) running or queued on this node; update when they finish (ragon server job list). Nothing was changed");
    }
    Ok(())
}

#[cfg(unix)]
fn writable(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(dir).is_ok_and(|m| {
        let euid = unsafe_free_euid();
        euid == 0 || m.uid() == euid
    })
}
#[cfg(not(unix))]
fn writable(_dir: &Path) -> bool {
    true
}
#[cfg(unix)]
fn unsafe_free_euid() -> u32 {
    // `id -u` keeps this file free of libc calls.
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(u32::MAX)
}

/// What the swap needs from the machine: a recording fake in the tests, [`CommandHost`] for real.
pub trait MacHost {
    fn jobs_in_flight(&self) -> anyhow::Result<usize>;
    fn stop(&self) -> anyhow::Result<()>;
    /// Starts the daemon and returns once it serves; the new pid must differ from `old_pid`.
    fn start_serving(&self, old_pid: Option<u32>) -> anyhow::Result<()>;
    fn pid(&self) -> Option<u32>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Updated,
    RolledBack { reason: String, restarted: bool },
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
/// `ragon_new` as `bin/ragon`, with the daemon stopped; rolls both back when the new version does
/// not serve.
pub fn swap(node: &MacNode, host: &dyn MacHost, version: &str, engine_staged: &Path, ragon_new: &Path) -> anyhow::Result<Outcome> {
    if !engine_staged.join("bin").join("ragon-serve").is_file() {
        bail!("the staged engine has no bin/ragon-serve; nothing was changed");
    }
    let running = host.jobs_in_flight().context("could not tell whether a job is running; nothing was changed")?;
    if running > 0 {
        bail!("{running} job(s) running or queued on this node; update when they finish. Nothing was changed");
    }
    let old_pid = host.pid();
    let (ragon, ragon_old) = (node.ragon(), node.prefix.join("bin").join(".ragon.previous"));
    let (dir, link) = (node.engine_dir(version), node.engine_link());
    let old_link = std::fs::read_link(&link).context("the engine link is gone; nothing was changed")?;
    let old_link = old_link.to_string_lossy().into_owned();
    host.stop().context("could not stop the daemon; nothing was changed")?;
    let aside = node.prefix.join(format!(".engine-{version}.previous"));
    let _ = std::fs::remove_dir_all(&aside);
    let had_dir = dir.exists();
    let placed = (|| -> anyhow::Result<()> {
        if had_dir {
            std::fs::rename(&dir, &aside)?;
        }
        std::fs::rename(engine_staged, &dir)?;
        let _ = std::fs::remove_file(&ragon_old);
        std::fs::rename(&ragon, &ragon_old)?;
        std::fs::rename(ragon_new, &ragon)?;
        relink(&link, &format!("{ENGINE_PREFIX}{version}"))
    })();
    let result = placed.and_then(|()| host.start_serving(old_pid));
    match result {
        Ok(()) => {
            let _ = std::fs::remove_file(&ragon_old);
            if old_link != format!("{ENGINE_PREFIX}{version}") {
                let _ = std::fs::remove_dir_all(&aside);
            }
            Ok(Outcome::Updated)
        }
        Err(error) => {
            let _ = host.stop();
            if ragon_old.exists() {
                let _ = std::fs::rename(&ragon_old, &ragon);
            }
            let _ = relink(&link, &old_link);
            if had_dir && aside.exists() {
                let _ = std::fs::remove_dir_all(&dir);
                let _ = std::fs::rename(&aside, &dir);
            } else {
                let _ = std::fs::remove_dir_all(&dir);
            }
            let restarted = host.start_serving(None).is_ok();
            Ok(Outcome::RolledBack { reason: format!("{error:#}"), restarted })
        }
    }
}

/// The real host: `ragon server job list` from the node's own ragon, `launchctl` for the daemon,
/// and a plain HTTP GET of `/v1/models` on the node's port.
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

impl MacHost for CommandHost<'_> {
    fn jobs_in_flight(&self) -> anyhow::Result<usize> {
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
        // A daemon that is not loaded is already stopped.
        let _ = output;
        Ok(())
    }

    fn start_serving(&self, old_pid: Option<u32>) -> anyhow::Result<()> {
        let plist = format!("/Library/LaunchDaemons/{}.plist", self.node.label);
        let output = std::process::Command::new("launchctl")
            .args(["bootstrap", "system", &plist])
            .output()
            .context("could not run launchctl")?;
        if !output.status.success() {
            bail!("launchctl bootstrap: {}", String::from_utf8_lossy(&output.stderr).trim());
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(self.wait_s);
        loop {
            let pid = self.pid();
            if pid.is_some() && pid != old_pid && models_answer(self.node.port) {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                bail!("the daemon did not serve /v1/models on port {} within {} s", self.node.port, self.wait_s);
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }

    fn pid(&self) -> Option<u32> {
        let out = std::process::Command::new("launchctl").args(["print", &format!("system/{}", self.node.label)]).output().ok()?;
        parse_pid(&String::from_utf8_lossy(&out.stdout))
    }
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

/// The whole update: checks the engine tarball against the signed sums, stages it and the
/// release's ragon, swaps, and reports the outcome as `ragon update`'s result.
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
    let version = tag.trim_start_matches('v');
    let Some((_, ragon_bytes)) = binaries.iter().find(|(name, _)| name == "ragon") else {
        bail!("release {tag} carries no ragon for this machine; the node was not updated");
    };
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
    let host = CommandHost { node, wait_s: crate::node_update::wait_seconds() };
    preflight(node, &host)?;
    let staged = node.prefix.join(format!(".engine-{version}.new"));
    let tarball = node.prefix.join(".engine.tar.gz");
    let ragon_new = node.prefix.join("bin").join(".ragon.new");
    let _ = std::fs::remove_dir_all(&staged);
    let prepared = (|| -> anyhow::Result<()> {
        std::fs::write(&tarball, &bytes)?;
        extract_engine(&tarball, &staged)?;
        std::fs::write(&ragon_new, ragon_bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ragon_new, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(&tarball);
    if let Err(e) = prepared {
        let _ = std::fs::remove_dir_all(&staged);
        let _ = std::fs::remove_file(&ragon_new);
        return Err(e);
    }
    let outcome = swap(node, &host, version, &staged, &ragon_new);
    if outcome.is_err() {
        let _ = std::fs::remove_dir_all(&staged);
        let _ = std::fs::remove_file(&ragon_new);
    }
    match outcome? {
        Outcome::Updated => {
            println!("✅ node updated to {version}: engine, ragon and the daemon (the daemon runs the new engine)");
            Ok(())
        }
        Outcome::RolledBack { reason, restarted } => bail!(
            "the node did not serve on {version} ({reason}); rolled back to {}{}",
            node.version,
            if restarted { ", running again" } else { ", but it did not start: run `launchctl print system/ai.dreamference.ragon-node`" }
        ),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        jobs: usize,
        serve_new: bool,
        calls: RefCell<Vec<String>>,
        node: MacNode,
    }
    impl MacHost for Fake {
        fn jobs_in_flight(&self) -> anyhow::Result<usize> {
            Ok(self.jobs)
        }
        fn stop(&self) -> anyhow::Result<()> {
            self.calls.borrow_mut().push("stop".into());
            Ok(())
        }
        fn start_serving(&self, old_pid: Option<u32>) -> anyhow::Result<()> {
            // What the daemon would run: the link's target at the moment of the start.
            let running = std::fs::read_link(self.node.engine_link()).unwrap().to_string_lossy().into_owned();
            self.calls.borrow_mut().push(format!("start {running} old_pid={old_pid:?}"));
            if running.ends_with("0.9.11") && !self.serve_new { bail!("engine did not serve") } else { Ok(()) }
        }
        fn pid(&self) -> Option<u32> {
            Some(41)
        }
    }

    fn node_at(prefix: &Path) -> MacNode {
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::write(prefix.join("bin/ragon"), "old ragon").unwrap();
        std::fs::create_dir_all(prefix.join("engine-0.9.10/bin")).unwrap();
        std::fs::write(prefix.join("engine-0.9.10/bin/ragon-serve"), "old serve").unwrap();
        std::os::unix::fs::symlink("engine-0.9.10", prefix.join("engine")).unwrap();
        at(prefix).unwrap()
    }

    fn staged(prefix: &Path) -> (PathBuf, PathBuf) {
        let (e, r) = (prefix.join(".engine-0.9.11.new"), prefix.join("bin/.ragon.new"));
        std::fs::create_dir_all(e.join("bin")).unwrap();
        std::fs::write(e.join("bin/ragon-serve"), "new serve").unwrap();
        std::fs::write(&r, "new ragon").unwrap();
        (e, r)
    }

    #[test]
    fn a_mac_node_is_found_by_the_installers_layout_and_a_client_only_machine_is_not() {
        let dir = tempfile::tempdir().unwrap();
        assert!(at(dir.path()).is_none());
        let node = node_at(dir.path());
        assert_eq!(node.version, "0.9.10");
        assert!(older(&node, "v0.9.11"));
        assert!(!older(&node, "v0.9.10"));
    }

    #[test]
    fn the_update_swaps_the_engine_and_ragon_restarts_the_daemon_and_the_new_engine_serves() {
        let dir = tempfile::tempdir().unwrap();
        let node = node_at(dir.path());
        let (e, r) = staged(dir.path());
        let host = Fake { jobs: 0, serve_new: true, calls: RefCell::new(vec![]), node: node.clone() };
        assert_eq!(swap(&node, &host, "0.9.11", &e, &r).unwrap(), Outcome::Updated);
        assert_eq!(std::fs::read_link(dir.path().join("engine")).unwrap().to_str().unwrap(), "engine-0.9.11");
        assert_eq!(std::fs::read_to_string(dir.path().join("bin/ragon")).unwrap(), "new ragon");
        assert_eq!(std::fs::read_to_string(dir.path().join("engine/bin/ragon-serve")).unwrap(), "new serve");
        assert_eq!(*host.calls.borrow(), vec!["stop".to_string(), "start engine-0.9.11 old_pid=Some(41)".to_string()]);
    }

    #[test]
    fn an_engine_that_does_not_serve_is_rolled_back_to_the_old_ragon_and_engine_and_started_again() {
        let dir = tempfile::tempdir().unwrap();
        let node = node_at(dir.path());
        let (e, r) = staged(dir.path());
        let host = Fake { jobs: 0, serve_new: false, calls: RefCell::new(vec![]), node: node.clone() };
        match swap(&node, &host, "0.9.11", &e, &r).unwrap() {
            Outcome::RolledBack { restarted, .. } => assert!(restarted),
            other => panic!("{other:?}"),
        }
        assert_eq!(std::fs::read_link(dir.path().join("engine")).unwrap().to_str().unwrap(), "engine-0.9.10");
        assert_eq!(std::fs::read_to_string(dir.path().join("bin/ragon")).unwrap(), "old ragon");
        assert!(!dir.path().join("engine-0.9.11").exists());
        assert_eq!(host.calls.borrow().last().unwrap(), "start engine-0.9.10 old_pid=None");
    }

    #[test]
    fn a_job_in_flight_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let node = node_at(dir.path());
        let (e, r) = staged(dir.path());
        let host = Fake { jobs: 2, serve_new: true, calls: RefCell::new(vec![]), node: node.clone() };
        assert!(swap(&node, &host, "0.9.11", &e, &r).is_err());
        assert!(host.calls.borrow().is_empty());
        assert_eq!(std::fs::read_to_string(dir.path().join("bin/ragon")).unwrap(), "old ragon");
    }

    #[test]
    fn the_daemons_pid_is_read_from_launchctl_print() {
        assert_eq!(parse_pid("system/x = {\n\tpid = 812\n\tstate = running\n}"), Some(812));
        assert_eq!(parse_pid("state = waiting"), None);
    }
}
