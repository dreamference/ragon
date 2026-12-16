//! The control plane's descriptor through the shared code that installs it: the real
//! `sidecars/netbird-server.json`, the real node policy, the setup's switch, the supervisor's plan
//! and the firewall rules the elevated install makes from it (interfaces I1: `confined` = its
//! program blocked inbound and outbound on every profile, reached on loopback only). The Windows
//! read-back of the two rules is the shared owner's; see `confine.rs`. On Windows, `box_proof`
//! (ignored, elevated) makes the rules on the real firewall and reads the runtime proof back through
//! `confine::prove`, with either block switched off as well.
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

/// The rules the elevated install makes for `descriptor` on each tier, in tier order.
fn rules_for(descriptor: &str, switched_on: bool, install: &Folders) -> Vec<(Tier, Vec<SidecarRule>)> {
    let d = Descriptor::parse(descriptor, "netbird-server.json").unwrap();
    let policy = Policy::parse(POLICY, "policy.json").unwrap();
    let settings = Settings::parse(if switched_on { r#"{"netbird-server": {"enabled": true}}"# } else { "{}" }, "sidecars.json").unwrap();
    [Tier::Small, Tier::Large]
        .into_iter()
        .map(|tier| {
            let plan = d.plan(&policy, &settings, tier, install).unwrap();
            assert_eq!(plan.enabled, switched_on, "off until the setup switches it on");
            (tier, firewall_rules(&[plan]))
        })
        .collect()
}

#[test]
fn the_control_plane_is_installed_confined_both_ways_whether_on_or_off() {
    let d = Descriptor::parse(DESCRIPTOR, "netbird-server.json").unwrap();
    assert_eq!(d.network, Network::Confined);
    let program = folders().install.join(program_name(true)).display().to_string();
    for switched_on in [false, true] {
        // Each tier on its own: exactly the two blocks, for the program the control plane starts,
        // and no LAN port.
        for (tier, rules) in rules_for(DESCRIPTOR, switched_on, &folders()) {
            let blocks: Vec<Block> = rules.iter().filter_map(|r| r.block).collect();
            assert_eq!(blocks, Block::BOTH.to_vec(), "{tier:?}, on {switched_on}: {rules:?}");
            assert_eq!(rules.len(), 2, "{tier:?}, on {switched_on}: {rules:?}");
            for rule in &rules {
                assert_eq!(rule.id, "netbird-server", "{tier:?}");
                assert_eq!(rule.program, program, "{tier:?}: the rule names the program server_command starts");
                assert_eq!(rule.port, 0, "{tier:?}");
            }
        }
    }
}

#[test]
fn a_descriptor_that_is_not_confined_gets_no_block_either_way() {
    for other in ["local", "outbound"] {
        let open = DESCRIPTOR.replace(r#""network": "confined""#, &format!(r#""network": "{other}""#));
        assert_ne!(open, DESCRIPTOR);
        for (tier, rules) in rules_for(&open, true, &folders()) {
            assert!(rules.iter().all(|r| r.block.is_none()), "{other}, {tier:?}: {rules:?}");
        }
    }
}

/// Box proof W7-1b (elevated Windows, no installed node): the real descriptor's rules made on the
/// real Windows Firewall by the shared install, then the runtime proof read back from it. Ignored;
/// the proof row runs them in order: `cargo test --features shared-confined --test
/// confined_descriptor -- --ignored --nocapture --test-threads 1 box_proof::`.
#[cfg(windows)]
mod box_proof {
    use super::*;
    use ragon_remote_node::confine;
    use std::path::Path;
    use std::process::Command;

    /// A service name of the proof's own: `apply_sidecars` replaces every rule under its prefix.
    const SERVICE: &str = "ragon-w7b-proof";
    const INSTALL: &str = r"C:\rfp\w7b\install";
    const PROBE: &str = "https://github.com/";

    fn install() -> Folders {
        Folders { install: PathBuf::from(INSTALL), data_root: PathBuf::from(r"C:\rfp\w7b\data"), state: PathBuf::from(r"C:\rfp\w7b\data\node") }
    }

    fn program() -> String {
        install().install.join(program_name(true)).display().to_string()
    }

    fn rules() -> Vec<SidecarRule> {
        rules_for(DESCRIPTOR, false, &install()).remove(0).1
    }

    fn powershell(script: &str) -> String {
        let out = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", script]).output().unwrap();
        assert!(out.status.success(), "{script}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Every rule under the proof's prefix as `direction|action|enabled|profile|protocol|remote
    /// address|program`, sorted, lower case (the firewall may spell the drive %SystemDrive%).
    fn read_back() -> Vec<String> {
        let script = format!(
            "Get-NetFirewallRule -ErrorAction SilentlyContinue | Where-Object {{ $_.Name.StartsWith('Ragon-Node-{SERVICE}-SC-') }} | \
             ForEach-Object {{ '{{0}}|{{1}}|{{2}}|{{3}}|{{4}}|{{5}}|{{6}}' -f $_.Direction, $_.Action, $_.Enabled, $_.Profile, \
             ($_ | Get-NetFirewallPortFilter).Protocol, (($_ | Get-NetFirewallAddressFilter).RemoteAddress -join ','), \
             ($_ | Get-NetFirewallApplicationFilter).Program }} | Sort-Object"
        );
        powershell(&script).lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| l.to_lowercase().replace("%systemdrive%", "c:")).collect()
    }

    fn expected() -> Vec<String> {
        ["Inbound", "Outbound"].iter().map(|d| format!("{d}|Block|True|Any|Any|Any|{}", program()).to_lowercase()).collect()
    }

    fn set_enabled(direction: &str, on: bool) {
        powershell(&format!(
            "Get-NetFirewallRule -Name 'Ragon-Node-{SERVICE}-SC-netbird-server-block-{direction}.*' | {}-NetFirewallRule",
            if on { "Enable" } else { "Disable" }
        ));
    }

    /// Whether `exe` (curl) reaches the internet.
    fn reaches(exe: &str) -> bool {
        Command::new(exe).args(["-sS", "-o", "NUL", "--max-time", "20", PROBE]).status().unwrap().success()
    }

    fn system_curl() -> String {
        format!("{}\\System32\\curl.exe", std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string()))
    }

    /// The program is a copy of System32's curl.exe where the control plane's server would be: the
    /// rules are by program path, and curl shows whether the block holds.
    #[test]
    #[ignore = "W7-1b box proof: elevated Windows, makes firewall rules"]
    fn box_1_the_install_makes_both_blocks_and_the_proof_reads_them_back() {
        assert_eq!(read_back(), Vec::<String>::new(), "rules of an earlier run are still there: run the cleanup first");
        std::fs::create_dir_all(INSTALL).unwrap();
        std::fs::copy(system_curl(), program()).unwrap();
        let before = confine::prove(Path::new(&program())).unwrap_err();
        println!("before the rules: {before}");
        assert!(reaches(&program()), "before the rules the probe program must reach {PROBE}, or the proof proves nothing");
        ragon_supervisor::firewall::apply_sidecars(SERVICE, &rules()).unwrap();
        ragon_supervisor::firewall::apply_sidecars(SERVICE, &rules()).unwrap();
        assert_eq!(read_back(), expected(), "made twice (a restart): still exactly the two");
        assert!(!reaches(&program()), "the confined program reached {PROBE} through the block");
        assert!(reaches(&system_curl()), "the block must name only the confined program");
        let proof = confine::prove(Path::new(&program())).unwrap();
        println!("W7-1b: proven: {}", proof.how());
    }

    #[test]
    #[ignore = "W7-1b box proof: elevated Windows, after box_1"]
    fn box_2_either_block_switched_off_refuses_the_first_start() {
        assert_eq!(read_back(), expected(), "run box_1 first");
        for direction in ["inbound", "outbound"] {
            set_enabled(direction, false);
            let refused = confine::prove(Path::new(&program())).unwrap_err();
            set_enabled(direction, true);
            println!("W7-1b: {direction} off: {refused}");
            assert!(refused.contains(direction), "{refused}");
            assert!(confine::prove(Path::new(&program())).is_ok(), "{direction} back on");
        }
    }

    #[test]
    #[ignore = "W7-1b box proof: elevated Windows, after box_2"]
    fn box_3_the_node_rules_removal_takes_the_blocks_and_the_proof_away() {
        assert_eq!(read_back(), expected(), "run box_1 first");
        ragon_supervisor::firewall::remove(SERVICE).unwrap();
        assert_eq!(read_back(), Vec::<String>::new());
        assert!(confine::prove(Path::new(&program())).is_err());
        assert!(reaches(&program()), "with the rules gone the program reaches {PROBE} again");
        println!("W7-1b: rules removed, the proof refuses, the program reaches out again");
    }
}
