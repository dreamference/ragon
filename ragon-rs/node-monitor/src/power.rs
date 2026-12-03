//! Power and restarts (specs/DREAMFERENCE_FLEET_MONITORING.md §5.7). A UPS or battery is read from
//! the kernel's power-supply class, which any user may read, and nothing else. A restart is a
//! change of the boot id; it is "asked for" when `dreamference/node/reboots.json` (written by
//! `NodeRebootRecord` before Ragon reboots a node) holds a record just before the boot, and
//! otherwise "unexpected", amber by default (FQ11 default (a)). The probe writes one file, its own
//! `monitor/boot.json`, to remember the last boot id; nothing else.
//!
//! Behind `[monitor.fleet] enabled` (default off); until the shared switch lands this module reads
//! the same key itself (`fleet_enabled`).

use crate::host::Host;
use crate::{Item, State, Weight};
use serde_json::{Value, json};

/// A battery under this percentage on battery power is red (§5, row 5.7).
const LOW_PERCENT: u64 = 20;
/// A boot is "asked for" when a record was made at most this long before it (the record is written just before the reboot, so a later crash is not excused).
const RECORD_WINDOW_S: i64 = 900;
/// Clock slack between the record and the boot time derived from the uptime.
const SLACK_S: i64 = 120;
/// How long an unexpected restart stays amber.
const AMBER_S: i64 = 24 * 3600;

/// Every path the probe reads or writes, so a test can put them under any root.
#[derive(Clone, Debug)]
pub struct Paths {
    pub power_supply: String,
    pub boot_id: String,
    pub uptime: String,
    pub record: String,
    pub state: String,
}

impl Paths {
    pub fn for_home(home: &str) -> Paths {
        Paths {
            power_supply: "/sys/class/power_supply".into(),
            boot_id: "/proc/sys/kernel/random/boot_id".into(),
            uptime: "/proc/uptime".into(),
            record: format!("{home}/.local/share/dreamference/node/reboots.json"),
            state: format!("{home}/.local/share/dreamference/monitor/boot.json"),
        }
    }
}

/// `[monitor.fleet] enabled = true` in the user's config (default off).
pub fn fleet_enabled(host: &dyn Host, home: &str) -> bool {
    let Ok(text) = host.read_file(&format!("{home}/.config/dreamference/config.toml")) else {
        return false;
    };
    let mut inside = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            inside = line == "[monitor.fleet]";
        } else if inside {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim() == "enabled" {
                    return value.trim() == "true";
                }
            }
        }
    }
    false
}

pub fn probe(host: &dyn Host) -> Vec<Item> {
    let Some(home) = host.home() else {
        return Vec::new();
    };
    if !fleet_enabled(host, &home) {
        return Vec::new();
    }
    probe_at(host, &Paths::for_home(&home))
}

pub fn probe_at(host: &dyn Host, paths: &Paths) -> Vec<Item> {
    let mut items = supplies(host, paths);
    items.push(restart(host, paths));
    items
}

fn attr(host: &dyn Host, dir: &str, name: &str, file: &str) -> Option<String> {
    let text = host.read_file(&format!("{dir}/{name}/{file}")).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn supplies(host: &dyn Host, paths: &Paths) -> Vec<Item> {
    let dir = &paths.power_supply;
    let names = host.list_dir(dir).unwrap_or_default();
    let mut items = Vec::new();
    for name in names {
        let kind = attr(host, dir, &name, "type").unwrap_or_default();
        if kind != "Battery" && kind != "UPS" {
            continue;
        }
        // A peripheral's battery (a mouse, a headset) is not the node's.
        if attr(host, dir, &name, "scope").as_deref() == Some("Device") {
            continue;
        }
        items.push(supply_item(host, dir, &name, &kind));
    }
    if items.is_empty() {
        items.push(Item::new(
            "power",
            State::Off,
            Weight::Item,
            "no UPS or battery in the power-supply class",
        ));
    }
    items
}

fn supply_item(host: &dyn Host, dir: &str, name: &str, kind: &str) -> Item {
    let status = attr(host, dir, name, "status").unwrap_or_default();
    let health = attr(host, dir, name, "health").unwrap_or_default();
    let capacity = attr(host, dir, name, "capacity").and_then(|c| c.parse::<u64>().ok());
    let fault = !matches!(health.as_str(), "" | "Good" | "Unknown");
    let on_battery = status == "Discharging";
    let percent = capacity.map_or("unknown".to_string(), |c| format!("{c} %"));
    let (state, detail) = if fault {
        (State::Down, format!("{kind} {name} reports a fault ({health})"))
    } else if on_battery && capacity.is_some_and(|c| c < LOW_PERCENT) {
        (State::Down, format!("{kind} {name} on battery at {percent}"))
    } else if on_battery {
        (State::Degraded, format!("{kind} {name} on battery at {percent}"))
    } else {
        (State::Ok, format!("{kind} {name}: {} at {percent}", status.to_lowercase()))
    };
    Item::new(&format!("power:{name}"), state, Weight::Item, detail).with_values(
        json!({ "type": kind, "status": status, "health": health, "capacity": capacity }),
    )
}

fn recorded_before(record: &str, boot_at: i64) -> bool {
    let Ok(doc) = serde_json::from_str::<Value>(record) else {
        return false;
    };
    doc["expected"].as_array().is_some_and(|list| {
        list.iter().filter_map(|e| e["at"].as_i64()).any(|at| {
            at <= boot_at + SLACK_S && boot_at - at <= RECORD_WINDOW_S
        })
    })
}

fn restart(host: &dyn Host, paths: &Paths) -> Item {
    let unknown = |why: &str| Item::new("restarts", State::Unknown, Weight::Item, why);
    let Ok(boot_id) = host.read_file(&paths.boot_id) else {
        return unknown("the boot id cannot be read");
    };
    let boot_id = boot_id.trim().to_string();
    let now = host.now_unix() as i64;
    let uptime = host
        .read_file(&paths.uptime)
        .ok()
        .and_then(|t| t.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0) as i64;
    let previous = host
        .read_file(&paths.state)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let (boot_at, asked) = match &previous {
        Some(p) if p["boot_id"] == boot_id.as_str() => {
            (p["boot_at"].as_i64().unwrap_or(now), p["asked"].as_bool().unwrap_or(true))
        }
        other => {
            let boot_at = now - uptime;
            // The first look has nothing to compare with: not a restart.
            let asked = other.is_none()
                || host
                    .read_file(&paths.record)
                    .is_ok_and(|r| recorded_before(&r, boot_at));
            let state = json!({ "boot_id": boot_id, "boot_at": boot_at, "asked": asked });
            // A node whose state folder cannot be written still reports; it just cannot remember.
            let _ = host.write_file(&paths.state, &state.to_string());
            (boot_at, asked)
        }
    };
    let values = json!({ "boot_id": boot_id, "boot_at": boot_at, "asked": asked });
    if !asked && now - boot_at < AMBER_S {
        let (h, m) = ((boot_at.rem_euclid(86400)) / 3600, (boot_at.rem_euclid(3600)) / 60);
        Item::new(
            "restarts",
            State::Degraded,
            Weight::Item,
            format!("restarted at {h:02}:{m:02} UTC without being asked (power or a crash?)"),
        )
        .with_values(values)
    } else {
        Item::new("restarts", State::Ok, Weight::Item, "no unexpected restart")
            .with_values(values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;

    const NOW: u64 = 1_800_000_000;

    fn paths() -> Paths {
        Paths::for_home("/h")
    }

    fn supply(h: FakeHost, name: &str, kind: &str, status: &str, cap: &str, health: &str) -> FakeHost {
        let base = format!("/sys/class/power_supply/{name}");
        let mut h = h.file(&format!("{base}/type"), kind).file(&format!("{base}/status"), status);
        h = h.file(&format!("{base}/capacity"), cap);
        if !health.is_empty() {
            h = h.file(&format!("{base}/health"), health);
        }
        let mut names = h.dirs.get("/sys/class/power_supply").cloned().unwrap_or_default();
        names.push(name.to_string());
        h.dirs.insert("/sys/class/power_supply".into(), names);
        h
    }

    fn boot(boot_id: &str) -> FakeHost {
        let mut h = FakeHost::default()
            .file("/proc/sys/kernel/random/boot_id", boot_id)
            .file("/proc/uptime", "600.5 1000.0");
        h.now = NOW;
        h
    }

    fn item<'a>(items: &'a [Item], name: &str) -> &'a Item {
        items.iter().find(|i| i.name == name).unwrap()
    }

    #[test]
    fn a_ups_on_mains_is_ok() {
        let h = supply(boot("a"), "ups0", "UPS", "Charging\n", "100\n", "Good");
        let items = supplies(&h, &paths());
        assert_eq!(item(&items, "power:ups0").state, State::Ok);
    }

    #[test]
    fn on_battery_is_amber_and_under_twenty_percent_is_red() {
        let h = supply(boot("a"), "BAT0", "Battery", "Discharging", "55", "");
        assert_eq!(item(&supplies(&h, &paths()), "power:BAT0").state, State::Degraded);
        let h = supply(boot("a"), "BAT0", "Battery", "Discharging", "19", "");
        assert_eq!(item(&supplies(&h, &paths()), "power:BAT0").state, State::Down);
        let h = supply(boot("a"), "BAT0", "Battery", "Discharging", "20", "");
        assert_eq!(item(&supplies(&h, &paths()), "power:BAT0").state, State::Degraded);
    }

    #[test]
    fn a_fault_is_red_even_on_mains() {
        let h = supply(boot("a"), "ups0", "UPS", "Charging", "100", "Overheat");
        let it = supply_item(&h, "/sys/class/power_supply", "ups0", "UPS");
        assert_eq!(it.state, State::Down);
        assert!(it.detail.contains("fault"));
    }

    #[test]
    fn no_supply_class_is_off_and_mains_and_peripherals_are_skipped() {
        let items = supplies(&boot("a"), &paths());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].state, State::Off);
        let mut h = supply(boot("a"), "AC", "Mains", "", "0", "");
        h = supply(h, "mouse", "Battery", "Discharging", "5", "");
        h = h.file("/sys/class/power_supply/mouse/scope", "Device");
        assert_eq!(supplies(&h, &paths())[0].state, State::Off);
    }

    #[test]
    fn the_first_look_is_not_a_restart_and_is_remembered() {
        let h = boot("id-1\n");
        let it = restart(&h, &paths());
        assert_eq!(it.state, State::Ok);
        let written = h.written.borrow();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].0, "/h/.local/share/dreamference/monitor/boot.json");
    }

    #[test]
    fn a_changed_boot_id_without_a_record_is_unexpected() {
        let h = boot("id-2").file(
            "/h/.local/share/dreamference/monitor/boot.json",
            r#"{"boot_id":"id-1","boot_at":1,"asked":true}"#,
        );
        let it = restart(&h, &paths());
        assert_eq!(it.state, State::Degraded);
        assert!(it.detail.contains("without being asked"));
        assert!(h.written.borrow()[0].1.contains("\"asked\":false"));
    }

    #[test]
    fn a_changed_boot_id_with_a_recorded_reboot_is_fine() {
        let at = NOW as i64 - 600 - 90;
        let h = boot("id-2")
            .file(
                "/h/.local/share/dreamference/monitor/boot.json",
                r#"{"boot_id":"id-1","boot_at":1,"asked":true}"#,
            )
            .file(
                "/h/.local/share/dreamference/node/reboots.json",
                &format!(r#"{{"expected":[{{"at":{at},"reason":"update"}}]}}"#),
            );
        assert_eq!(restart(&h, &paths()).state, State::Ok);
    }

    #[test]
    fn an_old_record_does_not_excuse_a_later_boot() {
        let at = NOW as i64 - 600 - 1800;
        let h = boot("id-2")
            .file(
                "/h/.local/share/dreamference/monitor/boot.json",
                r#"{"boot_id":"id-1","boot_at":1,"asked":true}"#,
            )
            .file(
                "/h/.local/share/dreamference/node/reboots.json",
                &format!(r#"{{"expected":[{{"at":{at},"reason":"update"}}]}}"#),
            );
        assert_eq!(restart(&h, &paths()).state, State::Degraded);
    }

    #[test]
    fn an_unexpected_restart_stays_amber_then_clears_after_a_day() {
        let state = r#"{"boot_id":"id-2","boot_at":1799990000,"asked":false}"#;
        let h = boot("id-2").file("/h/.local/share/dreamference/monitor/boot.json", state);
        assert_eq!(restart(&h, &paths()).state, State::Degraded);
        assert!(h.written.borrow().is_empty());
        let mut late = boot("id-2").file("/h/.local/share/dreamference/monitor/boot.json", state);
        late.now = NOW + 2 * 86400;
        assert_eq!(restart(&late, &paths()).state, State::Ok);
    }

    #[test]
    fn an_unreadable_boot_id_is_unknown() {
        let mut h = FakeHost::default();
        h.now = NOW;
        assert_eq!(restart(&h, &paths()).state, State::Unknown);
    }

    #[test]
    fn the_probe_is_off_unless_the_fleet_switch_is_on() {
        let mut h = boot("id-1");
        h.home = Some("/h".into());
        assert!(probe(&h).is_empty());
        let h = h.file(
            "/h/.config/dreamference/config.toml",
            "[other]\nenabled = true\n[monitor.fleet]\nenabled = true # on\n",
        );
        let items = probe(&h);
        assert!(items.iter().any(|i| i.name == "restarts"));
        assert!(items.iter().any(|i| i.name == "power" && i.state == State::Off));
    }

    #[test]
    fn the_record_window_has_edges() {
        let boot = 1_000_000;
        let rec = |at: i64| format!(r#"{{"expected":[{{"at":{at}}}]}}"#);
        assert!(recorded_before(&rec(boot - 900), boot));
        assert!(!recorded_before(&rec(boot - 901), boot));
        assert!(recorded_before(&rec(boot + 120), boot));
        assert!(!recorded_before(&rec(boot + 121), boot));
        assert!(!recorded_before("not json", boot));
        assert!(!recorded_before(r#"{"expected":3}"#, boot));
    }

    #[test]
    fn a_corrupt_state_file_counts_as_a_first_look() {
        let h = boot("id-2").file("/h/.local/share/dreamference/monitor/boot.json", "{trunc");
        assert_eq!(restart(&h, &paths()).state, State::Ok);
        assert_eq!(h.written.borrow().len(), 1);
    }

    #[test]
    fn a_fault_through_the_probe_and_unknown_health_and_missing_capacity() {
        let h = supply(boot("a"), "ups0", "UPS", "Charging", "100", "Overheat");
        assert_eq!(item(&probe_at(&h, &paths()), "power:ups0").state, State::Down);
        let h = supply(boot("a"), "ups0", "UPS", "Charging", "100", "Unknown");
        assert_eq!(item(&supplies(&h, &paths()), "power:ups0").state, State::Ok);
        let h = boot("a")
            .file("/sys/class/power_supply/b/type", "Battery")
            .file("/sys/class/power_supply/b/status", "Discharging")
            .dir("/sys/class/power_supply", &["b"]);
        assert_eq!(item(&supplies(&h, &paths()), "power:b").state, State::Degraded);
    }

    #[test]
    fn the_probe_writes_only_its_own_state_file() {
        let h = boot("id-2").file(
            "/h/.local/share/dreamference/monitor/boot.json",
            r#"{"boot_id":"id-1","boot_at":1,"asked":true}"#,
        );
        probe_at(&h, &paths());
        let written = h.written.borrow();
        assert!(written.iter().all(|(p, _)| p == "/h/.local/share/dreamference/monitor/boot.json"));
    }
}
