//! `ragon node remote remove [--purge] [--yes]` (REMOTE_ACCESS §5) on a node without Python: the
//! Linux `RemoteAccess.remove` with the supervisor's sidecars where Linux has a container and a
//! systemd user unit. Without `--purge` the box's units and files go and the tunnel stops; the
//! control plane, the CA, the tunnel's key and every enrolment stay, so `remote setup` on a new box
//! under the same name brings everyone back. With `--purge` the control plane, the overlay watcher,
//! the certificate's renewal, the node's own peer, its CA in the trust store and the remote folders'
//! contents go too. The control plane's confinement (its firewall rules) is never touched here.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use ragon_remote_node::box_deploy::{self, BoxError, Ssh, SystemSsh};
use ragon_remote_node::paths::{RemoteDirs, SERVER_SIDECAR, STATE_SIDECAR};
use ragon_remote_node::record_fault;
use ragon_remote_node::status::TUNNEL_SIDECAR;
use ragon_remote_node::{ca, public_cert_task, setup_run, switch};
use ragon_supervisor::installed_node::Unsure;
use ragon_supervisor::json::Value;
use ragon_supervisor::sidecar::STATE_DIR_VAR;
use sha1::Digest as _;

use super::Failure;

/// How long the supervisor may take to act on a stop request.
const STOP_WAIT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoveArgs {
    pub purge: bool,
    pub yes: bool,
}

impl RemoveArgs {
    /// `[--purge] [--yes]`, in any order, each at most once.
    pub fn parse(args: &[String]) -> Option<Self> {
        let mut out = RemoveArgs::default();
        for arg in args {
            match arg.as_str() {
                "--purge" if !out.purge => out.purge = true,
                "--yes" | "-y" if !out.yes => out.yes = true,
                _ => return None,
            }
        }
        Some(out)
    }
}

/// Whether a folder holds anything: the installer makes the sidecars' private folders empty, so an
/// empty one is not a setup.
fn has_contents(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| entries.flatten().any(|entry| !is_lock(&entry.path())))
}

/// The commands' own lock ([`setup_run::command_lock`]), which says nothing of a setup.
fn is_lock(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "hooks.lock")
}

/// Deletes what a folder holds and keeps the folder itself (on Windows its access list is the
/// installer's, made for the sidecar's own account). `keep` and the commands' lock stay with it.
fn clear_contents(dir: &Path, keep: &[PathBuf]) -> Result<(), String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        if keep.contains(&path) || is_lock(&path) {
            continue;
        }
        // A link is removed as itself, never followed.
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let removed = if is_dir { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
        removed.map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// Switches the sidecars off in the supervisor's settings, then asks each one to stop, whatever
/// the state file says (one starting, not answering or waiting to restart reads as not healthy
/// there, and only the request holds it), and waits until the supervisor took the request and the
/// process ended. A node whose supervisor is not running runs none of them.
fn stop_sidecars(state: &Path, ids: &[&str], within: Duration) -> Result<(), String> {
    switch::switch(state, ids, false)?;
    for id in ids {
        if switch::stop(state, id, within)? == switch::Stopped::NoSupervisor && switch::card_of(state, id).is_some_and(|c| c.running) {
            // A supervisor that ends cleanly writes every card not running: silence alone is not
            // proof that nothing runs.
            return Err(format!(
                "the node's supervisor did not take the stop request for {id}, and its last state says it runs (is the node running? `ragon server status`)"
            ));
        }
    }
    Ok(())
}

/// A program from the Windows system folder, never from the search path.
fn system32(system_root: Option<&Path>, program: &str) -> String {
    system_root.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("System32").join(program).display().to_string()
}

/// The SHA-1 thumbprint of a PEM certificate, upper-case hex: the name `certutil -delstore` and
/// `security delete-certificate -Z` take.
fn thumbprint(pem: &[u8]) -> Option<String> {
    let text = super::super::one_certificate(pem).ok()?;
    let body: String = text.lines().map(str::trim).filter(|line| !line.starts_with("-----")).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(body).ok()?;
    Some(sha1::Sha1::digest(&der).iter().map(|b| format!("{b:02X}")).collect())
}

/// The node leaves the overlay (the Linux `RemoteNodePeer.leave_script`): NetBird's steps, each
/// allowed to fail as there (the client stays installed), then its CA out of the trust store,
/// which must succeed. `netbird` is the client the join chose, if any is still there.
fn leave_steps(
    os: &str,
    netbird: Option<&str>,
    ca_file: &Path,
    ca_pem: &[u8],
    node_id: Option<&str>,
    linux_tool: Option<&str>,
    system_root: Option<&Path>,
) -> Result<(Vec<Vec<String>>, Vec<Vec<String>>), String> {
    let argv = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<String>>();
    let root: &[&str] = if os == "windows" { &[] } else { &["sudo"] };
    let netbird_steps = netbird
        .map(|program| {
            [&["down"][..], &["service", "stop"], &["service", "uninstall"]]
                .iter()
                .map(|step| argv(&[root, &[program], step].concat()))
                .collect()
        })
        .unwrap_or_default();
    let untrust = match os {
        "windows" => {
            let print = thumbprint(ca_pem).ok_or("the node's CA is not one PEM certificate")?;
            vec![argv(&[&system32(system_root, "certutil.exe"), "-delstore", "Root", &print])]
        }
        "darwin" => {
            let print = thumbprint(ca_pem).ok_or("the node's CA is not one PEM certificate")?;
            vec![argv(&["sudo", "security", "delete-certificate", "-Z", &print, "/Library/Keychains/System.keychain"])]
        }
        // The anchor the join installed (`trust_commands`), by the same name, then the bundle rebuilt.
        _ => {
            let node_id = node_id.ok_or("this node's id is missing (the trust-store anchor is named after it)")?;
            let install = super::super::trust_commands(os, ca_file, node_id, linux_tool)?;
            let target = install.first().and_then(|step| step.last()).ok_or("no trust-store anchor")?;
            let mut steps = vec![argv(&["sudo", "rm", "-f", target])];
            steps.extend(install.into_iter().skip(1));
            steps
        }
    };
    Ok((netbird_steps, untrust))
}

/// Where the trust store is read back after the removal (certutil's `-delstore` exits 0 when
/// nothing matched): certutil's listing of the thumbprint, the System keychain's listing, or, on
/// Linux, the anchor file the join installed.
#[derive(Debug, PartialEq, Eq)]
enum TrustCheck {
    Certutil(Vec<String>),
    Keychain(Vec<String>),
    Anchor(PathBuf),
}

fn trust_check(os: &str, ca_file: &Path, ca_pem: &[u8], node_id: Option<&str>, linux_tool: Option<&str>, system_root: Option<&Path>) -> Result<(TrustCheck, String), String> {
    let print = thumbprint(ca_pem).ok_or("the node's CA is not one PEM certificate")?;
    let argv = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<String>>();
    let check = match os {
        "windows" => TrustCheck::Certutil(argv(&[&system32(system_root, "certutil.exe"), "-store", "Root", &print])),
        "darwin" => TrustCheck::Keychain(argv(&["/usr/bin/security", "find-certificate", "-a", "-Z", "/Library/Keychains/System.keychain"])),
        _ => {
            let node_id = node_id.ok_or("this node's id is missing (the trust-store anchor is named after it)")?;
            let install = super::super::trust_commands(os, ca_file, node_id, linux_tool)?;
            let target = install.first().and_then(|step| step.last()).ok_or("no trust-store anchor")?;
            TrustCheck::Anchor(PathBuf::from(target))
        }
    };
    Ok((check, print))
}

/// Whether a trust-store listing names the certificate with SHA-1 thumbprint `print`: a
/// `Cert Hash(sha1):` line (certutil, whatever its language) or a `SHA-1 hash:` line (security),
/// its hex compared without spaces or case.
fn names_thumbprint(listing: &str, print: &str) -> bool {
    let wanted = print.to_ascii_lowercase();
    listing.lines().filter(|line| line.to_ascii_lowercase().replace('-', "").contains("sha1")).any(|line| {
        let tail = line.rsplit_once(':').map_or(line, |(_, hex)| hex);
        let hex: String = tail.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
        hex == wanted
    })
}

/// certutil's codes for "no such certificate" (CRYPT_E_NOT_FOUND, NTE_NOT_FOUND), printed in every language.
const CERTUTIL_NOT_FOUND: [&str; 2] = ["0x80092004", "0x80090011"];

/// What one listing says: Ok(true) while the store holds the CA, Ok(false) once it is gone, Err
/// when the listing proves neither (the folders, and the CA file with them, are then kept).
fn trust_from(check: &TrustCheck, success: bool, output: &str, print: &str) -> Result<bool, String> {
    if names_thumbprint(output, print) {
        return Ok(true);
    }
    match check {
        TrustCheck::Certutil(_) if CERTUTIL_NOT_FOUND.iter().any(|code| output.to_ascii_lowercase().contains(code)) => Ok(false),
        // The keychain's whole listing: complete when the command succeeded.
        TrustCheck::Keychain(_) if success => Ok(false),
        _ => Err(format!("the trust store's listing does not say whether it still holds the CA ({})", output.trim().lines().last().unwrap_or("no output"))),
    }
}

/// Reads the trust store back: Ok(true) while the CA is still in it; Err when that is unknown.
fn still_trusted(check: &TrustCheck, print: &str) -> Result<bool, String> {
    let argv = match check {
        TrustCheck::Anchor(path) => return Ok(path.exists()),
        TrustCheck::Certutil(argv) | TrustCheck::Keychain(argv) => argv,
    };
    let out = ragon_safegit::programs::given(&argv[0])
        .and_then(|mut command| command.args(&argv[1..]).stdin(std::process::Stdio::null()).output())
        .map_err(|e| format!("{}: {e}", argv[0]))?;
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    trust_from(check, out.status.success(), &text, print)
}

/// The certificate's daily renewal: the scheduled task on Windows, the user timer elsewhere.
fn remove_renewal() -> Result<(), String> {
    if cfg!(windows) {
        let program = public_cert_task::schtasks(Some(ragon_safegit::programs::system_root()).as_deref());
        let schtasks = |args: Vec<String>| ragon_safegit::programs::given(&program).and_then(|mut command| command.args(args).output());
        let query = schtasks(public_cert_task::query_args()).map_err(|e| format!("schtasks: {e}"))?;
        let state = public_cert_task::task_state(query.status.code().unwrap_or(1), &String::from_utf8_lossy(&query.stdout));
        if state == "absent" {
            return Ok(());
        }
        let deleted = schtasks(public_cert_task::delete_args()).map_err(|e| format!("schtasks: {e}"))?;
        return deleted.status.success().then_some(()).ok_or_else(|| "schtasks /Delete failed".to_string());
    }
    // As on Linux: a timer that was never there is not an error.
    let _ = ragon_safegit::programs::start("systemctl")
        .args(["--user", "disable", "--now", "ragon-remote-certificate.timer"])
        .stdin(std::process::Stdio::null())
        .output();
    Ok(())
}

/// The node's own peer leaves the overlay (when the record says it joined) and its CA the trust
/// store; Err names what is left. NetBird's steps are each allowed to fail (as on Linux); the CA is
/// taken out only while the store still holds it, and the store is read back afterwards.
fn leave(dirs: &RemoteDirs, node_id: Option<&str>, enrolled: bool) -> Result<(), String> {
    let os = super::super::os_name();
    let netbird = super::super::ClientFacts::here(os)
        .and_then(|facts| super::super::choose_client(os, &facts))
        .ok()
        .flatten()
        .map(|client| client.path().to_string());
    let ca_file = ca::ca_certificate(dirs);
    let pem = std::fs::read(&ca_file).map_err(|e| format!("{}: {e}", ca_file.display()))?;
    let root = Some(ragon_safegit::programs::system_root());
    let tool = super::super::linux_tool();
    let (netbird_steps, untrust) = leave_steps(os, netbird.as_deref(), &ca_file, &pem, node_id, tool, root.as_deref())?;
    let (check, print) = trust_check(os, &ca_file, &pem, node_id, tool, root.as_deref())?;
    let _lock = super::super::netbird_lock()?;
    for step in netbird_steps.iter().filter(|_| enrolled) {
        println!("   {}", step.join(" "));
        let _ = ragon_safegit::programs::given(&step[0]).and_then(|mut command| command.args(&step[1..]).status());
    }
    if still_trusted(&check, &print)? {
        super::super::run_steps("🔐 The node's CA leaves this system's trust store", &untrust)?;
        if still_trusted(&check, &print)? {
            return Err("the trust store still holds the node's CA after its removal".into());
        }
    }
    Ok(())
}

/// What the record says the run must undo.
struct Undo {
    dns_name: Option<String>,
    ssh_to: Option<String>,
    enrolled: bool,
}

impl Undo {
    /// The box, as the note of the unfinished ones names it; None when none is named.
    fn named_box(&self) -> Option<Value> {
        self.dns_name.as_ref().map(|dns| setup_run::named_box(dns, self.ssh_to.as_deref()))
    }
}

fn undo(record: Option<&Value>) -> Undo {
    let text = |key: &str| {
        record
            .and_then(|r| r.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let flag = |key: &str| record.and_then(|r| r.get(key)).is_some_and(Value::truthy);
    Undo { dns_name: text("dns_name"), ssh_to: text("ssh"), enrolled: flag("node_peer") || flag("peer_check_pending") }
}

/// Whether a purge takes the node out of the overlay and its CA out of the trust store: when the
/// record names a joined peer, and whenever the CA file is here (a setup that failed after the
/// join trusted it names no peer, and an unreadable record names nothing).
fn must_leave(undo: &Undo, ca_present: bool) -> bool {
    undo.enrolled || ca_present
}

/// Why the native removal does not run on `os` (`std::env::consts::OS`), or `None` where it does.
/// It undoes what the native (Windows, supervised) setup made; a Linux or macOS primary was set up
/// by `ragon-admin remote setup` (its own container, units and CA anchor), which only its own
/// `remove` undoes completely. Checked first, before anything is read or changed.
pub(super) fn unsupported_platform(os: &str) -> Option<String> {
    match os {
        "windows" => None,
        other => Some(format!(
            "`ragon node remote remove` is not available on {other}: a primary here is set up and removed by `ragon-admin remote`. Nothing was changed; run `ragon-admin remote remove`."
        )),
    }
}

/// The machine that [`remove_here`] works on; the tests give one of their own.
struct Machine<'a> {
    dirs: &'a RemoteDirs,
    switches: &'a [PathBuf],
    /// The supervisor's state folder, or why it is not known which one it is.
    supervisor: Result<PathBuf, Unsure>,
    /// The ssh client, and what runs it.
    program: PathBuf,
    ssh: &'a mut dyn Ssh,
    remove_renewal: &'a mut dyn FnMut() -> Result<(), String>,
    /// [`leave`], given whether the node's peer joined.
    leave: &'a mut dyn FnMut(bool) -> Result<(), String>,
}

pub(super) fn run(args: &RemoveArgs) -> Result<(), Failure> {
    if let Some(why) = unsupported_platform(std::env::consts::OS) {
        return Err((1, format!("❌ {why}")));
    }
    let dirs = RemoteDirs::here().ok_or_else(|| (1, "❌ Cannot find the node's folders.".to_string()))?;
    let switches = record_fault::switches(&dirs, cfg!(windows), |name| std::env::var_os(name));
    let mut leave = |enrolled| {
        let node_id = super::setup::node_id().filter(|id| super::super::is_node_id(id));
        leave(&dirs, node_id.as_deref(), enrolled)
    };
    let machine = Machine {
        dirs: &dirs,
        switches: &switches,
        supervisor: ragon_supervisor::node_state_folder::here(),
        program: super::setup::ssh_program(),
        ssh: &mut SystemSsh,
        remove_renewal: &mut remove_renewal,
        leave: &mut leave,
    };
    remove_here(args, machine)
}

fn remove_here(args: &RemoveArgs, machine: Machine<'_>) -> Result<(), Failure> {
    let Machine { dirs, switches, supervisor, program, ssh, remove_renewal, leave } = machine;
    let supervisor = match supervisor {
        Err(unsure) if !args.purge => return Err((1, format!("❌ {unsure}"))),
        known => known.map_err(|unsure| format!("its stop is not confirmed: {unsure}")),
    };
    // Not known which service: nothing is asked of the usual folder, which may be another's, and its
    // silence would not say that this node's sidecars have stopped.
    let stop = |ids: &[&str]| match &supervisor {
        Ok(state) => stop_sidecars(state, ids, STOP_WAIT),
        Err(why) => Err(why.clone()),
    };
    // Judged before anything is asked or changed, and again under the lock, which a setup may just have
    // given back. A purge goes on, and says what it cannot undo.
    let mut lock = None;
    let found = loop {
        let found = super::setup::records(dirs, switches);
        if let Some(why) = found.refusal().filter(|_| !args.purge) {
            return Err((1, format!("❌ {why}")));
        }
        if found.record.is_none() && found.unusable.is_none() && found.hooks.is_none() && !has_contents(&dirs.state) && !has_contents(&dirs.server) {
            println!("Remote access is not set up.");
            return Ok(());
        }
        if lock.is_some() {
            break found;
        }
        lock = Some(setup_run::one_command(dirs).map_err(|why| (1, format!("❌ {why}")))?);
    };
    let record = found.record.as_ref().filter(|_| found.unusable.is_none());
    let undo = undo(record);
    let what = if args.purge {
        "the box's relay and haproxy, the tunnel, the control plane, the node's CA and every enrolment"
    } else {
        "the box's relay and haproxy, the tunnel"
    };
    if !args.yes && !super::setup::confirm(&format!("Remove {what}?")) {
        println!("Nothing changed.");
        return Err((1, String::new()));
    }
    let mut left = Vec::new();
    let mut boxes: Vec<Value> = undo.named_box().into_iter().collect();
    // A setup that failed on its box noted it; `remote.json` may name none, or another one.
    let note = setup_run::unfinished_box(dirs);
    let noted = setup_run::unfinished_boxes(dirs);
    for unfinished in noted.iter().flatten() {
        if !boxes.iter().any(|known| setup_run::destination(known) == setup_run::destination(unfinished)) {
            boxes.push(unfinished.clone());
        }
    }
    // Every box before the first one is changed: a removal that one refuses leaves all as they are.
    for named in &boxes {
        if let Some(refused) = box_deploy::refusal(&program, setup_run::destination(named).unwrap_or_default(), true, ssh) {
            return Err((1, format!("❌ {refused}")));
        }
    }
    let mut unclean = Vec::new();
    for named in &boxes {
        match box_deploy::remove(&program, setup_run::destination(named).unwrap_or_default(), ssh) {
            Ok(()) => println!("📦 The box's relay and haproxy are removed."),
            // It looked again before its first change. The box still serves, so all here stays too.
            Err(BoxError::Refused(why)) => return Err((1, format!("❌ {why}"))),
            Err(why) => {
                eprintln!("❌ {why}");
                unclean.push(named.clone());
            }
        }
    }
    let failed = !unclean.is_empty();
    // Before a purge deletes the record: a box that is not clean stays known to the next `remove`.
    let kept = noted.and_then(|_| setup_run::keep_unfinished(dirs, unclean));
    if let Err(why) = &kept {
        left.push(format!("the box of an unfinished setup ({why}; delete the file when the box is gone for good)"));
    } else if failed {
        eprintln!("⚠️  Run this again when the box answers. When it is gone for good, delete {}.", note.display());
    }
    if boxes.is_empty() && left.is_empty() && found.unusable.is_none() {
        println!("⚠️  No box is on record here, so nothing was removed on one.");
    }
    if let Some(why) = &found.unusable {
        left.push(format!("the box's relay and haproxy, the overlay peer ({why})"));
    }
    if let Some(why) = &found.hooks {
        left.push(format!("the hooks name: its rule on the box, its DNS records and certificate, the listener on this machine ({why})"));
    }
    if let Err(why) = stop(&[TUNNEL_SIDECAR]) {
        left.push(format!("the tunnel ({why})"));
    }
    if args.purge {
        let stopped = stop(&[STATE_SIDECAR, SERVER_SIDECAR]);
        if let Err(why) = &stopped {
            left.push(format!("the control plane ({why})"));
        }
        if let Err(why) = remove_renewal() {
            left.push(format!("the certificate's renewal ({why})"));
        }
        let mut left_overlay = false;
        // The CA may be in the trust store whenever its file is here: a setup that failed after the
        // join trusted it leaves no peer in the record, and an unreadable record names nothing.
        if must_leave(&undo, ca::ca_certificate(dirs).is_file()) {
            if let Err(why) = leave(undo.enrolled) {
                // The CA file stays with the folders; its thumbprint is what the trust store knows it by.
                let print = std::fs::read(ca::ca_certificate(dirs)).ok().and_then(|pem| thumbprint(&pem));
                let print = print.map(|p| format!("; the CA's SHA-1 thumbprint is {p}")).unwrap_or_default();
                left.push(format!("the node's own peer on the overlay and its CA in the trust store ({why}{print})"));
                left_overlay = true;
            }
        }
        // The folders go only once nothing runs from them and the CA has left the trust store.
        if stopped.is_ok() && !left_overlay {
            // The record of a hooks name stays: nothing else says what its DNS records were.
            let mut keep: Vec<PathBuf> = found.names_hooks().then(|| dirs.record()).into_iter().collect();
            let record = keep.first().cloned();
            // So does a note that still names a box, or cannot say whether it does; and the record,
            // when its box could not be noted.
            if failed || kept.is_err() {
                keep.extend([note.clone()]);
            }
            if failed && kept.is_err() && record.is_none() {
                keep.push(dirs.record());
            }
            if let Some(path) = &record {
                left.push(format!("{} (kept: it says which DNS records the hooks name displaced; delete it once they are right)", path.display()));
            }
            let ca_dir = ca::ca_dir(dirs);
            if (failed || (record.is_some() && undo.enrolled))
                && std::fs::symlink_metadata(&ca_dir).is_ok_and(|entry| entry.is_dir())
            {
                // A retry can check the same trust anchor using its public CA certificate.
                if let Err(why) = clear_contents(&ca_dir, &[ca::ca_certificate(dirs)]) {
                    left.push(format!("the CA folder's contents ({why})"));
                }
                keep.push(ca_dir);
            }
            for dir in [&dirs.server, &dirs.state] {
                if let Err(why) = clear_contents(dir, &keep) {
                    left.push(format!("the remote folder's contents ({why})"));
                }
            }
            // A closed switch was sound beside its record only: left alone once the record is gone, it
            // would stop the next setup. The profile's own lies outside the folders cleared above.
            if found.unusable.is_none() && found.hooks.is_none() && !dirs.record().exists() {
                for path in switches.iter().filter(|path| record_fault::closed_switch(path)) {
                    if let Err(e) = std::fs::remove_file(path) {
                        left.push(format!("{} (the closed listener switch: {e})", path.display()));
                    }
                }
            }
        } else {
            let how = if supervisor.is_err() { format!(" with {STATE_DIR_VAR} set to the node's state folder") } else { String::new() };
            left.push(format!("{} (kept for a rerun of remove --purge{how})", dirs.state.display()));
        }
    }
    if !left.is_empty() {
        return Err((1, format!("❌ Not removed: {}.", left.join(", "))));
    }
    if failed {
        return Err((1, String::new()));
    }
    if args.purge {
        println!("✅ Remote access removed, CA and enrolments included.");
    } else if boxes.is_empty() {
        println!("✅ The tunnel is removed. The control plane, the CA and the enrolments are kept.");
    } else {
        println!(
            "✅ The box and the tunnel are removed. The control plane, the CA and the enrolments are kept: `ragon node remote setup <name>` on a new box under the same name brings everyone back."
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "remote_remove_tests.rs"]
pub(super) mod tests;
