//! The services of this user on Linux that an update left on the old program (#6911): the web server,
//! the chat bridge that talks to it and the sync agent. `install.sh` does the same after an install
//! (`restart_services` there). A Mac's web server is `ragon_web_server::old_servers`' work.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::bail;

/// In the order in which they start again.
const UNITS: [&str; 3] = ["ragon-web.service", "ragon-chat.service", "ragon-sync.service"];
/// The folder of the copies that services of other accounts run.
const COPIES: &str = "/usr/local/lib/ragon";
/// systemd calls a service that ends at once started too: it is up when it is the same process then.
const SETTLE: Duration = Duration::from_secs(3);

fn systemctl(args: &[&str]) -> Option<String> {
    let done = ragon_safegit::programs::start("systemctl").arg("--user").args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    done.status.success().then(|| String::from_utf8_lossy(&done.stdout).trim().to_owned())
}

/// The unit's process; None when it does not run or systemd cannot be asked.
fn process(unit: &str) -> Option<u32> {
    systemctl(&["show", "--property=MainPID", "--value", unit])?.parse().ok().filter(|pid| *pid != 0)
}

/// Whether the process runs a file that is gone: every program is renamed over the one before.
fn runs_replaced(pid: u32) -> bool {
    std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|program| program.to_string_lossy().ends_with(" (deleted)"))
}

/// Starts each of them that runs a replaced program again; a stopped one stays stopped. An error when
/// one does not come back.
pub fn restart_replaced(home: &Path) -> anyhow::Result<()> {
    let units = home.join(".config/systemd/user");
    let old: Vec<&str> = UNITS.into_iter().filter(|unit| units.join(unit).is_file() && process(unit).is_some_and(runs_replaced)).collect();
    // One that this command runs in, as from a terminal in the web page, would end the command.
    let within = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let (own, old): (Vec<&str>, Vec<&str>) = old.into_iter().partition(|unit| within.contains(&format!("/{unit}")));
    if !own.is_empty() {
        println!("👉 Still on the version before this update: `systemctl --user try-restart {}`", own.join(" "));
    }
    if old.is_empty() {
        return Ok(());
    }
    println!("🔁 Starting again on the new programs: {}. An answer being written there right now stops; ask again.", old.join(" "));
    let started: Vec<_> = old.into_iter().map(|unit| (unit, systemctl(&["try-restart", unit]).and_then(|_| process(unit)))).collect();
    std::thread::sleep(SETTLE);
    let (up, down): (Vec<_>, Vec<_>) = started.into_iter().partition(|(unit, pid)| pid.is_some() && process(unit) == *pid);
    let names = |units: &[(&str, Option<u32>)]| units.iter().map(|(unit, _)| *unit).collect::<Vec<_>>().join(" ");
    if !up.is_empty() {
        println!("✅ Started again: {}", names(&up));
    }
    if !down.is_empty() {
        let down = names(&down);
        bail!("the update is installed, but these services did not start again: {down}. Run `systemctl --user restart {down}`; `systemctl --user status {down}` says why");
    }
    Ok(())
}

/// Names the command for each service whose copy of a program is another version: that takes sudo.
pub fn name_other_copies(install_dir: &Path) {
    let differs = |name: &str| match (std::fs::read(Path::new(COPIES).join(name)), std::fs::read(install_dir.join(name))) {
        (Ok(copy), Ok(installed)) => copy != installed,
        _ => false,
    };
    if differs(crate::update::SIGNAL_COMMAND) {
        println!("👉 The Signal bridge has a copy of its own, which is another version: `ragon signal setup --refresh` (sudo)");
    }
    if differs(crate::update::WATCHDOG_COMMAND) {
        let program = install_dir.join(crate::update::WATCHDOG_COMMAND);
        println!("👉 The primary's watchdog has a copy of its own, which is another version: `sudo {} install`", program.display());
    }
}
