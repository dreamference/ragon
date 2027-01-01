//! The services of this user on Linux that an update left on the old program (#6911): the web server,
//! the chat bridge that talks to it and the sync agent. `install.sh` does the same after an install
//! (`restart_services` there). A Mac's web server is `ragon_web_server::old_servers`' work.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// In the order in which they start again.
const UNITS: [&str; 3] = ["ragon-web.service", "ragon-chat.service", "ragon-sync.service"];
/// The folder of the copies that services of other accounts run.
const COPIES: &str = "/usr/local/lib/ragon";
/// systemd calls a service that ends at once started too: it is up when it is the same process then.
const SETTLE: Duration = Duration::from_secs(3);

/// What a unit runs, judged by the program itself: a process number says nothing of a service that started
/// during the update, and a replaced program may still have a name.
#[derive(Debug, PartialEq)]
enum Runs {
    /// The installed program, as this process.
    Installed(u32),
    Old,
    /// Another copy, at this path, which the update did not replace.
    Other(PathBuf),
    Stopped,
    Failed,
    /// It could not be found out.
    Unknown,
}

fn systemctl(args: &[&str]) -> Option<String> {
    let done = ragon_safegit::programs::start("systemctl").arg("--user").args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    done.status.success().then(|| String::from_utf8_lossy(&done.stdout).trim().to_owned())
}

fn same_program(one: &Path, other: &Path) -> std::io::Result<bool> {
    let (mut one, mut other) = (File::open(one)?, File::open(other)?);
    if one.metadata()?.len() != other.metadata()?.len() {
        return Ok(false);
    }
    let (mut left, mut right) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    loop {
        let read = one.read(&mut left)?;
        if read == 0 {
            return Ok(true);
        }
        other.read_exact(&mut right[..read])?;
        if left[..read] != right[..read] {
            return Ok(false);
        }
    }
}

/// The unit's state and its process as systemd says them, and what that process runs.
fn look(unit: &str, installed: &Path, home: &Path) -> (Runs, Option<u32>) {
    let Some(said) = systemctl(&["show", "--property=LoadState,ActiveState,MainPID,ExecStart", unit]) else {
        return (if configured(unit, home) { Runs::Unknown } else { Runs::Stopped }, None);
    };
    let value = |key: &str| said.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('='));
    match value("ActiveState") {
        Some("failed") => return (Runs::Failed, None),
        Some("inactive" | "deactivating") => return (Runs::Stopped, None),
        _ => {}
    }
    let Some(pid) = value("MainPID").and_then(|pid| pid.parse::<u32>().ok()).filter(|pid| *pid != 0) else {
        return (Runs::Unknown, None);
    };
    let program = value("ExecStart").and_then(|start| Some(Path::new(start.strip_prefix("{ path=")?.split_once(" ; argv[]=")?.0)));
    let runs = match same_program(Path::new(&format!("/proc/{pid}/exe")), installed) {
        Ok(true) => Runs::Installed(pid),
        Ok(false) => match program {
            Some(program) if program.canonicalize().ok() != installed.canonicalize().ok() => Runs::Other(program.to_owned()),
            _ => Runs::Old,
        },
        Err(_) => Runs::Unknown,
    };
    (runs, Some(pid))
}

/// Whether a unit of that name is anywhere the user's systemd reads, for when it cannot be asked.
fn configured(unit: &str, home: &Path) -> bool {
    let named = ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR"].into_iter().filter_map(std::env::var_os).map(PathBuf::from);
    let own = [".config", ".local/share"].into_iter().map(|folder| home.join(folder));
    let system = ["/etc", "/run", "/usr/local/lib", "/usr/local/share", "/usr/lib", "/usr/share"].into_iter().map(PathBuf::from);
    named.chain(own).chain(system).any(|folder| folder.join("systemd/user").join(unit).exists())
}

/// Starts each of them that runs an old program again; a stopped one stays stopped. What could not be
/// found out or renewed is named with its command, the last line on standard error. It is no error: the
/// update is installed, and Admin undoes one that fails (`update_power_actions.py`).
///
/// The lock of the programs is held until each has been looked at again: another `ragon update` or
/// install neither swaps them nor restarts a service meanwhile, and finds them renewed afterwards.
pub fn restart_replaced(home: &Path, install_dir: &Path) {
    let installed = install_dir.join("ragon");
    let lock = crate::update::acquire_destination_lock(install_dir);
    // One that this command runs in, as from a terminal in the web page, would end the command.
    let within = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let (mut old, mut unasked) = (Vec::new(), Vec::new());
    for unit in UNITS {
        match look(unit, &installed, home).0 {
            Runs::Old if lock.is_ok() && !within.contains(&format!("/{unit}")) => old.push(unit),
            Runs::Old | Runs::Unknown => unasked.push(unit),
            Runs::Other(program) => {
                let start = match unit {
                    "ragon-sync.service" => "sync enable",
                    "ragon-chat.service" => "chat start",
                    _ => "web start",
                };
                println!(
                    "👉 {unit} runs {}, which this update did not replace: `{} {start}` starts it on this version (with the options it had)",
                    program.display(),
                    installed.display()
                );
            }
            Runs::Installed(_) | Runs::Stopped | Runs::Failed => {}
        }
    }
    let (mut up, mut stopped, mut down) = (Vec::new(), Vec::new(), Vec::new());
    if !old.is_empty() {
        println!("🔁 Starting again on the new programs: {}. An answer being written there right now stops; ask again.", old.join(" "));
        let started: Vec<_> = old
            .into_iter()
            .map(|unit| {
                systemctl(&["try-restart", unit]);
                (unit, look(unit, &installed, home).1)
            })
            .collect();
        std::thread::sleep(SETTLE);
        for (unit, before) in started {
            match look(unit, &installed, home).0 {
                Runs::Installed(pid) if before == Some(pid) => up.push(unit),
                Runs::Stopped => stopped.push(unit),
                _ => down.push(unit),
            }
        }
    }
    if !up.is_empty() {
        println!("✅ Started again on the new programs: {}", up.join(" "));
    }
    if !stopped.is_empty() {
        let stopped = stopped.join(" ");
        println!("👉 Stopped meanwhile and left so: {stopped}. `systemctl --user start {stopped}` starts them");
    }
    if !unasked.is_empty() {
        let unasked = unasked.join(" ");
        eprintln!("👉 The update is installed. These may still run the version before it; if they run: `systemctl --user try-restart {unasked}`");
    }
    if !down.is_empty() {
        let down = down.join(" ");
        eprintln!("⚠️  The update is installed, but these services did not start again on it: {down}. Run `systemctl --user restart {down}`; `systemctl --user status {down}` says why");
    }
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
