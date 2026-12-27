//! The guard of update rollback (`ragon-rescue`, ../../update-rollback/src/services.rs) in what the system
//! starts for a node: `"<ragon-rescue>" --start=<service> -- <the service's own command line>`. Whose
//! service that is, is judged by its own command line, so every reader takes the guard off here first.
//! Only the text that the set-up writes is a guard: this machine's `ragon-rescue` at its fixed path, for
//! that very service. Any other program in front stays another program's service.
//! tests/test_update_rollback_packaging.py holds the text and the paths to those of ragon-update-rollback.

use std::path::PathBuf;

/// The fixed path of `ragon-rescue` on a Mac.
pub const MAC_RESCUE: &str = "/usr/local/lib/ragon-generations/ragon-rescue";
/// Below `%ProgramFiles%`.
pub const WINDOWS_RESCUE: &str = r"Ragon-Generations\ragon-rescue.exe";

/// What a registered service is started with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Start<'a> {
    /// Its own command line.
    pub own: &'a str,
    pub guarded: bool,
}

/// Where `ragon-rescue` is on this Windows machine; empty when that is not known, and then no service
/// counts as guarded.
pub fn rescue() -> String {
    std::env::var_os("ProgramFiles").map(|folder| PathBuf::from(folder).join(WINDOWS_RESCUE).display().to_string()).unwrap_or_default()
}

/// What stands before the command line of the guarded Windows service `service`.
pub fn before(rescue: &str, service: &str) -> String {
    format!("\"{rescue}\" --start={service} -- ")
}

/// Reads the command line of the Windows service `service`. Capitals make no difference to Windows.
pub fn read<'a>(rescue: &str, service: &str, line: &'a str) -> Start<'a> {
    let guard = before(rescue, service);
    match line.split_at_checked(guard.len()) {
        Some((found, own)) if !rescue.is_empty() && found.eq_ignore_ascii_case(&guard) => Start { own, guarded: true },
        _ => Start { own: line, guarded: false },
    }
}

/// The own words of the launchd service `label`, whose definition has these.
pub fn read_words<'a>(label: &str, words: &'a [String]) -> &'a [String] {
    match words {
        [rescue, start, dashes, own @ ..] if rescue == MAC_RESCUE && start.strip_prefix("--start=") == Some(label) && dashes == "--" => own,
        _ => words,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESCUE: &str = r"C:\Program Files\Ragon-Generations\ragon-rescue.exe";
    const OWN: &str = r#""C:\Program Files\Ragon\current\bin\ragon.exe" night node"#;

    #[test]
    fn only_the_guard_that_the_set_up_writes_is_taken_off() {
        let guarded = format!("{}{OWN}", before(RESCUE, "ragon-node-night"));
        assert_eq!(read(RESCUE, "ragon-node-night", &guarded), Start { own: OWN, guarded: true });
        assert_eq!(read(RESCUE, "Ragon-Node-NIGHT", &guarded.replace("Program Files", "PROGRAM files")).own.to_lowercase(), OWN.to_lowercase());
        for line in [
            OWN.to_string(),
            guarded.replace("Ragon-Generations", "Other"),
            guarded.replace("--start=ragon-node-night", "--start=ragon-node"),
            guarded.replace("--start=", "--stop="),
            guarded.replace(" -- ", " "),
            guarded.replace("\"C:\\Program Files\\Ragon-Generations\\ragon-rescue.exe\"", "ragon-rescue.exe"),
            format!("C:\\tools\\wrap.exe {guarded}"),
            "\"C:\\Büro".into(),
            String::new(),
        ] {
            assert_eq!(read(RESCUE, "ragon-node-night", &line), Start { own: &line, guarded: false });
        }
        // A machine that does not say where its programs are has no guard to trust.
        assert!(!read("", "ragon-node-night", &format!("{}{OWN}", before("", "ragon-node-night"))).guarded);
        // One guard is taken off, never two.
        let twice = format!("{}{guarded}", before(RESCUE, "ragon-node-night"));
        assert_eq!(read(RESCUE, "ragon-node-night", &twice).own, guarded);
    }
}
