//! The firewall rules of an advertising Windows node (specs/DREAMFERENCE_WINDOWS_NODE.md §6 item 4,
//! §7: "Firewall rules are per program, Private and Domain"), made by `server install --advertise`
//! (elevated, as the installer runs it) and removed by `server uninstall`: UDP 5353 for the
//! program that runs the mDNS responder (`ragon.exe`, whose `server run` registers the node), TCP
//! for the web UI's port for the same program (`ragon web --lan`: a phone on the LAN), and TCP for
//! the model server's port for the engine program, on the Private and Domain profiles
//! only, so a node on a network marked Public is not reachable and is not heard. They are the
//! supervisor's own, named `Ragon-Node-<service>-mDNS`, `Ragon-Node-<service>-Web` and
//! `Ragon-Node-<service>-TCP`, so they
//! never touch the installer's per-user client rules (`Ragon-mDNS-*`, install.ps1). The scripts
//! are plain text, built and tested everywhere; only [`apply`] and [`remove`] run PowerShell, and
//! only on Windows. The launcher's `node_advertise_windows::firewall_rules` is the same list.

/// The mDNS port the responder answers on.
pub const MDNS_PORT: u16 = 5353;
/// The port `ragon web` serves on (`ragon_web_server::server::DEFAULT_PORT`; the launcher's tests
/// hold the two together).
pub const WEB_PORT: u16 = 3100;
/// The profiles the rules apply to: never Public.
pub const PROFILES: &[&str] = &["Private", "Domain"];

/// A single-quoted PowerShell string.
fn ps(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

pub fn mdns_rule_name(service: &str) -> String {
    format!("Ragon-Node-{service}-mDNS")
}

pub fn tcp_rule_name(service: &str) -> String {
    format!("Ragon-Node-{service}-TCP")
}

pub fn web_rule_name(service: &str) -> String {
    format!("Ragon-Node-{service}-Web")
}

/// The script that (re)creates the three rules.
pub fn install_script(service: &str, supervisor: &str, engine: &str, port: u16) -> String {
    let rule = |name: String, display: String, proto: &str, local_port: u16, program: &str| {
        format!(
            "Get-NetFirewallRule -Name {n} -ErrorAction SilentlyContinue | Remove-NetFirewallRule; \
             New-NetFirewallRule -Name {n} -DisplayName {d} -Direction Inbound -Action Allow -Protocol {proto} \
             -LocalPort {local_port} -Program {p} -Profile {profiles} -ErrorAction Stop | Out-Null",
            n = ps(&name),
            d = ps(&display),
            p = ps(program),
            profiles = PROFILES.join(","),
        )
    };
    format!(
        "$ErrorActionPreference = 'Stop'; {}; {}; {}",
        rule(mdns_rule_name(service), format!("Ragon node discovery (mDNS, {service})"), "UDP", MDNS_PORT, supervisor),
        rule(web_rule_name(service), format!("Ragon node web UI (TCP {WEB_PORT}, {service})"), "TCP", WEB_PORT, supervisor),
        rule(tcp_rule_name(service), format!("Ragon node model server (TCP {port}, {service})"), "TCP", port, engine),
    )
}

/// The script that removes them (no error when they are not there: a lookup that finds nothing
/// leaves `$?` false, and `powershell -Command` would exit 1 on it, so the script collects what it
/// found, removes that and exits 0 unless a removal failed).
pub fn remove_script(service: &str) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'; \
         $found = @(Get-NetFirewallRule -Name {},{},{} -ErrorAction SilentlyContinue); \
         if ($found.Count -gt 0) {{ $found | Remove-NetFirewallRule }}; exit 0",
        ps(&mdns_rule_name(service)),
        ps(&web_rule_name(service)),
        ps(&tcp_rule_name(service))
    )
}

#[cfg(windows)]
fn powershell(script: &str) -> Result<(), String> {
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .output()
        .map_err(|e| format!("powershell: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(format!("firewall rules: powershell {}: {stderr}", out.status))
    }
}

/// Creates the rules (administrator).
#[cfg(windows)]
pub fn apply(service: &str, supervisor: &str, engine: &str, port: u16) -> Result<(), String> {
    powershell(&install_script(service, supervisor, engine, port))
}

/// Removes the rules (administrator).
#[cfg(windows)]
pub fn remove(service: &str) -> Result<(), String> {
    powershell(&remove_script(service))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rules_are_private_and_domain_only_and_name_their_program_and_port() {
        let s = install_script("ragon-node", r"C:\Ragon\ragon.exe", r"C:\Ragon\ragon-serve.exe", 8000);
        assert!(s.contains("-Profile Private,Domain") && !s.contains("Public"));
        assert!(s.contains("-Protocol UDP -LocalPort 5353 -Program 'C:\\Ragon\\ragon.exe'"));
        assert!(s.contains("-Protocol TCP -LocalPort 8000 -Program 'C:\\Ragon\\ragon-serve.exe'"));
        assert!(s.contains("-Protocol TCP -LocalPort 3100 -Program 'C:\\Ragon\\ragon.exe'"));
        assert!(s.contains("'Ragon-Node-ragon-node-Web'"));
        assert!(s.contains("'Ragon-Node-ragon-node-mDNS'") && s.contains("'Ragon-Node-ragon-node-TCP'"));
    }

    #[test]
    fn a_quote_in_a_path_cannot_end_the_string() {
        assert_eq!(ps("C:\\o'brien\\x.exe"), "'C:\\o''brien\\x.exe'");
    }

    #[test]
    fn removal_names_only_its_own_rules() {
        let s = remove_script("n");
        assert!(s.contains("'Ragon-Node-n-mDNS','Ragon-Node-n-Web','Ragon-Node-n-TCP'") && !s.contains("Ragon-mDNS-"));
        assert!(s.contains("if ($found.Count -gt 0)") && s.ends_with("exit 0"));
    }

    // A service installed without --advertise has no rules; its uninstall must still succeed
    // (on a Windows box the first version exited 1 with an empty message). Needs no elevation:
    // nothing is removed when nothing is found.
    #[cfg(windows)]
    #[test]
    fn removing_rules_that_are_not_there_succeeds() {
        assert_eq!(remove("ragon-test-no-such-service-7c1e"), Ok(()));
    }
}
