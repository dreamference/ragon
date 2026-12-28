//! The firewall rules of an advertising Windows node (specs/DREAMFERENCE_WINDOWS_NODE.md §6 item 4,
//! §7: "Firewall rules are per program, Private and Domain"), made by `server install --advertise`
//! (elevated, as the installer runs it) and removed by `server uninstall`: UDP 5353 for the
//! program that runs the mDNS responder (`ragon.exe`, whose `server run` registers the node), TCP
//! for the web UI's port for the same program (`ragon web --lan`: a phone on the LAN), and TCP for
//! the model server's port for the engine program, on the Private and Domain profiles
//! only, so a node on a network marked Public is not reachable and is not heard. Once the node
//! follows a primary, `ragon.exe` itself holds the model server's port and the link port beside it
//! ([`LINK_PORT_OFFSET`]): two more rules, made with the others, since pairing has no
//! administrator. They are the supervisor's own, named `Ragon-Node-<service>-mDNS`, `-Web`, `-TCP`,
//! `-Front` and `-Link`, so they never touch the installer's per-user client rules (`Ragon-mDNS-*`, install.ps1). The scripts
//! are plain text, built and tested everywhere; only [`apply`] and [`remove`] run PowerShell, and
//! only on Windows. The launcher's `node_advertise_windows::firewall_rules` is the same list.

/// The mDNS port the responder answers on.
pub const MDNS_PORT: u16 = 5353;
/// The port `ragon web` serves on (`ragon_web_server::server::DEFAULT_PORT`; the launcher's tests
/// hold the two together).
pub const WEB_PORT: u16 = 3100;
/// The port on which a node lets its primary in is the model server's plus this
/// (dreamference/config/ports.py).
pub const LINK_PORT_OFFSET: u16 = 10_200;
/// The profiles the rules apply to: never Public.
pub const PROFILES: &[&str] = &["Private", "Domain"];

/// The port `offset` above the model port, or below it where there is none above.
pub fn port_beside(model: u16, offset: u16) -> u16 {
    model.checked_add(offset).unwrap_or_else(|| model - offset)
}

/// What a start says about a port that another program holds, as dreamference/config/port_claim.py.
pub fn port_taken(port: u16) -> String {
    if port == 0 {
        return "No free port is left. Stop a program that holds a port, then start again.".into();
    }
    format!("port {port} is already in use. Stop the program that holds it, then start again.")
}

/// Gives the configured port and recovery step when a TCP bind finds it held.
pub fn listener_error(port: u16, error: std::io::Error) -> String {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::AddrInUse => port_taken(port),
        ErrorKind::PermissionDenied if cfg!(windows) => port_taken(port),
        _ => format!("cannot listen on port {port}: {error}"),
    }
}

/// A single-quoted PowerShell string.
fn ps(text: &str) -> String {
    // PowerShell ends a single-quoted string at any of its four single-quote characters, the
    // typographic ones included (a path under a user named O’Brien), and a doubled one is the
    // escape for itself.
    let mut out = String::from("'");
    for c in text.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            out.push(c);
        }
    }
    out.push('\'');
    out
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

/// The model server's port, held by `ragon.exe` while the node follows a primary.
pub fn front_rule_name(service: &str) -> String {
    format!("Ragon-Node-{service}-Front")
}

/// The port that lets only the node's primary in.
pub fn link_rule_name(service: &str) -> String {
    format!("Ragon-Node-{service}-Link")
}

/// The commands that make one rule afresh. `local_port` and `program` are PowerShell expressions.
fn rule(name: &str, display: &str, proto: &str, local_port: &str, program: &str) -> String {
    format!(
        "Get-NetFirewallRule -Name {n} -ErrorAction SilentlyContinue | Remove-NetFirewallRule; \
         New-NetFirewallRule -Name {n} -DisplayName {d} -Direction Inbound -Action Allow -Protocol {proto} \
         -LocalPort {local_port} -Program {program} -Profile {profiles} -ErrorAction Stop | Out-Null",
        n = ps(name),
        d = ps(display),
        profiles = PROFILES.join(","),
    )
}

/// The rules of the two ports that `ragon.exe` holds once the node follows a primary: Front, Link.
fn door_rules(service: &str, model: &str, link: &str, program: &str) -> [String; 2] {
    [
        rule(&front_rule_name(service), &format!("Ragon node model port (paired, {service})"), "TCP", model, program),
        rule(&link_rule_name(service), &format!("Ragon node link port (its primary only, {service})"), "TCP", link, program),
    ]
}

/// The script that makes the two rules of [`door_rules`] on a node that was installed before they
/// existed, from the port and the program of the rules it has. A node without those (it does not
/// advertise) gets none. A rule that is there as the install makes it stays, so a node that has
/// both needs no administrator; one that differs (`$made`; 3 is Domain and Private) is made again.
pub fn door_script(service: &str) -> String {
    let [front, link] = door_rules(service, "$port", "$link", "$exe");
    format!(
        "$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; \
         $engine = Get-NetFirewallRule -Name {} -ErrorAction SilentlyContinue; $ragon = Get-NetFirewallRule -Name {} -ErrorAction SilentlyContinue; \
         if ($engine -and $ragon) {{ $port = [int]($engine | Get-NetFirewallPortFilter).LocalPort; $exe = ($ragon | Get-NetFirewallApplicationFilter).Program; \
         $link = $port + {LINK_PORT_OFFSET}; if ($link -gt 65535) {{ $link = $port - {LINK_PORT_OFFSET} }}; \
         $made = {{ param($n, $p) $r = Get-NetFirewallRule -Name $n -ErrorAction SilentlyContinue; if (-not $r) {{ return $false }}; $f = $r | Get-NetFirewallPortFilter; \
         [string]$r.Direction -eq 'Inbound' -and [string]$r.Action -eq 'Allow' -and [string]$r.Enabled -eq 'True' -and [int]$r.Profile -eq 3 -and \
         [string]$f.Protocol -eq 'TCP' -and [string]$f.LocalPort -eq [string]$p -and ($r | Get-NetFirewallApplicationFilter).Program -eq $exe }}; \
         if (-not (& $made {} $port)) {{ {front} }}; if (-not (& $made {} $link)) {{ {link} }} }}; exit 0",
        ps(&tcp_rule_name(service)),
        ps(&mdns_rule_name(service)),
        ps(&front_rule_name(service)),
        ps(&link_rule_name(service)),
    )
}

/// The script that (re)creates the five rules.
pub fn install_script(service: &str, supervisor: &str, engine: &str, port: u16) -> String {
    let link = port_beside(port, LINK_PORT_OFFSET).to_string();
    let rule = |name: String, display: String, proto: &str, local_port: u16, program: &str| rule(&name, &display, proto, &local_port.to_string(), &ps(program));
    format!(
        "$ErrorActionPreference = 'Stop'; {}; {}; {}; {}",
        rule(mdns_rule_name(service), format!("Ragon node discovery (mDNS, {service})"), "UDP", MDNS_PORT, supervisor),
        rule(web_rule_name(service), format!("Ragon node web UI (TCP {WEB_PORT}, {service})"), "TCP", WEB_PORT, supervisor),
        rule(tcp_rule_name(service), format!("Ragon node model server (TCP {port}, {service})"), "TCP", port, engine),
        door_rules(service, &port.to_string(), &link, &ps(supervisor)).join("; "),
    )
}

/// The script that removes them, and every sidecar's rule (no error when they are not there: a
/// lookup that finds nothing leaves `$?` false, and `powershell -Command` would exit 1 on it, so the
/// script collects what it found, removes that and exits 0 unless a removal failed).
pub fn remove_script(service: &str) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'; \
         $found = @(Get-NetFirewallRule -Name {},{},{},{},{} -ErrorAction SilentlyContinue); \
         if ($found.Count -gt 0) {{ $found | Remove-NetFirewallRule }}; {}; exit 0",
        ps(&mdns_rule_name(service)),
        ps(&web_rule_name(service)),
        ps(&tcp_rule_name(service)),
        ps(&front_rule_name(service)),
        ps(&link_rule_name(service)),
        remove_sidecar_rules(service)
    )
}

/// One sidecar port reached from the LAN (a descriptor's `bind: lan` port, src/sidecar.rs), or one
/// of a `confined` sidecar's two block rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidecarRule {
    pub id: String,
    pub port_name: String,
    pub program: String,
    pub port: u16,
    /// A `confined` sidecar's rule instead: every connection of `program` in that direction blocked,
    /// on every profile and with no other condition (`port_name` is the direction's key, `port` 0).
    /// Windows Firewall does not filter loopback, so the sidecar stays reachable on 127.0.0.1.
    pub block: Option<Block>,
}

/// The direction of a `confined` sidecar's block rule; it makes one of each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Inbound,
    Outbound,
}

impl Block {
    pub const BOTH: [Block; 2] = [Block::Inbound, Block::Outbound];

    /// The rule-name part.
    pub fn key(self) -> &'static str {
        match self {
            Block::Inbound => "block-inbound",
            Block::Outbound => "block-outbound",
        }
    }

    fn direction(self) -> &'static str {
        match self {
            Block::Inbound => "Inbound",
            Block::Outbound => "Outbound",
        }
    }
}

impl SidecarRule {
    /// The install's line for the rule.
    pub fn describe(&self, service: &str) -> String {
        // Each run names its rules with a suffix of its own (`sidecar_script`): `<name>.<run>`.
        let name = format!("{}.*", sidecar_rule_name(service, &self.id, &self.port_name));
        match self.block {
            Some(Block::Inbound) => format!("firewall: {name} (every inbound connection to {} blocked, all profiles; loopback is not filtered)", self.program),
            Some(Block::Outbound) => format!("firewall: {name} (every outbound connection of {} blocked, all profiles)", self.program),
            None => format!("firewall: {name} (TCP {}, {}), Private and Domain only", self.port, self.program),
        }
    }
}

/// `Ragon-Node-<service>-SC-<id>-<port name>`: all of a node's sidecar rules share the prefix
/// [`sidecar_rule_prefix`], so the next install and the uninstall find every one.
pub fn sidecar_rule_name(service: &str, id: &str, port_name: &str) -> String {
    format!("{}{id}-{port_name}", sidecar_rule_prefix(service))
}

pub fn sidecar_rule_prefix(service: &str) -> String {
    format!("Ragon-Node-{service}-SC-")
}

/// Whether `service` can name a node's rules: letters, digits, `_` and `-`, and no `-SC-` (which
/// would make its sidecar prefix the start of another service's).
pub fn service_name_ok(service: &str) -> bool {
    !service.is_empty()
        && service.len() <= 64
        && service.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && !service.to_ascii_uppercase().contains("-SC-")
        && !service.to_ascii_uppercase().ends_with("-SC")
}

/// Removes every sidecar rule of the service: a literal, case-insensitive prefix of the rule's
/// name (no wildcard, so no character of the service name can widen the match).
fn remove_sidecar_rules(service: &str) -> String {
    format!(
        "$sc = @(Get-NetFirewallRule -ErrorAction SilentlyContinue | Where-Object {{ $_.Name.StartsWith({}, [System.StringComparison]::OrdinalIgnoreCase) }}); \
         if ($sc.Count -gt 0) {{ $sc | Remove-NetFirewallRule }}",
        ps(&sidecar_rule_prefix(service))
    )
}

/// The script that makes the sidecars' rules afresh. TCP, per program and port, Private and Domain
/// only; a confined sidecar's program gets an unnarrowed inbound and outbound block on every
/// profile. The new rules are made first, under this run's own suffix (`.<8 hex>`), and only when
/// every one is made are the others of the prefix removed (a sidecar removed or moved keeps no
/// rule). A rule that cannot be made removes what this run made and fails the script, so the
/// rules of the last good run, blocks included, stay as they were.
pub fn sidecar_script(service: &str, rules: &[SidecarRule]) -> String {
    let mut script = String::from("$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; $g = '.' + [guid]::NewGuid().ToString('N').Substring(0, 8); $made = @(); $n = ''; try {");
    for r in rules {
        let n = ps(&sidecar_rule_name(service, &r.id, &r.port_name));
        let new = match r.block {
            Some(block) => format!(
                "New-NetFirewallRule -Name $n -DisplayName {d} -Direction {dir} -Action Block -Program {p} -Profile Any -ErrorAction Stop | Out-Null",
                d = ps(&format!("Ragon node sidecar {} (confined: no {} connection, {service})", r.id, block.direction().to_lowercase())),
                dir = block.direction(),
                p = ps(&r.program),
            ),
            None => format!(
                "New-NetFirewallRule -Name $n -DisplayName {d} -Direction Inbound -Action Allow -Protocol TCP \
                 -LocalPort {port} -Program {p} -Profile {profiles} -ErrorAction Stop | Out-Null",
                d = ps(&format!("Ragon node sidecar {} ({} TCP {}, {service})", r.id, r.port_name, r.port)),
                port = r.port,
                p = ps(&r.program),
                profiles = PROFILES.join(","),
            ),
        };
        script.push_str(&format!(" $n = {n} + $g; {new}; $made += $n;"));
    }
    // A failure is one line on stderr naming the rule (its name holds the sidecar's id). After the
    // old rules are gone, the rules under the prefix are read back: exactly the ones this run made,
    // each enabled, or the run fails.
    let prefix = ps(&sidecar_rule_prefix(service));
    let under = format!("@(Get-NetFirewallRule -ErrorAction SilentlyContinue | Where-Object {{ $_.Name.StartsWith({prefix}, [System.StringComparison]::OrdinalIgnoreCase)");
    script.push_str(&format!(
        " }} catch {{ foreach ($m in $made) {{ Remove-NetFirewallRule -Name $m -ErrorAction SilentlyContinue }}; \
         [Console]::Error.WriteLine('rule ' + $n + ' not made: ' + ($_.Exception.Message -replace '\\s+', ' ')); exit 1 }}; \
         try {{ $old = {under} -and -not $_.Name.EndsWith($g) }}); if ($old.Count -gt 0) {{ $old | Remove-NetFirewallRule }} }} \
         catch {{ [Console]::Error.WriteLine('the earlier rules not removed: ' + ($_.Exception.Message -replace '\\s+', ' ')); exit 1 }}; \
         $all = {under} }}); $on = @($all | Where-Object {{ [string]$_.Enabled -eq 'True' }} | ForEach-Object {{ $_.Name }}); \
         $missing = @($made | Where-Object {{ $on -notcontains $_ }}); \
         if ($missing.Count -gt 0 -or $all.Count -ne $made.Count) {{ [Console]::Error.WriteLine('rules not as made: missing or off ' + ($missing -join ', ') + '; ' + $all.Count + ' under the prefix for ' + $made.Count + ' made'); exit 1 }}; exit 0"
    ));
    script
}

#[cfg(windows)]
fn powershell(script: &str) -> Result<(), String> {
    let out = std::process::Command::new(ragon_safegit::programs::powershell())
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

/// Makes the two rules that a node lacks or that somebody changed (administrator; none needed when
/// it has them).
#[cfg(windows)]
pub fn apply_doors(service: &str) -> Result<(), String> {
    powershell(&door_script(service))
}

/// Removes the rules (administrator).
#[cfg(windows)]
pub fn remove(service: &str) -> Result<(), String> {
    powershell(&remove_script(service))
}

/// Makes the sidecars' rules afresh (administrator).
#[cfg(windows)]
pub fn apply_sidecars(service: &str, rules: &[SidecarRule]) -> Result<(), String> {
    powershell(&sidecar_script(service, rules))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typographic_quote_in_a_path_cannot_end_the_string() {
        for quote in ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'] {
            let path = format!("C:\\Users\\O{quote}Brien\\x.exe");
            assert_eq!(ps(&path), format!("'C:\\Users\\O{quote}{quote}Brien\\x.exe'"), "{quote:?}");
        }
        assert_eq!(ps(""), "''");
        assert_eq!(ps("plain"), "'plain'");
    }

    #[test]
    fn ragon_itself_may_hold_the_model_port_and_the_link_port() {
        let ragon = r"C:\Ragon\ragon.exe";
        let s = install_script("ragon-node", ragon, r"C:\Ragon\ragon-serve.exe", 8000);
        for (name, port) in [("Front", 8000), ("Link", 18200)] {
            let made = s.split("; ").find(|part| part.starts_with(&format!("New-NetFirewallRule -Name 'Ragon-Node-ragon-node-{name}'"))).unwrap();
            assert!(made.contains(&format!("-Direction Inbound -Action Allow -Protocol TCP -LocalPort {port} -Program '{ragon}' -Profile Private,Domain ")), "{made}");
            assert!(remove_script("ragon-node").contains(&format!("'Ragon-Node-ragon-node-{name}'")));
        }
        assert!(install_script("n", ragon, ragon, 60_000).contains("-LocalPort 49800 "), "no port above 65535");
    }

    #[test]
    fn a_node_from_before_the_link_port_gets_its_rules_from_those_it_has() {
        let s = door_script("ragon-node");
        assert!(s.contains("if ($engine -and $ragon) {"), "a node that does not advertise gets none");
        // #1481: a rule that is there is kept only when it is the one the install makes.
        for (kind, port) in [("Front", "$port"), ("Link", "$link")] {
            assert!(s.contains(&format!("if (-not (& $made 'Ragon-Node-ragon-node-{kind}' {port})) {{ ")), "{kind}: {s}");
        }
        for part in ["Direction -eq 'Inbound'", "Action -eq 'Allow'", "Enabled -eq 'True'", "Profile -eq 3", "Protocol -eq 'TCP'", "LocalPort -eq [string]$p", "Program -eq $exe"] {
            assert!(s.contains(part), "{part}: {s}");
        }
        assert!(s.contains("-Name 'Ragon-Node-ragon-node-Link'") && s.contains("-LocalPort $link -Program $exe -Profile Private,Domain "));
        assert!(s.contains("-Name 'Ragon-Node-ragon-node-Front'") && s.contains("-LocalPort $port -Program $exe -Profile Private,Domain "));
        for kept in ["mDNS", "TCP", "Web"] {
            assert!(!s.contains(&format!("New-NetFirewallRule -Name 'Ragon-Node-ragon-node-{kept}'")));
        }
    }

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
        assert!(s.contains("$_.Name.StartsWith('Ragon-Node-n-SC-', [System.StringComparison]::OrdinalIgnoreCase)"), "{s}");
        // A wildcard in the name stays a literal character.
        assert!(remove_script("a*").contains("StartsWith('Ragon-Node-a*-SC-',"));
        assert!(service_name_ok("ragon-node") && service_name_ok("Ragon_2"));
        for bad in ["", "a*", "a[b]", "x-SC-y", "x-sc", "a'b", "a b"] {
            assert!(!service_name_ok(bad), "{bad}");
        }
    }

    #[test]
    fn sidecar_rules_are_remade_per_program_and_port_on_private_and_domain_only() {
        let rules = [SidecarRule { id: "web".into(), port_name: "https".into(), program: r"C:\R\ragon.exe".into(), port: 3100, block: None }];
        let s = sidecar_script("ragon-node", &rules);
        let add = s.find("$n = 'Ragon-Node-ragon-node-SC-web-https' + $g; New-NetFirewallRule -Name $n ").unwrap();
        let undo = s.find("catch { foreach ($m in $made) { Remove-NetFirewallRule -Name $m").unwrap();
        let named = s.find("[Console]::Error.WriteLine('rule ' + $n + ' not made: '").unwrap();
        let old = s.find("-and -not $_.Name.EndsWith($g) }); if ($old.Count -gt 0) { $old | Remove-NetFirewallRule }").unwrap();
        let back = s.find("$missing = @($made | Where-Object { $on -notcontains $_ }); if ($missing.Count -gt 0 -or $all.Count -ne $made.Count)").unwrap();
        assert!(add < undo && undo < named && named < old && old < back, "new rules first; a failure undoes them, names its rule and keeps the old; the old go; then the rules are read back: {s}");
        assert!(s.contains("$made += $n;") && s.contains("[string]$_.Enabled -eq 'True'"), "{s}");
        assert!(s.contains("-Protocol TCP -LocalPort 3100 -Program 'C:\\R\\ragon.exe' -Profile Private,Domain"), "{s}");
        assert!(!s.contains("Public") && s.ends_with("exit 0"));
        // No progress records on the redirected stderr (module load), so a failure stays one line.
        assert!(s.starts_with("$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue';"), "{s}");
        // No sidecar on the LAN: the script only removes.
        assert!(!sidecar_script("ragon-node", &[]).contains("New-NetFirewallRule"));
        assert!(sidecar_script("a[b]", &[]).contains("StartsWith('Ragon-Node-a[b]-SC-',"));
    }

    /// A `confined` sidecar's rule blocks its program's every outbound connection, with no condition
    /// that would narrow it (what remote access's confinement check requires), under the same prefix.
    #[test]
    fn a_confined_sidecar_gets_an_unnarrowed_block_each_way() {
        let rules: Vec<SidecarRule> = Block::BOTH
            .iter()
            .map(|b| SidecarRule { id: "netbird-server".into(), port_name: b.key().into(), program: r"C:\R\netbird-server.exe".into(), port: 0, block: Some(*b) })
            .collect();
        let s = sidecar_script("ragon-node", &rules);
        for (way, key) in [("Inbound", "block-inbound"), ("Outbound", "block-outbound")] {
            let rule = &s[s.find(&format!("$n = 'Ragon-Node-ragon-node-SC-netbird-server-{key}' + $g; New-NetFirewallRule -Name $n ")).unwrap()..];
            let rule = &rule[..rule.find(" | Out-Null").unwrap()];
            assert!(rule.contains(&format!("-Direction {way} -Action Block -Program 'C:\\R\\netbird-server.exe'")) && rule.ends_with("-Profile Any -ErrorAction Stop"), "{rule}");
            for narrowing in ["-Protocol", "Port", "Address", "-InterfaceType", "-InterfaceAlias", "-Service", "-Package", "-Authentication", "-Encryption"] {
                assert!(!rule.contains(narrowing), "{narrowing} in {rule}");
            }
        }
        // The install line names the rules as each run makes them: `<name>.<run suffix>`.
        assert!(rules[0].describe("ragon-node").starts_with("firewall: Ragon-Node-ragon-node-SC-netbird-server-block-inbound.* ("));
        assert!(rules[0].describe("ragon-node").contains("every inbound connection to C:\\R\\netbird-server.exe blocked"));
        assert!(rules[1].describe("ragon-node").contains("every outbound connection of C:\\R\\netbird-server.exe blocked"));
    }

    // A service installed without --advertise has no rules; its uninstall must still succeed
    // (on a Windows box the first version exited 1 with an empty message). Needs no elevation:
    // nothing is removed when nothing is found.
    #[cfg(windows)]
    #[test]
    fn removing_rules_that_are_not_there_succeeds() {
        match remove("ragon-test-no-such-service-7c1e") {
            // An account whose session may not read the rules at all (an ordinary one over ssh).
            Err(error) if error.contains("Cannot connect to CIM server") && error.contains("denied") => {
                eprintln!("not checked: this session may not read the firewall's rules: {error}");
            }
            done => assert_eq!(done, Ok(())),
        }
    }

    /// The script in the real PowerShell, with stand-ins for the firewall's own commands (they change
    /// nothing on this machine): the rules it makes, by the rules a node has.
    #[cfg(windows)]
    #[test]
    fn an_earlier_nodes_rules_bring_the_two_it_lacks() {
        // `has`: the rules there are, as the install makes them; `change`: what somebody did to one.
        let made = |has: &[&str], change: &str| -> String {
            let has: Vec<String> = has.iter().map(|kind| ps(&format!("Ragon-Node-n-{kind}"))).collect();
            let script = format!(
                "$ports = @{{ TCP = '8000'; mDNS = '5353'; Web = '3100'; Front = '8000'; Link = '18200' }}; $rules = @{{}}; \
                 foreach ($n in @({})) {{ $kind = $n -replace '^.*-'; $rules[$n] = [pscustomobject]@{{ Name = $n; Direction = 'Inbound'; Action = 'Allow'; \
                 Enabled = 'True'; Profile = 3; Protocol = 'TCP'; Port = $ports[$kind]; Program = 'C:\\R\\ragon.exe' }} }}; \
                 $front = $rules['Ragon-Node-n-Front']; $link = $rules['Ragon-Node-n-Link']; {change}; \
                 function Get-NetFirewallRule {{ [CmdletBinding()] param([string[]]$Name) foreach ($n in $Name) {{ if ($rules[$n]) {{ $rules[$n] }} else {{ Write-Error 'no such rule' }} }} }}; \
                 function Get-NetFirewallPortFilter {{ process {{ [pscustomobject]@{{ LocalPort = $_.Port; Protocol = $_.Protocol }} }} }}; \
                 function Get-NetFirewallApplicationFilter {{ process {{ [pscustomobject]@{{ Program = $_.Program }} }} }}; \
                 function Remove-NetFirewallRule {{ process {{ [Console]::Out.WriteLine('gone ' + $_.Name) }} }}; \
                 function New-NetFirewallRule {{ [CmdletBinding()] param($Name, $DisplayName, $Direction, $Action, $Protocol, $LocalPort, $Program, $Profile) \
                 [Console]::Out.WriteLine(($Name, $Direction, $Action, $Protocol, $LocalPort, $Program, ($Profile -join ',')) -join ' ') }}; {}",
                has.join(","),
                door_script("n")
            );
            let out = std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &script]).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).replace('\r', "")
        };
        let front = "Ragon-Node-n-Front Inbound Allow TCP 8000 C:\\R\\ragon.exe Private,Domain\n";
        let link = "Ragon-Node-n-Link Inbound Allow TCP 18200 C:\\R\\ragon.exe Private,Domain\n";
        assert_eq!(made(&["TCP", "mDNS", "Web"], ""), format!("{front}{link}"));
        assert_eq!(made(&["TCP", "mDNS", "Front"], ""), link);
        assert_eq!(made(&[], ""), "", "a node that does not advertise");
        let all = ["TCP", "mDNS", "Web", "Front", "Link"];
        assert_eq!(made(&all, ""), "", "nothing to do, so no administrator is needed");
        for (what, value) in [
            ("Port", "'18201'"),
            ("Protocol", "'UDP'"),
            ("Direction", "'Outbound'"),
            ("Action", "'Block'"),
            ("Enabled", "'False'"),
            ("Profile", "4"),
            ("Program", "'C:\\old\\ragon.exe'"),
        ] {
            assert_eq!(made(&all, &format!("$link.{what} = {value}")), format!("gone Ragon-Node-n-Link\n{link}"), "Link's {what} is {value}");
            assert_eq!(made(&all, &format!("$front.{what} = {value}")), format!("gone Ragon-Node-n-Front\n{front}"), "Front's {what} is {value}");
        }
    }

    /// Elevated (a box proof): a rule that cannot be made (here a second rule of the same name, which
    /// Windows refuses) fails the run, leaves none of its new rules, and keeps the last good run's.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs an administrator: run by the box proof of the sidecar firewall"]
    fn a_rule_that_cannot_be_made_keeps_the_last_good_rules() {
        let service = format!("ragon-test-fw-{}", std::process::id());
        let names = || -> Vec<String> {
            let list = format!(
                "Get-NetFirewallRule -ErrorAction SilentlyContinue | Where-Object {{ $_.Name.StartsWith({}) }} | ForEach-Object {{ $_.Name }}",
                ps(&sidecar_rule_prefix(&service))
            );
            let out = std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &list]).output().unwrap();
            let mut names: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect();
            names.sort();
            names
        };
        let rule = |id: &str| SidecarRule { id: id.into(), port_name: "http".into(), program: r"C:\Windows\System32\notepad.exe".into(), port: 3999, block: None };
        let block = SidecarRule { id: "kept".into(), port_name: Block::Inbound.key().into(), program: r"C:\Windows\System32\notepad.exe".into(), port: 0, block: Some(Block::Inbound) };
        apply_sidecars(&service, &[rule("kept"), block.clone()]).unwrap();
        let good = names();
        assert_eq!(good.len(), 2, "{good:?}");
        let err = apply_sidecars(&service, &[rule("new"), rule("new")]).unwrap_err();
        assert_eq!(names(), good, "the last good rules stay and nothing new is left: {err}");
        // One line, naming the rule that could not be made (its name holds the sidecar's id).
        assert!(!err.contains('\n') && err.contains(&format!("rule {}.", sidecar_rule_name(&service, "new", "http"))), "{err}");
        apply_sidecars(&service, &[]).unwrap();
        assert!(names().is_empty());
        remove(&service).unwrap();
    }

    #[test]
    fn sidecar_rule_names_share_the_service_prefix_and_end_in_id_and_port_name() {
        assert_eq!(sidecar_rule_prefix("ragon-node"), "Ragon-Node-ragon-node-SC-");
        assert_eq!(sidecar_rule_name("ragon-node", "web", "https"), "Ragon-Node-ragon-node-SC-web-https");
        assert!(sidecar_rule_name("a", "x", "y").starts_with(&sidecar_rule_prefix("a")));
        // The node's own three rules (`-Web`, `-mDNS`, `-TCP`) never start with the sidecar prefix.
        assert!(!"Ragon-Node-a-Web".starts_with(&sidecar_rule_prefix("a")));
    }
}
