//! The node's own peer in the overlay, as the `netbird` sidecar reports it.
//!
//! NetBird's client on the node is NetBird's own service: on Windows it runs as LocalSystem because
//! its tunnel driver (wintun) needs an administrator, which the engine's account
//! (NT SERVICE\ragon-node) is not; on Linux it is the root service `remote setup` installs with
//! sudo. So the supervisor does not run the client. It runs a watcher, `ragon node remote watch`
//! (descriptor `netbird.json`), which asks the client's own CLI (`netbird status --json`, open to
//! local users) and answers the supervisor's `/status` with one line of detail (interface I2), plus
//! the overlay address and name for the Matrix bridge, which needs the overlay (Q90, I7).

use ragon_supervisor::json::{self, Value};

/// The node peer's state, read from `netbird status --json` (NetBird 0.80.0, client/status).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerState {
    /// The node's overlay name (`ragon-<id>.netbird.selfhosted`).
    pub fqdn: String,
    /// The node's overlay address, without its prefix length.
    pub ip: String,
    pub management: bool,
    pub signal: bool,
    pub peers_connected: u64,
    pub peers_total: u64,
}

impl PeerState {
    /// Up: management and signal connected and an address held.
    pub fn up(&self) -> bool {
        self.management && self.signal && !self.ip.is_empty()
    }
}

/// Reads the client's `status --json` output. Fields that are missing read as empty or zero: the
/// client prints a partial object while it starts.
pub fn parse_status(text: &str) -> Result<PeerState, String> {
    let value = json::parse(text)?;
    if !matches!(value, Value::Object(_)) {
        return Err("netbird status: not a JSON object".to_string());
    }
    let text_of = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let connected = |key: &str| value.get(key).and_then(|v| v.get("connected")).is_some_and(Value::truthy);
    let peers = value.get("peers");
    let count = |key: &str| peers.and_then(|p| p.get(key)).and_then(Value::as_u64).unwrap_or(0);
    let ip = text_of("netbirdIp");
    Ok(PeerState {
        fqdn: text_of("fqdn"),
        ip: ip.split('/').next().unwrap_or("").to_string(),
        management: connected("management"),
        signal: connected("signal"),
        peers_connected: count("connected"),
        peers_total: count("total"),
    })
}

/// What the watcher knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Observed {
    /// The client answered.
    Status(PeerState),
    /// The client's CLI could not be run or did not answer (its service is stopped, or it is not
    /// installed): the reason, short.
    NoClient(String),
}

/// The one line of detail for the status line (I2), worded as the Linux `remote status` words the
/// node's peer and its peers (`This node:`, `Peers: N enrolled, M connected`).
pub fn detail(observed: &Observed) -> String {
    match observed {
        Observed::NoClient(reason) => format!("NetBird's client does not answer: {reason}"),
        Observed::Status(state) if state.up() => format!(
            "{} ({}), {} of {} peers connected",
            if state.fqdn.is_empty() { "this node" } else { &state.fqdn },
            state.ip,
            state.peers_connected,
            state.peers_total
        ),
        Observed::Status(state) => {
            let missing: Vec<&str> = [("management", state.management), ("signal", state.signal)]
                .into_iter()
                .filter(|(_, ok)| !ok)
                .map(|(name, _)| name)
                .collect();
            if missing.is_empty() {
                "not in the overlay yet: no overlay address".to_string()
            } else {
                format!("not in the overlay: {} not connected", missing.join(" and "))
            }
        }
    }
}

/// The body of the watcher's `GET /status`: the detail (I2) and, for the Matrix bridge, whether
/// the overlay is up and the node's overlay address and name.
pub fn status_body(observed: &Observed) -> String {
    let (up, ip, name) = match observed {
        Observed::Status(state) => (state.up(), state.ip.clone(), state.fqdn.clone()),
        Observed::NoClient(_) => (false, String::new(), String::new()),
    };
    let none_if_empty = |s: String| if s.is_empty() { Value::Null } else { Value::str(s) };
    Value::Object(vec![
        ("detail".to_string(), Value::str(detail(observed))),
        ("overlay_up".to_string(), Value::Bool(up)),
        ("overlay_ip".to_string(), none_if_empty(if up { ip } else { String::new() })),
        ("overlay_name".to_string(), none_if_empty(name)),
    ])
    .to_json()
}

/// An overlay address for tests, made at run time in NetBird's range (100.64.0.0/10) so no
/// address is written into the source.
#[cfg(test)]
pub(crate) fn test_overlay_ip() -> String {
    let n = std::process::id();
    std::net::Ipv4Addr::new(100, 64 + (n % 64) as u8, (n / 64 % 256) as u8, (n % 250 + 2) as u8).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const UP: &str = r#"{"peers":{"total":3,"connected":2,"details":[]},"cliVersion":"0.80.0","daemonVersion":"0.80.0",
        "management":{"url":"https://remote.example.org:443","connected":true,"error":""},
        "signal":{"url":"https://remote.example.org:443","connected":true,"error":""},
        "netbirdIp":"OVERLAY_IP/16","publicKey":"k","usesKernelInterface":false,
        "fqdn":"ragon-abc123.netbird.selfhosted"}"#;

    #[test]
    fn an_up_peer_reports_its_overlay_name_address_and_peers() {
        let ip = test_overlay_ip();
        let state = parse_status(&UP.replace("OVERLAY_IP", &ip)).unwrap();
        assert_eq!(state.ip, ip);
        assert!(state.up());
        let observed = Observed::Status(state);
        assert_eq!(detail(&observed), format!("ragon-abc123.netbird.selfhosted ({ip}), 2 of 3 peers connected"));
        let body = json::parse(&status_body(&observed)).unwrap();
        assert_eq!(body.get("overlay_up"), Some(&Value::Bool(true)));
        assert_eq!(body.get("overlay_ip").and_then(Value::as_str), Some(ip.as_str()));
        assert_eq!(body.get("overlay_name").and_then(Value::as_str), Some("ragon-abc123.netbird.selfhosted"));
    }

    #[test]
    fn a_peer_cut_from_management_says_which_side_is_missing_and_gives_no_address() {
        let text = UP.replace(r#""management":{"url":"https://remote.example.org:443","connected":true"#, r#""management":{"url":"https://remote.example.org:443","connected":false"#);
        let observed = Observed::Status(parse_status(&text).unwrap());
        assert_eq!(detail(&observed), "not in the overlay: management not connected");
        let body = json::parse(&status_body(&observed)).unwrap();
        assert_eq!(body.get("overlay_up"), Some(&Value::Bool(false)));
        assert_eq!(body.get("overlay_ip"), Some(&Value::Null));
    }

    #[test]
    fn a_starting_client_with_a_partial_object_is_read_not_refused() {
        let state = parse_status(r#"{"management":{"connected":true},"signal":{"connected":true}}"#).unwrap();
        assert_eq!(state.ip, "");
        assert!(!state.up());
        assert_eq!(detail(&Observed::Status(state)), "not in the overlay yet: no overlay address");
    }

    #[test]
    fn output_that_is_not_an_object_is_an_error() {
        assert!(parse_status("Daemon status: NeedsLogin").is_err());
        assert!(parse_status("[]").is_err());
    }

    #[test]
    fn a_missing_client_is_said_plainly() {
        let observed = Observed::NoClient("the NetBird service is stopped".to_string());
        assert_eq!(detail(&observed), "NetBird's client does not answer: the NetBird service is stopped");
        let body = json::parse(&status_body(&observed)).unwrap();
        assert_eq!(body.get("overlay_up"), Some(&Value::Bool(false)));
    }

    #[test]
    fn a_peer_with_neither_side_connected_names_both_and_signal_alone_names_signal() {
        let none = parse_status(r#"{"netbirdIp":"OVERLAY_IP/16"}"#).unwrap();
        assert!(!none.up());
        assert_eq!(detail(&Observed::Status(none)), "not in the overlay: management and signal not connected");
        let no_signal = parse_status(r#"{"management":{"connected":true},"signal":{"connected":false}}"#).unwrap();
        assert_eq!(detail(&Observed::Status(no_signal)), "not in the overlay: signal not connected");
    }

    #[test]
    fn an_up_peer_without_a_name_is_called_this_node_and_an_address_without_a_mask_is_kept() {
        let ip = test_overlay_ip();
        let text = format!(r#"{{"management":{{"connected":true}},"signal":{{"connected":true}},"netbirdIp":"{ip}"}}"#);
        let state = parse_status(&text).unwrap();
        assert_eq!(state.ip, ip);
        assert_eq!(state.fqdn, "");
        assert_eq!((state.peers_connected, state.peers_total), (0, 0));
        let observed = Observed::Status(state);
        assert_eq!(detail(&observed), format!("this node ({ip}), 0 of 0 peers connected"));
        let body = json::parse(&status_body(&observed)).unwrap();
        assert_eq!(body.get("overlay_name"), Some(&Value::Null));
    }

    #[test]
    fn a_down_peer_gives_no_address_but_still_gives_its_name() {
        let ip = test_overlay_ip();
        let text = format!(r#"{{"management":{{"connected":false}},"signal":{{"connected":true}},"netbirdIp":"{ip}/16","fqdn":"ragon-x.netbird.selfhosted"}}"#);
        let body = json::parse(&status_body(&Observed::Status(parse_status(&text).unwrap()))).unwrap();
        assert_eq!(body.get("overlay_up"), Some(&Value::Bool(false)));
        assert_eq!(body.get("overlay_ip"), Some(&Value::Null));
        assert_eq!(body.get("overlay_name").and_then(Value::as_str), Some("ragon-x.netbird.selfhosted"));
    }
}
