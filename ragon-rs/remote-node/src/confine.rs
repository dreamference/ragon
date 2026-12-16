//! Proof that the control plane cannot be reached from off this host, required before its first
//! start (the one that may hand out the owner's token).
//!
//! NetBird 0.80.0's combined server listens on `:<port>` on every address, whatever host its
//! configuration names (measured, control_plane.rs), and `/api/setup` answers anyone until the
//! owner exists. Its descriptor (`sidecars/netbird-server.json`) is therefore `confined`
//! (interfaces I1): the shared install gives its program an unnarrowed inbound and outbound block
//! on every profile (`ragon_supervisor::sidecar_run::firewall_rules`, `firewall::Block::BOTH`);
//! loopback is not filtered, so the tunnel and the node still reach it. Firewall code is the
//! shared owner's (I1 rule), so this crate neither writes nor reads firewall rules itself.
//!
//! The proof is the shared supervisor's read-back alone ([`ragon_supervisor::confine::prove`]),
//! read from what the system has in force, never from text a caller hands in:
//!
//! - Windows: the active firewall policy must hold an enabled, unnarrowed block of exactly this
//!   program in each direction on every profile, the firewall service must run with every profile
//!   on, and no enabled allow rule may override block rules; a refused or failed read refuses.
//! - Linux: this process's network namespace has the loopback interface alone (how the
//!   integration test runs, `bwrap --unshare-net`).
//! - Elsewhere nothing is proven, so the first start is refused.
//!
//! [`prove`] is the only way to make a [`Confined`] outside this crate's tests. Without one,
//! neither the first start's setup switch ([`crate::control_plane::server_command`]) nor
//! [`crate::management::first_setup`] is reachable: the setup fails closed.

use std::path::Path;

/// Evidence that the control plane is confined; made only by [`prove`] from the shared read-back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confined {
    how: String,
}

impl Confined {
    /// What confines it, for the console (on Windows the rules' names).
    pub fn how(&self) -> &str {
        &self.how
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Confined {
        Confined { how: "a unit test".to_string() }
    }
}

/// Whether `program` (the control plane's server) is confined, from the shared supervisor's
/// read-back of what the system has in force; a refusal says why and that the first start waits.
pub fn prove(program: &Path) -> Result<Confined, String> {
    ragon_supervisor::confine::prove(program)
        .map(|proof| Confined { how: proof.how().to_string() })
        .map_err(|why| format!("{why}; the control plane's first start waits until it is confined"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real path, on whatever system runs it: the proof is exactly the shared read-back's
    /// (the same evidence, or its refusal with the reason kept and the first start held back).
    #[test]
    fn the_proof_is_the_shared_read_back_and_a_refusal_keeps_its_reason() {
        let program = Path::new(if cfg!(windows) { r"C:\rfp\not-installed\netbird-server.exe" } else { "/nonexistent/netbird-server" });
        match (prove(program), ragon_supervisor::confine::prove(program)) {
            (Ok(ours), Ok(shared)) => assert_eq!(ours.how(), shared.how()),
            (Err(why), Err(shared)) => {
                assert!(why.starts_with(&shared), "the refusal is the shared read-back's: {why}");
                assert!(why.contains("the control plane's first start waits"), "{why}");
            }
            (ours, shared) => panic!("the proof must follow the shared read-back: {ours:?} vs {shared:?}"),
        }
    }
}
