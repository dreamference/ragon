//! Chip name for Mac node status and Admin.

pub fn status_line(brand: Option<&str>) -> String {
    format!("chip: {}", brand.unwrap_or("unknown"))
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
