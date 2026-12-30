//! What keeps the agent's browser from starving the machine (`BU29`, §5.2, §5.4, risk R9).
//!
//! Three parts, all small and all injectable so no test needs a real browser or real memory:
//!
//! - the host-safety check: how much memory the host can still spare and how much pressure it
//!   is under, asked before the browser starts and before every new agent tab;
//! - the clean browser's memory cap: a transient `systemd-run --user --scope` unit on Linux,
//!   with the reason spelled out when the scope cannot be made;
//! - the idle limit: ten minutes without a browser tool call closes the agent's browser.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A session with no browser tool activity for this long closes its browser (§5.2).
pub const IDLE_CLOSE: Duration = Duration::from_secs(600);

/// How often the server looks for an idle session.
pub const IDLE_CHECK_EVERY: Duration = Duration::from_secs(15);

/// Memory the host keeps for itself and the resident model server, in MiB. A browser start or
/// a new tab is refused when it would leave less than this much available.
pub const HOST_RESERVE_MIB: u64 = 4096;

/// What an idle Chromium costs, in MiB (measured, `docs/dev/browser-probes/bu2.md`: 291 MiB).
pub const BROWSER_BASE_MIB: u64 = 300;

/// What one agent tab costs at the heavy end, in MiB (bu2.md: 428 to 671 MiB over ten pages).
pub const TAB_MIB: u64 = 700;

/// The clean browser's `MemoryMax`, in MiB: the base plus the per-tab figure for every tab the
/// agent may open, rounded up (bu2.md: "2.5 GiB or more, not 600 MiB").
pub const CLEAN_MEMORY_CAP_MIB: u64 = 2560;

/// Memory pressure (PSI `some`, 60-second average, percent) above which nothing new starts.
/// The same figure the host-safety rule for coordinators uses.
pub const PSI_SOME_AVG60_MAX: f64 = 10.0;

/// Memory pressure (PSI `some`, 10-second average, percent) above which nothing new starts.
pub const PSI_SOME_AVG10_MAX: f64 = 40.0;

const SCOPE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// What the browser is about to ask of the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Need {
    /// A browser that is not running yet, and its first tab.
    Launch,
    /// One more agent tab (also a pop-up a page opened).
    Tab,
}

impl Need {
    const fn mib(self) -> u64 {
        match self {
            Self::Launch => BROWSER_BASE_MIB + TAB_MIB,
            Self::Tab => TAB_MIB,
        }
    }
}

/// One reading of the host's memory. `None` is a figure the host could not give.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MemoryReading {
    /// `MemAvailable`, in MiB.
    pub available_mib: Option<u64>,
    /// PSI memory `some` average over 10 seconds.
    pub psi_some_avg10: Option<f64>,
    /// PSI memory `some` average over 60 seconds.
    pub psi_some_avg60: Option<f64>,
}

/// Where the host's memory figures come from.
pub trait HostProbe: Send {
    /// One reading, taken now.
    fn read(&self) -> MemoryReading;
    /// Whether a missing `MemAvailable` is a refusal (a Linux host that cannot say is not safe)
    /// or no information (a platform with no probe).
    fn required(&self) -> bool {
        true
    }
}

/// The live host: `/proc/meminfo` and `/proc/pressure/memory` on Linux. Elsewhere there is no
/// probe, and the tab cap and the idle close are the whole bound (§11).
pub struct ProcProbe;

impl HostProbe for ProcProbe {
    fn read(&self) -> MemoryReading {
        #[cfg(target_os = "linux")]
        {
            let available_mib = std::fs::read_to_string("/proc/meminfo")
                .ok()
                .and_then(|text| parse_mem_available_mib(&text));
            let psi = std::fs::read_to_string("/proc/pressure/memory")
                .ok()
                .and_then(|text| parse_psi_some(&text));
            MemoryReading {
                available_mib,
                psi_some_avg10: psi.map(|(avg10, _)| avg10),
                psi_some_avg60: psi.map(|(_, avg60)| avg60),
            }
        }
        #[cfg(not(target_os = "linux"))]
        MemoryReading::default()
    }

    fn required(&self) -> bool {
        cfg!(target_os = "linux")
    }
}

/// `MemAvailable` from the text of `/proc/meminfo`, in MiB.
pub fn parse_mem_available_mib(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib / 1024)
}

/// The `some` line's 10- and 60-second averages from the text of `/proc/pressure/memory`.
pub fn parse_psi_some(psi: &str) -> Option<(f64, f64)> {
    let line = psi.lines().find(|l| l.starts_with("some "))?;
    let field = |name: &str| -> Option<f64> {
        line.split_whitespace()
            .find_map(|part| part.strip_prefix(name))?
            .parse()
            .ok()
    };
    Some((field("avg10=")?, field("avg60=")?))
}

/// Decides one reading. `Err` carries the refusal, with the numbers.
pub fn assess(reading: &MemoryReading, need: Need, required: bool) -> Result<(), String> {
    let wanted = HOST_RESERVE_MIB + need.mib();
    match reading.available_mib {
        Some(available) if available < wanted => {
            return Err(format!(
                "host-safety: only {available} MiB of memory is available and a {} needs \
                 {wanted} MiB ({HOST_RESERVE_MIB} MiB stay with the host); close something or \
                 try again later",
                need.noun()
            ));
        }
        None if required => {
            return Err(format!(
                "host-safety: the host's available memory cannot be read, so a {} is not \
                 started",
                need.noun()
            ));
        }
        _ => {}
    }
    if let Some(avg60) = reading.psi_some_avg60
        && avg60 > PSI_SOME_AVG60_MAX
    {
        return Err(format!(
            "host-safety: the host is under memory pressure (60-second average {avg60:.1}%, \
             limit {PSI_SOME_AVG60_MAX}%); a {} is not started until it eases",
            need.noun()
        ));
    }
    if let Some(avg10) = reading.psi_some_avg10
        && avg10 > PSI_SOME_AVG10_MAX
    {
        return Err(format!(
            "host-safety: the host is under memory pressure (10-second average {avg10:.1}%, \
             limit {PSI_SOME_AVG10_MAX}%); a {} is not started until it eases",
            need.noun()
        ));
    }
    Ok(())
}

impl Need {
    const fn noun(self) -> &'static str {
        match self {
            Self::Launch => "browser",
            Self::Tab => "tab",
        }
    }
}

/// How much of its memory the clean browser got.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CapStatus {
    /// Inside a scope with this `MemoryMax`, in MiB.
    Capped(u64),
    /// The pages are inside a scope with this `MemoryMax`, in MiB; the main process left it.
    PagesOnly(u64),
    /// No cap was asked for on this platform (macOS has none in 0.9.11, §11).
    NotApplicable,
    /// A cap was asked for and could not be made; the browser runs uncapped. The reason is
    /// said to the person (§5.4).
    Failed(String),
}

impl CapStatus {
    /// What holds once the browser `pid` runs, from the text of its `/proc/<pid>/cgroup`.
    /// Chromium moves its main process into a scope named after it when it can.
    pub fn once_running(self, pid: u32, cgroup: &str) -> Self {
        let own_scope = format!("app-org.chromium.Chromium-{pid}.scope");
        match self {
            Self::Capped(mib) if cgroup.lines().any(|line| line.rsplit('/').next() == Some(own_scope.as_str())) => {
                Self::PagesOnly(mib)
            }
            status => status,
        }
    }

    /// The line for the first tool output, when the cap failed.
    pub fn notice(&self) -> Option<String> {
        match self {
            Self::Failed(reason) => Some(format!(
                "the clean browser runs without a memory cap: {reason}; the tab limit and the \
                 idle close still apply"
            )),
            Self::PagesOnly(mib) => Some(format!(
                "the clean browser's memory cap of {mib} MiB holds its pages; its main process \
                 moved out of it and is not capped"
            )),
            _ => None,
        }
    }
}

/// A transient `systemd-run --user --scope` unit with a `MemoryMax`, so the kernel stops the
/// browser, not the model server, if a page runs away.
#[derive(Clone, Debug)]
pub struct MemoryCap {
    /// The `systemd-run` binary.
    pub systemd_run: PathBuf,
    /// `MemoryMax`, in MiB.
    pub memory_max_mib: u64,
    /// How long `systemd-run` may take to make the trial scope.
    pub probe_timeout: Duration,
}

impl MemoryCap {
    /// The cap for this platform: Linux with `systemd-run` installed. `None` elsewhere.
    pub fn system_default() -> Option<Self> {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let systemd_run = ["/usr/bin/systemd-run", "/bin/systemd-run"]
            .iter()
            .map(PathBuf::from)
            .find(|path| path.is_file())
            // Not found at the usual places: the launch reports why it runs uncapped.
            .unwrap_or_else(|| PathBuf::from("/usr/bin/systemd-run"));
        Some(Self {
            systemd_run,
            memory_max_mib: CLEAN_MEMORY_CAP_MIB,
            probe_timeout: SCOPE_PROBE_TIMEOUT,
        })
    }

    fn scope_args(&self) -> Vec<String> {
        vec![
            "--user".into(),
            "--scope".into(),
            "--quiet".into(),
            "-p".into(),
            format!("MemoryMax={}M", self.memory_max_mib),
            "-p".into(),
            "MemorySwapMax=0".into(),
        ]
    }

    /// Makes the browser's command: inside a scope when one can be made, plain otherwise.
    /// The scope's `systemd-run` replaces itself with the browser, so the process, its group,
    /// its working directory and the DevTools pipe descriptors are the browser's own.
    pub fn command(&self, executable: &Path) -> (Command, CapStatus) {
        if is_snap_launcher(executable) {
            return (
                Command::new(executable),
                CapStatus::Failed(
                    "a snap launcher moves the browser out of the scope, and the cap needs \
                     the browser binary itself"
                        .into(),
                ),
            );
        }
        match self.probe() {
            Ok(()) => {
                let mut command = Command::new(&self.systemd_run);
                command.args(self.scope_args()).arg("--").arg(executable);
                (command, CapStatus::Capped(self.memory_max_mib))
            }
            Err(reason) => (Command::new(executable), CapStatus::Failed(reason)),
        }
    }

    /// Runs `true` in a scope of the same kind, to learn before the browser starts whether
    /// the user's service manager can make one (no systemd, no user session, no delegation).
    fn probe(&self) -> Result<(), String> {
        let mut child = Command::new(&self.systemd_run)
            .args(self.scope_args())
            .args(["--", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => "systemd-run is not installed".to_owned(),
                _ => format!("systemd-run could not start ({error})"),
            })?;
        let deadline = Instant::now() + self.probe_timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(_)) => {
                    return Err("the user's systemd session cannot make a memory scope".into());
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("systemd-run did not answer".into());
                }
                Err(error) => return Err(format!("systemd-run could not be checked ({error})")),
            }
        }
    }
}

/// A snap's launcher: snapd puts the browser in a scope of its own, so a cap on the launcher
/// does not bind it (bu2.md, P0.2). Besides the snap's own paths, this catches what only leads
/// to it: a symlink into the snap tree, and the wrapper script Ubuntu's `chromium-browser`
/// package installs, which `exec`s `/snap/bin/chromium`.
pub(crate) fn is_snap_launcher(executable: &Path) -> bool {
    use std::io::Read;
    // The launchers are `/snap/bin/*` and snapd's own files; `/snap/<name>/<rev>/...` is the
    // browser itself, which a scope of ours does bind.
    let is_launcher_path = |path: &Path| {
        path.starts_with("/snap/bin")
            || path.starts_with("/var/lib/snapd/snap/bin")
            || path.starts_with("/usr/lib/snapd")
            || path == Path::new("/usr/bin/snap")
            || path == Path::new("/bin/snap")
    };
    if is_launcher_path(executable) {
        return true;
    }
    // Follow the symlink chain by hand: `/snap/bin/chromium` itself canonicalizes to
    // `/usr/bin/snap`, so a link to it must be caught at a hop or by the final target.
    let mut current = executable.to_path_buf();
    for _ in 0..16 {
        let Ok(target) = std::fs::read_link(&current) else {
            break;
        };
        current = match current.parent() {
            Some(dir) => dir.join(target),
            None => target,
        };
        if is_launcher_path(&current) {
            return true;
        }
    }
    if std::fs::canonicalize(executable).is_ok_and(|resolved| is_launcher_path(&resolved)) {
        return true;
    }
    let mut head = Vec::new();
    let read =
        std::fs::File::open(executable).and_then(|file| file.take(4096).read_to_end(&mut head));
    if read.is_err() || !head.starts_with(b"#!") {
        return false;
    }
    // Only what the shell would run counts: a comment that mentions snap does not make a
    // native browser's wrapper a launcher.
    let mut code = Vec::new();
    for line in head.split(|byte| *byte == b'\n').skip(1) {
        let end = (0..line.len())
            .find(|&at| line[at] == b'#' && (at == 0 || line[at - 1].is_ascii_whitespace()))
            .unwrap_or(line.len());
        code.extend_from_slice(&line[..end]);
        code.push(b'\n');
    }
    code.windows(b"/snap/bin/".len())
        .any(|window| window == b"/snap/bin/")
        || [&b"/usr/bin/snap"[..], b"/bin/snap"].iter().any(|launcher| {
            code.windows(launcher.len() + 1).any(|window| {
                window.starts_with(launcher)
                    && !window[launcher.len()].is_ascii_alphanumeric()
                    && window[launcher.len()] != b'-'
                    && window[launcher.len()] != b'_'
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMINFO: &str = "MemTotal:       131072000 kB\nMemFree:         1000 kB\n\
        MemAvailable:   20971520 kB\nBuffers: 1 kB\n";
    const PSI: &str = "some avg10=1.50 avg60=12.25 avg300=0.00 total=1\n\
        full avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";

    fn reading(available: Option<u64>, avg10: f64, avg60: f64) -> MemoryReading {
        MemoryReading {
            available_mib: available,
            psi_some_avg10: Some(avg10),
            psi_some_avg60: Some(avg60),
        }
    }

    #[test]
    fn parses_the_two_proc_files() {
        assert_eq!(parse_mem_available_mib(MEMINFO), Some(20480));
        assert_eq!(parse_mem_available_mib("MemTotal: 1 kB\n"), None);
        assert_eq!(parse_psi_some(PSI), Some((1.5, 12.25)));
        assert_eq!(parse_psi_some("full avg10=0 avg60=0\n"), None);
    }

    #[test]
    fn enough_memory_and_calm_passes() {
        assert!(assess(&reading(Some(8192), 0.0, 0.0), Need::Launch, true).is_ok());
        assert!(assess(&reading(Some(8192), 0.0, 0.0), Need::Tab, true).is_ok());
    }

    #[test]
    fn too_little_memory_refuses_with_the_numbers() {
        let launch = HOST_RESERVE_MIB + BROWSER_BASE_MIB + TAB_MIB;
        let low = reading(Some(launch - 1), 0.0, 0.0);
        let message = assess(&low, Need::Launch, true).unwrap_err();
        assert!(message.starts_with("host-safety: only "), "{message}");
        assert!(
            message.contains(&format!("{} MiB", launch - 1)),
            "{message}"
        );
        assert!(message.contains("browser"), "{message}");
        // The same memory still lets a tab through: a tab costs less than a launch.
        assert!(assess(&low, Need::Tab, true).is_ok());
        let none = reading(Some(HOST_RESERVE_MIB + TAB_MIB - 1), 0.0, 0.0);
        assert!(assess(&none, Need::Tab, true).unwrap_err().contains("tab"));
    }

    #[test]
    fn pressure_refuses_even_with_memory_to_spare() {
        let slow = assess(&reading(Some(60_000), 0.0, 10.5), Need::Tab, true).unwrap_err();
        assert!(slow.contains("60-second"), "{slow}");
        let fast = assess(&reading(Some(60_000), 41.0, 0.0), Need::Tab, true).unwrap_err();
        assert!(fast.contains("10-second"), "{fast}");
        assert!(assess(&reading(Some(60_000), 40.0, 10.0), Need::Tab, true).is_ok());
    }

    #[test]
    fn an_unreadable_host_refuses_only_where_a_probe_is_required() {
        let blind = MemoryReading::default();
        assert!(assess(&blind, Need::Tab, true).is_err());
        assert!(assess(&blind, Need::Tab, false).is_ok());
        // No PSI (an old kernel) is fine when MemAvailable is there.
        let no_psi = MemoryReading {
            available_mib: Some(60_000),
            ..MemoryReading::default()
        };
        assert!(assess(&no_psi, Need::Launch, true).is_ok());
    }

    #[test]
    fn a_snap_launcher_is_reported_uncapped_without_a_scope() {
        let cap = MemoryCap {
            systemd_run: PathBuf::from("/nonexistent/systemd-run"),
            memory_max_mib: 100,
            probe_timeout: Duration::from_secs(120),
        };
        let (command, status) = cap.command(Path::new("/snap/bin/chromium"));
        assert_eq!(command.get_program(), "/snap/bin/chromium");
        assert!(matches!(&status, CapStatus::Failed(r) if r.contains("snap")));
        assert!(status.notice().unwrap().contains("without a memory cap"));
    }

    #[test]
    fn what_only_leads_to_a_snap_launcher_is_one_too() {
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path().to_path_buf();
        let wrapper = dir.join("chromium-browser");
        std::fs::write(&wrapper, "#!/bin/sh\nexec /snap/bin/chromium \"$@\"\n").unwrap();
        let elf = dir.join("chromium");
        std::fs::write(&elf, b"\x7fELF\x02\x01 /snap/ is only text in a binary").unwrap();
        let script = dir.join("plain");
        std::fs::write(&script, "#!/bin/sh\nexec /opt/browser/chrome \"$@\"\n").unwrap();
        assert!(is_snap_launcher(&wrapper));
        assert!(!is_snap_launcher(&elf));
        assert!(!is_snap_launcher(&script));
        assert!(!is_snap_launcher(&dir.join("missing")));
        // A symlink to the launcher is one too, and the snap's inner browser is not.
        let link = dir.join("link");
        std::os::unix::fs::symlink("/snap/bin/chromium", &link).unwrap();
        let outer = dir.join("outer");
        std::os::unix::fs::symlink(&link, &outer).unwrap();
        assert!(is_snap_launcher(&link));
        assert!(is_snap_launcher(&outer));
        assert!(!is_snap_launcher(Path::new("/snap/chromium/3000/usr/lib/chromium-browser/chrome")));
    }

    #[test]
    fn a_wrapper_for_the_inner_snap_binary_is_capped_and_one_for_the_launcher_is_not() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path();
        let script = |name: &str, body: &str| {
            let path = dir.join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let systemd_run = script("systemd-run", "#!/bin/sh\nexit 0\n");
        wait_until_it_runs(&systemd_run);
        let cap = MemoryCap {
            systemd_run: systemd_run.clone(),
            memory_max_mib: 100,
            probe_timeout: Duration::from_secs(120),
        };
        let inner = script(
            "inner",
            "#!/bin/sh\nexec /snap/chromium/3000/usr/lib/chromium-browser/chrome \"$@\"\n",
        );
        let (command, status) = cap.command(&inner);
        assert_eq!(command.get_program(), systemd_run.as_os_str());
        assert_eq!(status, CapStatus::Capped(100));
        let launcher = script("launcher", "#!/bin/sh\nexec /snap/bin/chromium \"$@\"\n");
        let (command, status) = cap.command(&launcher);
        assert_eq!(command.get_program(), launcher.as_os_str());
        assert!(matches!(status, CapStatus::Failed(_)));
        // A wrapper that runs the system snap launcher directly is a launcher too.
        for body in [
            "#!/bin/sh\nexec /usr/bin/snap run chromium \"$@\"\n",
            "#!/bin/sh\nexec /bin/snap run chromium\n",
        ] {
            let direct = script("direct", body);
            let (command, status) = cap.command(&direct);
            assert_eq!(command.get_program(), direct.as_os_str());
            assert!(matches!(status, CapStatus::Failed(_)), "{body}");
        }
        // Mentions of snap in comments (own line or trailing) do not change a native wrapper.
        let commented = script(
            "commented",
            "#!/bin/sh\n# not /usr/bin/snap run chromium, and not /snap/bin/chromium\nexec /opt/browser/chrome \"$@\" # /bin/snap\n",
        );
        assert!(!is_snap_launcher(&commented));
        let (command, status) = cap.command(&commented);
        assert_eq!(command.get_program(), systemd_run.as_os_str());
        assert_eq!(status, CapStatus::Capped(100));
        let lookalike = script("lookalike", "#!/bin/sh\nexec /usr/bin/snapshot-tool\n");
        assert!(!is_snap_launcher(&lookalike));
        // An unrelated executable that happens to be called bin/snap is not snapd's.
        std::fs::create_dir(dir.join("bin")).unwrap();
        let unrelated = script("bin/snap", "#!/bin/sh\nexec /opt/browser/chrome \"$@\"\n");
        assert!(!is_snap_launcher(&unrelated));
        let (command, status) = cap.command(&unrelated);
        assert_eq!(command.get_program(), systemd_run.as_os_str());
        assert_eq!(status, CapStatus::Capped(100));
    }

    #[test]
    fn a_missing_systemd_run_falls_back_to_the_plain_command() {
        let cap = MemoryCap {
            systemd_run: PathBuf::from("/nonexistent/systemd-run"),
            memory_max_mib: 100,
            probe_timeout: Duration::from_secs(120),
        };
        let (command, status) = cap.command(Path::new("/opt/browser/chromium"));
        assert_eq!(command.get_program(), "/opt/browser/chromium");
        assert_eq!(command.get_args().count(), 0);
        assert_eq!(
            status,
            CapStatus::Failed("systemd-run is not installed".into())
        );
    }

    /// A child that a parallel test has just forked shares the script's open file until it execs, and
    /// running the script fails with "text file busy" for that moment. Once it ran, no writer is left.
    fn wait_until_it_runs(script: &Path) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Err(error) = Command::new(script).status() {
            assert!(
                error.kind() == io::ErrorKind::ExecutableFileBusy && Instant::now() < deadline,
                "{}: {error}",
                script.display()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn scope_probe_fixture(dir: &Path, status: u8) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("systemd-run");
        std::fs::write(&path, format!("#!/bin/sh\nexit {status}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        wait_until_it_runs(&path);
        path
    }

    #[test]
    fn a_session_manager_that_refuses_the_scope_falls_back() {
        let fixture = tempfile::tempdir().unwrap();
        let cap = MemoryCap {
            systemd_run: scope_probe_fixture(fixture.path(), 1),
            memory_max_mib: 100,
            probe_timeout: Duration::from_secs(120),
        };
        let (command, status) = cap.command(Path::new("/opt/browser/chromium"));
        assert_eq!(command.get_program(), "/opt/browser/chromium");
        assert!(matches!(status, CapStatus::Failed(r) if r.contains("cannot make a memory scope")));
    }

    #[test]
    fn a_working_systemd_run_wraps_the_browser_in_a_capped_scope() {
        let fixture = tempfile::tempdir().unwrap();
        let cap = MemoryCap {
            systemd_run: scope_probe_fixture(fixture.path(), 0),
            memory_max_mib: CLEAN_MEMORY_CAP_MIB,
            probe_timeout: Duration::from_secs(120),
        };
        let (command, status) = cap.command(Path::new("/opt/browser/chromium"));
        assert_eq!(status, CapStatus::Capped(CLEAN_MEMORY_CAP_MIB));
        assert_eq!(command.get_program(), cap.systemd_run.as_os_str());
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "--user",
                "--scope",
                "--quiet",
                "-p",
                "MemoryMax=2560M",
                "-p",
                "MemorySwapMax=0",
                "--",
                "/opt/browser/chromium"
            ]
        );
    }

    #[test]
    fn the_cap_covers_the_base_and_every_tab() {
        const { assert!(CLEAN_MEMORY_CAP_MIB >= BROWSER_BASE_MIB + TAB_MIB * 3) };
        assert!(CapStatus::Capped(1).notice().is_none());
        assert!(CapStatus::NotApplicable.notice().is_none());
    }

    #[test]
    fn a_browser_whose_main_process_left_the_scope_is_not_called_capped() {
        let slice = "0::/user.slice/user-1000.slice/user@1000.service/app.slice";
        let moved = format!("{slice}/app-org.chromium.Chromium-4242.scope\n");
        let status = CapStatus::Capped(2560).once_running(4242, &moved);
        assert_eq!(status, CapStatus::PagesOnly(2560));
        let notice = status.notice().expect("nothing was said");
        assert!(notice.contains("2560 MiB") && notice.contains("main process"), "{notice}");
        // Still where it was started, or in a scope named after another process.
        for stayed in [format!("{slice}/run-r0a1b2c.scope\n"), moved.replace("4242", "424"), String::new()] {
            assert_eq!(CapStatus::Capped(2560).once_running(4242, &stayed), CapStatus::Capped(2560), "{stayed}");
        }
        let failed = CapStatus::Failed("no systemd".into());
        assert_eq!(failed.clone().once_running(4242, &moved), failed);
    }
}
