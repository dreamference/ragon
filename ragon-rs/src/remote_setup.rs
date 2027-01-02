//! `ragon node remote setup <box's DNS name> [--ssh <destination>] [--ca-scope <domain>] [--narrow-ca] [--yes]`
//! (REMOTE_ACCESS §2) on a node without Python: the Linux `RemoteAccess.setup` with the supervisor's
//! sidecars where Linux has a container and a systemd user unit. The stages run in the Linux order:
//! the box's facts, the certificates, the control plane ([`ragon_remote_node::setup::control_plane`]),
//! the box, the tunnel, the node's own peer. A rerun brings everything up to date and changes
//! nothing that is right already.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ragon_remote_node::box_deploy::{self, BoxError, BoxFiles, Ssh, SystemSsh};
use ragon_remote_node::control_plane::{self, CONTROL_PLANE_PORT, OVERLAY_DOMAIN};
use ragon_remote_node::paths::{RemoteDirs, SERVER_SIDECAR, STATE_SIDECAR};
use ragon_remote_node::record_fault::{self, Records};
use ragon_remote_node::setup::{self as stage, Stage};
use ragon_remote_node::setup_run::{self, Inputs, PeerOutcome};
use ragon_remote_node::status::TUNNEL_SIDECAR;
use ragon_remote_node::switch;
use ragon_remote_node::{ca, confine, tunnel, tunnel_key};
use ragon_supervisor::json::Value;

use super::{Failure, LocalManagement};

/// How long the supervisor may take to act on a start or stop request.
const SIDECAR_WAIT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupArgs {
    pub dns_name: String,
    pub ssh: Option<String>,
    pub ca_scope: Option<String>,
    /// Remake a wide (pre-0.9.11) CA constrained to the control plane's and relay's names.
    pub narrow_ca: bool,
    pub yes: bool,
}

impl SetupArgs {
    /// `<dns-name> [--ssh <destination>] [--ca-scope <domain>] [--narrow-ca] [--yes]`, in any order.
    pub fn parse(args: &[String]) -> Option<Self> {
        let mut out = SetupArgs::default();
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--yes" | "-y" if !out.yes => out.yes = true,
                "--narrow-ca" if !out.narrow_ca => out.narrow_ca = true,
                "--ssh" if out.ssh.is_none() => out.ssh = Some(it.next().filter(|v| !v.starts_with('-'))?.clone()),
                "--ca-scope" if out.ca_scope.is_none() => {
                    out.ca_scope = Some(it.next().filter(|v| !v.starts_with('-'))?.clone());
                }
                name if !name.starts_with('-') && out.dns_name.is_empty() => out.dns_name = name.to_string(),
                _ => return None,
            }
        }
        (!out.dns_name.is_empty()).then_some(out)
    }
}

fn fail(code: i32, message: impl Into<String>) -> Failure {
    (code, format!("❌ {}", message.into()))
}

pub(super) fn confirm(question: &str) -> bool {
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).is_ok() && matches!(answer.trim(), "y" | "Y" | "yes" | "Yes")
}

/// `remote.json` and the listener's switch as they are.
pub(super) fn records(dirs: &RemoteDirs, switches: &[PathBuf]) -> Records {
    Records::read(dirs, switches)
}

pub(super) fn node_id() -> Option<String> {
    let text = std::fs::read_to_string(ragon_node_locator::node_id_file()?).ok()?;
    Some(text.trim().to_string())
}

pub(super) fn ssh_program() -> PathBuf {
    let root = Some(ragon_safegit::programs::system_root());
    tunnel::ssh_program(cfg!(windows), root.as_deref(), None)
}

/// The control plane's processes through the node's supervisor: the supervised start is its
/// `netbird-server` sidecar, switched on in the settings and asked to start; the first start is
/// this process's own child, with the setup switch, and only after the proof (the stage's order).
struct Supervised {
    state: PathBuf,
    log: PathBuf,
    first: Option<std::process::Child>,
}

impl Supervised {
    /// Until nothing answers on the control plane's port (the supervised start's stop is a request).
    fn port_free(&self) -> Result<(), String> {
        let deadline = Instant::now() + SIDECAR_WAIT;
        let address = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, CONTROL_PLANE_PORT));
        while std::net::TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_ok() {
            if Instant::now() >= deadline {
                return Err(format!("something still answers on 127.0.0.1:{CONTROL_PLANE_PORT}"));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Ok(())
    }
}

impl stage::Processes for Supervised {
    fn stop_tunnel(&mut self) -> Result<(), String> {
        // Switched off first: a setup that fails or is cut short leaves it off at the node's next
        // start too, never in front of a control plane without its owner. `control_plane_then_box`
        // and `run` switch it on again after the stage's Ok. The stop is asked for whatever the state file says: one
        // waiting to restart reads as not running and only the request holds it.
        switch::switch(&self.state, &[TUNNEL_SIDECAR], false)?;
        held(&self.state, TUNNEL_SIDECAR)
    }

    fn start_supervised(&mut self) -> Result<(), String> {
        // Restarted, not just started: the control plane reads its certificate and configuration
        // only when it starts, and the stage has just written them (a renewed certificate, a new
        // box name), as the Linux `RemoteControlPlane.start` replaces its container.
        switch::restart(&self.state, SERVER_SIDECAR, SIDECAR_WAIT)
    }

    fn start_first(&mut self, command: &control_plane::Command) -> Result<(), String> {
        let log = std::fs::File::create(&self.log).map_err(|e| format!("{}: {e}", self.log.display()))?;
        let err = log.try_clone().map_err(|e| e.to_string())?;
        let child = std::process::Command::new(&command.program)
            .args(&command.args)
            .envs(command.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(std::process::Stdio::null())
            .stdout(log)
            .stderr(err)
            .spawn()
            .map_err(|e| format!("{}: {e}", command.program.display()))?;
        self.first = Some(child);
        Ok(())
    }

    fn stop_server(&mut self) -> Result<(), String> {
        if let Some(mut child) = self.first.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        held(&self.state, SERVER_SIDECAR)?;
        self.port_free()
    }
}

impl Drop for Supervised {
    fn drop(&mut self) {
        // The first start never outlives the setup, whatever stopped it.
        if let Some(mut child) = self.first.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// The relay binary from its pinned image, over HTTPS (Docker's registry), without Docker.
struct Registry(reqwest::blocking::Client);

impl box_deploy::Registry for Registry {
    fn get(&mut self, url: &str, accept: &str, bearer: Option<&str>) -> Result<Vec<u8>, String> {
        let mut request = self.0.get(url).header(reqwest::header::ACCEPT, accept);
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        let response = request.send().map_err(|e| format!("{url}: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("{url}: {}", response.status()));
        }
        Ok(response.bytes().map_err(|e| e.to_string())?.to_vec())
    }
}

/// Stops a sidecar and holds it: Ok only once the supervisor took the request and the process
/// ended. Setup never goes on without the supervisor: a request nobody took may still be taken
/// late, and the tunnel must be held while the control plane makes its owner.
fn held(state: &Path, id: &str) -> Result<(), String> {
    match switch::stop(state, id, SIDECAR_WAIT)? {
        switch::Stopped::Done => Ok(()),
        switch::Stopped::NoSupervisor => Err(format!(
            "the node's supervisor did not take the stop request for {id} (is the node running? `ragon server status`)"
        )),
    }
}

/// Switches a sidecar on and asks for its start; Ok once the supervisor runs it.
fn start_sidecar(state: &Path, id: &str) -> Result<(), String> {
    switch::start(state, id, SIDECAR_WAIT)
}

/// Why setup cannot finish on `os` (`std::env::consts::OS`), or `None` where it can. The control
/// plane needs the `netbird-server` program, which only the Windows launcher build ships, and the
/// shared supervisor proves its confinement only there; a Linux or macOS primary stops here, before
/// anything is written. A Linux or macOS primary is set up and removed by `ragon-admin remote`.
pub(super) fn unsupported_platform(os: &str) -> Option<String> {
    match os {
        "windows" => None,
        other => Some(format!(
            "`ragon node remote setup` is not available on {other} yet: it needs the control plane's server program and a confined network, which only a Windows primary has. Nothing was changed; `ragon-admin remote setup` sets a primary up here."
        )),
    }
}

pub(super) fn run(args: &SetupArgs) -> Result<(), Failure> {
    if let Some(why) = unsupported_platform(std::env::consts::OS) {
        return Err(fail(1, why));
    }
    let dirs = RemoteDirs::here().ok_or_else(|| fail(1, "Cannot find the node's folders."))?;
    let switches = record_fault::switches(&dirs, cfg!(windows), |name| std::env::var_os(name));
    let install = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .ok_or_else(|| fail(1, "Cannot find the launcher's folder."))?;
    set_up_here(args, &dirs, &switches, &install, node_id(), &mut SystemSsh)
}

/// [`run`] on the folders and with the ssh runner given; the tests give their own.
fn set_up_here(
    args: &SetupArgs,
    dirs: &RemoteDirs,
    switches: &[PathBuf],
    install: &Path,
    id: Option<String>,
    ssh_runner: &mut dyn Ssh,
) -> Result<(), Failure> {
    // Before the box is asked anything: the record is written anew below, and the box with it. Read
    // again under the lock, which another setup or remove may just have given back.
    let judged = || {
        let found = records(dirs, switches);
        found.refusal().map_or(Ok(()), |why| Err(fail(1, why))).map(|()| found)
    };
    judged()?;
    let _lock = setup_run::one_command(dirs).map_err(|why| fail(1, why))?;
    let found = judged()?;
    let state = ragon_supervisor::node_state_folder::here().map_err(|unsure| fail(1, unsure.to_string()))?;
    let existing = found.record;
    let run = setup_run::inputs(dirs, &args.dns_name, args.ssh.as_deref(), args.ca_scope.as_deref(), id.as_deref(), existing.as_ref())
        .map_err(|(code, why)| fail(code, why))?;
    for line in setup_run::plan_lines(&run) {
        println!("{line}");
    }
    if !args.yes && !confirm("Go ahead?") {
        println!("Nothing changed.");
        return Err((1, String::new()));
    }
    if !install.join(control_plane::program_name(cfg!(windows))).is_file() {
        return Err(fail(1, format!("{} is not installed beside ragon; update the node.", control_plane::program_name(cfg!(windows)))));
    }
    let ssh = ssh_program();
    let facts = box_deploy::probe(&ssh, run.destination(), ssh_runner);
    if let Some(problem) = setup_run::box_problem(&facts, &run) {
        return Err(fail(1, problem));
    }
    if let Some(refused) = box_deploy::refusal(&ssh, run.destination(), false, ssh_runner) {
        return Err(fail(1, refused));
    }

    println!("🔐 Certificates…");
    let relay_name = setup_run::relay_name(existing.as_ref(), &run.dns_name).to_string();
    let hosts = [run.dns_name.as_str(), relay_name.as_str()];
    let unnamed = ca::spells_out_its_curve(dirs);
    if unnamed || ca::is_wide(dirs, &hosts) {
        if args.narrow_ca {
            println!("🔐 Remaking the CA for {}; every enrolled client must join again.", ca::permitted_for(&hosts).join(", "));
            ca::rotate(dirs, &hosts).map_err(|e| fail(1, e.to_string()))?;
        } else if unnamed {
            println!("⚠️  {}", ca::curve_notice(&run.dns_name));
        } else {
            println!("⚠️  {}", ca::wide_notice(&run.dns_name));
        }
    }
    ca::ensure(dirs, &hosts).map_err(|e| fail(1, e.to_string()))?;
    let control = ca::issue(dirs, "control-plane", &[&run.dns_name]).map_err(|e| fail(1, e.to_string()))?;
    let relay = ca::issue(dirs, "relay", &[&run.dns_name]).map_err(|e| fail(1, e.to_string()))?;
    let public = existing.as_ref().and_then(|r| r.get("public_certificate")).is_some_and(Value::truthy);
    setup_run::serve_certificate(dirs, public, (&control.0, &control.1)).map_err(|e| fail(1, e))?;

    println!("🧭 Control plane…");
    let today = chrono::Utc::now().format("%Y%m%d").to_string();
    let stage = Stage::new(dirs, install, cfg!(windows), &run.dns_name, &relay_name, &run.node_id, &today);
    let mut transport = LocalManagement::new(&run.dns_name, &ca::ca_certificate(dirs)).map_err(|e| fail(1, e))?;
    let mut processes = Supervised { state: state.clone(), log: dirs.server.join("first-start.log"), first: None };
    let same_box = existing.as_ref().and_then(|r| r.get("dns_name")).and_then(Value::as_str) == Some(run.dns_name.as_str());
    let token = control_plane_then_box(
        &mut processes,
        same_box,
        |processes| stage::control_plane(&stage, &mut transport, processes, confine::prove).map_err(|e| e.0),
        || {
            println!("📦 The box ({}, {})…", run.dns_name, setup_run::box_fact(&facts, "arch"));
            deploy_box(dirs, &run, &facts, &relay_name, (&relay.0, &relay.1), ssh_runner)
        },
    )
    .map_err(|why| fail(1, why))?;
    drop(processes);
    // The tunnel's sidecar reads the box's name from remote.json: it is written before the tunnel.
    let set_up = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%z").to_string();
    let unjoined = setup_run::record(existing.as_ref(), &run, &PeerOutcome::NotJoined, &set_up);
    setup_run::write_record(dirs, &unjoined).map_err(|e| fail(1, e))?;

    println!("🚇 Tunnel…");
    // Restarted: one that runs already dialled the box as it was before.
    switch::restart(&state, TUNNEL_SIDECAR, SIDECAR_WAIT).map_err(|e| fail(1, format!("The tunnel did not start: {e}")))?;

    let peer = node_peer(dirs, &run, existing.as_ref(), &mut transport, &token, &relay_name);
    let record = setup_run::record(existing.as_ref(), &run, &peer, &set_up);
    setup_run::write_record(dirs, &record).map_err(|e| fail(1, e))?;
    match peer {
        PeerOutcome::Confirmed(label) => {
            start_sidecar(&state, STATE_SIDECAR).map_err(|e| fail(1, format!("The overlay watcher did not start: {e}")))?;
            println!("✅ Remote access is up. This node is {label} in the overlay.");
            println!("   To enrol a laptop: on the node's LAN, run `ragon node remote code` here,");
            println!(
                "   then `ragon node remote join --code <the full pairing code>` on the laptop."
            );
            Ok(())
        }
        PeerOutcome::Pending(expected) => Err(fail(
            1,
            format!(
                "Management does not name this node {expected} yet; clients find the node only by that name. `ragon node remote peers` shows the peers; remove a stale one with `ragon node remote revoke`, then run ragon node remote setup {} again.",
                run.dns_name
            ),
        )),
        PeerOutcome::NotJoined => Err((
            1,
            format!(
                "⚠️  The box and the tunnel are up, but this node did not join the overlay. Run ragon node remote setup {} again.",
                run.dns_name
            ),
        )),
    }
}

/// The control plane's stage, which stops the tunnel, then the box's half. Returns the stage's token.
/// A tunnel that was on for this same box runs again as soon as the stage's Ok says that the control
/// plane has its owner, so a box that cannot be reached now does not take a working setup down.
fn control_plane_then_box(
    processes: &mut Supervised,
    same_box: bool,
    control_plane: impl FnOnce(&mut Supervised) -> Result<String, String>,
    the_box: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    let state = processes.state.clone();
    let on = || switch::card_of(&state, TUNNEL_SIDECAR).is_some_and(|card| card.enabled);
    let was_on = on();
    let token = control_plane(processes).map_err(|why| {
        if was_on && !on() { format!("{why}\n   The tunnel to the box is off until a setup gets past this.") } else { why }
    })?;
    if was_on && same_box {
        if let Err(why) = start_sidecar(&state, TUNNEL_SIDECAR) {
            eprintln!("⚠️  The tunnel is not back yet: {why}");
        }
    }
    the_box()?;
    Ok(token)
}

/// The box's half: its relay's certificate, the tunnel's key, the deploy, the host key pinned.
fn deploy_box(
    dirs: &RemoteDirs,
    run: &Inputs,
    facts: &[(String, String)],
    relay_name: &str,
    node_ca: (&Path, &Path),
    ssh_runner: &mut dyn Ssh,
) -> Result<(), String> {
    let (certificate, key) = setup_run::relay_files(dirs, &run.dns_name, relay_name, (node_ca.0.to_path_buf(), node_ca.1.to_path_buf()));
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("Cannot read {}: {e}", p.display()));
    let (certificate, key) = (read(&certificate)?, read(&key)?);
    let secret = stage::read_kept(dirs, stage::RELAY_SECRET).map_err(|e| e.0)?.ok_or("The relay's secret is missing.")?;
    let root = Some(ragon_safegit::programs::system_root());
    let keygen = tunnel_key::ssh_keygen_program(cfg!(windows), root.as_deref());
    let mut run_tool = |argv: &[String]| {
        let output = ragon_safegit::programs::given(&argv[0]).and_then(|mut command| command.args(&argv[1..]).stdin(std::process::Stdio::null()).output());
        match output {
            Ok(out) => ragon_remote_node::public_cert::RunOutput {
                code: out.status.code().unwrap_or(1),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            },
            Err(e) => ragon_remote_node::public_cert::RunOutput { code: 1, stdout: String::new(), stderr: e.to_string() },
        }
    };
    let tunnel_public_key = tunnel_key::public_key(dirs, &keygen, &mut run_tool)?;
    let arch = setup_run::box_fact(facts, "arch");
    // Docker's registry and its CDN, over HTTPS only; reqwest drops the bearer token on a redirect
    // to another host.
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| e.to_string())?;
    let binary = box_deploy::relay_binary(dirs, arch, &mut Registry(client))?;
    let files = BoxFiles {
        dns_name: &run.dns_name,
        relay_name,
        arch,
        packages: setup_run::box_fact(facts, "packages"),
        secret: &secret,
        relay_certificate: &certificate,
        relay_key: &key,
        tunnel_public_key: &tunnel_public_key,
        relay_binary: &binary,
    };
    install_box(dirs, run, facts, &files, ssh_runner)
}

/// The files on the box and its host key pinned here. The box is noted before anything changes on
/// it, so `remove` finds it when this fails half way; a box that refused leaves the note as it was.
fn install_box(dirs: &RemoteDirs, run: &Inputs, facts: &[(String, String)], files: &BoxFiles, ssh_runner: &mut dyn Ssh) -> Result<(), String> {
    let noted = setup_run::unfinished_boxes(dirs);
    setup_run::note_box(dirs, run)?;
    if let Err(why) = box_deploy::deploy(&ssh_program(), run.destination(), files, ssh_runner) {
        if let (BoxError::Refused(_), Ok(noted)) = (&why, noted) {
            setup_run::keep_unfinished(dirs, noted)?;
        }
        return Err(why.to_string());
    }
    tunnel_key::write_known_host(dirs, &run.dns_name, setup_run::box_fact(facts, "host_key")).map(|_| ())
}

/// The node's own peer (`remote_node_peer::ensure`): joined once with a one-use key, its name
/// checked against management on every run.
fn node_peer(
    dirs: &RemoteDirs,
    run: &Inputs,
    existing: Option<&Value>,
    transport: &mut LocalManagement,
    token: &str,
    relay_name: &str,
) -> PeerOutcome {
    use super::super::primary_peer::{Confirmation, ensure};
    println!("🌐 This node joins the overlay…");
    let enrolled = setup_run::enrolled_overlay_name(&run.node_id, existing);
    let pending = existing.and_then(|r| r.get("peer_check_pending")) == Some(&Value::Bool(true));
    let Ok(ca) = std::fs::read_to_string(ca::ca_certificate(dirs)) else {
        eprintln!("❌ Cannot read the overlay CA.");
        return PeerOutcome::NotJoined;
    };
    let expected = enrolled.clone().unwrap_or_else(|| run.overlay_name.clone());
    let bundle = super::super::Bundle {
        node: run.node_id.clone(),
        name: super::super::hostname(),
        ca,
        management_url: control_plane::management_url(&run.dns_name),
        relay: control_plane::relay_address(relay_name),
        overlay_domain: expected.split_once('.').map_or(OVERLAY_DOMAIN.to_string(), |(_, d)| d.to_string()),
        overlay_name: expected,
        setup_key: "pending".into(),
        ..Default::default()
    };
    let client = match crate::proxy::direct_client(Duration::from_secs(120)) {
        Ok(client) => client,
        Err(e) => {
            eprintln!("❌ {e}");
            return PeerOutcome::NotJoined;
        }
    };
    match ensure(transport, token, &dirs.state, &bundle, enrolled.is_some(), pending, &client) {
        Ok(Confirmation::Confirmed(label)) => PeerOutcome::Confirmed(label),
        Ok(Confirmation::Pending(label)) => PeerOutcome::Pending(label),
        Ok(Confirmation::Unavailable) => {
            eprintln!("❌ Management did not answer the peer inventory.");
            PeerOutcome::NotJoined
        }
        Err(e) => {
            eprintln!("❌ {e}");
            PeerOutcome::NotJoined
        }
    }
}

#[cfg(test)]
#[path = "remote_setup_tests.rs"]
mod tests;
