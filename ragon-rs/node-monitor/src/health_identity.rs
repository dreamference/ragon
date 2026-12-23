//! What a node is: the installed Ragon and the kind of machine, for the rules of the primary
//! (specs/DREAMFERENCE_NODE_HEALTH.md N8). Both are read on the node itself, without a network.

use crate::host::Host;
use std::time::Duration;

/// NVIDIA's GPU in a GB10, as the PCI ids in sysfs.
const GB10: (&str, &str) = ("0x10de", "0x2e12");
const SYSCTL_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// The version the installer put there, for example `0.9.12`.
    pub product: Option<String>,
    /// A key of `health_rules::FLOORS`, or None for a machine without a measured speed.
    pub hardware: Option<&'static str>,
}

impl Identity {
    pub fn read(host: &dyn Host) -> Self {
        Self {
            product: product(host),
            hardware: hardware(host),
        }
    }
}

/// The version of the installed package, by the name of its metadata folder. A tree with two of them
/// was cut off in an update and says nothing.
pub fn product(host: &dyn Host) -> Option<String> {
    let lib = format!("{}/.local/share/dreamference/venv/lib", host.home()?);
    let mut found = None;
    for python in host.list_dir(&lib).ok()? {
        let Ok(names) = host.list_dir(&format!("{lib}/{python}/site-packages")) else {
            continue;
        };
        for name in names {
            let version = name
                .strip_prefix("dreamference-")
                .and_then(|rest| rest.strip_suffix(".dist-info"));
            if let Some(version) = version
                && found.replace(version.to_owned()).is_some()
            {
                return None;
            }
        }
    }
    found
}

fn hardware(host: &dyn Host) -> Option<&'static str> {
    const DEVICES: &str = "/sys/bus/pci/devices";
    let id = |device: &str, file: &str| {
        host.read_file(&format!("{DEVICES}/{device}/{file}"))
            .is_ok_and(|text| text.trim() == if file == "vendor" { GB10.0 } else { GB10.1 })
    };
    let devices = host.list_dir(DEVICES).unwrap_or_default();
    if devices.iter().any(|d| id(d, "vendor") && id(d, "device")) {
        return Some("nvidia-gb10");
    }
    let chip = match host.read_file("/proc/cpuinfo") {
        Ok(text) => text
            .lines()
            .find_map(|line| line.strip_prefix("model name")?.split_once(':'))
            .map(|(_, name)| name.trim().to_owned())?,
        Err(_) => {
            let args = ["-n", "machdep.cpu.brand_string"];
            let output = host.run("sysctl", &args, SYSCTL_TIMEOUT).ok()?;
            output.stdout.trim().to_owned()
        }
    };
    match chip.as_str() {
        "Apple M5 Max" => Some("apple-m5-max"),
        "Apple M5 Pro" => Some("apple-m5-pro"),
        // The firmware writes it in capitals.
        _ if chip.to_uppercase().contains("RYZEN AI MAX+ 395") => Some("amd-ryzen-ai-max-395"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;

    const LIB: &str = "/home/u/.local/share/dreamference/venv/lib";

    fn installed(names: &[&str]) -> Option<String> {
        let mut host = FakeHost::default()
            .dir(LIB, &["python3.12"])
            .dir(&format!("{LIB}/python3.12/site-packages"), names);
        host.home = Some("/home/u".into());
        product(&host)
    }

    #[test]
    fn the_version_is_the_one_of_the_installed_package() {
        let one = ["dreamference", "dreamference-0.9.12rc1.dist-info", "pip"];
        assert_eq!(installed(&one).as_deref(), Some("0.9.12rc1"));
        assert_eq!(installed(&["dreamference"]), None);
        let two = [
            "dreamference-0.9.11.dist-info",
            "dreamference-0.9.12.dist-info",
        ];
        assert_eq!(installed(&two), None);
        assert_eq!(product(&FakeHost::default()), None);
    }

    #[test]
    fn a_machine_is_known_by_its_chip_and_another_one_is_not_guessed() {
        let gpu = "/sys/bus/pci/devices/000f:01:00.0";
        let spark = |device: &str| {
            FakeHost::default()
                .dir("/sys/bus/pci/devices", &["0000:00:00.0", "000f:01:00.0"])
                .file(&format!("{gpu}/vendor"), "0x10de\n")
                .file(&format!("{gpu}/device"), device)
                .file("/proc/cpuinfo", "processor\t: 0\n")
        };
        assert_eq!(hardware(&spark("0x2e12\n")), Some("nvidia-gb10"));
        assert_eq!(hardware(&spark("0x2204\n")), None);
        let pc = |name: &str| {
            FakeHost::default().file(
                "/proc/cpuinfo",
                &format!("processor\t: 0\nmodel name\t: {name}\n"),
            )
        };
        assert_eq!(
            hardware(&pc("AMD RYZEN AI MAX+ 395 w/ Radeon 8060S")),
            Some("amd-ryzen-ai-max-395")
        );
        assert_eq!(hardware(&pc("AMD RYZEN AI 9 HX 370")), None);
        let mac =
            |name: &str| FakeHost::default().command("sysctl -n machdep.cpu.brand_string", name);
        assert_eq!(hardware(&mac("Apple M5 Max\n")), Some("apple-m5-max"));
        assert_eq!(hardware(&mac("Apple M5 Pro\n")), Some("apple-m5-pro"));
        assert_eq!(hardware(&mac("Apple M2 Ultra\n")), None);
        assert_eq!(hardware(&FakeHost::default()), None);
    }
}
