//! The chip of a Mac node, for `server status` and Admin. M2, M3 and M4 Macs are admitted as nodes
//! although Ragon was not tested on them, and every place that shows the node says so
//! (`MAC_UNTESTED_NOTE` in install.sh, `untested` in release/fit-table.json).

/// What stands beside the name of a chip that Ragon was not tested on.
pub const UNTESTED: &str = "untested chip";

/// The generations that the fit table marks `untested`.
const UNTESTED_GENERATIONS: [u32; 3] = [2, 3, 4];

/// Whether `brand` (`machdep.cpu.brand_string`) names a chip that is admitted untested.
pub fn untested(brand: &str) -> bool {
    let Some(rest) = brand.trim().strip_prefix("Apple M") else {
        return false;
    };
    let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..digits].parse().is_ok_and(|generation| UNTESTED_GENERATIONS.contains(&generation))
}

/// The line of `server status`: `chip: Apple M4 Pro (untested chip)`.
pub fn status_line(brand: Option<&str>) -> String {
    match brand {
        Some(name) if untested(name) => format!("chip: {name} ({UNTESTED})"),
        Some(name) => format!("chip: {name}"),
        None => "chip: unknown".to_string(),
    }
}

/// The name of this Mac's chip; None on another system, and when macOS does not say it.
pub fn brand() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let args = ["-n", "machdep.cpu.brand_string"];
    let out = ragon_safegit::programs::given("/usr/sbin/sysctl").ok()?.args(args).output().ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_names_the_chip() {
        for chip in ["Apple M2 Max", "Apple M2 Ultra", "Apple M3 Max", "Apple M4 Pro", "Apple M5 Max"] {
            assert_eq!(status_line(Some(chip)), format!("chip: {chip}"));
        }
        assert_eq!(status_line(None), "chip: unknown");
    }

    #[test]
    fn the_chip_is_read_on_a_mac_only() {
        assert_eq!(brand().is_some_and(|name| name.starts_with("Apple M")), cfg!(all(target_os = "macos", target_arch = "aarch64")));
    }
}
