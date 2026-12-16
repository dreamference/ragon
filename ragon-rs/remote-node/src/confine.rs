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
//! - Windows: the shared firewall code's read-back of what the firewall enforces now for the
//!   program (`ragon_supervisor::firewall::confined_blocks`, rel11-w-shared): both directions must
//!   be blocked. A build without that read-back (feature `shared-confined` off, until PR #522
//!   lands) refuses, so a Windows first start happens only on a proof read from the firewall.
//! - Anywhere else: the kernel's own interface list for this process (`/proc/self/net/dev`), in
//!   a network namespace with only the loopback interface (how the integration test runs,
//!   `bwrap --unshare-net`).
//!
//! [`prove`] is the only way to make a [`Confined`] outside this crate's tests: it reads the
//! platform itself and takes no evidence from its caller. Without one, neither the first start's
//! setup switch ([`crate::control_plane::server_command`]) nor [`crate::management::first_setup`]
//! is reachable: the setup fails closed.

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

/// The check for this system, read from the platform itself: the shared firewall read-back of
/// `program`'s blocks on Windows, the kernel's interface list elsewhere.
pub fn prove(program: &Path) -> Result<Confined, String> {
    #[cfg(windows)]
    {
        from_blocks(program, windows_blocks(program))
    }
    #[cfg(not(windows))]
    {
        let _ = program;
        from_net_dev(&std::fs::read_to_string("/proc/self/net/dev").map_err(|error| format!("/proc/self/net/dev: {error}"))?)
    }
}

/// The directions in which the firewall blocks the program now, as the read-back reports them.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Blocked {
    inbound: bool,
    outbound: bool,
}

/// What the firewall enforces now for `program`, read back by the shared firewall code (enabled
/// block rules for exactly that program on every profile, protocol, port and address; an error when
/// it cannot be read or a profile is off).
#[cfg(all(windows, feature = "shared-confined"))]
fn windows_blocks(program: &Path) -> Result<Blocked, String> {
    use ragon_supervisor::firewall::{Block, confined_blocks};
    let blocks = confined_blocks(&program.display().to_string())?;
    Ok(Blocked { inbound: blocks.contains(&Block::Inbound), outbound: blocks.contains(&Block::Outbound) })
}

#[cfg(all(windows, not(feature = "shared-confined")))]
fn windows_blocks(_program: &Path) -> Result<Blocked, String> {
    Err("this build has no shared firewall read-back (rel11-w-shared, PR #522)".to_string())
}

/// Confined only when the read-back shows both directions blocked; a read-back that failed, or a
/// missing direction, refuses and names what is missing.
#[cfg_attr(not(windows), allow(dead_code))]
fn from_blocks(program: &Path, read: Result<Blocked, String>) -> Result<Confined, String> {
    let blocked = read.map_err(|error| format!("the firewall blocks for {} cannot be read back: {error}; the first start waits for them", program.display()))?;
    let missing: Vec<&str> = [(!blocked.inbound).then_some("inbound"), (!blocked.outbound).then_some("outbound")].into_iter().flatten().collect();
    if missing.is_empty() {
        Ok(Confined { how: format!("the firewall blocks every inbound and outbound connection of {}", program.display()) })
    } else {
        Err(format!(
            "the firewall does not block the {} connections of {} (its descriptor is confined): the first start waits until the node's install makes the rules again",
            missing.join(" and "),
            program.display()
        ))
    }
}

/// From the kernel's `/proc/self/net/dev`: confined when loopback is the only interface. Private:
/// the text always comes from the kernel, never from a caller.
#[cfg_attr(windows, allow(dead_code))]
fn from_net_dev(net_dev: &str) -> Result<Confined, String> {
    let interfaces: Vec<&str> = net_dev.lines().filter_map(|line| line.split_once(':')).map(|(name, _)| name.trim()).filter(|name| !name.is_empty() && !name.contains('|')).collect();
    match interfaces.as_slice() {
        ["lo"] => Ok(Confined { how: "a network namespace with only loopback".to_string() }),
        [] => Err("no network interfaces were listed".to_string()),
        others => Err(format!("this network namespace has interfaces besides loopback: {}", others.join(", "))),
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
        assert!(from_net_dev(&format!("{NET_DEV}{lo}")).is_ok());
        let open = from_net_dev(&format!("{NET_DEV}{lo}{eth}")).unwrap_err();
        assert!(open.contains("eno1"), "{open}");
        assert!(from_net_dev(NET_DEV).is_err());
    }

    /// The Windows decision on the read-back's answer: both directions blocked confines; either one
    /// missing, both missing, or a read-back that failed refuses and says what is missing.
    #[test]
    fn both_blocks_must_be_read_back_and_either_one_missing_refuses() {
        let program = Path::new("C:\\R\\netbird-server.exe");
        let read = |inbound, outbound| Ok(Blocked { inbound, outbound });
        assert!(from_blocks(program, read(true, true)).unwrap().how().contains("netbird-server.exe"));
        let no_out = from_blocks(program, read(true, false)).unwrap_err();
        assert!(no_out.contains("outbound") && !no_out.contains("inbound and"), "{no_out}");
        let no_in = from_blocks(program, read(false, true)).unwrap_err();
        assert!(no_in.contains("the inbound connections"), "{no_in}");
        assert!(from_blocks(program, read(false, false)).unwrap_err().contains("inbound and outbound"));
        let unread = from_blocks(program, Err("the Public profile is off".to_string())).unwrap_err();
        assert!(unread.contains("cannot be read back") && unread.contains("Public profile"), "{unread}");
    }

    /// The real path on Windows: without the shared read-back in the build, the first start is
    /// refused with the reason; with it, the box proof (tests/confined_descriptor.rs, ignored)
    /// checks the real firewall.
    #[cfg(all(windows, not(feature = "shared-confined")))]
    #[test]
    fn windows_without_the_shared_read_back_refuses() {
        let why = prove(Path::new("C:\\R\\netbird-server.exe")).unwrap_err();
        assert!(why.contains("no shared firewall read-back") && why.contains("netbird-server.exe"), "{why}");
    }
}
