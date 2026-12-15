//! Web search (SearXNG) on a Windows node, the host side (specs/DREAMFERENCE_RAGON_NODE_SIDECARS.md
//! C2, C4, C6, C8, SG2, SG6, SG8). The container itself runs inside the Ragon WSL2 distribution
//! (`distribution`), with the Linux node's own launch code; with `networkingMode = mirrored` its
//! port 8888 is the host's port 8888. What a Windows host still has to do, and this module holds
//! as data and pure functions so every line is tested on Linux:
//!
//! * the firewall: mirrored networking puts the traffic behind two firewalls, the host's
//!   (Windows Defender, Private and Domain only) and the Hyper-V firewall of the WSL VM, which
//!   drops inbound traffic that has no rule of its own. [`firewall_install_script`] makes both;
//! * the state: [`judge`] turns a probe of `127.0.0.1:8888` into a [`SearchState`] and
//!   [`status_lines`] writes it next to the distribution's lines of `ragon node status` (C4);
//! * the advertisement: [`advertised_search_port`] puts `search=8888` in the node's mDNS record
//!   only while the search answers, so a client never finds a dead port.

use crate::json;
use std::time::Duration;

/// The port SearXNG publishes on a Linux node, and so on a Windows one (C1).
pub const SEARCH_PORT: u16 = 8888;
/// The Hyper-V firewall's VM creator id of WSL (the one Microsoft documents for mirrored mode).
pub const WSL_VM_CREATOR: &str = "{40E0AC32-46A5-438A-A0B2-2B479E8F2E90}";
/// The profiles every node rule applies to; never Public (C2).
pub const PROFILES: &str = "Private,Domain";
/// How long after the distribution started the container may still be coming up.
pub const START_GRACE: Duration = Duration::from_secs(180);

pub fn host_rule_name(node: &str) -> String {
    format!("{node}-search-tcp-{SEARCH_PORT}")
}
pub fn hyperv_rule_name(node: &str) -> String {
    format!("{node}-search-wsl-tcp-{SEARCH_PORT}")
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// PowerShell (Administrator) that makes the two inbound rules for TCP 8888, replacing earlier
/// copies. The Hyper-V rule is made only when the cmdlet exists (Windows 11 22H2 and later); on
/// an older host the host rule alone is made and the script says so.
pub fn firewall_install_script(node: &str) -> String {
    let (h, v) = (quote(&host_rule_name(node)), quote(&hyperv_rule_name(node)));
    format!(
        "$ErrorActionPreference = 'Stop'; \
         Get-NetFirewallRule -Name {h} -ErrorAction SilentlyContinue | Remove-NetFirewallRule; \
         New-NetFirewallRule -Name {h} -DisplayName 'Ragon node web search (TCP {SEARCH_PORT})' -Direction Inbound \
         -Action Allow -Protocol TCP -LocalPort {SEARCH_PORT} -Profile {PROFILES} | Out-Null; \
         if (Get-Command New-NetFirewallHyperVRule -ErrorAction SilentlyContinue) {{ \
         Get-NetFirewallHyperVRule -Name {v} -ErrorAction SilentlyContinue | Remove-NetFirewallHyperVRule; \
         New-NetFirewallHyperVRule -Name {v} -DisplayName 'Ragon node web search in WSL (TCP {SEARCH_PORT})' \
         -Direction Inbound -Action Allow -Protocol TCP -LocalPorts {SEARCH_PORT} -VMCreatorId '{WSL_VM_CREATOR}' \
         -Profiles {PROFILES} | Out-Null }} else {{ Write-Output 'no Hyper-V firewall on this Windows: host rule only' }}"
    )
}

pub fn firewall_remove_script(node: &str) -> String {
    let (h, v) = (quote(&host_rule_name(node)), quote(&hyperv_rule_name(node)));
    format!(
        "Get-NetFirewallRule -Name {h} -ErrorAction SilentlyContinue | Remove-NetFirewallRule; \
         if (Get-Command Remove-NetFirewallHyperVRule -ErrorAction SilentlyContinue) {{ \
         Get-NetFirewallHyperVRule -Name {v} -ErrorAction SilentlyContinue | Remove-NetFirewallHyperVRule }}; exit 0"
    )
}

/// The request the supervisor sends to the host's loopback to see the sidecar answer.
pub fn probe_request() -> String {
    format!(
        "GET /search?q=ragon&format=json HTTP/1.1\r\nHost: 127.0.0.1:{SEARCH_PORT}\r\nAccept: application/json\r\n\
         Connection: close\r\n\r\n"
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchState {
    Ready,
    /// The distribution is up but the container has not answered yet and is inside the grace.
    Starting,
    /// Not available on this node, with the reason (C4).
    Down(String),
    /// Switched off on purpose (`/airgapped on`, C8).
    Airgapped,
}

impl SearchState {
    pub fn as_str(&self) -> &'static str {
        match self {
            SearchState::Ready => "ready",
            SearchState::Starting => "starting",
            SearchState::Down(_) => "down",
            SearchState::Airgapped => "airgapped",
        }
    }
}

/// What a probe of 127.0.0.1:8888 returned: the raw HTTP answer, or why there was none.
pub type Probe<'a> = Result<&'a str, &'a str>;

/// Judges the sidecar. `distribution_running` and `since_start` come from the distribution's
/// supervisor; `airgapped` is the node's own switch.
pub fn judge(distribution_running: bool, since_start: Duration, airgapped: bool, probe: Probe<'_>) -> SearchState {
    if airgapped {
        return SearchState::Airgapped;
    }
    if !distribution_running {
        return SearchState::Down("the Ragon WSL2 distribution is not running".into());
    }
    match probe {
        Err(why) if since_start < START_GRACE => {
            let _ = why;
            SearchState::Starting
        }
        Err(why) => SearchState::Down(format!("nothing answers on 127.0.0.1:{SEARCH_PORT} ({})", one_line(why))),
        Ok(raw) => {
            let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw, ""));
            let status = head.split_whitespace().nth(1).unwrap_or("");
            if status != "200" {
                return SearchState::Down(format!("the search container answered HTTP {}", one_line(status)));
            }
            match json::parse(body.trim()) {
                Ok(v) if v.get("results").and_then(|r| r.as_array()).is_some() => SearchState::Ready,
                _ => SearchState::Down("the search container answered, but not with search results".into()),
            }
        }
    }
}

fn one_line(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(120).collect()
}

/// The `search=` value of the node's mDNS record: the port while the node advertises and the
/// search answers (or is coming up), nothing otherwise.
pub fn advertised_search_port(state: &SearchState, advertising: bool) -> Option<u16> {
    match (state, advertising) {
        (SearchState::Ready | SearchState::Starting, true) => Some(SEARCH_PORT),
        _ => None,
    }
}

/// `key=value` lines in the style of the distribution's, for `ragon node status`.
pub fn status_lines(state: &SearchState) -> String {
    let reason = match state {
        SearchState::Down(r) => one_line(r),
        SearchState::Airgapped => "/airgapped is on".to_string(),
        _ => String::new(),
    };
    format!("sidecar_search_state={}\nsidecar_search_port={SEARCH_PORT}\nsidecar_search_reason={reason}\n", state.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"query\":\"ragon\",\"results\":[]}";
    const LONG: Duration = Duration::from_secs(600);

    #[test]
    fn the_rules_are_tcp_8888_on_private_and_domain_only() {
        let s = firewall_install_script("ragon-node");
        assert!(s.contains("-Protocol TCP -LocalPort 8888 -Profile Private,Domain"));
        assert!(s.contains("-LocalPorts 8888") && s.contains(WSL_VM_CREATOR));
        assert!(!s.contains("Public") && !s.contains("Any"));
        assert!(s.contains("'ragon-node-search-tcp-8888'") && s.contains("'ragon-node-search-wsl-tcp-8888'"));
    }

    #[test]
    fn a_node_name_cannot_break_out_of_the_quotes() {
        let s = firewall_install_script("a'; Remove-Item x; '");
        assert!(s.contains("'a''; Remove-Item x; ''-search-tcp-8888'"));
        assert!(firewall_remove_script("a'b").contains("'a''b-search-tcp-8888'"));
    }

    #[test]
    fn the_remove_script_removes_both_and_never_fails_the_uninstall() {
        let s = firewall_remove_script("n");
        assert!(s.contains("Remove-NetFirewallRule") && s.contains("Remove-NetFirewallHyperVRule") && s.ends_with("exit 0"));
    }

    #[test]
    fn the_probe_is_a_json_search_on_loopback() {
        let r = probe_request();
        assert!(r.starts_with("GET /search?q=ragon&format=json HTTP/1.1\r\n") && r.contains("Host: 127.0.0.1:8888"));
        assert!(r.ends_with("\r\n\r\n"));
    }

    #[test]
    fn results_mean_ready() {
        assert_eq!(judge(true, LONG, false, Ok(OK)), SearchState::Ready);
    }

    #[test]
    fn no_answer_is_starting_inside_the_grace_and_down_after_it() {
        assert_eq!(judge(true, Duration::from_secs(5), false, Err("refused")), SearchState::Starting);
        match judge(true, LONG, false, Err("connection refused")) {
            SearchState::Down(r) => assert!(r.contains("127.0.0.1:8888") && r.contains("refused")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_stopped_distribution_or_a_wrong_answer_is_down_with_a_reason() {
        assert!(matches!(judge(false, LONG, false, Ok(OK)), SearchState::Down(r) if r.contains("not running")));
        assert!(matches!(judge(true, LONG, false, Ok("HTTP/1.1 403 Forbidden\r\n\r\n")), SearchState::Down(r) if r.contains("403")));
        assert!(matches!(judge(true, LONG, false, Ok("HTTP/1.1 200 OK\r\n\r\n<html>")), SearchState::Down(r) if r.contains("not with search results")));
    }

    #[test]
    fn airgapped_wins_over_everything() {
        assert_eq!(judge(false, LONG, true, Err("x")), SearchState::Airgapped);
        assert!(status_lines(&SearchState::Airgapped).contains("/airgapped is on"));
    }

    #[test]
    fn the_record_names_the_port_only_while_the_search_can_answer() {
        assert_eq!(advertised_search_port(&SearchState::Ready, true), Some(8888));
        assert_eq!(advertised_search_port(&SearchState::Starting, true), Some(8888));
        assert_eq!(advertised_search_port(&SearchState::Ready, false), None);
        assert_eq!(advertised_search_port(&SearchState::Down("x".into()), true), None);
        assert_eq!(advertised_search_port(&SearchState::Airgapped, true), None);
    }

    #[test]
    fn the_status_lines_carry_state_port_and_a_one_line_reason() {
        let s = status_lines(&SearchState::Down("a\nb".into()));
        assert_eq!(s, "sidecar_search_state=down\nsidecar_search_port=8888\nsidecar_search_reason=ab\n");
    }
}
