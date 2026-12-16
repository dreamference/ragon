//! Proof that the control plane cannot be reached from off this host, required before its first
//! start (the one that may hand out the owner's token).
//!
//! NetBird 0.80.0's combined server listens on `:<port>` on every address, whatever host its
//! configuration names (measured, control_plane.rs), and `/api/setup` answers anyone until the
//! owner exists. The descriptor declares the port loopback; that holds only while something
//! outside the server keeps other hosts away. On Linux the Python control plane runs it in a
//! container on an internal network; natively it is one of:
//!
//! - Windows: an enabled Windows Firewall rule that blocks inbound traffic to the server's
//!   program on every profile and is not narrowed by any other condition: every protocol, local
//!   and remote port and address, interface, interface type, service and user is `Any`. The
//!   firewall must be on for every profile. A rule narrowed to one port, address or interface
//!   leaves the wildcard listeners open elsewhere, so it proves nothing. The rule is the shared
//!   firewall code's (rel11-w-shared); this only reads it, through `Get-NetFirewall*`, whose
//!   enumerations are printed by name, so the answer does not depend on the system's language.
//! - Anywhere: a network namespace with only the loopback interface (how the integration test
//!   runs, `bwrap --unshare-net`).
//!
//! Without one, [`Confined`] cannot be made, so neither the first start's setup switch
//! ([`crate::control_plane::server_command`]) nor [`crate::management::first_setup`] is reachable:
//! the setup fails closed.

use std::path::Path;

/// Evidence that the control plane is confined; made only by the checks below.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confined {
    how: String,
}

impl Confined {
    /// What confines it, for the console.
    pub fn how(&self) -> &str {
        &self.how
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Confined {
        Confined { how: "a unit test".to_string() }
    }
}

/// From `/proc/self/net/dev`: confined when loopback is the only interface.
pub fn by_namespace(net_dev: &str) -> Result<Confined, String> {
    let interfaces: Vec<&str> = net_dev.lines().filter_map(|line| line.split_once(':')).map(|(name, _)| name.trim()).filter(|name| !name.is_empty() && !name.contains('|')).collect();
    match interfaces.as_slice() {
        ["lo"] => Ok(Confined { how: "a network namespace with only loopback".to_string() }),
        [] => Err("no network interfaces were listed".to_string()),
        others => Err(format!("this network namespace has interfaces besides loopback: {}", others.join(", "))),
    }
}

/// PowerShell that prints, as JSON, the firewall's state per profile and every rule naming
/// `program`. Single quotes in the path are doubled (PowerShell's own escaping).
pub fn firewall_query(program: &Path) -> Vec<String> {
    let program = program.display().to_string().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; $p='{program}'; \
         $profiles=@(Get-NetFirewallProfile -PolicyStore ActiveStore | ForEach-Object {{ [pscustomobject]@{{Name=\"$($_.Name)\";Enabled=\"$($_.Enabled)\"}} }}); \
         $rules=@(Get-NetFirewallApplicationFilter -PolicyStore ActiveStore -Program $p -ErrorAction SilentlyContinue | Get-NetFirewallRule -PolicyStore ActiveStore | ForEach-Object {{ \
         $f=$_ | Get-NetFirewallApplicationFilter; $o=$_ | Get-NetFirewallPortFilter; $a=$_ | Get-NetFirewallAddressFilter; \
         $i=$_ | Get-NetFirewallInterfaceFilter; $t=$_ | Get-NetFirewallInterfaceTypeFilter; $s=$_ | Get-NetFirewallServiceFilter; $u=$_ | Get-NetFirewallSecurityFilter; \
         [pscustomobject]@{{Enabled=\"$($_.Enabled)\";Direction=\"$($_.Direction)\";Action=\"$($_.Action)\";Profile=\"$($_.Profile)\";Program=[Environment]::ExpandEnvironmentVariables(\"$($f.Program)\"); \
         Package=\"$($f.Package)\";Protocol=\"$($o.Protocol)\";LocalPort=\"$($o.LocalPort)\";RemotePort=\"$($o.RemotePort)\";IcmpType=\"$($o.IcmpType)\"; \
         LocalAddress=\"$($a.LocalAddress)\";RemoteAddress=\"$($a.RemoteAddress)\";InterfaceAlias=\"$($i.InterfaceAlias)\";InterfaceType=\"$($t.InterfaceType)\";Service=\"$($s.Service)\"; \
         LocalUser=\"$($u.LocalUser)\";RemoteUser=\"$($u.RemoteUser)\";RemoteMachine=\"$($u.RemoteMachine)\"}} }}); \
         ConvertTo-Json -Compress -Depth 3 -InputObject @{{profiles=$profiles;rules=$rules}}"
    );
    ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", &script].iter().map(|arg| arg.to_string()).collect()
}

/// Every condition of a rule besides its program: each must be `Any`, or the rule blocks only part
/// of what reaches the server. An unknown or missing field counts as narrowed.
pub const UNNARROWED: [&str; 11] =
    ["Protocol", "LocalPort", "RemotePort", "LocalAddress", "RemoteAddress", "InterfaceAlias", "InterfaceType", "Service", "LocalUser", "RemoteUser", "RemoteMachine"];

/// From [`firewall_query`]'s answer: confined when the firewall is on for Domain, Private and
/// Public, and one enabled inbound Block rule for exactly `program` covers all three with no other
/// condition ([`UNNARROWED`], and no app package).
pub fn by_firewall(answer: &str, program: &Path) -> Result<Confined, String> {
    use ragon_supervisor::json::{self, Value};
    let answer = json::parse(answer.trim()).map_err(|_| "the firewall's answer could not be read".to_string())?;
    let field = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let list = |key: &str| answer.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    const PROFILES: [&str; 3] = ["Domain", "Private", "Public"];
    let profiles = list("profiles");
    for name in PROFILES {
        let on = profiles.iter().any(|p| field(p, "Name") == name && field(p, "Enabled") == "True");
        if !on {
            return Err(format!("Windows Firewall is not on for the {name} profile"));
        }
    }
    let wanted = program.display().to_string();
    let covers = |profile: &str| profile == "Any" || PROFILES.iter().all(|name| profile.split(',').any(|p| p.trim() == *name));
    let blocks = list("rules").iter().any(|rule| {
        field(rule, "Enabled") == "True"
            && field(rule, "Direction") == "Inbound"
            && field(rule, "Action") == "Block"
            && covers(&field(rule, "Profile"))
            && field(rule, "Program").eq_ignore_ascii_case(&wanted)
            && field(rule, "Package").is_empty()
            && UNNARROWED.iter().all(|key| field(rule, key) == "Any")
    });
    if blocks {
        Ok(Confined { how: "a Windows Firewall rule blocking inbound traffic to the control plane on every profile".to_string() })
    } else {
        Err(format!("no enabled Windows Firewall rule blocks all inbound traffic to {wanted} on every profile without other conditions"))
    }
}

/// The check for this system: the firewall on Windows, the network namespace elsewhere.
pub fn prove(program: &Path) -> Result<Confined, String> {
    if cfg!(windows) {
        let argv = firewall_query(program);
        let output = std::process::Command::new(&argv[0]).args(&argv[1..]).output().map_err(|error| format!("the firewall could not be asked: {error}"))?;
        if !output.status.success() {
            return Err("the firewall could not be asked".to_string());
        }
        by_firewall(&String::from_utf8_lossy(&output.stdout), program)
    } else {
        by_namespace(&std::fs::read_to_string("/proc/self/net/dev").map_err(|error| format!("/proc/self/net/dev: {error}"))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NET_DEV: &str = "Inter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n";

    /// The real Windows path, read-only: the query runs against this machine's firewall, its answer
    /// is parsed, and a program no rule names is refused for that reason (not for an unreadable
    /// answer). The accepting side needs an elevated block rule: box proof W7-1b.
    #[cfg(windows)]
    #[test]
    fn the_real_firewall_refuses_a_program_no_rule_names() {
        let program = std::env::temp_dir().join(format!("ragon-confine-{}", std::process::id())).join("netbird-server.exe");
        let refused = prove(&program).unwrap_err();
        assert!(refused.contains("no enabled Windows Firewall rule blocks") || refused.contains("is not on for the"), "{refused}");
    }

    /// Box proof W7-1b, elevated, on a Windows node: `RAGON_W7_CONFINE_PROGRAM` names a program
    /// that the proof gave one rule, and `RAGON_W7_CONFINE_EXPECT` says what that rule is: `block`
    /// (inbound Block, every profile, nothing else) must prove confinement, `narrowed` (the same
    /// rule limited to one port) must not.
    #[cfg(windows)]
    #[test]
    #[ignore = "box proof W7-1b: needs an elevated firewall rule"]
    fn an_elevated_block_rule_proves_confinement_and_a_narrowed_one_does_not() {
        let program = std::env::var("RAGON_W7_CONFINE_PROGRAM").expect("RAGON_W7_CONFINE_PROGRAM");
        let result = prove(Path::new(&program));
        match std::env::var("RAGON_W7_CONFINE_EXPECT").as_deref() {
            Ok("block") => assert!(result.is_ok(), "{result:?}"),
            Ok("narrowed") => assert!(result.unwrap_err().contains("no enabled Windows Firewall rule blocks")),
            other => panic!("RAGON_W7_CONFINE_EXPECT is block or narrowed, not {other:?}"),
        }
    }

    #[test]
    fn only_a_namespace_with_loopback_alone_is_confined() {
        let lo = "    lo:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n";
        let eth = "  eno1: 123 4 0 0 0 0 0 0 567 8 0 0 0 0 0 0\n";
        assert!(by_namespace(&format!("{NET_DEV}{lo}")).is_ok());
        let open = by_namespace(&format!("{NET_DEV}{lo}{eth}")).unwrap_err();
        assert!(open.contains("eno1"), "{open}");
        assert!(by_namespace(NET_DEV).is_err());
    }

    fn answer(profiles: &[(&str, &str)], rules: &[(&str, &str, &str, &str, &str)]) -> String {
        narrowed(profiles, rules, None)
    }

    /// The query's answer; `narrow` sets one condition of every rule to a value other than `Any`.
    fn narrowed(profiles: &[(&str, &str)], rules: &[(&str, &str, &str, &str, &str)], narrow: Option<(&str, &str)>) -> String {
        let profiles: Vec<String> = profiles.iter().map(|(n, e)| format!(r#"{{"Name":"{n}","Enabled":"{e}"}}"#)).collect();
        let rules: Vec<String> = rules
            .iter()
            .map(|(e, d, a, p, prog)| {
                let conditions: Vec<String> = UNNARROWED
                    .iter()
                    .map(|key| match narrow {
                        Some((k, v)) if k == *key => format!(r#""{key}":"{v}""#),
                        _ => format!(r#""{key}":"Any""#),
                    })
                    .collect();
                let package = match narrow {
                    Some(("Package", v)) => v.to_string(),
                    _ => String::new(),
                };
                format!(
                    r#"{{"Enabled":"{e}","Direction":"{d}","Action":"{a}","Profile":"{p}","Program":"{}","Package":"{package}",{}}}"#,
                    prog.replace('\\', "\\\\"),
                    conditions.join(",")
                )
            })
            .collect();
        format!(r#"{{"profiles":[{}],"rules":[{}]}}"#, profiles.join(","), rules.join(","))
    }

    #[test]
    fn a_rule_narrowed_by_any_other_condition_proves_nothing() {
        let program = Path::new(SERVER);
        let rule = [("True", "Inbound", "Block", "Any", SERVER)];
        assert!(by_firewall(&narrowed(&ON, &rule, None), program).is_ok());
        for (key, value) in [
            ("Protocol", "TCP"),
            ("LocalPort", "33446"),
            ("RemotePort", "443"),
            ("LocalAddress", "LocalSubnet"),
            ("RemoteAddress", "LocalSubnet"),
            ("InterfaceAlias", "Ethernet"),
            ("InterfaceType", "Wireless"),
            ("Service", "netbird"),
            ("LocalUser", "D:(A;;CC;;;S-1-5-80-0)"),
            ("RemoteUser", "D:(A;;CC;;;S-1-5-80-0)"),
            ("RemoteMachine", "D:(A;;CC;;;S-1-5-80-0)"),
            ("Package", "S-1-15-2-1"),
        ] {
            assert!(by_firewall(&narrowed(&ON, &rule, Some((key, value))), program).is_err(), "{key}={value}");
        }
        // A rule that leaves a condition out of the answer is not taken as unrestricted.
        let missing = format!(r#"{{"profiles":[{}],"rules":[{{"Enabled":"True","Direction":"Inbound","Action":"Block","Profile":"Any","Program":"{}"}}]}}"#,
            ON.iter().map(|(n, e)| format!(r#"{{"Name":"{n}","Enabled":"{e}"}}"#)).collect::<Vec<_>>().join(","), SERVER.replace('\\', "\\\\"));
        assert!(by_firewall(&missing, program).is_err());
    }

    const ON: [(&str, &str); 3] = [("Domain", "True"), ("Private", "True"), ("Public", "True")];
    const SERVER: &str = r"C:\Program Files\Ragon\netbird-server.exe";

    #[test]
    fn a_block_rule_on_every_profile_with_the_firewall_on_confines_the_server() {
        let program = Path::new(SERVER);
        assert!(by_firewall(&answer(&ON, &[("True", "Inbound", "Block", "Any", SERVER)]), program).is_ok());
        assert!(by_firewall(&answer(&ON, &[("True", "Inbound", "Block", "Domain, Private, Public", &SERVER.to_uppercase())]), program).is_ok());
    }

    #[test]
    fn anything_less_is_refused() {
        let program = Path::new(SERVER);
        let refused = |profiles: &[(&str, &str)], rule: (&str, &str, &str, &str, &str)| by_firewall(&answer(profiles, &[rule]), program).is_err();
        assert!(refused(&ON, ("False", "Inbound", "Block", "Any", SERVER)), "a disabled rule");
        assert!(refused(&ON, ("True", "Outbound", "Block", "Any", SERVER)), "outbound only");
        assert!(refused(&ON, ("True", "Inbound", "Allow", "Any", SERVER)), "an allow rule");
        assert!(refused(&ON, ("True", "Inbound", "Block", "Domain, Private", SERVER)), "not on Public");
        assert!(refused(&ON, ("True", "Inbound", "Block", "Any", r"C:\other\netbird-server.exe")), "another program");
        let off = [("Domain", "True"), ("Private", "True"), ("Public", "False")];
        let error = by_firewall(&answer(&off, &[("True", "Inbound", "Block", "Any", SERVER)]), program).unwrap_err();
        assert!(error.contains("Public"), "{error}");
        assert!(by_firewall(&answer(&ON, &[]), program).is_err(), "no rule");
        assert!(by_firewall("not json", program).is_err());
        assert!(by_firewall("", program).is_err());
    }

    #[test]
    fn the_query_quotes_the_path_for_powershell() {
        let argv = firewall_query(Path::new(r"C:\it's\netbird-server.exe"));
        assert_eq!(argv[..4], ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command"]);
        assert!(argv[4].contains(r"$p='C:\it''s\netbird-server.exe'"), "{}", argv[4]);
        for filter in ["Get-NetFirewallPortFilter", "Get-NetFirewallAddressFilter", "Get-NetFirewallInterfaceFilter", "Get-NetFirewallInterfaceTypeFilter", "Get-NetFirewallServiceFilter", "Get-NetFirewallSecurityFilter"] {
            assert!(argv[4].contains(filter), "{filter}");
        }
        for key in UNNARROWED {
            assert!(argv[4].contains(&format!("{key}=")), "{key}");
        }
    }
}
