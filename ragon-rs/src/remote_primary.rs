//! Native launcher commands for the primary's NetBird control plane (REMOTE_ACCESS §§2–4).

use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use ragon_remote_node::control_plane::{self, CONTROL_PLANE_PORT, OVERLAY_DOMAIN};
use ragon_remote_node::management::{self, Peer, Pick, Transport};
use ragon_remote_node::paths::RemoteDirs;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Code,
    Peers,
    Tunnel,
    Revoke(String),
}

impl Command {
    pub fn parse(args: &[String]) -> Option<Self> {
        match args {
            [cmd] if cmd == "code" => Some(Self::Code),
            [cmd] if cmd == "tunnel" => Some(Self::Tunnel),
            [cmd] if cmd == "peers" => Some(Self::Peers),
            [cmd, peer] if cmd == "revoke" && !peer.trim().is_empty() && !peer.starts_with('-') => {
                Some(Self::Revoke(peer.clone()))
            }
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct Record {
    dns_name: String,
    #[serde(default)]
    relay_name: Option<String>,
    #[serde(default)]
    overlay_name: String,
    #[serde(default)]
    overlay_domain: String,
    #[serde(default)]
    node_peer: bool,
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
            eprintln!("{message}");
            code
        }
        Err(_) => {
            eprintln!("Remote management stopped unexpectedly.");
            1
        }
    }
}

type Failure = (i32, String);

fn execute(command: Command) -> Result<(), Failure> {
    let absent = || (3, "Remote access is not set up.".to_owned());
    let dirs = RemoteDirs::here().ok_or_else(absent)?;
    let bytes = std::fs::read(dirs.record()).map_err(|_| absent())?;
    let record: Record = serde_json::from_slice(&bytes).map_err(|_| (1, "Invalid remote.json.".into()))?;
    if command == Command::Tunnel {
        return tunnel(&dirs, &record.dns_name).map_err(|s| (1, s));
    }
    let token = std::fs::read_to_string(dirs.state.join("admin-token")).map_err(|_| absent())?;
    let token = token.trim();
    if token.is_empty() {
        return Err(absent());
    }
    let mut transport = LocalManagement::new(&record.dns_name, &dirs.state.join("ca/ca.crt")).map_err(|s| (1, s))?;
    let node_id = ragon_node_locator::node_id_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default();
    if command == Command::Code {
        let node_id = node_id.trim();
        if !super::is_node_id(node_id) {
            return Err(absent());
        }
        return code(&mut transport, &record, &dirs, node_id, token).map_err(|s| (1, s));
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

fn peer_command(
    transport: &mut impl Transport,
    command: Command,
    record: &Record,
    token: &str,
    node_id: &str,
) -> Result<(), String> {
    let peers = management::peers(transport, token).ok_or("Management did not answer (ragon node remote status).")?;
    match command {
        Command::Peers => {
            print_peers(peers.iter().collect());
            let domain = if record.overlay_domain.is_empty() {
                OVERLAY_DOMAIN
            } else {
                record.overlay_domain.trim_matches('.')
            };
            let own = record.overlay_name.trim_end_matches('.');
            let mut saw_own = false;
            for peer in &peers {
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
                println!(
                    "{} claims this node's name; revoke it: ragon node remote revoke {}",
                    safe_text(&peer.name),
                    safe_text(label)
                );
            }
        }
        Command::Code | Command::Tunnel => unreachable!(),
        Command::Revoke(wanted) => {
            if record.overlay_name.is_empty() {
                return Err("The node's overlay name is missing from remote.json.".into());
            }
            let peer = match management::pick_peer(&peers, &wanted, &record.overlay_name) {
                Pick::One(peer)
                    if !peer
                        .dns_label
                        .trim_end_matches('.')
                        .eq_ignore_ascii_case(record.overlay_name.trim_end_matches('.')) =>
                {
                    peer
                }
                Pick::One(_) | Pick::ThisNode => {
                    return Err("That is this node; use ragon node remote remove --purge.".into());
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
    use ragon_remote_node::tunnel::{TunnelStart, ssh_program, tunnel_start};
    if !super::management_host(&format!("https://{name}")).is_some_and(|host| host.eq_ignore_ascii_case(name)) {
        return Err("Invalid tunnel DNS name.".into());
    }
    // Only the explicit open value from the supervisor authorizes an outbound dial.
    let open = std::env::var("RAGON_AIRGAPPED").is_ok_and(|s| s.trim() == "0");
    match tunnel_start(Some(if open { "0" } else { "1" }), dirs, name, cfg!(windows)) {
        TunnelStart::Hold(reason) => {
            println!("{reason}");
            loop {
                std::thread::park();
            }
        }
        TunnelStart::Dial(args) => {
            let root = std::env::var_os("SystemRoot").map(PathBuf::from);
            let ssh = ssh_program(cfg!(windows), root.as_deref(), None);
            let status = std::process::Command::new(ssh)
                .args(args)
                .stdin(std::process::Stdio::null())
                .status()
                .map_err(|err| format!("Could not start the reverse tunnel: {err}"))?;
            if !status.success() {
                return Err(format!("The reverse tunnel exited ({status})."));
            }
            Ok(())
        }
    }
}

fn profiles_allow_enrolment() -> bool {
    #[cfg(windows)]
    {
        crate::node_advertise_windows::network_categories().is_ok_and(|profiles| {
            !profiles.is_empty()
                && profiles
                    .iter()
                    .all(|p| p.eq_ignore_ascii_case("Private") || p.eq_ignore_ascii_case("DomainAuthenticated"))
        })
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
    println!(
        "Code: {} {} (valid for ten minutes, for one client on this LAN).",
        &code[..4],
        &code[4..]
    );
    println!("On the client: ragon node remote join --code {code}");
    std::io::Write::flush(&mut std::io::stdout()).map_err(|error| error.to_string())?;
    enrol_server::serve(&runtime, listener, &code, profiles_allow_enrolment, |client| {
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
    })?;
    println!("The client has its bundle and is joining the overlay.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Default)]
    struct Inventory {
        deleted: Vec<String>,
    }

    impl Transport for Inventory {
        fn request(&mut self, method: &str, path: &str, _: Option<&str>, _: Option<&str>) -> (u16, String) {
            match (method, path) {
                ("GET", "/api/peers") => (
                    200,
                    json!([
                        {"id":"nodeid","name":"primary","dns_label":"primary.netbird.selfhosted"},
                        {"id":"mobileid","name":"mobile","dns_label":"mobile.netbird.selfhosted"}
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
        };
        let mut inventory = Inventory::default();
        for (wanted, valid) in [("primary", false), ("absent", false), ("mob", true)] {
            let args = ["revoke".to_owned(), wanted.to_owned()];
            let super::super::Request::Primary(cmd) = super::super::Request::from_args(&args) else {
                panic!("command not routed")
            };
            assert_eq!(
                peer_command(&mut inventory, cmd, &record, "fixture", "fixture").is_ok(),
                valid
            );
        }
        assert_eq!(inventory.deleted, ["/api/peers/mobileid"]);
    }
}
