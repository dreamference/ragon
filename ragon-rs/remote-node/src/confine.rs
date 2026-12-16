//! Proof that the control plane cannot be reached from off this host, required before its first
//! start (the one that may hand out the owner's token).
//!
//! NetBird 0.80.0's combined server listens on `:<port>` on every address, whatever host its
//! configuration names (measured, control_plane.rs), and `/api/setup` answers anyone until the
//! owner exists. Its descriptor (`sidecars/netbird-server.json`) is therefore `confined`
//! (interfaces I1): the shared install gives its program an unnarrowed inbound and outbound block
//! on every profile (`ragon_supervisor::sidecar_run::firewall_rules`, `firewall::Block::BOTH`);
//! loopback is not filtered, so the tunnel and the node still reach it. Firewall code is the
//! shared owner's (I1 rule), so this crate neither writes nor reads firewall rules itself:
//!
//! - Windows: the shared read-back of those two blocks (asked of rel11-w-shared). Until it is
//!   there, [`prove`] refuses, so the first start does not happen on Windows.
//! - Anywhere else: a network namespace with only the loopback interface (how the integration
//!   test runs, `bwrap --unshare-net`).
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

/// The check for this system: the firewall on Windows, the network namespace elsewhere.
pub fn prove(program: &Path) -> Result<Confined, String> {
    if cfg!(windows) {
        Err(windows_refusal(program))
    } else {
        by_namespace(&std::fs::read_to_string("/proc/self/net/dev").map_err(|error| format!("/proc/self/net/dev: {error}"))?)
    }
}

/// Why Windows refuses for now: the read-back of the confined blocks is the shared firewall
/// code's, and it is not there yet.
fn windows_refusal(program: &Path) -> String {
    format!(
        "the firewall blocks for {} (its descriptor is confined) cannot be read back yet: that check belongs to the shared firewall code; the first start waits for it",
        program.display()
    )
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

    /// On Windows nothing in this crate can prove confinement: the first start is refused with the
    /// reason, on the real path.
    #[test]
    fn windows_refuses_until_the_shared_read_back_is_there() {
        let why = windows_refusal(Path::new("C:\\R\\netbird-server.exe"));
        assert!(why.contains("netbird-server.exe") && why.contains("shared firewall code"), "{why}");
        if cfg!(windows) {
            assert_eq!(prove(Path::new("C:\\R\\netbird-server.exe")).unwrap_err(), why);
        }
    }
}
