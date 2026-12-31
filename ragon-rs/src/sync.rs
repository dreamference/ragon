//! `ragon sync …`: one set of threads on every device, served by the user's own node
//! (specs/DREAMFERENCE_RAGON_SYNC.md). The agent and the commands are the `ragon-sync` crate
//! (`sync/`), the hub a module of `ragon web` (`web/src/sync_hub.rs`); this module only tells them
//! where things are, and how to find the node: by the node tiers, without asking its model server,
//! so a sync cycle connects to the node's `ragon web` port and nothing else.

use std::net::IpAddr;
use std::sync::Arc;

use crate::node;
use crate::node::Resolution;

use ragon_sync::client::HubEndpoint;

/// Connect to the web port under the same machine CA used by the paired primary finder.
fn resolve_node(codex_home: &std::path::Path, port: u16) -> Result<HubEndpoint, String> {
    let inputs = node::inputs();
    let resolution = node::resolve(&inputs, &node::MdnsBrowser);
    let (host, id, addresses) = node_target(resolution, inputs)?;
    if id.is_empty() {
        return Err("sign in to your primary with `ragon login --primary <name>` before enabling sync".to_string());
    }
    let os = crate::remote_attach::Host::current().map_err(|err| err.to_string())?;
    let pin = crate::remote_attach::load_machine_pin(os, codex_home, &id).map_err(|err| err.to_string())?;
    HubEndpoint::remote(&host, port, &addresses, &pin.node_id, pin.pem.as_bytes())
}

fn node_target(resolution: Resolution, inputs: node::Inputs) -> Result<(String, String, Vec<IpAddr>), String> {
    Ok(match resolution {
        Resolution::Found { advert, .. } => {
            let dns = advert.dns_host.trim_end_matches('.');
            let host = if dns.is_empty() { advert.node.address.as_str() } else { dns };
            let addresses = advert.addresses.iter().filter_map(|text| text.parse::<IpAddr>().ok()).collect();
            (host.to_string(), advert.node.node, addresses)
        }
        Resolution::LastAddress { node, .. } | Resolution::Overlay { node } => (node.address, node.node, Vec::new()),
        Resolution::Host(host) => {
            let id = inputs.bound.or(inputs.primary).or_else(|| inputs.remembered.map(|node| node.node)).unwrap_or_default();
            (ragon_sync::cli::host_of(&host), id, Vec::new())
        }
        Resolution::Choose { .. } => {
            return Err("several nodes answer on this network: sign in to the one you use with `ragon login --primary <name>`".to_string());
        }
        Resolution::NoneFound | Resolution::Places(_) => return Err(node::none_found_message()),
        Resolution::Down(node::Down { text: message, .. }) | Resolution::Refused(message) => return Err(message),
    })
}

/// `ragon sync …` from a shell. Returns the exit code.
pub async fn run_cli(args: &[String]) -> i32 {
    let Some(codex_home) = codex_utils_home_dir::find_codex_home().ok().map(|home| home.as_path().to_path_buf()) else {
        eprintln!("Could not resolve CODEX_HOME.");
        return 1;
    };
    let Some(home) = ragon_node_locator::home_dir() else {
        eprintln!("HOME is not set.");
        return 1;
    };
    let ragon = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("Could not find this program's path: {err}");
            return 1;
        }
    };
    let sync_home = codex_home.clone();
    let environment = ragon_sync::Environment {
        codex_home,
        home,
        ragon,
        is_node: node::inputs().serves_itself(),
        resolve_node: Arc::new(move |port| resolve_node(&sync_home, port)),
    };
    ragon_sync::run_cli(args, environment).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovered_hub_uses_certificate_name_and_advertised_address() {
        let address = "192.0.2.10";
        let node = node::Node { address: address.to_string(), node: "fixture".to_string(), ..Default::default() };
        let found = Resolution::Found {
            advert: node::Advert { node, dns_host: "fixture.local.".into(), addresses: vec![address.into()], ..Default::default() },
            remember: false,
            note: None,
        };
        assert_eq!(node_target(found, node::Inputs::default()).unwrap(),
            ("fixture.local".into(), "fixture".into(), vec![address.parse().unwrap()]));
    }

    #[test]
    fn sync_accepts_a_discovered_dual_stack_hub() {
        let private = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 50, 10));
        let global = IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 10));
        let found = Resolution::Found {
            advert: node::Advert {
                node: node::Node { address: private.to_string(), node: "fixture".into(), ..Default::default() },
                dns_host: "fixture.local.".into(),
                addresses: node::usable_addresses(&[global, private]).iter().map(IpAddr::to_string).collect(),
                ..Default::default()
            },
            remember: false,
            note: None,
        };
        let (host, id, addresses) = node_target(found, node::Inputs::default()).unwrap();
        let endpoint = HubEndpoint::remote(&host, 3100, &addresses, &id, b"")
            .expect("sync should reach the discovered node over its private IPv4 address");
        assert_eq!(endpoint.base(), "https://fixture.local:3100");
    }

    #[test]
    fn no_single_node_is_an_error() {
        assert!(node_target(Resolution::NoneFound, node::Inputs::default()).is_err());
        assert!(node_target(Resolution::Choose { adverts: Vec::new(), gone: None }, node::Inputs::default()).is_err());
        assert_eq!(node_target(Resolution::Refused("no".into()), node::Inputs::default()), Err("no".into()));
    }

    struct SilentBrowser;

    impl node::Browser for SilentBrowser {
        fn browse(&self, _wanted: Option<&node::Node>) -> Vec<node::Advert> {
            Vec::new()
        }
    }

    async fn start_sync_hub(dir: &std::path::Path, ip: IpAddr, label: &str) -> (u16, String, String) {
        let tls_dir = dir.join("tls");
        let names = ragon_web_server::node_tls::names(label, None);
        ragon_web_server::node_tls::ensure(&tls_dir, label, &names).unwrap();
        let ca = std::fs::read_to_string(tls_dir.join(ragon_web_server::node_tls::CA_CERT)).unwrap();
        let tls = ragon_web_server::tls::load(&tls_dir).unwrap().unwrap();
        let listener = tokio::net::TcpListener::bind((ip, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut config = ragon_web_server::server::Config::for_test(dir, dir.join("codex-home"), port);
        config.lan_names = names.into_iter().chain([ip.to_string()]).collect(); // as `ragon web --lan` lists them
        ragon_web_server::sync_store::set_enabled(&config.codex_home, true).unwrap();
        let (_, secret) = ragon_web_server::auth::add_device_of(
            &config.state_dir,
            "remote-client",
            ragon_web_server::auth::DeviceKind::Sync,
        )
        .unwrap();
        let server = ragon_web_server::server::Server::new(config).unwrap();
        tokio::spawn(ragon_web_server::server::serve_with(
            server,
            vec![listener],
            Some(tls),
            std::future::pending(),
        ));
        (port, ca, secret)
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "bug #6693: a Mac has no second IPv4 loopback address")]
    fn remembered_lan_ip_reaches_the_pinned_hub_and_no_other() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let fixture = tempfile::tempdir().unwrap();
            // The fixture certificate covers the standard loopback address, but not this alias.
            let lan_ip = IpAddr::V4(std::net::Ipv4Addr::from(u32::from(std::net::Ipv4Addr::LOCALHOST) + 1));
            let (paired_port, paired_ca, paired_secret) =
                start_sync_hub(&fixture.path().join("paired"), lan_ip, "fixture").await;
            let (foreign_port, _, foreign_secret) =
                start_sync_hub(&fixture.path().join("foreign"), lan_ip, "stranger").await;

            let client_home = fixture.path().join("client-ragon");
            let pin_path = crate::auth::pin::path(&client_home, "fixture-node");
            std::fs::create_dir_all(pin_path.parent().unwrap()).unwrap();
            std::fs::write(&pin_path, &paired_ca).unwrap();

            let named = HubEndpoint::remote(
                "fixture.local", paired_port, &[lan_ip], "fixture-node", paired_ca.as_bytes(),
            ).expect("construct named control endpoint");
            let control = ragon_sync::client::HubClient::with_endpoint(&named, &paired_secret)
                .unwrap().status().await.expect("reach the fixture hub using its certificate name");
            assert_eq!(control["enabled"], serde_json::json!(true));

            let dial = |port: u16, secret: String| {
                let client_home = client_home.clone();
                async move {
                    let endpoint = tokio::task::spawn_blocking(move || -> Result<HubEndpoint, String> {
                        let remembered = node::Node {
                            node: "fixture-node".to_string(),
                            name: "fixture".to_string(),
                            address: lan_ip.to_string(),
                            model_port: 8000,
                            web_port: Some(port),
                            ..Default::default()
                        };
                        let inputs = node::Inputs {
                            bound: Some("fixture-node".to_string()),
                            remembered: Some(remembered),
                            ..Default::default()
                        };
                        let resolution = node::resolve(&inputs, &SilentBrowser);
                        assert!(matches!(resolution, Resolution::LastAddress { .. }), "{resolution:?}");
                        let (host, id, addresses) = node_target(resolution, inputs)?;
                        let os = crate::remote_attach::Host::current().map_err(|err| err.to_string())?;
                        let pin = crate::remote_attach::load_machine_pin(os, &client_home, &id)
                            .map_err(|err| err.to_string())?;
                        HubEndpoint::remote(&host, port, &addresses, &pin.node_id, pin.pem.as_bytes())
                    })
                    .await
                    .unwrap()?;
                    ragon_sync::client::HubClient::with_endpoint(&endpoint, &secret)?.status().await
                }
            };

            let foreign = dial(foreign_port, foreign_secret).await;
            assert!(
                foreign.is_err(),
                "an unrelated leaf at the remembered IP must fail verification: {foreign:?}"
            );

            let status = dial(paired_port, paired_secret).await.unwrap_or_else(|err| {
                panic!("remembered LAN IP {lan_ip} failed against the pinned node certificate: {err}")
            });
            assert_eq!(status["enabled"], serde_json::json!(true));
        });
    }
}
