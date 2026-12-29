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
}
