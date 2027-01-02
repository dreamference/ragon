//! Properties of the primary's address as the node locator reads and writes it
//! (docs/dev/contracts-and-properties.md, tracker #7362). The release run uses a fixed seed;
//! `RAGON_PROPERTY_SEARCH=wide` searches new examples.

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use ragon_web::node_locator::host_as_url;
use ragon_web::node_locator::host_is_local;
use ragon_web::node_locator::url_host;
use std::net::IpAddr;

fn config() -> ProptestConfig {
    let wide = std::env::var("RAGON_PROPERTY_SEARCH").is_ok_and(|value| value == "wide");
    ProptestConfig {
        cases: if wide { 100_000 } else { 256 },
        rng_seed: if wide {
            RngSeed::Random
        } else {
            RngSeed::Fixed(7362)
        },
        // A failing example is copied into a named test by hand (the rules, "nightly failure").
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

/// An address as a person writes it: a name or an IP address.
fn address() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-z][a-z0-9-]{0,10}(\\.[a-z]{2,5})?",
        any::<IpAddr>().prop_map(|ip| ip.to_string()),
    ]
}

proptest! {
    #![proptest_config(config())]

    /// A configured host with no scheme becomes one URL, which reading again does not change,
    /// and it names this machine exactly when the address is a loopback or any-address.
    #[test]
    fn a_bare_host_becomes_one_stable_url(name in address(), port in proptest::option::of(1u16..)) {
        let typed = match port {
            Some(port) => format!("{}:{port}", url_host(&name)),
            None => url_host(&name),
        };
        let url = host_as_url(&typed);
        let start = format!("http://{}:", url_host(&name));
        prop_assert!(url.starts_with(&start), "{typed} -> {url}");
        if let Some(port) = port {
            prop_assert_eq!(&url, &format!("{start}{port}"));
        }
        prop_assert_eq!(host_as_url(&url), url.clone());
        let here = name == "localhost"
            || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified());
        prop_assert_eq!(host_is_local(&url), here);
    }
}
