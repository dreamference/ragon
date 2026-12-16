//! NetBird's combined server (management, signal and private DNS) as a native process on the node.
//!
//! On the Linux primary it is the container `dreamference-remote` on an internal network, reached
//! through a loopback proxy on 127.0.0.1:33443 (dreamference/remote/remote_control_plane.py). Here
//! the same unpatched server (0.80.0, scripts/build_netbird_server.sh) runs as a process, under the
//! engine's account, with the Linux configuration: TLS served by the server from the files in its
//! folder, the box's relay and STUN named so the embedded ones stay off, the identity provider
//! configured and never used, the store's key fixed, no anonymous metrics and no GeoLite download.
//!
//! What the container hid, measured on the native build (tests/native_server.rs):
//! - Management and signal listen on EVERY address at the port of `listenAddress`: the server
//!   keeps only the port (management/internals/server `tls.Listen("tcp", ":<port>")`). The same
//!   holds for the metrics (`:<metricsPort>`). Only the health endpoint honours its host.
//! - Unless management's own port is 33073, the server opens a second, legacy gRPC listener on
//!   `:33073` for old clients, and the combined server has no switch to turn it off. So the native
//!   control plane listens on 33073 itself ([`CONTROL_PLANE_PORT`]), and that listener is never made.
//!
//! So off loopback the node holds two ports of the server: management (TLS, every request
//! authenticated) and the metrics (counters, no key). On Windows the supervisor's firewall code
//! gives `netbird-server.exe` an inbound BLOCK rule on every profile (a block rule wins over any
//! allow rule, and loopback is exempt from Windows Firewall, so the tunnel and the node still reach
//! it) and an outbound block ("no route out", spec §14); both asked of rel11-w-shared. The box
//! proof checks that nothing of it answers from the LAN (scratch/reports/rel11-win3-proofs.md).

use std::path::{Path, PathBuf};

use crate::confine::Confined;
use crate::paths::RemoteDirs;

/// NetBird's version, the same as the Linux primary's image and the clients' archives
/// (ragon-rs/src/remote_join.rs `NETBIRD_VERSION`).
pub const NETBIRD_VERSION: &str = "0.80.0";
/// Management and signal, TLS: the tunnel's one target (spec §2). The Linux container's loopback
/// port is 33443; natively it is 33073, NetBird's legacy port, so the server opens no second
/// listener there (the module's note).
pub const CONTROL_PLANE_PORT: u16 = 33073;
/// The server's own health endpoint (`GET /health`), on loopback (it honours its host).
pub const HEALTH_PORT: u16 = 33446;
/// The server's metrics port (every address, the module's note).
pub const METRICS_PORT: u16 = 33447;
/// On the box: the public port, the relay's and STUN's (spec §2).
pub const BOX_PUBLIC_PORT: u16 = 443;
pub const RELAY_PORT: u16 = 33080;
pub const STUN_PORT: u16 = 3478;
/// The overlay's DNS domain: NetBird's default (the user's decision).
pub const OVERLAY_DOMAIN: &str = "netbird.selfhosted";
/// The environment switch that lets `/api/setup` hand out a token: set only for the first start,
/// which `remote setup` makes itself; the supervised server never has it, so a wiped store behind
/// a live tunnel can never give the world an owner's token (remote_control_plane.py `run_command`).
pub const SETUP_PAT_ENV: (&str, &str) = ("NB_SETUP_PAT_ENABLED", "true");
/// Every start sets it. Without it a fresh data folder makes the server fetch its geolocation
/// databases before it serves, and with no route out it exits (measured with the outbound
/// blocked: `could not initialize geolocation service`); an air-gapped node must start. NetBird
/// then skips the service (management/internals/server/modules.go `NB_DISABLE_GEOLOCATION`); its
/// only use is the location of peers in posture checks, which the node does not use.
pub const GEOLOCATION_OFF_ENV: (&str, &str) = ("NB_DISABLE_GEOLOCATION", "true");

/// The server's program file name on this platform.
pub fn program_name(windows: bool) -> &'static str {
    if windows { "netbird-server.exe" } else { "netbird-server" }
}

/// Where every peer reaches management and signal: the box's name on 443.
pub fn management_url(dns_name: &str) -> String {
    format!("https://{dns_name}:{BOX_PUBLIC_PORT}")
}

/// The relay's address as NetBird writes it, under the relay's own name (spec §15.5) or the box's.
pub fn relay_address(relay_name: &str) -> String {
    format!("rels://{relay_name}:{RELAY_PORT}")
}

/// What goes into the configuration.
#[derive(Clone, Debug)]
pub struct ServerConfig<'a> {
    /// The box's public DNS name.
    pub dns_name: &'a str,
    /// The relay's name: its own (spec §15.5) or the box's.
    pub relay_name: &'a str,
    /// The relay's shared secret.
    pub secret: &'a str,
    /// The store's encryption key (base64 of 32 bytes). Without it the server makes a new one at
    /// every start and the node's token stops working after a restart.
    pub store_key: &'a str,
    /// The loopback port management and signal listen on.
    pub listen_port: u16,
    pub health_port: u16,
    pub metrics_port: u16,
}

impl<'a> ServerConfig<'a> {
    /// The node's configuration: the spec's ports.
    pub fn new(dns_name: &'a str, relay_name: &'a str, secret: &'a str, store_key: &'a str) -> Self {
        ServerConfig {
            dns_name,
            relay_name,
            secret,
            store_key,
            listen_port: CONTROL_PLANE_PORT,
            health_port: HEALTH_PORT,
            metrics_port: METRICS_PORT,
        }
    }
}

/// Why a value cannot go into the configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub String);

/// A YAML double-quoted scalar. Paths are written with `/`, which Go's file functions take on
/// Windows too, so a Windows path needs no escapes; a value with a quote, a backslash or a control
/// character is refused rather than escaped (none of the names, secrets or keys has one).
fn quoted(what: &str, value: &str) -> Result<String, Refused> {
    if value.is_empty() || value.chars().any(|c| c == '"' || c == '\\' || c.is_control()) {
        return Err(Refused(format!("{what} cannot be written into the control plane's configuration")));
    }
    Ok(format!("\"{value}\""))
}

/// A path as the configuration writes it: `/` separators.
fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The combined server's `config.yaml` (remote_control_plane.py `render_config`, with the native
/// listeners and paths).
pub fn render_config(config: &ServerConfig<'_>, dirs: &RemoteDirs) -> Result<String, Refused> {
    let exposed = management_url(config.dns_name);
    let lines = [
        "# Written by `ragon node remote setup` (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §2).".to_string(),
        "server:".to_string(),
        format!("  listenAddress: \"127.0.0.1:{}\"", config.listen_port),
        format!("  exposedAddress: {}", quoted("the box's name", &exposed)?),
        format!("  healthcheckAddress: \"127.0.0.1:{}\"", config.health_port),
        format!("  metricsPort: {}", config.metrics_port),
        "  logLevel: \"info\"".to_string(),
        "  logFile: \"console\"".to_string(),
        "  tls:".to_string(),
        format!("    certFile: {}", quoted("the certificate's path", &slashed(&dirs.server_certificate()))?),
        format!("    keyFile: {}", quoted("the key's path", &slashed(&dirs.server_key()))?),
        format!("  authSecret: {}", quoted("the relay's secret", config.secret)?),
        format!("  dataDir: {}", quoted("the store's path", &slashed(&dirs.server_data()))?),
        "  disableAnonymousMetrics: true".to_string(),
        "  disableGeoliteUpdate: true".to_string(),
        "  # The box's STUN and relay; naming them switches the embedded ones off.".to_string(),
        "  stuns:".to_string(),
        format!("    - uri: {}", quoted("the box's name", &format!("stun:{}:{STUN_PORT}", config.dns_name))?),
        "  relays:".to_string(),
        "    addresses:".to_string(),
        format!("      - {}", quoted("the relay's name", &relay_address(config.relay_name))?),
        "    credentialsTTL: \"12h\"".to_string(),
        format!("    secret: {}", quoted("the relay's secret", config.secret)?),
        "  # Required by the server; no one signs in through it (peers enrol with setup keys).".to_string(),
        "  auth:".to_string(),
        format!("    issuer: {}", quoted("the box's name", &format!("{exposed}/oauth2"))?),
        "    localAuthDisabled: false".to_string(),
        "  store:".to_string(),
        "    engine: \"sqlite\"".to_string(),
        format!("    encryptionKey: {}", quoted("the store's key", config.store_key)?),
        String::new(),
    ];
    Ok(lines.join("\n"))
}

/// One start of the server: program, arguments and the extra environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// The server's command line, the native `docker run` (remote_control_plane.py `run_command`): the
/// supervised start (descriptor `netbird-server.json`), which never hands out a setup token.
pub fn server_command(install_dir: &Path, dirs: &RemoteDirs, windows: bool) -> Command {
    Command {
        program: install_dir.join(program_name(windows)),
        args: vec!["--config".to_string(), dirs.server_config().to_string_lossy().into_owned()],
        env: vec![(GEOLOCATION_OFF_ENV.0.to_string(), GEOLOCATION_OFF_ENV.1.to_string())],
    }
}

/// The first start, which `remote setup` makes and stops itself: [`server_command`] with the setup
/// switch, because that start answers `/api/setup` to anyone who reaches it. It needs the proof
/// that the program it starts is confined to this host ([`crate::confine::prove`]), and the proof
/// must be for exactly that program: a proof read back for another file is refused, so it cannot
/// authorise a start of an unconfined copy. The command runs the proven path.
pub fn first_start_command(install_dir: &Path, dirs: &RemoteDirs, windows: bool, proof: &Confined) -> Result<Command, String> {
    let mut command = server_command(install_dir, dirs, windows);
    if !proof.is_for(&command.program) {
        return Err(format!(
            "the confinement proof is for {}, not for {}, the program the first start runs; the first start waits for a proof of that program",
            proof.program().display(),
            command.program.display()
        ));
    }
    command.program = proof.program().to_path_buf();
    command.env.push((SETUP_PAT_ENV.0.to_string(), SETUP_PAT_ENV.1.to_string()));
    Ok(command)
}

/// The node's peer name and overlay name (spec §0.5): its id, so the name is the node's alone.
pub fn node_peer_name(node_id: &str) -> String {
    format!("ragon-{node_id}")
}

pub fn overlay_name(node_id: &str) -> String {
    format!("{}.{OVERLAY_DOMAIN}", node_peer_name(node_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs() -> RemoteDirs {
        RemoteDirs::windows(Path::new(r"C:\ProgramData\Ragon"))
    }

    #[test]
    fn the_server_listens_on_the_legacy_port_and_asks_for_loopback_where_it_can() {
        let text = render_config(&ServerConfig::new("remote.example.org", "relay.example.org", "s3cret", "a2V5"), &dirs()).unwrap();
        assert!(text.contains("  listenAddress: \"127.0.0.1:33073\"\n"));
        assert!(text.contains("  healthcheckAddress: \"127.0.0.1:33446\"\n"));
        assert!(text.contains("  metricsPort: 33447\n"));
        assert!(!text.contains(":443\"\n  exposed"), "no listener on every address at 443");
    }

    #[test]
    fn the_configuration_is_the_linux_one_apart_from_listeners_and_paths() {
        let text = render_config(&ServerConfig::new("remote.example.org", "relay.example.org", "s3cret", "a2V5"), &dirs()).unwrap();
        for line in [
            "  exposedAddress: \"https://remote.example.org:443\"",
            "    - uri: \"stun:remote.example.org:3478\"",
            "      - \"rels://relay.example.org:33080\"",
            "    credentialsTTL: \"12h\"",
            "  authSecret: \"s3cret\"",
            "    secret: \"s3cret\"",
            "    issuer: \"https://remote.example.org:443/oauth2\"",
            "    engine: \"sqlite\"",
            "    encryptionKey: \"a2V5\"",
            "  disableAnonymousMetrics: true",
            "  disableGeoliteUpdate: true",
        ] {
            assert!(text.lines().any(|l| l == line), "missing {line:?} in\n{text}");
        }
    }

    #[test]
    fn windows_paths_are_written_with_forward_slashes() {
        let text = render_config(&ServerConfig::new("remote.example.org", "remote.example.org", "s", "k"), &dirs()).unwrap();
        assert!(text.contains("    certFile: \"C:/ProgramData/Ragon/netbird-server/tls.crt\"\n"), "{text}");
        assert!(text.contains("    keyFile: \"C:/ProgramData/Ragon/netbird-server/tls.key\"\n"));
        assert!(text.contains("  dataDir: \"C:/ProgramData/Ragon/netbird-server/data\"\n"));
        assert!(!text.contains('\\'));
    }

    #[test]
    fn a_value_that_would_break_out_of_its_quotes_is_refused() {
        for bad in ["s\"ecret", "s\\ecret", "s\necret", ""] {
            assert!(render_config(&ServerConfig::new("remote.example.org", "r.example.org", bad, "k"), &dirs()).is_err(), "{bad:?}");
        }
        assert!(render_config(&ServerConfig::new("evil\"\n  x: y", "r", "s", "k"), &dirs()).is_err());
    }

    #[test]
    fn the_supervised_start_also_starts_without_a_route_out() {
        let descriptor = ragon_supervisor::json::parse(include_str!("../../supervisor/sidecars/netbird-server.json")).unwrap();
        let env = descriptor.get("env").unwrap();
        assert_eq!(env.get(GEOLOCATION_OFF_ENV.0).and_then(|v| v.as_str()), Some(GEOLOCATION_OFF_ENV.1));
        assert!(env.get(SETUP_PAT_ENV.0).is_none(), "the supervised start never hands out a setup token");
    }

    #[test]
    fn only_the_first_start_may_hand_out_a_setup_token() {
        let install = std::env::temp_dir().join(format!("ragon-control-plane-{}", std::process::id()));
        std::fs::create_dir_all(&install).unwrap();
        let program = install.join("netbird-server");
        std::fs::write(&program, b"x").unwrap();
        let dirs = RemoteDirs::unix(Path::new("/srv/node-a"));
        let first = first_start_command(&install, &dirs, false, &Confined::for_test(&program)).unwrap();
        assert_eq!(
            first.env,
            vec![("NB_DISABLE_GEOLOCATION".to_string(), "true".to_string()), ("NB_SETUP_PAT_ENABLED".to_string(), "true".to_string())]
        );
        assert_eq!(first.program, program);
        // Compared as paths: a test host joins these Linux paths with its own separator.
        assert_eq!(first.args.len(), 2);
        assert_eq!(first.args[0], "--config");
        assert_eq!(Path::new(&first.args[1]), Path::new("/srv/node-a/.config/dreamference/remote/server/config.yaml"));
        let later = server_command(&install, &dirs, false);
        assert_eq!(later.env, vec![("NB_DISABLE_GEOLOCATION".to_string(), "true".to_string())]);
        assert_eq!(later.args, first.args);
        std::fs::remove_dir_all(&install).unwrap();
    }

    /// The proof is bound to the executable: a proof read back for a program in another folder
    /// does not authorise the first start of the one this install runs.
    #[test]
    fn a_proof_for_another_program_does_not_authorise_the_first_start() {
        let root = std::env::temp_dir().join(format!("ragon-control-plane-bind-{}", std::process::id()));
        let (install, elsewhere) = (root.join("install"), root.join("elsewhere"));
        for dir in [&install, &elsewhere] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("netbird-server"), b"x").unwrap();
        }
        let dirs = RemoteDirs::unix(Path::new("/srv/node-a"));
        let why = first_start_command(&install, &dirs, false, &Confined::for_test(&elsewhere.join("netbird-server"))).unwrap_err();
        assert!(why.contains("elsewhere") && why.contains("first start waits"), "{why}");
        assert!(first_start_command(&install, &dirs, false, &Confined::for_test(&install.join("netbird-server"))).is_ok());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_windows_program_is_the_descriptors() {
        let command = server_command(Path::new(r"C:\Program Files\Ragon"), &dirs(), true);
        assert!(command.program.to_string_lossy().ends_with("netbird-server.exe"));
    }

    #[test]
    fn the_node_is_found_by_its_id_in_the_overlay() {
        assert_eq!(node_peer_name("abc123"), "ragon-abc123");
        assert_eq!(overlay_name("abc123"), "ragon-abc123.netbird.selfhosted");
    }
}
