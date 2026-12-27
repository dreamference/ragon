//! An update of a node folder on a real Windows, for `tests/windows/web-page-native.ps1`: the folders, the
//! web page and the Advisor's service are real, and only the engine's service is stood in for, which
//! needs a GPU. Run by that script alone, in a folder it made.

use super::*;

/// The engine answers from a tree unless its `bin` holds this file.
const UNHEALTHY: &str = "proof-unhealthy";

struct Proof<'a>(CommandHost<'a>);

/// Whether the script made the service RagonAdvisor; a machine's own is not asked about, stopped or started.
fn advisor_here() -> bool {
    std::env::var_os("RAGON_PAGE_PROOF_ADVISOR").is_some()
}

impl NodeHost for Proof<'_> {
    fn jobs_in_flight(&self) -> anyhow::Result<usize> {
        Ok(0)
    }
    fn stop(&self) -> anyhow::Result<()> {
        if advisor_here() { stop_advisor() } else { Ok(()) }
    }
    fn start_healthy(&self) -> anyhow::Result<()> {
        if self.0.install.current().join("bin").join(UNHEALTHY).exists() { bail!("the proof's engine does not answer") } else { Ok(()) }
    }
    fn end_pages(&self, pages: &mut Vec<Page>) -> anyhow::Result<()> {
        self.0.end_pages(pages)
    }
    fn start_pages(&self, pages: &[Page]) {
        self.0.start_pages(pages);
    }
    fn start_advisor(&self) -> anyhow::Result<()> {
        if advisor_here() { self.0.start_advisor() } else { Ok(()) }
    }
    fn check_pages(&self) -> anyhow::Result<()> {
        self.0.check_pages()
    }
    fn advisor_state(&self) -> anyhow::Result<&'static str> {
        if advisor_here() { self.0.advisor_state() } else { Ok("absent") }
    }
}

#[test]
#[ignore = "run by tests/windows/web-page-native.ps1"]
fn update_of_the_proof_s_folder() {
    let root = PathBuf::from(std::env::var_os("RAGON_PAGE_PROOF_ROOT").expect("the script names its folder"));
    assert!(root.join("ragon-page-proof").is_file(), "{} is not a folder of the proof", root.display());
    let install = NodeInstall { root: root.clone(), tag: "v0.0.1".into(), service: "ragon-page-proof".into(), port: 1, state_dir: root.join("state"), jobs_dir: None };
    match swap(&install, &Proof(CommandHost { install: &install, wait_s: 1 }), "v0.0.2") {
        Ok(Outcome::Updated) => println!("PROOF updated"),
        Ok(Outcome::RolledBack { reason, restarted }) => println!("PROOF rolled back, restarted {restarted}: {reason}"),
        Err(why) => println!("PROOF refused or failed: {why:#}"),
    }
}
