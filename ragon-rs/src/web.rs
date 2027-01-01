//! `ragon web …`: the Ragon web server (specs/DREAMFERENCE_RAGON_ASK.md §4). The server is
//! the `ragon-web-server` crate (`web/`); this module only tells it where things are: the home
//! folder, this binary (it starts `ragon app-server` and reads `ragon prompt show --composed`), and
//! the model server, named to the app-server it starts so that child never browses for a node.
//!
//! On a Windows node the node's own server runs under the supervisor service, in the node's web
//! home (`%ProgramData%\Ragon\web`, closed to everyone but the service and administrators): the
//! service's command line names it with `--node-home`, and `ragon web open|pair|devices|revoke|
//! status|owner-pairing` from an elevated prompt act on that server (an ordinary prompt cannot read
//! the folder, and is told how to reach it). See [`choose_home`].

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ragon_web_server::primary_only::{self, PrimaryPage};

use crate::node;

/// The model server the app-server child is pointed at: the configured one, or loopback on a node
/// that follows no primary.
/// A client with nothing configured leaves it to the child's own tiers, as `ragon` does by itself.
fn child_env() -> Vec<(String, String)> {
    let inputs = node::inputs();
    if inputs.configured.is_none() && inputs.serves_itself() {
        return vec![("DREAMFERENCE_VLLM_HOST".to_string(), crate::DEFAULT_VLLM_HOST.to_string())];
    }
    node::configured_env(&inputs)
}

/// The Windows node's web home, under `ProgramData` (`C:\ProgramData` when unset).
pub fn node_web_home(program_data: Option<&std::ffi::OsStr>) -> PathBuf {
    program_data.map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData")).join("Ragon").join("web")
}

/// The commands that manage a node's web server rather than run one.
pub const NODE_MANAGED: &[&str] = &["open", "pair", "devices", "revoke", "status", "owner-pairing"];

/// Whose `ragon web` a command acts on.
#[derive(Debug, PartialEq, Eq)]
pub enum Home {
    /// The user's own home.
    Own,
    /// The node's web home: named by `--node-home`, or a managing command at an elevated prompt.
    Node(PathBuf),
}

/// Which home `ragon web <args>` uses, with `--node-home <dir>` taken out of `args`. The flag wins
/// (the node service's command line). Else, on a Windows node, a managing command uses the node's
/// home when this prompt can read it, which only an elevated one can; at an ordinary prompt it
/// stays on the user's own home and says how to reach the node's (the returned note).
pub fn choose_home(args: &mut Vec<String>, windows: bool, node_home: &std::path::Path) -> Result<(Home, Option<String>), String> {
    if let Some(at) = args.iter().position(|arg| arg == "--node-home") {
        let Some(dir) = args.get(at + 1).filter(|dir| !dir.starts_with("--")).cloned() else {
            return Err("--node-home takes a folder".to_string());
        };
        args.drain(at..=at + 1);
        return Ok((Home::Node(PathBuf::from(dir)), None));
    }
    let managing = args.first().is_some_and(|command| NODE_MANAGED.contains(&command.as_str()));
    if !windows || !managing || !node_home.parent().is_some_and(std::path::Path::exists) {
        return Ok((Home::Own, None));
    }
    if std::fs::read_dir(node_home).is_ok() {
        return Ok((Home::Node(node_home.to_path_buf()), None));
    }
    Ok((
        Home::Own,
        Some(format!(
            "This PC is a Ragon node: its web UI is the node service's ({}). To pair a device with it or sign this browser in to it, run this command from an elevated prompt (Run as administrator).",
            node_home.display()
        )),
    ))
}

/// The variables that make `dir` the home folder. Everything this process and its app-server child read
/// from the home (the air-gap setting, the node's advertisement, the Ragon home) is the node's, not the
/// service account's profile: on Windows that is what `USERPROFILE` names, and it goes before `HOME`.
fn node_environment(dir: &Path, windows: bool) -> Vec<(&'static str, PathBuf)> {
    ragon_supervisor::node_home::environment(dir, dir, windows)
}

/// Makes `dir` the home folder of this process and of what it starts.
///
/// # Safety
/// As `std::env::set_var`: no other thread may read the environment meanwhile.
unsafe fn enter_node_home(dir: &Path) {
    for (name, value) in node_environment(dir, cfg!(windows)) {
        // SAFETY: the caller's promise.
        unsafe { std::env::set_var(name, value) };
    }
}

/// `ragon web …` from a shell. Returns the exit code.
pub async fn run_cli(args: &[String]) -> i32 {
    let mut args = args.to_vec();
    let node_home = node_web_home(std::env::var_os("ProgramData").as_deref());
    let home = match choose_home(&mut args, cfg!(windows), &node_home) {
        Ok((home, note)) => {
            if let Some(note) = note {
                eprintln!("{note}");
            }
            home
        }
        Err(err) => {
            eprintln!("{err}");
            return 2;
        }
    };
    if let Home::Node(dir) = home {
        // SAFETY: set once at the start of the command, before this process starts any thread of
        // its own that reads the environment.
        unsafe { enter_node_home(&dir) };
        return run_in(&args, dir.join(".ragon"), dir).await;
    }
    let args = args.as_slice();
    let Some(codex_home) = codex_utils_home_dir::find_codex_home().ok().map(|home| home.as_path().to_path_buf()) else {
        eprintln!("Could not resolve CODEX_HOME.");
        return 1;
    };
    let Some(home) = ragon_node_locator::home_dir() else {
        eprintln!("HOME is not set.");
        return 1;
    };
    run_in(args, codex_home, home).await
}

/// Discover the primary by ID and verify its web origin before presenting it to the caller.
fn find_primary_page(node_id: &str, codex_home: &Path) -> Option<PrimaryPage> {
    primary_page_for(node_id, codex_home, || node::MdnsBrowser.primary_web_candidates(node_id))
}

fn primary_page_for(
    node_id: &str,
    codex_home: &Path,
    discover: impl FnOnce() -> Vec<node::Advert>,
) -> Option<PrimaryPage> {
    if node_id.is_empty() || !node_id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-') {
        return None;
    }
    let host_os = crate::remote_attach::Host::current().ok()?;
    // No pin, no search.
    crate::remote_attach::load_pin(host_os, codex_home, node_id).ok()?;

    let mut seen = HashSet::new();
    let mut endpoints = Vec::new();
    for advert in discover().into_iter().filter(|advert| advert.node.node == node_id) {
        let Some(port) = advert.node.web_port.filter(|port| *port != 0) else { continue };
        let host = advert.dns_host.trim_end_matches('.').to_ascii_lowercase();
        let Some(label) = host.strip_suffix(".local") else { continue };
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            continue;
        }
        for address in advert.addresses.iter().filter_map(|address| address.parse().ok()) {
            let socket = SocketAddr::new(address, port);
            if seen.insert((host.clone(), socket)) {
                // The authority that this port shows, which need not be the pin itself.
                let url = format!("https://{host}:{port}");
                if let Ok(pin) = crate::remote_attach::load_pin_at(host_os, codex_home, node_id, &url) {
                    endpoints.push((host.clone(), socket, pin));
                }
            }
        }
    }

    // Both the CLI and the redirector call the finder on a blocking worker. Bound the total
    // verification time and probe concurrently so one slow address cannot stall the others.
    tokio::runtime::Handle::current().block_on(async {
        use futures::StreamExt;
        let probes = futures::stream::iter(endpoints)
            .map(|(host, socket, pin)| verify_primary_web(host, socket, pin))
            .buffer_unordered(8)
            .filter_map(futures::future::ready);
        tokio::pin!(probes);
        tokio::time::timeout(Duration::from_secs(4), probes.next()).await.ok().flatten()
    })
}

async fn verify_primary_web(host: String, address: SocketAddr, pin: crate::remote_attach::Pin) -> Option<PrimaryPage> {
    // Use the advertised IP for this connection and the advertised DNS hostname for TLS and Host.
    // Send no credentials and trust only this primary, by the CA saved when it was paired.
    let url = format!("https://{host}:{}", address.port());
    let trust = crate::auth::pin::trust(pin.pem.as_bytes(), &pin.node_id, &url);
    let client = crate::proxy::trusting(reqwest::Client::builder(), &trust)
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .resolve(&host, address)
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?;
    let response = client.head(format!("{url}/signin")).send().await.ok()?;
    let headers = response.headers();
    let html = headers.get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("text/html"));
    // The model gate can share the same certificate. Require the web server's sign-in response.
    (response.status() == reqwest::StatusCode::OK && html && headers.contains_key(reqwest::header::CONTENT_SECURITY_POLICY))
        .then_some(PrimaryPage { url })
}

/// `ragon web <args>` with `codex_home` and `home` resolved.
async fn run_in(args: &[String], codex_home: PathBuf, home: PathBuf) -> i32 {
    let ragon = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("Could not find this program's path: {err}");
            return 1;
        }
    };
    let gate_home = codex_home.clone();
    let gate = ragon_web_server::RunnerGate::new(std::sync::Arc::new(move || {
        let home = gate_home.clone();
        Box::pin(async move {
            // On Windows also the sandbox: without it no run would be held as on Linux, none is
            // admitted, and the app says so. Looked at again until it is set up.
            crate::airgapped::windows_commands_are_held(&home)
                && crate::update::reconcile_missing_runner(&home)
                    .await
                    .can_admit_runs()
        })
    }));
    // The desk environment first on the `PATH` of a thread that works in a desk folder (desk_path.rs).
    ragon_web_server::desk_path::set_source(ragon_desk::shell_path::for_thread);
    // On a secondary the page is the primary's, found by its node id at each request (primary_only.rs).
    let page_codex_home = codex_home.clone();
    primary_only::set_finder(std::sync::Arc::new(move |id| find_primary_page(id, &page_codex_home)));
    primary_only::set_namer(std::sync::Arc::new(crate::chat::browse_primary_name));
    let environment = ragon_web_server::Environment { codex_home, home, ragon, child_env: child_env() };
    ragon_web_server::run_cli_with_runner_gate(args, environment, gate).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_windows_nodes_home_goes_before_the_service_profile() {
        let dir = Path::new("/ProgramData/Ragon/web");
        let home_of = |windows| {
            // What the service starts with: its account's profile, and no `HOME`.
            let mut given = std::collections::BTreeMap::from([("USERPROFILE", PathBuf::from("/service-profile"))]);
            given.extend(node_environment(dir, windows));
            let value = |name: &str| given.get(name).map(|value| value.clone().into_os_string());
            assert_eq!(value("CODEX_HOME"), Some(dir.join(".ragon").into_os_string()));
            assert_eq!(ragon_airgapped::old_home_from(value("HOME"), value("USERPROFILE"), windows), None);
            let (first, second) = if windows { ("USERPROFILE", "HOME") } else { ("HOME", "USERPROFILE") };
            ragon_airgapped::home_from(value(first), value(second))
        };
        assert_eq!(home_of(true).as_deref(), Some(dir));
        assert_eq!(home_of(false).as_deref(), Some(dir));
    }

    /// The web server's process, started with the service's profile as its home.
    fn node_home_probe(dir: &Path) {
        // SAFETY: this child process runs this one test. The service starts it without `HOME`.
        unsafe { std::env::remove_var("HOME") };
        // SAFETY: as above.
        unsafe { enter_node_home(dir) };
        let policy = dir.join(".config").join("dreamference").join("config.toml");
        assert_eq!(ragon_airgapped::user_config_file().as_ref(), Some(&policy));
        assert_eq!(ragon_node_locator::home_dir().as_deref(), Some(dir));
        std::fs::create_dir_all(policy.parent().unwrap()).unwrap();
        // The file that Admin's `airgap.set` writes in the home that this server is given.
        std::fs::write(&policy, "ragon_airgapped = \"on\"\n").unwrap();
        assert!(ragon_web_server::server::public_airgap_on());
        assert!(ragon_web_server::server::thread_airgapped_on(None, None));
        assert!(ragon_airgapped::Open::now(&["thread"], &[dir]).is_none(), "no turn may leave");
        std::fs::write(&policy, "ragon_airgapped = \"off\"\n").unwrap();
        assert!(!ragon_web_server::server::public_airgap_on());
        println!("{PROBED}");
    }

    /// Said by a probe that made all its checks: one that made none must not count as a pass (#3032).
    const PROBED: &str = "every check of the node's home was made";

    #[test]
    fn a_node_set_air_gapped_in_admin_is_air_gapped_for_its_web_server() {
        if let Some(dir) = std::env::var_os("RAGON_NODE_HOME_PROBE") {
            return node_home_probe(Path::new(&dir));
        }
        let root = tempfile::tempdir().unwrap();
        let (node, profile) = (root.path().join("web"), root.path().join("service-profile"));
        std::fs::create_dir_all(&node).unwrap();
        std::fs::create_dir_all(&profile).unwrap();
        // This same test again: only so does the child keep the environment it is given
        // (test_home.rs), and only with a `HOME` in the test's folder.
        let mut probe = std::process::Command::new(std::env::current_exe().unwrap());
        probe
            .args(["--exact", "web::tests::a_node_set_air_gapped_in_admin_is_air_gapped_for_its_web_server", "--nocapture"])
            .env("RAGON_NODE_HOME_PROBE", &node)
            .env("USERPROFILE", &profile)
            .env("HOME", &profile)
            .env_remove("CODEX_HOME")
            .current_dir(root.path());
        let out = probe.output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && said.contains(PROBED), "{said}{}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn the_app_server_child_is_pointed_at_the_configured_model_server() {
        // One test owns the variable: the environment is shared by the whole test process.
        unsafe { std::env::set_var("DREAMFERENCE_VLLM_HOST", "http://model.example:9000") };
        assert_eq!(child_env(), vec![("DREAMFERENCE_VLLM_HOST".to_string(), "http://model.example:9000".to_string())]);
        unsafe { std::env::remove_var("DREAMFERENCE_VLLM_HOST") };
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-web-home-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn the_node_web_home_is_under_program_data() {
        let home = node_web_home(Some(std::ffi::OsStr::new("D:/PD")));
        assert!(home.ends_with("Ragon/web") || home.ends_with("Ragon\\web"), "{}", home.display());
        assert!(home.starts_with("D:/PD"));
        assert!(node_web_home(None).starts_with(r"C:\ProgramData"));
    }

    #[test]
    fn the_services_flag_names_the_home_and_is_taken_out() {
        let mut args = words(&["serve", "--lan", "--node-home", "C:/PD/Ragon/web"]);
        let (home, note) = choose_home(&mut args, true, std::path::Path::new("/nowhere/Ragon/web")).unwrap();
        assert_eq!(home, Home::Node(PathBuf::from("C:/PD/Ragon/web")));
        assert_eq!((args, note), (words(&["serve", "--lan"]), None));
        assert!(choose_home(&mut words(&["serve", "--node-home"]), true, std::path::Path::new("/x")).is_err());
        assert!(choose_home(&mut words(&["serve", "--node-home", "--lan"]), true, std::path::Path::new("/x")).is_err());
    }

    #[test]
    fn a_managing_command_reaches_the_node_only_where_this_prompt_may_read_its_home() {
        let root = scratch("choose");
        let node = root.join("Ragon").join("web");
        // Not a node (no Ragon folder): the user's own home, nothing said.
        assert_eq!(choose_home(&mut words(&["pair"]), true, &node).unwrap(), (Home::Own, None));
        std::fs::create_dir_all(&node).unwrap();
        // A node whose web home this prompt may read (elevated): the node's.
        assert_eq!(choose_home(&mut words(&["pair"]), true, &node).unwrap().0, Home::Node(node.clone()));
        assert_eq!(choose_home(&mut words(&["open", "--print-url"]), true, &node).unwrap().0, Home::Node(node.clone()));
        // Running a server, or another platform, never moves.
        assert_eq!(choose_home(&mut words(&["serve"]), true, &node).unwrap().0, Home::Own);
        assert_eq!(choose_home(&mut words(&["start"]), true, &node).unwrap().0, Home::Own);
        assert_eq!(choose_home(&mut words(&["pair"]), false, &node).unwrap().0, Home::Own);
        // A node whose home this prompt cannot read (an ordinary prompt): its own, with the way there.
        std::fs::remove_dir_all(&node).unwrap();
        let (home, note) = choose_home(&mut words(&["devices"]), true, &node).unwrap();
        assert_eq!(home, Home::Own);
        let note = note.unwrap();
        assert!(note.contains("elevated prompt") && note.contains("Ragon"), "{note}");
    }

    const PRIMARY_ID: &str = "fixture-primary";
    const PRIMARY_NAME: &str = "fixture-primary.local";

    fn web_advert(port: u16) -> node::Advert {
        let address = std::net::Ipv4Addr::LOCALHOST.to_string();
        node::Advert {
            dns_host: format!("{PRIMARY_NAME}."),
            addresses: vec![address.clone()],
            node: node::Node {
                node: PRIMARY_ID.into(),
                address,
                web_port: Some(port),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn tls_fixture(dir: &Path) -> (std::sync::Arc<rustls::ServerConfig>, String) {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};

        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.distinguished_name.push(DnType::CommonName, "Fixture CA");
        let ca_key = KeyPair::generate().unwrap();
        let ca = params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::new(params, ca_key);
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec![PRIMARY_NAME.into()])
            .unwrap()
            .signed_by(&key, &issuer)
            .unwrap();
        std::fs::create_dir(dir).unwrap();
        std::fs::write(dir.join("server.pem"), cert.pem()).unwrap();
        std::fs::write(dir.join("server.key"), key.serialize_pem()).unwrap();
        (ragon_web_server::tls::load(dir).unwrap().unwrap(), ca.pem())
    }

    async fn web_fixture(dir: &Path, tls: std::sync::Arc<rustls::ServerConfig>, lan_name: bool) -> u16 {
        use ragon_web_server::server::{Config, Server, serve_with};

        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut config = Config::for_test(dir, dir.join("home"), port);
        if lan_name {
            config.lan_names.push(PRIMARY_NAME.into());
        }
        let server = Server::new(config).unwrap();
        tokio::spawn(serve_with(server, vec![listener], Some(tls), std::future::pending()));
        port
    }

    async fn non_web_fixture(tls: std::sync::Arc<rustls::ServerConfig>) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(tls);
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let Ok(mut stream) = acceptor.accept(socket).await else { continue };
                let mut head = Vec::new();
                while head.len() < 4096 && !head.ends_with(b"\r\n\r\n") {
                    let Ok(byte) = stream.read_u8().await else { break };
                    head.push(byte);
                }
                if head.ends_with(b"\r\n\r\n") {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                    let _ = stream.shutdown().await;
                }
            }
        });
        port
    }

    #[test]
    async fn primary_page_requires_the_paired_web_signin_origin() {
        let fixture = tempfile::tempdir().unwrap();
        let (tls, ca) = tls_fixture(&fixture.path().join("paired-tls"));
        let (foreign_tls, _) = tls_fixture(&fixture.path().join("foreign-tls"));
        let trusted_port = web_fixture(&fixture.path().join("paired"), tls.clone(), true).await;
        let foreign_port = web_fixture(&fixture.path().join("foreign"), foreign_tls, true).await;
        let wrong_host_port = web_fixture(&fixture.path().join("wrong-host"), tls.clone(), false).await;
        let non_web_port = non_web_fixture(tls).await;

        tokio::task::spawn_blocking(move || {
            let codex_home = fixture.path().join(".ragon");
            assert_eq!(primary_page_for(PRIMARY_ID, &codex_home, || panic!("discovery without a pin")), None);
            let pin = crate::auth::pin::path(&codex_home, PRIMARY_ID);
            std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
            std::fs::write(pin, ca).unwrap();
            let trusted = web_advert(trusted_port);
            let mut other_id = trusted.clone();
            other_id.node.node = "other-fixture".into();
            let mut wrong_name = trusted.clone();
            wrong_name.dns_host = "different-fixture.local.".into();
            for (advert, reason) in [
                (other_id, "different node ID"),
                (web_advert(foreign_port), "unpaired CA"),
                (wrong_name, "wrong TLS name"),
                (web_advert(wrong_host_port), "Host refused by web"),
                (web_advert(non_web_port), "same-CA service without the web sign-in"),
            ] {
                assert_eq!(primary_page_for(PRIMARY_ID, &codex_home, || vec![advert]), None, "{reason}");
            }

            let mut first = web_advert(foreign_port);
            first.node.name = "a-foreign-fixture".into();
            let mut trusted = trusted;
            trusted.node.name = "z-paired-fixture".into();
            trusted.node.address = std::net::Ipv4Addr::new(127, 0, 0, 2).to_string();
            trusted.addresses.insert(0, trusted.node.address.clone());
            let page = primary_page_for(PRIMARY_ID, &codex_home, || vec![first, web_advert(non_web_port), trusted])
                .expect("paired HTTPS sign-in origin");
            assert_eq!(page.url, format!("https://{PRIMARY_NAME}:{trusted_port}"));
        })
        .await
        .unwrap();
    }

    /// Tracker #2535: a primary first met at its door has the cluster's authority as the pin, and what
    /// its web port shows is signed by the machine's own, kept beside it.
    #[test]
    async fn the_page_of_a_primary_first_met_at_its_door_is_found() {
        let fixture = tempfile::tempdir().unwrap();
        let (tls, own) = tls_fixture(&fixture.path().join("own"));
        let (_, cluster) = tls_fixture(&fixture.path().join("cluster"));
        let port = web_fixture(&fixture.path().join("web"), tls, true).await;
        let codex_home = fixture.path().join(".ragon");
        let pin = crate::auth::pin::path(&codex_home, PRIMARY_ID);
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::write(&pin, cluster).unwrap();
        std::fs::write(pin.with_file_name("machine-ca.pem"), own).unwrap();
        tokio::task::spawn_blocking(move || {
            let page = primary_page_for(PRIMARY_ID, &codex_home, || vec![web_advert(port)]).map(|page| page.url);
            assert_eq!(page, Some(format!("https://{PRIMARY_NAME}:{port}")));
        })
        .await
        .unwrap();
    }

    /// Tracker #2507: a former primary of the cluster still has a certificate with the cluster's names.
    #[test]
    async fn the_primary_page_is_not_a_former_primarys() {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};

        let fixture = tempfile::tempdir().unwrap();
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let key = KeyPair::generate().unwrap();
        let ca = params.self_signed(&key).unwrap().pem();
        let issuer = Issuer::new(params, key);
        let shown_by = async |node: &str| {
            let dir = fixture.path().join(node);
            let key = KeyPair::generate().unwrap();
            let mut params = CertificateParams::new(vec![PRIMARY_NAME.into(), format!("{node}.node.ragon.internal")]).unwrap();
            params.distinguished_name.push(DnType::OrganizationName, "ragon-primary");
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("server.pem"), params.signed_by(&key, &issuer).unwrap().pem()).unwrap();
            std::fs::write(dir.join("server.key"), key.serialize_pem()).unwrap();
            let tls = ragon_web_server::tls::load(&dir).unwrap().unwrap();
            web_fixture(&dir.join("web"), tls, true).await
        };
        let (primary, former) = (shown_by(PRIMARY_ID).await, shown_by("former-primary").await);
        let codex_home = fixture.path().join(".ragon");
        let pin = crate::auth::pin::path(&codex_home, PRIMARY_ID);
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::write(pin, ca).unwrap();
        tokio::task::spawn_blocking(move || {
            let page = |port| primary_page_for(PRIMARY_ID, &codex_home, || vec![web_advert(port)]).map(|page| page.url);
            assert_eq!(page(primary), Some(format!("https://{PRIMARY_NAME}:{primary}")));
            assert_eq!(page(former), None);
        })
        .await
        .unwrap();
    }
}
