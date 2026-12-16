//! The control plane's descriptor through the shared code that installs it: the real
//! `sidecars/netbird-server.json`, the real node policy, the setup's switch, the supervisor's plan
//! and the firewall rules the elevated install makes from it (interfaces I1: `confined` = its
//! program blocked inbound and outbound on every profile, reached on loopback only). The Windows
//! read-back of the two rules is the shared owner's; see `confine.rs`.
//!
//! Needs rel11/w-shared's supervisor (PR #522): `cargo test --features shared-confined` with it
//! in ../supervisor. Without the feature this file is empty.
#![cfg(feature = "shared-confined")]

use std::path::PathBuf;

use ragon_remote_node::control_plane::program_name;
use ragon_supervisor::firewall::{Block, SidecarRule};
use ragon_supervisor::sidecar::{Descriptor, Folders, Network, Policy, Settings, Tier};
use ragon_supervisor::sidecar_run::firewall_rules;

const DESCRIPTOR: &str = include_str!("../sidecars/netbird-server.json");
const POLICY: &str = include_str!("../../supervisor/sidecars/policy.json");

fn folders() -> Folders {
    Folders { install: PathBuf::from(r"C:\R"), data_root: PathBuf::from(r"C:\D"), state: PathBuf::from(r"C:\D\node") }
}

fn rules_for(descriptor: &str, switched_on: bool) -> Vec<SidecarRule> {
    let d = Descriptor::parse(descriptor, "netbird-server.json").unwrap();
    let policy = Policy::parse(POLICY, "policy.json").unwrap();
    let settings = Settings::parse(if switched_on { r#"{"netbird-server": {"enabled": true}}"# } else { "{}" }, "sidecars.json").unwrap();
    let mut rules = Vec::new();
    for tier in [Tier::Small, Tier::Large] {
        let plan = d.plan(&policy, &settings, tier, &folders()).unwrap();
        assert_eq!(plan.enabled, switched_on, "off until the setup switches it on");
        rules = firewall_rules(&[plan]);
    }
    rules
}

#[test]
fn the_control_plane_is_installed_confined_both_ways_whether_on_or_off() {
    let d = Descriptor::parse(DESCRIPTOR, "netbird-server.json").unwrap();
    assert_eq!(d.network, Network::Confined);
    for switched_on in [false, true] {
        let rules = rules_for(DESCRIPTOR, switched_on);
        // Exactly the two blocks, for the program the control plane starts, and no LAN port.
        let blocks: Vec<Block> = rules.iter().filter_map(|r| r.block).collect();
        assert_eq!(blocks, Block::BOTH.to_vec(), "{rules:?}");
        assert_eq!(rules.len(), 2, "{rules:?}");
        let program = folders().install.join(program_name(true)).display().to_string();
        for rule in &rules {
            assert_eq!(rule.id, "netbird-server");
            assert_eq!(rule.program, program, "the rule names the program server_command starts");
            assert_eq!(rule.port, 0);
        }
    }
}

#[test]
fn a_descriptor_that_is_not_confined_gets_no_block_either_way() {
    for other in ["local", "outbound"] {
        let open = DESCRIPTOR.replace(r#""network": "confined""#, &format!(r#""network": "{other}""#));
        assert_ne!(open, DESCRIPTOR);
        let rules = rules_for(&open, true);
        assert!(rules.iter().all(|r| r.block.is_none()), "{other}: {rules:?}");
        assert!(!Block::BOTH.iter().all(|b| rules.iter().any(|r| r.block == Some(*b))), "{other}");
    }
}
