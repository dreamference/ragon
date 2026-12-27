//! Proof that a `confined` sidecar's program (interfaces I1) cannot be reached from off this host
//! and reaches nothing off it, read from what the system has in force, never from text a caller
//! hands in: [`prove`] is the only way to a [`Confined`].
//!
//! - Windows: the active firewall policy (the `ActiveStore`, what is in force, Group Policy
//!   included) must hold, for exactly this program, an enabled Block rule of the shared install
//!   (`Ragon-Node-<service>-SC-<id>-block-<inbound|outbound>.<run>`, `server install` /
//!   `server sidecar firewall` / `server sidecar prepare`) in each direction, on every profile,
//!   with no condition that narrows it; the firewall service must run, every profile must have
//!   the firewall on, and no enabled allow rule may override block rules (an authenticated
//!   bypass). Loopback is not filtered, so the node still reaches the program.
//! - Linux: the process's own network namespace (`/proc/self/net/dev`) has the loopback
//!   interface alone (how a confined program runs under `bwrap --unshare-net`).
//! - Elsewhere there is no check, and nothing is proven.

use std::path::Path;

/// Evidence that a program is confined; made only by [`prove`] from the system's own read-back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confined {
    how: String,
}

impl Confined {
    /// What confines it, for the console (on Windows the rules' names).
    pub fn how(&self) -> &str {
        &self.how
    }
}

/// Whether `program` is confined on this system, read back from what is in force: on Windows the
/// active firewall policy for `program` (its two blocks), on Linux this process's network
/// namespace (`program` is not needed there: the namespace confines every process in it).
pub fn prove(program: &Path) -> Result<Confined, String> {
    #[cfg(windows)]
    {
        judge(program, &read_back()?)
    }
    #[cfg(target_os = "linux")]
    {
        let _ = program;
        by_namespace(&std::fs::read_to_string("/proc/self/net/dev").map_err(|e| format!("/proc/self/net/dev: {e}"))?)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err(format!("{}: this system has no confinement check", program.display()))
    }
}

/// From `/proc/self/net/dev`: confined when loopback is the only interface.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn by_namespace(net_dev: &str) -> Result<Confined, String> {
    let interfaces: Vec<&str> = net_dev
        .lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(name, _)| name.trim())
        .filter(|name| !name.is_empty() && !name.contains('|'))
        .collect();
    match interfaces.as_slice() {
        ["lo"] => Ok(Confined { how: "a network namespace with only loopback".into() }),
        [] => Err("no network interfaces were listed".into()),
        others => Err(format!("this network namespace has interfaces besides loopback: {}", others.join(", "))),
    }
}

/// The read-back, as one JSON object: the firewall service's state, each profile's switch, every
/// sidecar block rule of the active policy with its filters, and how many enabled allow rules
/// override block rules (one query over every rule's security filter, then the few that override).
/// Read-only; a read the account is refused fails the script, so it fails closed with the reason.
#[cfg_attr(not(windows), allow(dead_code))]
const READ_BACK: &str = "$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; \
    $fw = [string](Get-Service -Name MpsSvc).Status; \
    $profiles = @(Get-NetFirewallProfile -PolicyStore ActiveStore | ForEach-Object { [pscustomobject]@{ Name = [string]$_.Name; Enabled = [string]$_.Enabled } }); \
    $rules = @(Get-NetFirewallRule -PolicyStore ActiveStore | Where-Object { $_.Name -like 'Ragon-Node-*-SC-*-block-*' } | ForEach-Object { \
      $a = $_ | Get-NetFirewallApplicationFilter; $q = $_ | Get-NetFirewallPortFilter; $d = $_ | Get-NetFirewallAddressFilter; \
      $t = $_ | Get-NetFirewallInterfaceTypeFilter; $i = $_ | Get-NetFirewallInterfaceFilter; $s = $_ | Get-NetFirewallServiceFilter; \
      [pscustomobject]@{ Name = [string]$_.Name; Enabled = [string]$_.Enabled; Direction = [string]$_.Direction; Action = [string]$_.Action; Profile = [string]$_.Profile; \
        Program = [string]$a.Program; Package = [string]$a.Package; Protocol = [string]$q.Protocol; LocalPort = [string]($q.LocalPort -join ','); RemotePort = [string]($q.RemotePort -join ','); \
        LocalAddress = [string]($d.LocalAddress -join ','); RemoteAddress = [string]($d.RemoteAddress -join ','); InterfaceType = [string]$t.InterfaceType; \
        Interface = [string]($i.InterfaceAlias -join ','); Service = [string]$s.Service } }); \
    $overrides = @(Get-NetFirewallSecurityFilter -PolicyStore ActiveStore -All | Where-Object { $_.OverrideBlockRules } | Get-NetFirewallRule | Where-Object { [string]$_.Enabled -eq 'True' -and [string]$_.Action -eq 'Allow' }).Count; \
    ConvertTo-Json -Compress -Depth 4 -InputObject ([pscustomobject]@{ Firewall = $fw; Profiles = $profiles; Rules = $rules; Overrides = $overrides })";

#[cfg(windows)]
fn read_back() -> Result<String, String> {
    let out = std::process::Command::new(ragon_safegit::programs::powershell())
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", READ_BACK])
        .output()
        .map_err(|e| format!("the firewall read-back: powershell: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).split_whitespace().collect::<Vec<_>>().join(" ");
        return Err(format!("the firewall read-back failed ({}): {why}", out.status));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The filter fields a confining block must leave unset ("Any"), with their names for a refusal.
#[cfg_attr(not(windows), allow(dead_code))]
const OPEN_FILTERS: [&str; 9] = ["Protocol", "LocalPort", "RemotePort", "LocalAddress", "RemoteAddress", "InterfaceType", "Interface", "Service", "Package"];

/// A Windows path as the firewall compares it: no `\\?\` prefix, backslashes, any case.
#[cfg_attr(not(windows), allow(dead_code))]
fn path_key(path: &str) -> String {
    let path = path.trim();
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    path.replace('/', "\\").to_lowercase()
}

/// The decision on a read-back ([`READ_BACK`]'s JSON): every condition in the module text, each
/// failing closed (a field that is missing or reads otherwise refuses).
#[cfg_attr(not(windows), allow(dead_code))]
fn judge(program: &Path, read_back: &str) -> Result<Confined, String> {
    let v = crate::json::parse(read_back.trim()).map_err(|e| format!("the firewall read-back cannot be read: {e}"))?;
    let text = |v: &crate::json::Value, key: &str| v.get(key).and_then(|x| x.as_str()).unwrap_or("").to_string();
    // ConvertTo-Json writes a list of one as the object alone.
    let list = |key: &str| -> Vec<crate::json::Value> {
        match v.get(key) {
            Some(crate::json::Value::Array(items)) => items.clone(),
            Some(crate::json::Value::Object(o)) => vec![crate::json::Value::Object(o.clone())],
            _ => Vec::new(),
        }
    };
    let shown = program.display().to_string();
    let firewall = text(&v, "Firewall");
    if firewall != "Running" {
        return Err(format!("{shown} is not confined: the firewall service (MpsSvc) is {:?}, not running", firewall));
    }
    let profiles = list("Profiles");
    for name in ["Domain", "Private", "Public"] {
        match profiles.iter().find(|p| text(p, "Name") == name) {
            Some(p) if text(p, "Enabled") == "True" => {}
            Some(_) => return Err(format!("{shown} is not confined: the firewall is off on the {name} profile")),
            None => return Err(format!("{shown} is not confined: the {name} profile's firewall state was not read")),
        }
    }
    match v.get("Overrides").and_then(|x| x.as_u64()) {
        Some(0) => {}
        Some(n) => return Err(format!("{shown} is not confined: {n} enabled allow rule(s) override block rules")),
        None => return Err(format!("{shown} is not confined: the rules that override blocks were not counted")),
    }
    let want = path_key(&shown);
    let rules = list("Rules");
    let mut held = Vec::new();
    for (direction, key) in [("Inbound", "-block-inbound."), ("Outbound", "-block-outbound.")] {
        let mut why_not = Vec::new();
        let good = rules.iter().filter(|r| text(r, "Name").contains(key) && path_key(&text(r, "Program")) == want).find(|r| {
            let name = text(r, "Name");
            let mut wrong: Vec<String> = Vec::new();
            for (field, expected) in [("Enabled", "True"), ("Direction", direction), ("Action", "Block"), ("Profile", "Any")] {
                if text(r, field) != expected {
                    wrong.push(format!("{field} {:?}", text(r, field)));
                }
            }
            for field in OPEN_FILTERS {
                let value = text(r, field);
                // The application filter's package is empty when unset; every other filter says Any.
                let open = value == "Any" || (field == "Package" && value.is_empty());
                if !open {
                    wrong.push(format!("{field} {value:?}"));
                }
            }
            if !wrong.is_empty() {
                why_not.push(format!("{name}: {}", wrong.join(", ")));
            }
            wrong.is_empty()
        });
        match good {
            Some(rule) => held.push(text(rule, "Name")),
            None if why_not.is_empty() => return Err(format!("{shown} is not confined: no {} block rule for it is in force", direction.to_lowercase())),
            None => return Err(format!("{shown} is not confined: its {} block does not hold ({})", direction.to_lowercase(), why_not.join("; "))),
        }
    }
    Ok(Confined { how: format!("the firewall blocks {} (inbound and outbound, every profile, in force)", held.join(" and ")) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NET_DEV: &str = "Inter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n";
    const LO: &str = "    lo:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n";

    #[test]
    fn only_a_namespace_with_loopback_alone_is_confined() {
        let eth = "  eno1: 123 4 0 0 0 0 0 0 567 8 0 0 0 0 0 0\n";
        assert_eq!(by_namespace(&format!("{NET_DEV}{LO}")).unwrap().how(), "a network namespace with only loopback");
        let open = by_namespace(&format!("{NET_DEV}{LO}{eth}")).unwrap_err();
        assert!(open.contains("eno1"), "{open}");
        assert!(by_namespace(NET_DEV).is_err());
    }

    const PROGRAM: &str = r"C:\Program Files\Ragon\current\bin\netbird-server.exe";

    fn rule(direction: &str, change: &[(&str, &str)]) -> String {
        let mut fields: Vec<(String, String)> = [
            ("Name", format!("Ragon-Node-ragon-node-SC-netbird-server-block-{}.0a1b2c3d", direction.to_lowercase())),
            ("Enabled", "True".into()),
            ("Direction", direction.into()),
            ("Action", "Block".into()),
            ("Profile", "Any".into()),
            ("Program", PROGRAM.into()),
            ("Package", String::new()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .chain(OPEN_FILTERS.iter().filter(|f| **f != "Package").map(|f| (f.to_string(), "Any".to_string())))
        .collect();
        for (k, v) in change {
            fields.iter_mut().find(|(f, _)| f == k).unwrap().1 = v.to_string();
        }
        let body: Vec<String> = fields.iter().map(|(k, v)| format!("{k:?}:{v:?}")).collect();
        format!("{{{}}}", body.join(","))
    }

    fn read_back(firewall: &str, off: &str, overrides: u32, rules: &[String]) -> String {
        let profiles: Vec<String> = ["Domain", "Private", "Public"]
            .iter()
            .map(|p| format!(r#"{{"Name":"{p}","Enabled":"{}"}}"#, if *p == off { "False" } else { "True" }))
            .collect();
        format!(r#"{{"Firewall":"{firewall}","Profiles":[{}],"Rules":[{}],"Overrides":{overrides}}}"#, profiles.join(","), rules.join(","))
    }

    /// The decision on the read-back: both blocks in force prove it; each single thing that would
    /// let a connection through refuses, naming it.
    #[test]
    fn both_blocks_in_force_prove_it_and_each_gap_refuses() {
        let program = Path::new(PROGRAM);
        let both = [rule("Inbound", &[]), rule("Outbound", &[])];
        let ok = judge(program, &read_back("Running", "", 0, &both)).unwrap();
        assert!(ok.how().contains("SC-netbird-server-block-inbound.0a1b2c3d and Ragon-Node-ragon-node-SC-netbird-server-block-outbound.0a1b2c3d"), "{}", ok.how());
        // The path as the caller may hold it: another case, a verbatim prefix.
        let verbatim = format!(r"\\?\{}", PROGRAM.to_uppercase());
        assert!(judge(Path::new(&verbatim), &read_back("Running", "", 0, &both)).is_ok());
        let refused = |rules: &[String], firewall: &str, off: &str, overrides: u32| judge(program, &read_back(firewall, off, overrides, rules)).unwrap_err();
        assert!(refused(&[both[0].clone()], "Running", "", 0).contains("no outbound block rule"));
        assert!(refused(&[both[1].clone()], "Running", "", 0).contains("no inbound block rule"));
        assert!(refused(&[], "Running", "", 0).contains("no inbound block rule"));
        let disabled = refused(&[both[0].clone(), rule("Outbound", &[("Enabled", "False")])], "Running", "", 0);
        assert!(disabled.contains("outbound block does not hold") && disabled.contains("Enabled \"False\""), "{disabled}");
        for (field, value) in [
            ("RemoteAddress", "LocalSubnet"),
            ("RemotePort", "443"),
            ("Protocol", "TCP"),
            ("InterfaceType", "Wireless"),
            ("Interface", "Ethernet 2"),
            ("Service", "netbird"),
            ("Package", "S-1-15-2-1"),
            ("Profile", "Public"),
            ("Action", "Allow"),
        ] {
            let narrowed = refused(&[rule("Inbound", &[(field, value)]), both[1].clone()], "Running", "", 0);
            assert!(narrowed.contains("inbound block does not hold") && narrowed.contains(field), "{field}: {narrowed}");
        }
        // A rule for another program does not count.
        let other = rule("Outbound", &[("Program", r"C:\Other\netbird-server.exe")]);
        assert!(refused(&[both[0].clone(), other], "Running", "", 0).contains("no outbound block rule"));
        // A good rule beside a bad one holds.
        assert!(judge(program, &read_back("Running", "", 0, &[rule("Inbound", &[("Enabled", "False")]), both[0].clone(), both[1].clone()])).is_ok());
        // The firewall itself.
        for off in ["Domain", "Private", "Public"] {
            assert!(refused(&both, "Running", off, 0).contains(&format!("off on the {off} profile")));
        }
        assert!(refused(&both, "Stopped", "", 0).contains("MpsSvc"));
        assert!(refused(&both, "Running", "", 2).contains("2 enabled allow rule(s) override block rules"));
        // Fail closed on what was not read.
        let no_public = read_back("Running", "", 0, &both).replace(r#",{"Name":"Public","Enabled":"True"}"#, "");
        assert!(judge(program, &no_public).unwrap_err().contains("Public profile's firewall state was not read"));
        assert!(judge(program, &read_back("Running", "", 0, &both).replace(r#","Overrides":0"#, "")).unwrap_err().contains("not counted"));
        assert!(judge(program, "").unwrap_err().contains("cannot be read"));
        // ConvertTo-Json writes a list of one as the object itself.
        let single = format!(r#"{{"Firewall":"Running","Profiles":[{{"Name":"Domain","Enabled":"True"}},{{"Name":"Private","Enabled":"True"}},{{"Name":"Public","Enabled":"True"}}],"Rules":{},"Overrides":0}}"#, both[0]);
        assert!(judge(program, &single).unwrap_err().contains("no outbound block rule"));
    }

    /// The update keeps a version at a path of its own, with a copy of each rule under the name
    /// `Ragon-Node-Kept-<version>-<name>` (ragon-rs/update-rollback/src/firewall.rs, tracker #217).
    #[test]
    fn the_copies_for_a_kept_version_prove_its_sidecar() {
        let program = r"C:\Program Files\Ragon-Generations\0.9.12\node\bin\netbird-server.exe";
        let name = |direction: &str| format!("Ragon-Node-Kept-0.9.12-Ragon-Node-ragon-node-SC-netbird-server-block-{direction}.0a1b2c3d");
        let copy = |direction: &str| rule(direction, &[("Name", &name(&direction.to_lowercase())), ("Program", program)]);
        let copies = [copy("Inbound"), copy("Outbound")];
        assert!(judge(Path::new(program), &read_back("Running", "", 0, &copies)).is_ok());
        // The read-back finds them, and making the installed version's rules afresh leaves them.
        let (_, pattern) = READ_BACK.split_once("$_.Name -like '").unwrap();
        let mut parts = pattern.split_once('\'').unwrap().0.split('*');
        let mut rest = name("inbound");
        rest = rest.strip_prefix(parts.next().unwrap()).unwrap().to_string();
        for part in parts {
            rest = rest.split_once(part).unwrap_or_else(|| panic!("{part} is not in {rest}")).1.to_string();
        }
        assert!(!name("inbound").starts_with(&crate::firewall::sidecar_rule_prefix("ragon-node")));
    }

    /// The read-back reads the active store only, never changes anything, and does not hide a
    /// refused read (an access error fails it instead of reading as "no rule").
    #[test]
    fn the_read_back_reads_what_is_in_force_and_changes_nothing() {
        assert_eq!(READ_BACK.matches("-PolicyStore ActiveStore").count(), 3, "{READ_BACK}");
        for verb in ["New-", "Set-", "Remove-", "Enable-", "Disable-", "Rename-", "Copy-"] {
            assert!(!READ_BACK.contains(verb), "{verb} in {READ_BACK}");
        }
        assert!(!READ_BACK.contains("SilentlyContinue }") && !READ_BACK.contains("-ErrorAction SilentlyContinue"), "{READ_BACK}");
        assert!(READ_BACK.starts_with("$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue';"));
    }

    /// The real path on Linux: this process, on the host, is refused (the host has interfaces
    /// besides loopback); the same test binary rerun in a network namespace of its own
    /// (`bwrap --unshare-net`) proves it.
    #[cfg(target_os = "linux")]
    #[test]
    fn prove_refuses_on_the_host_and_proves_in_a_loopback_namespace() {
        let program = Path::new("/opt/ragon/netbird-server");
        let host = prove(program).unwrap_err();
        assert!(host.contains("interfaces besides loopback"), "{host}");
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new("bwrap")
            .args(["--unshare-net", "--dev-bind", "/", "/"])
            .arg(&exe)
            .args(["--exact", "confine::tests::inside_a_loopback_namespace", "--include-ignored", "--test-threads=1"])
            .output()
            .expect("bwrap (bubblewrap) runs this test's namespace half: install it");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && stdout.contains("1 passed"), "{stdout}{}", String::from_utf8_lossy(&out.stderr));
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "run by prove_refuses_on_the_host_and_proves_in_a_loopback_namespace inside bwrap --unshare-net"]
    fn inside_a_loopback_namespace() {
        assert_eq!(prove(Path::new("/opt/ragon/netbird-server")).unwrap().how(), "a network namespace with only loopback");
    }

    /// Elevated (a box proof): the shared install's two blocks for a program prove it from the
    /// active policy; with the outbound one gone it is refused.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs an administrator: run by the box proof of the confinement read-back"]
    fn the_installed_blocks_prove_it_and_one_missing_refuses() {
        use crate::firewall::{Block, SidecarRule, apply_sidecars, remove};
        let service = format!("ragon-test-conf-{}", std::process::id());
        let program = r"C:\Windows\System32\notepad.exe";
        let block = |b: Block| SidecarRule { id: "netbird-server".into(), port_name: b.key().into(), program: program.into(), port: 0, block: Some(b) };
        apply_sidecars(&service, &[block(Block::Inbound), block(Block::Outbound)]).unwrap();
        let proven = prove(Path::new(program));
        apply_sidecars(&service, &[block(Block::Inbound)]).unwrap();
        let half = prove(Path::new(program));
        apply_sidecars(&service, &[]).unwrap();
        remove(&service).unwrap();
        let proven = proven.unwrap();
        assert!(proven.how().contains(&service) && proven.how().contains("block-outbound"), "{}", proven.how());
        assert!(half.unwrap_err().contains("no outbound block rule"));
    }

    /// Unelevated (a box proof, run as a plain user and as a service account): the read-back needs
    /// no administrator. RAGON_TEST_CONFINED_PROGRAM names a program whose blocks the elevated
    /// `server sidecar prepare` made.
    #[cfg(windows)]
    #[test]
    #[ignore = "run by the box proof of the confinement read-back, unelevated"]
    fn the_read_back_needs_no_administrator() {
        let program = std::env::var("RAGON_TEST_CONFINED_PROGRAM").expect("RAGON_TEST_CONFINED_PROGRAM");
        let proven = prove(Path::new(&program)).unwrap();
        println!("{}", proven.how());
    }
}
