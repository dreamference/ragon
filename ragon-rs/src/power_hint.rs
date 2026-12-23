//! The power-loss line of `ragon doctor` on a Windows node and on a Linux node with an AMD GPU.
//! Such a PC may stay off after a power cut until somebody presses its button, and the firmware
//! setting that decides it has no portable, documented reading: WMI has no standard class for it,
//! sysfs no entry. So this is a hint, never a failure, and nothing is checked.
//!
//! `install.ps1` and `install.sh` say the same sentence at the end of a node's setup.

use std::path::Path;

/// The sentence, the same in the installers and in the Windows node guide.
pub const POWER_HINT: &str = "for the node to return after a power loss, set \"Restore on AC power loss\" / \
\"Power on after power failure\" in the PC's firmware; Ragon cannot set it";

/// Where Linux lists the AMD GPU driver's topology.
const KFD_NODES: &str = "/sys/class/kfd/kfd/topology/nodes";

/// Whether the KFD topology under `nodes` holds a GPU: a CPU's entry says gfx target 0.
fn has_amd_gpu(nodes: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(nodes) else {
        return false;
    };
    entries.flatten().any(|entry| {
        std::fs::read_to_string(entry.path().join("properties")).is_ok_and(|text| {
            text.lines().any(|line| {
                let mut words = line.split_whitespace();
                words.next() == Some("gfx_target_version")
                    && words.next().is_some_and(|version| version != "0")
            })
        })
    })
}

/// The line for a machine of `os` (as `std::env::consts::OS`), or `None`: a client, a GB10 and a
/// Mac are told nothing.
pub fn doctor_line(os: &str, is_node: bool, kfd_nodes: &Path) -> Option<String> {
    let applies = is_node && (os == "windows" || (os == "linux" && has_amd_gpu(kfd_nodes)));
    applies.then(|| format!("Power (hint): {POWER_HINT}"))
}

/// [`doctor_line`] for this machine. A Windows node's id lies under `ProgramData\Ragon`, which is
/// closed to an ordinary (or not elevated) user; the install record under `ProgramFiles` is not,
/// so either one says this is a node.
pub fn this_machine() -> Option<String> {
    let is_node = ragon_node_locator::is_node() || crate::node_update::installed().is_some();
    doctor_line(std::env::consts::OS, is_node, Path::new(KFD_NODES))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kfd(targets: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (number, target) in targets.iter().enumerate() {
            let node = dir.path().join(number.to_string());
            std::fs::create_dir(&node).unwrap();
            std::fs::write(
                node.join("properties"),
                format!("simd_count 80\ngfx_target_version {target}\n"),
            )
            .unwrap();
        }
        dir
    }

    #[test]
    fn a_windows_node_and_a_linux_amd_node_are_told_once_and_as_a_hint() {
        let amd = kfd(&["0", "110501"]);
        let line = format!("Power (hint): {POWER_HINT}");
        assert_eq!(
            doctor_line("windows", true, Path::new("/nowhere")),
            Some(line.clone())
        );
        assert_eq!(doctor_line("linux", true, amd.path()), Some(line));
    }

    #[test]
    fn a_client_a_node_without_an_amd_gpu_and_a_mac_are_told_nothing() {
        let amd = kfd(&["0", "110501"]);
        let cpu_only = kfd(&["0"]);
        assert_eq!(doctor_line("windows", false, amd.path()), None);
        assert_eq!(doctor_line("linux", false, amd.path()), None);
        assert_eq!(doctor_line("linux", true, cpu_only.path()), None);
        assert_eq!(doctor_line("linux", true, Path::new("/nowhere")), None);
        assert_eq!(doctor_line("macos", true, amd.path()), None);
    }
}
