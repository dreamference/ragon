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
//!   program on every profile, with the firewall on for every profile. The rule is the shared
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
         $f=$_ | Get-NetFirewallApplicationFilter; [pscustomobject]@{{Enabled=\"$($_.Enabled)\";Direction=\"$($_.Direction)\";Action=\"$($_.Action)\";Profile=\"$($_.Profile)\";Program=[Environment]::ExpandEnvironmentVariables(\"$($f.Program)\")}} }}); \
         ConvertTo-Json -Compress -Depth 3 -InputObject @{{profiles=$profiles;rules=$rules}}"
    );
    ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", &script].iter().map(|arg| arg.to_string()).collect()
}

/// From [`firewall_query`]'s answer: confined when the firewall is on for Domain, Private and
/// Public, and one enabled inbound Block rule for exactly `program` covers all three.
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
    });
    if blocks {
        Ok(Confined { how: "a Windows Firewall rule blocking inbound traffic to the control plane on every profile".to_string() })
    } else {
        Err(format!("no enabled Windows Firewall rule blocks inbound traffic to {wanted} on every profile"))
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
        let profiles: Vec<String> = profiles.iter().map(|(n, e)| format!(r#"{{"Name":"{n}","Enabled":"{e}"}}"#)).collect();
        let rules: Vec<String> = rules
            .iter()
            .map(|(e, d, a, p, prog)| format!(r#"{{"Enabled":"{e}","Direction":"{d}","Action":"{a}","Profile":"{p}","Program":"{}"}}"#, prog.replace('\\', "\\\\")))
            .collect();
        format!(r#"{{"profiles":[{}],"rules":[{}]}}"#, profiles.join(","), rules.join(","))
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
        assert!(argv[4].contains("-Direction") || argv[4].contains("Direction="), "{}", argv[4]);
    }
}
