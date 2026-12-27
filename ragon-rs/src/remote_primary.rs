//! Native launcher commands for the primary's NetBird control plane (REMOTE_ACCESS §§2–4).

use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use ragon_remote_node::control_plane::{self, CONTROL_PLANE_PORT, OVERLAY_DOMAIN};
use ragon_remote_node::management::{self, Peer, Pick, Transport};
use ragon_remote_node::paths::RemoteDirs;
use ragon_remote_node::record_fault;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use ragon_supervisor::json::Value;

#[path = "remote_remove.rs"]
mod remove;
#[path = "remote_setup.rs"]
mod setup;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Code,
    Peers,
    Remove(remove::RemoveArgs),
    Setup(setup::SetupArgs),
    Status,
    Tunnel,
    Revoke(String),
}

impl Command {
    pub fn parse(args: &[String]) -> Option<Self> {
        match args {
            [cmd] if cmd == "code" => Some(Self::Code),
            [cmd] if cmd == "tunnel" => Some(Self::Tunnel),
            [cmd] if cmd == "peers" => Some(Self::Peers),
            [cmd] if cmd == "status" => Some(Self::Status),
            [cmd, rest @ ..] if cmd == "remove" => remove::RemoveArgs::parse(rest).map(Self::Remove),
            [cmd, rest @ ..] if cmd == "setup" => setup::SetupArgs::parse(rest).map(Self::Setup),
            [cmd, peer] if cmd == "revoke" && !peer.trim().is_empty() && !peer.starts_with('-') => {
                Some(Self::Revoke(peer.clone()))
            }
            _ => None,
        }
    }
}

#[derive(Default)]
struct Record {
    dns_name: String,
    relay_name: Option<String>,
    overlay_name: String,
    overlay_domain: String,
    node_peer: bool,
    /// The user's SSH destination for the box when it is not the DNS name.
    ssh: Option<String>,
    box_only: bool,
    /// Set by `remote certificate issue`: the control plane serves the public certificate.
    public_certificate: bool,
}

impl Record {
    fn from_record(value: &Value) -> Result<Self, &'static str> {
        let text = |key| value.get(key).and_then(Value::as_str).map(str::to_owned);
        let box_only = match value.get("box_only") {
            Some(Value::Bool(flag)) => *flag,
            None => false,
            Some(_) => return Err("box_only is malformed"),
        };
        let public_certificate = value.get("public_certificate").is_some_and(|given| {
            !matches!(given, Value::Null | Value::Bool(false)) && given.as_str() != Some("")
        });
        Ok(Self {
            dns_name: text("dns_name").ok_or("dns_name is malformed or missing")?,
            relay_name: text("relay_name"),
            overlay_name: text("overlay_name").unwrap_or_default(),
            overlay_domain: text("overlay_domain").unwrap_or_default(),
            node_peer: matches!(value.get("node_peer"), Some(Value::Bool(true))),
            ssh: text("ssh"),
            box_only,
            public_certificate,
        })
    }

    fn ssh_to(&self) -> Option<&str> {
        self.ssh.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
}

/// HTTPS uses the box's DNS name for SNI and certificate validation. Its only possible socket
/// destination is the local native management listener, even if a proxy is configured.
struct LocalManagement {
    client: Client,
    origin: reqwest::Url,
}

impl LocalManagement {
    fn new(name: &str, ca_file: &Path) -> Result<Self, String> {
        let host = super::management_host(&format!("https://{name}"))
            .filter(|host| host.eq_ignore_ascii_case(name))
            .ok_or("Invalid management DNS name in remote.json.")?;
        let origin = reqwest::Url::parse(&format!("https://{host}:{CONTROL_PLANE_PORT}/"))
            .map_err(|_| "Invalid management origin.")?;
        let mut builder = Client::builder()
            .use_rustls_tls()
            .tls_built_in_root_certs(false)
            .tls_built_in_native_certs(true)
            .no_proxy()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .resolve(&host, SocketAddr::from((Ipv4Addr::LOCALHOST, CONTROL_PLANE_PORT)));
        match std::fs::read(ca_file) {
            Ok(pem) => {
                let ca = reqwest::Certificate::from_pem(&pem).map_err(|_| "Invalid remote CA.")?;
                builder = builder.add_root_certificate(ca);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return Err("Cannot read the remote CA.".into()),
        }
        let client = builder
            .build()
            .map_err(|_| "Cannot create the management HTTPS client.")?;
        Ok(Self { client, origin })
    }
}

impl Transport for LocalManagement {
    fn request(&mut self, method: &str, path: &str, body: Option<&str>, token: Option<&str>) -> (u16, String) {
        let mut url = self.origin.clone();
        if !path.starts_with("/api/")
            || path.split('/').any(|s| s == "." || s == "..")
            || path.contains(['%', '?', '#', '\\'])
        {
            return (0, String::new());
        }
        url.set_path(path);
        let Ok(method) = reqwest::Method::from_bytes(method.as_bytes()) else {
            return (0, String::new());
        };
        let mut request = self.client.request(method, url).header(ACCEPT, "application/json");
        if let Some(token) = token {
            let Ok(mut auth) = reqwest::header::HeaderValue::from_str(&format!("Token {token}")) else {
                return (0, String::new());
            };
            auth.set_sensitive(true);
            request = request.header(AUTHORIZATION, auth);
        }
        if let Some(body) = body {
            request = request.header(CONTENT_TYPE, "application/json").body(body.to_owned());
        }
        let Ok(response) = request.send() else {
            return (0, String::new());
        };
        let status = response.status().as_u16();
        const LIMIT: u64 = 4 * 1024 * 1024;
        let mut answer = String::new();
        if response.take(LIMIT + 1).read_to_string(&mut answer).is_err() || answer.len() as u64 > LIMIT {
            return (0, String::new());
        }
        (status, answer)
    }
}

pub async fn run(command: Command) -> i32 {
    // The crate's management API is synchronous; create, use and drop its HTTP client outside Tokio.
    match tokio::task::spawn_blocking(move || execute(command)).await {
        Ok(Ok(())) => 0,
        Ok(Err((code, message))) => {
            if !message.is_empty() {
                eprintln!("{message}");
            }
            code
        }
        Err(_) => {
            eprintln!("Remote management stopped unexpectedly.");
            1
        }
    }
}

type Failure = (i32, String);

fn absent() -> Failure {
    (3, "Remote access is not set up.".to_owned())
}

/// `remote.json` of this machine; exit 3 when there is none, 1 when it cannot be used.
fn record_here(dirs: &RemoteDirs) -> Result<Record, Failure> {
    let unusable = |why: String| (1, format!("{why}. It has to be repaired or restored first."));
    let value = record_fault::remote_record(dirs).map_err(unusable)?.ok_or_else(absent)?;
    Record::from_record(&value).map_err(|error| unusable(format!("{} cannot be used: {error}", dirs.record().display())))
}

/// The management token; None when there is none, exit 1 when it cannot be used.
fn token_here(dirs: &RemoteDirs) -> Result<Option<String>, Failure> {
    record_fault::secret(&dirs.state.join("admin-token")).map_err(|why| (1, format!("{why}. It has to be restored first.")))
}

fn execute(command: Command) -> Result<(), Failure> {
    if let Command::Setup(args) = &command {
        // Setup is what makes remote.json: it needs none.
        return setup::run(args);
    }
    if let Command::Remove(args) = &command {
        // Remove works from what is there, with or without remote.json.
        return remove::run(args);
    }
    act(&RemoteDirs::here().ok_or_else(absent)?, command)
}

/// The commands that need a machine whose remote access is set up.
fn act(dirs: &RemoteDirs, command: Command) -> Result<(), Failure> {
    let record = record_here(dirs)?;
    if command == Command::Tunnel {
        return tunnel(dirs, &record.dns_name).map_err(|s| (1, s));
    }
    if command == Command::Status {
        return status(dirs, &record);
    }
    let token = token_here(dirs)?.ok_or_else(absent)?;
    let token = token.as_str();
    let mut transport = LocalManagement::new(&record.dns_name, &dirs.state.join("ca/ca.crt")).map_err(|s| (1, s))?;
    let node_id = ragon_node_locator::node_id_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default();
    if command == Command::Code {
        let node_id = node_id.trim();
        if !super::is_node_id(node_id) {
            return Err(absent());
        }
        return code(&mut transport, &record, dirs, node_id, token).map_err(|s| (1, s));
    }
    peer_command(&mut transport, command, &record, token, node_id.trim()).map_err(|s| (1, s))
}

fn safe_text(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

fn print_peers(mut peers: Vec<&Peer>) {
    peers.sort_by(|a, b| a.name.cmp(&b.name));
    for peer in peers {
        let seen = if peer.connected {
            "connected".into()
        } else {
            format!("last seen {}", safe_text(&peer.last_seen))
        };
        println!(
            "  {:<28} {:<52} {seen:<34} {}",
            safe_text(&peer.name),
            safe_text(&peer.dns_label),
            safe_text(&peer.os)
        );
    }
}

/// A line for each peer other than the node's own that claims the node's overlay name.
fn squatter_lines(peers: &[Peer], record: &Record, node_id: &str) -> Vec<String> {
    let domain = if record.overlay_domain.is_empty() {
        OVERLAY_DOMAIN
    } else {
        record.overlay_domain.trim_matches('.')
    };
    let own = record.overlay_name.trim_end_matches('.');
    let mut saw_own = false;
    let mut lines = Vec::new();
    for peer in peers {
        let label = peer.dns_label.trim_end_matches('.');
        let claims = std::iter::once(ragon_node_locator::OVERLAY_PREFIX)
            .chain(ragon_node_locator::LEGACY_OVERLAY_PREFIXES)
            .any(|prefix| label.eq_ignore_ascii_case(&format!("{prefix}{node_id}.{domain}")));
        if node_id.is_empty() || !claims {
            continue;
        }
        if record.node_peer && !saw_own && label.eq_ignore_ascii_case(own) {
            saw_own = true;
            continue;
        }
        lines.push(format!(
            "{} claims this node's name; revoke it: ragon node remote revoke {}",
            safe_text(&peer.name),
            safe_text(label)
        ));
    }
    lines
}

/// The days left of the node CA's certificate that `status` names: the relay's alone once the
/// control plane serves a public one.
fn node_ca_days(dirs: &RemoteDirs, public: bool, now: std::time::SystemTime) -> Option<i64> {
    let label = if public { "relay" } else { "control-plane" };
    ragon_remote_node::public_cert::describe(&ragon_remote_node::ca::leaf_files(dirs, label).0, now).map(|d| d.days)
}

/// `remote status`: the box, port 443, the certificates, the sidecars and the peers (the Linux
/// `RemoteAccess.status`). Exit 0 when everything answers, 1 when something does not.
fn status(dirs: &RemoteDirs, record: &Record) -> Result<(), Failure> {
    use ragon_remote_node::box_deploy::{self, SystemSsh};
    use ragon_remote_node::status::{self, Expect, Facts, PublicFacts, RelayFacts, handshake};
    use ragon_remote_node::{ca, public_cert, tunnel};
    // Judged before anything is asked: without it the peers would be missing from the answer.
    let token = token_here(dirs)?;
    let dns = record.dns_name.as_str();
    if !super::management_host(&format!("https://{dns}")).is_some_and(|host| host.eq_ignore_ascii_case(dns)) {
        return Err((1, "Invalid DNS name in remote.json.".into()));
    }
    let root = Some(ragon_safegit::programs::system_root());
    let ssh = tunnel::ssh_program(cfg!(windows), root.as_deref(), None);
    let units = box_deploy::unit_states(&ssh, record.ssh_to().unwrap_or(dns), &mut SystemSsh)
        .map(|all| all.into_iter().map(|(unit, state)| (unit.to_string(), state)).collect());
    let public = record.public_certificate;
    let served = public_cert::fingerprint_file(&public_cert::served_files(dirs).0).unwrap_or_default();
    let node_ca = std::fs::read(ca::ca_certificate(dirs)).unwrap_or_default();
    let t = status::HANDSHAKE_TIMEOUT;
    let port = control_plane::BOX_PUBLIC_PORT;
    let own = if public {
        handshake(dns, port, dns, Expect::Leaf(&served), t)
    } else {
        handshake(dns, port, dns, Expect::Ca(&node_ca), t)
    };
    let other = handshake(dns, port, status::OTHER_NAME, Expect::Nothing, t);
    let now = std::time::SystemTime::now();
    let days = |path: &Path| public_cert::describe(path, now).map(|d| (d.issuer, d.days));
    let public = public.then(|| PublicFacts {
        described: days(&public_cert::served_files(dirs).0),
        renewal: renewal_state(),
    });
    let relay = record.relay_name.as_deref().map(str::trim).filter(|name| !name.is_empty() && *name != dns).map(|name| {
        let certificate = public_cert::files(dirs, name, false).0;
        let wanted = public_cert::fingerprint_file(&certificate).unwrap_or_default();
        RelayFacts {
            name: name.to_string(),
            described: days(&certificate),
            presented: handshake(name, control_plane::RELAY_PORT, name, Expect::Leaf(&wanted), t),
        }
    });
    let state = ragon_supervisor::node_state_folder::here();
    let sidecars = state.as_ref().ok().and_then(|state| std::fs::read_to_string(state.join(status::STATE_FILE)).ok());
    let sidecar = |id| match &state {
        Ok(_) => status::sidecar_word(sidecars.as_deref(), id),
        Err(unsure) => format!("not known: {unsure}"),
    };
    let node_id = ragon_node_locator::node_id_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default();
    let peers = match (token, record.box_only) {
        (None, _) | (_, true) => None,
        (Some(token), false) => LocalManagement::new(dns, &ca::ca_certificate(dirs))
            .ok()
            .and_then(|mut transport| management::peers(&mut transport, &token)),
    };
    let facts = Facts {
        dns_name: dns.to_string(),
        ssh: record.ssh_to().map(str::to_string),
        units,
        own,
        other,
        ca_days: node_ca_days(dirs, record.public_certificate, now),
        public,
        relay,
        box_only: record.box_only,
        ca_wide: ca::is_wide(dirs, &[dns, record.relay_name.as_deref().map(str::trim).filter(|name| !name.is_empty()).unwrap_or(dns)]),
        overlay_name: record.overlay_name.clone(),
        overlay_domain: if record.overlay_domain.is_empty() { OVERLAY_DOMAIN.into() } else { record.overlay_domain.clone() },
        tunnel: sidecar(status::TUNNEL_SIDECAR),
        control: sidecar(ragon_remote_node::paths::SERVER_SIDECAR),
        peers: peers.as_ref().map(|all| (all.len(), all.iter().filter(|p| p.connected).count())),
        squatters: peers.as_deref().map(|all| squatter_lines(all, record, node_id.trim())).unwrap_or_default(),
    };
    let (lines, healthy) = status::lines(&facts);
    lines.iter().for_each(|line| println!("{}", safe_text(line)));
    if healthy { Ok(()) } else { Err((1, String::new())) }
}

/// The public certificate's daily renewal: the Windows scheduled task, or the systemd user timer.
fn renewal_state() -> String {
    let run = |program: &Path, args: &[String]| {
        ragon_safegit::programs::given(program)
            .ok()?
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
    };
    if cfg!(windows) {
        use ragon_remote_node::public_cert_task::{query_args, schtasks, task_state};
        let root = Some(ragon_safegit::programs::system_root());
        match run(&schtasks(root.as_deref()), &query_args()) {
            Some(out) => task_state(out.status.code().unwrap_or(1), &String::from_utf8_lossy(&out.stdout)),
            None => "absent".into(),
        }
    } else {
        let args = ["--user", "is-active", "ragon-remote-certificate.timer"].map(String::from);
        run(Path::new("systemctl"), &args)
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .filter(|state| !state.is_empty() && state.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
            .unwrap_or_else(|| "unknown".into())
    }
}

fn peer_command(
    transport: &mut impl Transport,
    command: Command,
    record: &Record,
    token: &str,
    node_id: &str,
) -> Result<(), String> {
    let peers =
        management::peers(transport, token).ok_or("The local remote-access management service did not answer.")?;
    match command {
        Command::Peers => {
            print_peers(peers.iter().collect());
            squatter_lines(&peers, record, node_id).iter().for_each(|line| println!("{line}"));
        }
        Command::Code | Command::Remove(_) | Command::Setup(_) | Command::Status | Command::Tunnel => unreachable!(),
        Command::Revoke(wanted) => {
            if record.overlay_name.is_empty() {
                return Err("The node's overlay name is missing from remote.json.".into());
            }
            let peer = match management::pick_peer(&peers, &wanted, &record.overlay_name) {
                Pick::One(peer)
                    if !peer
                        .dns_label
                        .trim_end_matches('.')
                        .to_ascii_lowercase()
                        .starts_with(&record.overlay_name.trim_end_matches('.').to_ascii_lowercase()) =>
                {
                    peer
                }
                Pick::One(_) | Pick::ThisNode => {
                    return Err("This is the primary node. Its peer cannot be revoked here.".into());
                }
                Pick::None => {
                    print_peers(peers.iter().collect());
                    return Err("No peer matches.".into());
                }
                Pick::Several(matches) => {
                    print_peers(matches);
                    return Err("Several peers match.".into());
                }
            };
            // Only a NetBird peer ID can occupy this last management path component.
            if peer.id.is_empty()
                || !peer
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                || !management::delete_peer(transport, token, &peer.id)
            {
                return Err("Management refused to delete the peer.".into());
            }
            println!(
                "{} is revoked. It can rejoin on the LAN with a new code.",
                safe_text(&peer.name)
            );
        }
    }
    Ok(())
}

fn tunnel(dirs: &RemoteDirs, name: &str) -> Result<(), String> {
    use ragon_remote_node::tunnel::{ssh_program, tunnel_start};
    if !super::management_host(&format!("https://{name}")).is_some_and(|host| host.eq_ignore_ascii_case(name)) {
        return Err("Invalid tunnel DNS name.".into());
    }
    // Only the explicit open value from the supervisor authorizes an outbound dial.
    let open = std::env::var("RAGON_AIRGAPPED").is_ok_and(|s| s.trim() == "0");
    let start = tunnel_start(Some(if open { "0" } else { "1" }), dirs, name, cfg!(windows));
    let root = Some(ragon_safegit::programs::system_root());
    let ssh = ssh_program(cfg!(windows), root.as_deref(), None);
    keep_tunnel(&start, &ssh, &mut |time| {
        std::thread::sleep(time);
        true
    });
    Ok(())
}

/// [`tunnel`] with the ssh client and the pauses given; `pause` returns false once it is to stop.
/// An ssh that exits is dialled again in this process, so an outage of the box or the network never
/// counts against the supervisor's restart budget.
fn keep_tunnel(start: &ragon_remote_node::tunnel::TunnelStart, ssh: &Path, pause: &mut dyn FnMut(Duration) -> bool) {
    let mut launch = |ssh: &Path, args: &[String]| {
        let status = std::process::Command::new(ssh).args(args).stdin(std::process::Stdio::null()).status().ok()?;
        Some(status.code().unwrap_or(-1))
    };
    ragon_remote_node::tunnel_run::run(start, ssh, &mut launch, pause, &mut |line| println!("{line}"));
}

fn code_announcement(code: &str, pin: &str) -> [String; 3] {
    let full_code = super::enrol_server::format_pairing_code(code, pin);
    [
        format!("Code: {full_code} (valid for ten minutes, for one client on this LAN)."),
        format!("On the client: ragon node remote join --code {full_code}"),
        "If the client answers with its usage text, update Ragon there first.".into(),
    ]
}

#[cfg(any(windows, test))]
pub(super) fn enrolment_profiles_allowed(profiles: &[String]) -> bool {
    !profiles.is_empty()
        && profiles
            .iter()
            .all(|p| p.eq_ignore_ascii_case("Private") || p.eq_ignore_ascii_case("DomainAuthenticated"))
}

fn profiles_allow_enrolment() -> bool {
    #[cfg(windows)]
    {
        crate::node_advertise_windows::network_categories().is_ok_and(|profiles| enrolment_profiles_allowed(&profiles))
    }
    #[cfg(not(windows))]
    true
}

fn optional_pem(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(pem) => super::one_certificate(pem.as_bytes()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(_) => Err("Could not read the node's public certificate.".into()),
    }
}

fn code(
    transport: &mut impl Transport,
    record: &Record,
    dirs: &RemoteDirs,
    node_id: &str,
    token: &str,
) -> Result<(), String> {
    use super::enrol_server;
    use serde_json::json;
    let domain = if record.overlay_domain.is_empty() {
        OVERLAY_DOMAIN
    } else {
        &record.overlay_domain
    };
    let relay = record
        .relay_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&record.dns_name);
    let management_url = control_plane::management_url(&record.dns_name);
    let ca = std::fs::read_to_string(dirs.state.join("ca/ca.crt")).map_err(|_| "Cannot read the overlay CA.")?;
    // On Windows the service's certificates are in node storage. Never substitute a
    // certificate from the interactive administrator's home into an enrolment bundle.
    let tls_dir = if cfg!(windows) {
        dirs.state
            .parent()
            .ok_or("Missing Windows node data folder.")?
            .join("tls")
    } else {
        ragon_node_locator::home_dir()
            .ok_or("Cannot find the node home.")?
            .join(ragon_web_server::tls::TLS_DIR)
    };
    let mut bundle = json!({
        "version":1, "node":node_id, "name":super::hostname(), "ca":ca,
        "gate_ca":optional_pem(&tls_dir.join("ca.pem"))?, "web_ca":optional_pem(&tls_dir.join("web-ca.pem"))?,
        "management_url":management_url, "relay":control_plane::relay_address(relay),
        "overlay_name":record.overlay_name, "overlay_domain":domain, "netbird_version":super::NETBIRD_VERSION,
        "setup_key":"pending"
    });
    // Use the existing client's certificate, name and node identity checks before issuing a code.
    super::parse_bundle(&bundle.to_string(), node_id, false)?;
    if !profiles_allow_enrolment() {
        return Err("Enrolment needs a Private or Domain network.".into());
    }
    let runtime = tokio::runtime::Handle::current();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind((
            Ipv4Addr::UNSPECIFIED,
            super::ENROL_PORT,
        )))
        .map_err(|err| format!("Could not listen on enrolment port {}: {err}", super::ENROL_PORT))?;
    let code = enrol_server::new_code();
    let (tls, pin) = enrol_server::new_tls()?;
    let deadline = tokio::time::Instant::now() + enrol_server::CODE_LIFETIME;
    for line in code_announcement(&code, &pin) {
        println!("{line}");
    }
    std::io::Write::flush(&mut std::io::stdout()).map_err(|error| error.to_string())?;
    enrol_server::serve(
        &runtime,
        listener,
        &code,
        tls,
        deadline,
        profiles_allow_enrolment,
        |client| {
            let key = management::setup_key(
                transport,
                token,
                &format!("client {client}"),
                management::SETUP_KEY_MINUTES,
                false,
            )
            .ok()?;
            bundle["setup_key"] = key.into();
            Some(bundle.clone())
        },
    )?;
    println!("The client has its bundle and is joining the overlay.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn management_origin_matches_native_server_configuration() {
        let home = tempfile::tempdir().unwrap();
        let server = control_plane::ServerConfig::new("box.example.org", "relay.example.org", "", "");
        let client = LocalManagement::new(server.dns_name, &home.path().join("ca.crt")).unwrap();
        assert_eq!(client.origin.scheme(), "https");
        assert_eq!(client.origin.host_str(), Some(server.dns_name));
        assert_eq!(client.origin.port(), Some(server.listen_port));
    }

    #[test]
    fn enrolment_hint_routes_to_the_primary_code_command() {
        let hint = super::super::USAGE
            .lines()
            .find(|line| line.contains("Windows node on this LAN"))
            .unwrap();
        let command = hint.split_once("ragon node remote ").unwrap().1;
        let args = command.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(
            super::super::Request::from_args(&args),
            super::super::Request::Primary(Command::Code)
        );
    }

    #[test]
    fn status_routes_to_the_primary_and_reads_the_record_it_needs() {
        let args = ["status".to_owned()];
        assert_eq!(super::super::Request::from_args(&args), super::super::Request::Primary(Command::Status));
        let extra = ["status".to_owned(), "--all".to_owned()];
        assert_eq!(super::super::Request::from_args(&extra), super::super::Request::Usage);
        let (_home, dirs) = machine();
        let read = |text: &str| {
            std::fs::write(dirs.record(), text).unwrap();
            record_here(&dirs).unwrap()
        };
        let record = read(r#"{
            "dns_name": "box.example.org", "ssh": " box-alias ", "box_only": true,
            "public_certificate": {"issued": "2026-12-01", "future": 1e400}
        }"#);
        assert_eq!(record.ssh_to(), Some("box-alias"));
        assert!(record.box_only && record.public_certificate);
        for n in include_str!("../remote-node/tests/fixtures/extension-numbers.txt").lines() {
            let text = format!(r#"{{"dns_name":"box.example.org","future":{n}}}"#);
            assert_eq!(read(&text).dns_name, "box.example.org");
        }
        for off in ["null", "false", r#""""#] {
            let text = format!(r#"{{"dns_name":"box.example.org","ssh":"","public_certificate":{off}}}"#);
            let record = read(&text);
            assert!(!record.public_certificate);
            assert_eq!(record.ssh_to(), None);
        }
    }

    #[test]
    fn status_warns_of_every_squatter_but_not_of_the_nodes_own_peer() {
        let node = "0123456789abcdef0123456789abcdef";
        let own = format!("{}{node}.{OVERLAY_DOMAIN}", ragon_node_locator::OVERLAY_PREFIX);
        let peer = |name: &str, label: &str| Peer {
            id: String::new(),
            name: name.into(),
            dns_label: label.into(),
            connected: false,
            last_seen: String::new(),
            os: String::new(),
        };
        let peers = [peer("node", &own), peer("laptop", &own), peer("phone", "phone.netbird.selfhosted")];
        let record = Record { dns_name: "box.example.org".into(), overlay_name: own.clone(), node_peer: true, ..Default::default() };
        assert_eq!(
            squatter_lines(&peers, &record, node),
            [format!("laptop claims this node's name; revoke it: ragon node remote revoke {own}")]
        );
        assert!(squatter_lines(&peers, &record, "").is_empty());
    }

    #[derive(Default)]
    struct Inventory {
        deleted: Vec<String>,
        unavailable: bool,
    }

    impl Transport for Inventory {
        fn request(&mut self, method: &str, path: &str, _: Option<&str>, _: Option<&str>) -> (u16, String) {
            match (method, path) {
                ("GET", "/api/peers") if self.unavailable => (503, String::new()),
                ("GET", "/api/peers") => (
                    200,
                    json!([
                        {"id":"nodeid","name":"primary","dns_label":"primary.netbird.selfhosted"},
                        {"id":"otherid","name":"primary-extra","dns_label":"PRIMARY.NETBIRD.SELFHOSTED.extra"},
                        {"id":"mobileid","name":"mobile","dns_label":"mobile.netbird.selfhosted"},
                        {"id":"spareid","name":"mobile-spare","dns_label":"spare.netbird.selfhosted"}
                    ])
                    .to_string(),
                ),
                ("DELETE", path) => {
                    self.deleted.push(path.into());
                    (200, String::new())
                }
                _ => panic!("unexpected request"),
            }
        }
    }

    #[test]
    fn launcher_revoke_protects_the_primary_and_deletes_only_the_selected_peer() {
        let record = Record {
            dns_name: "box.example.org".into(),
            relay_name: None,
            overlay_name: "primary.netbird.selfhosted".into(),
            overlay_domain: OVERLAY_DOMAIN.into(),
            node_peer: true,
            ..Default::default()
        };
        let mut inventory = Inventory::default();
        for (wanted, valid) in [
            ("primary", false),
            ("primary-extra", false),
            ("absent", false),
            ("mob", false),
            ("mobile", true),
            ("spa", true),
        ] {
            let args = ["revoke".to_owned(), wanted.to_owned()];
            let super::super::Request::Primary(cmd) = super::super::Request::from_args(&args) else {
                panic!("command not routed")
            };
            let result = peer_command(&mut inventory, cmd, &record, "fixture", "fixture");
            if wanted.starts_with("primary") {
                assert_eq!(
                    result.unwrap_err(),
                    "This is the primary node. Its peer cannot be revoked here."
                );
            } else {
                assert_eq!(result.is_ok(), valid);
            }
        }
        assert_eq!(inventory.deleted, ["/api/peers/mobileid", "/api/peers/spareid"]);
        inventory.unavailable = true;
        assert_eq!(
            peer_command(&mut inventory, Command::Peers, &record, "fixture", "fixture").unwrap_err(),
            "The local remote-access management service did not answer."
        );
    }

    #[test]
    fn code_prints_the_grouped_pairing_code() {
        let lines = code_announcement("12345678", "aeru-kz4j-vpg6-77w4-xkmh-mvbs-ca");
        assert_eq!(
            lines[0],
            "Code: 1234-5678.aeru-kz4j-vpg6-77w4-xkmh-mvbs-ca (valid for ten minutes, for one client on this LAN)."
        );
        assert_eq!(
            lines[1],
            "On the client: ragon node remote join --code 1234-5678.aeru-kz4j-vpg6-77w4-xkmh-mvbs-ca"
        );
    }

    #[test]
    fn peer_text_has_its_control_characters_escaped_and_keeps_the_rest() {
        assert_eq!(safe_text("lap\ntop\x1b[31m\t"), "lap\\ntop\\u{1b}[31m\\t");
        assert_eq!(safe_text("naïve ノード"), "naïve ノード");
        assert_eq!(safe_text(""), "");
    }

    #[test]
    fn an_optional_certificate_is_empty_when_absent_and_an_error_when_unreadable_or_not_one() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(optional_pem(&dir.path().join("missing.pem")), Ok(String::new()));
        // A folder where the file should be is a read failure, not an absence.
        assert_eq!(optional_pem(dir.path()), Err("Could not read the node's public certificate.".into()));
        let junk = dir.path().join("junk.pem");
        std::fs::write(&junk, "not a certificate").unwrap();
        assert!(optional_pem(&junk).unwrap_err().contains("exactly one PEM certificate"));
        let two = dir.path().join("two.pem");
        std::fs::write(&two, "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n".repeat(2)).unwrap();
        assert!(optional_pem(&two).is_err());
    }

    #[test]
    fn a_squatter_is_found_under_the_legacy_prefix_in_any_case_and_with_a_trailing_dot() {
        let node = "0123456789abcdef0123456789abcdef";
        let peer = |name: &str, label: &str| Peer {
            id: String::new(),
            name: name.into(),
            dns_label: label.into(),
            connected: false,
            last_seen: String::new(),
            os: String::new(),
        };
        let own = format!("{}{node}.{OVERLAY_DOMAIN}", ragon_node_locator::OVERLAY_PREFIX);
        let legacy = format!("{}{node}.{OVERLAY_DOMAIN}", ragon_node_locator::LEGACY_OVERLAY_PREFIXES[0]);
        let peers = [
            peer("old", &legacy),
            peer("shout", &own.to_uppercase()),
            peer("dotted", &format!("{own}.")),
            peer("other-node", &format!("{}ffffffffffffffffffffffffffffffff.{OVERLAY_DOMAIN}", ragon_node_locator::OVERLAY_PREFIX)),
            peer("ctl\n", &format!("{legacy}.")),
        ];
        // No overlay domain on the record: the default domain is the one compared.
        let record = |node_peer: bool, domain: &str| Record {
            overlay_name: own.clone(),
            overlay_domain: domain.into(),
            node_peer,
            ..Default::default()
        };
        let lines = squatter_lines(&peers, &record(false, ""), node);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[0].starts_with("old claims"), "{lines:?}");
        assert!(lines[1].starts_with("shout claims"), "{lines:?}");
        assert!(lines[2].starts_with("dotted claims"), "{lines:?}");
        // The name and the label are escaped, so a peer cannot forge a line.
        assert!(lines[3].starts_with("ctl\\n claims"), "{lines:?}");
        // The node's own peer is exempt only once, and only when the node runs as a peer.
        let twice = [peer("a", &own), peer("b", &own)];
        assert_eq!(squatter_lines(&twice, &record(true, ""), node).len(), 1);
        assert_eq!(squatter_lines(&twice, &record(false, ""), node).len(), 2);
        // A custom overlay domain replaces the default one.
        assert!(squatter_lines(&peers, &record(false, ".corp.example."), node).is_empty());
    }

    /// Tracker #4320: the status asked the folder `node` for the tunnel and the control plane of a service
    /// that has another state folder, and called both not installed.
    #[test]
    fn the_status_reads_the_sidecars_in_the_state_folder_that_the_supervisor_names() {
        use ragon_remote_node::status;
        const CHILD: &str = "RAGON_TEST_NAMED_STATE_REMOTE";
        if std::env::var_os(CHILD).is_some() {
            let _ = execute(Command::Status); // Not healthy: the box's name never resolves.
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let (dirs, state) = (RemoteDirs::unix(root.path()), root.path().join("two"));
        std::fs::create_dir_all(dirs.record().parent().unwrap()).unwrap();
        std::fs::write(dirs.record(), r#"{"dns_name": "box.invalid"}"#).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let card = |id: &str| format!(r#"{{"id": "{id}", "enabled": true, "running": true, "state": "running", "line": ""}}"#);
        let cards = format!("[{}, {}]", card(status::TUNNEL_SIDECAR), card(ragon_remote_node::paths::SERVER_SIDECAR));
        std::fs::write(state.join(status::STATE_FILE), cards).unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "remote_join::primary::tests::the_status_reads_the_sidecars_in_the_state_folder_that_the_supervisor_names", "--nocapture"])
            .env(CHILD, "1")
            .env("HOME", root.path())
            .env("XDG_STATE_HOME", root.path().join("state"))
            .env("RAGON_NODE_STATE_DIR", &state)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&child.stdout);
        for line in ["Tunnel:     running", "Control:    running"] {
            assert!(said.contains(line), "{said}{}", String::from_utf8_lossy(&child.stderr));
        }
    }

    /// A machine of this test's own; the box's name never resolves.
    fn machine() -> (tempfile::TempDir, RemoteDirs) {
        let home = tempfile::tempdir().unwrap();
        let dirs = RemoteDirs::unix(home.path());
        std::fs::create_dir_all(&dirs.state).unwrap();
        (home, dirs)
    }

    #[test]
    fn status_gives_the_days_of_the_relay_certificate_it_names() {
        let (_home, dirs) = machine();
        let now = std::time::SystemTime::now();
        let day = std::time::Duration::from_secs(86_400);
        ragon_remote_node::ca::ensure(&dirs, &["box.example.org"]).unwrap();
        ragon_remote_node::ca::issue_at(&dirs, "relay", &["box.example.org"], now - day * 800).unwrap();
        ragon_remote_node::ca::issue(&dirs, "control-plane", &["box.example.org"]).unwrap();
        let days = node_ca_days(&dirs, true, now).unwrap();
        assert!(days < 30, "the line names the relay's certificate, which has about 25 days, not {days}");
    }

    fn commands() -> [Command; 5] {
        [Command::Code, Command::Peers, Command::Status, Command::Tunnel, Command::Revoke("laptop".into())]
    }

    #[test]
    fn a_record_that_cannot_be_used_fails_every_command_with_its_file() {
        let (_home, dirs) = machine();
        for command in commands() {
            assert_eq!(act(&dirs, command), Err((3, "Remote access is not set up.".to_owned())));
        }
        for (case, bytes) in [
            ("cut off", br#"{"dns_name": "remote.exa"#.to_vec()),
            ("empty", Vec::new()),
            ("not text", vec![0xff, 0xfe, 0xfd]),
            ("a list", b"[]".to_vec()),
            ("NaN", br#"{"dns_name": "box.invalid", "node_peer": true, "x": NaN}"#.to_vec()),
            ("Infinity", br#"{"dns_name": "box.invalid", "node_peer": true, "x": -Infinity}"#.to_vec()),
            ("no box", b"{}".to_vec()),
            ("wrong type", br#"{"dns_name": ["box.invalid"]}"#.to_vec()),
            ("no DNS name", br#"{"dns_name": "-oProxyCommand=x"}"#.to_vec()),
        ] {
            std::fs::write(dirs.record(), &bytes).unwrap();
            for command in commands() {
                let (code, why) = act(&dirs, command.clone()).unwrap_err();
                assert_eq!(code, 1, "{case}, {command:?}: {why}");
                assert!(why.contains(&dirs.record().display().to_string()), "{case}, {command:?}: {why}");
            }
            assert_eq!(std::fs::read(dirs.record()).unwrap(), bytes, "{case}: left as it was");
        }
    }

    #[test]
    fn a_management_token_that_cannot_be_used_is_not_a_missing_one() {
        let (_home, dirs) = machine();
        std::fs::write(dirs.record(), r#"{"dns_name": "box.invalid"}"#).unwrap();
        assert_eq!(act(&dirs, Command::Peers).unwrap_err().0, 3, "no token: not set up");
        let path = dirs.state.join("admin-token");
        for bytes in [b"\n".to_vec(), vec![0xff, 0xfe]] {
            std::fs::write(&path, &bytes).unwrap();
            for command in [Command::Code, Command::Peers, Command::Status, Command::Revoke("laptop".into())] {
                let (code, why) = act(&dirs, command.clone()).unwrap_err();
                assert!(code == 1 && why.contains(&path.display().to_string()), "{command:?}: {code} {why}");
            }
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }

    /// Tracker #6171: the supervisor holds a sidecar for good after five exits in ten minutes.
    #[cfg(unix)]
    #[test]
    fn the_tunnel_command_dials_again_after_each_ssh_exit_until_stopped() {
        use ragon_remote_node::tunnel::TunnelStart;
        let home = tempfile::tempdir().unwrap();
        let dials = home.path().join("dials");
        let start = TunnelStart::Dial(vec!["-c".into(), "echo dial >> \"$0\"; exit 255".into(), dials.display().to_string()]);
        let mut pauses = Vec::new();
        keep_tunnel(&start, Path::new("/bin/sh"), &mut |time| {
            pauses.push(time);
            pauses.len() < 7
        });
        assert_eq!(std::fs::read_to_string(&dials).unwrap().lines().count(), 7);
        assert_eq!(pauses, [Duration::from_secs(10); 7]);
    }
}
