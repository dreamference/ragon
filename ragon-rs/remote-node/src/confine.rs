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

use std::path::{Path, PathBuf};

/// Evidence that the control plane's program is confined; made only by [`prove`] from the shared
/// read-back, and bound to the program it was read back for: the first start runs that program
/// and no other ([`crate::control_plane::first_start_command`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confined {
    program: PathBuf,
    how: String,
}

impl Confined {
    /// What confines it, for the console (on Windows the rules' names).
    pub fn how(&self) -> &str {
        &self.how
    }

    /// The program the read-back was for, exactly as [`prove`] was given it.
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Whether `program` is the program this proof is for: the same file once both are resolved
    /// (links, `..`, and on Windows case and the `\\?\` prefix), or, when either cannot be
    /// resolved, the same path as written (on Windows without regard to case).
    pub fn is_for(&self, program: &Path) -> bool {
        match (std::fs::canonicalize(&self.program), std::fs::canonicalize(program)) {
            (Ok(proven), Ok(asked)) => proven == asked,
            _ if cfg!(windows) => self.program.as_os_str().to_string_lossy().to_lowercase() == program.as_os_str().to_string_lossy().to_lowercase(),
            _ => self.program == program,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(program: &Path) -> Confined {
        Confined { program: program.to_path_buf(), how: "a unit test".to_string() }
    }
}

/// Whether `program` (the control plane's server) is confined, from the shared supervisor's
/// read-back of what the system has in force; a refusal says why and that the first start waits.
pub fn prove(program: &Path) -> Result<Confined, String> {
    ragon_supervisor::confine::prove(program)
        .map(|proof| Confined { program: program.to_path_buf(), how: proof.how().to_string() })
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
            (Ok(ours), Ok(shared)) => {
                assert_eq!(ours.how(), shared.how());
                assert_eq!(ours.program(), program, "the proof keeps the program it was read back for");
            }
            (Err(why), Err(shared)) => {
                assert!(why.starts_with(&shared), "the refusal is the shared read-back's: {why}");
                assert!(why.contains("the control plane's first start waits"), "{why}");
            }
            (ours, shared) => panic!("the proof must follow the shared read-back: {ours:?} vs {shared:?}"),
        }
    }

    #[test]
    fn a_proof_is_for_its_own_program_only() {
        let dir = std::env::temp_dir().join(format!("ragon-confine-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("other")).unwrap();
        let (proven, elsewhere) = (dir.join("netbird-server"), dir.join("other").join("netbird-server"));
        std::fs::write(&proven, b"x").unwrap();
        std::fs::write(&elsewhere, b"x").unwrap();
        let proof = Confined::for_test(&proven);
        assert!(proof.is_for(&proven));
        assert!(proof.is_for(&dir.join("other").join("..").join("netbird-server")), "the same file by another spelling");
        assert!(!proof.is_for(&elsewhere), "a copy elsewhere is another program");
        assert!(!proof.is_for(&dir.join("missing")), "nothing there is not the proven program");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn when_nothing_resolves_the_proof_follows_the_path_as_written() {
        let proof = Confined::for_test(Path::new("/nonexistent-rfp/netbird-server"));
        assert!(proof.is_for(Path::new("/nonexistent-rfp/netbird-server")));
        assert!(!proof.is_for(Path::new("/nonexistent-rfp/other/netbird-server")));
        assert_eq!(proof.program(), Path::new("/nonexistent-rfp/netbird-server"));
        assert_eq!(proof.how(), "a unit test");
        if !cfg!(windows) {
            assert!(!proof.is_for(Path::new("/NONEXISTENT-RFP/netbird-server")), "case counts off Windows");
            // One side resolves and the other does not: they are not the same file.
            let here = std::env::current_exe().unwrap();
            assert!(!Confined::for_test(&here).is_for(Path::new("/nonexistent-rfp/netbird-server")));
        }
    }
}
