//! The Mac node's power settings (specs/DREAMFERENCE_MAC_NODE.md §4.2): on mains no system sleep,
//! start after a power failure, wake for network access (`pmset -c sleep 0 autorestart 1 womp 1`);
//! display sleep is left alone. Set by `server setup` after a yes, restored at uninstall from the values
//! saved before the change. On battery (a laptop, MN6) the supervisor does not fight sleep: it reports
//! `state: battery` instead of `healthy` (the node no longer advertises ready) and closes admission
//! for new sessions below [`MIN_CHARGE_PCT`]; `server status` says `power: battery`.
//!
//! Everything here is pure (argument lists and parsers) and is tested on every platform; running
//! `pmset` (root for a change, any user for a reading) is in src/cli.rs, macOS only.

#[cfg(unix)]
use crate::held_folder::Folder;
#[cfg(unix)]
use std::path::Path;

/// The settings the node changes on mains, in `pmset` order.
pub const NODE_SETTINGS: [(&str, &str); 3] = [("sleep", "0"), ("autorestart", "1"), ("womp", "1")];

/// The file in the state directory that keeps the values from before the change.
pub const SAVED_FILE: &str = "pmset-before.txt";

/// Keeps the values from before Ragon's change in the state folder, or takes the file away when there
/// are none ([`crate::host_setup_mac`], which writes it as root).
///
/// # Errors
/// They could not be written.
#[cfg(unix)]
pub fn write_saved(folder: &Folder, values: &[(String, String)]) -> Result<(), String> {
    let told = |e: std::io::Error| format!("cannot save the power settings: {e}");
    // Takes the place of a link or of another account's file, and writes through neither.
    folder.move_folder_aside(SAVED_FILE).map_err(told)?;
    if values.is_empty() {
        return match folder.remove(SAVED_FILE) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(told(e)),
            _ => Ok(()),
        };
    }
    folder.write_public(SAVED_FILE, saved_text(values).as_bytes()).map_err(told)
}

/// The settings [`write_saved`] wrote there; `None` when there is no file of `writer`'s: nothing, a
/// link, or what the service's account, which owns the folder, put there itself.
///
/// # Errors
/// What is there could not be looked at or read.
#[cfg(unix)]
pub fn read_saved(folder: &Folder, writer: u32) -> std::io::Result<Option<Vec<(String, String)>>> {
    // A byte that is no UTF-8 damages its line and no other: [`parse_saved`] drops it.
    Ok(folder.read_of(SAVED_FILE, writer)?.map(|bytes| parse_saved(&String::from_utf8_lossy(&bytes))))
}

/// Puts back the settings [`write_saved`] wrote in the folder (`saved` names the file there) through
/// `pmset`, and takes the file away, whether that worked or not: the uninstall goes on. A setting that
/// is no longer the node's in `now` (what `pmset -g custom` says) was changed since and stays. What
/// to print of it.
///
/// # Errors
/// The settings could not be read or not be restored; the message has what to run by hand.
#[cfg(unix)]
pub fn restore_saved(
    folder: &Folder,
    saved: &Path,
    writer: u32,
    now: impl FnOnce() -> Result<String, String>,
    pmset: impl FnOnce(&[String]) -> Result<(), String>,
) -> Result<Option<String>, String> {
    let not = |why: String| format!("power settings not restored: {why}");
    let said = match read_saved(folder, writer) {
        Ok(Some(values)) if values.is_empty() => Ok(None),
        Ok(Some(values)) => {
            let words = |values: &[(String, String)]| restore_args(values).map(|args| args.join(" ")).unwrap_or_default();
            let by_hand = |why: String, values: &[(String, String)]| not(format!("{why}; run it by hand: sudo pmset {}", words(values)));
            match now().map(|text| parse_custom_ac(&text)) {
                Err(why) => Err(by_hand(why, &values)),
                Ok(now) if now.is_empty() => Err(by_hand("pmset named no settings for mains power".into(), &values)),
                Ok(now) => {
                    let ours = |key: &str| now.iter().any(|(name, value)| name == key && NODE_SETTINGS.contains(&(key, value.as_str())));
                    let (back, stay): (Vec<_>, Vec<_>) = values.into_iter().partition(|(key, _)| ours(key));
                    let stays = stay.iter().fold(String::new(), |text, (key, before)| {
                        format!("{text}power on mains: {key} was changed since the set-up and stays (it was {before} before Ragon)\n")
                    });
                    match restore_args(&back) {
                        None => Ok(Some(stays.trim_end().into())),
                        Some(args) => match pmset(&args) {
                            Ok(()) => Ok(Some(format!("{stays}power on mains restored: pmset {}", words(&back)))),
                            Err(why) => Err(by_hand(why, &back)),
                        },
                    }
                }
            }
        }
        Ok(None) if saved.symlink_metadata().is_ok() => {
            Ok(Some(not(format!("{} is not the file the install wrote", saved.display()))))
        }
        Ok(None) => Ok(None),
        Err(e) => Err(not(format!("cannot read {}: {e}", saved.display()))),
    };
    // The name goes, whatever is at it: a link itself, not what it leads to.
    let _ = folder.remove(SAVED_FILE);
    said
}

/// The `AC Power:` section of `pmset -g custom`, restricted to the keys in [`NODE_SETTINGS`], in
/// that order. A key the machine does not list (a laptop without `autorestart`) is absent.
pub fn parse_custom_ac(text: &str) -> Vec<(String, String)> {
    let mut in_ac = false;
    let mut found: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if !line.starts_with(char::is_whitespace) {
            in_ac = line.trim_end().trim_end_matches(':') == "AC Power";
            continue;
        }
        if !in_ac {
            continue;
        }
        // `Sleep On Power Button 1` has spaces in its name: the value is the last word.
        let Some((key, value)) = line.trim().rsplit_once(char::is_whitespace) else { continue };
        let key = key.trim();
        if NODE_SETTINGS.iter().any(|(k, _)| *k == key) {
            found.push((key.to_string(), value.to_string()));
        }
    }
    NODE_SETTINGS
        .iter()
        .filter_map(|(k, _)| found.iter().find(|(f, _)| f == k).cloned())
        .collect()
}

/// The saved file's text: one `key value` line per setting.
pub fn saved_text(values: &[(String, String)]) -> String {
    values.iter().map(|(k, v)| format!("{k} {v}\n")).collect()
}

/// Reads [`saved_text`] back; lines for keys the node does not manage, or with a value that is not
/// a number, are dropped, so a damaged file never feeds `pmset` anything else.
pub fn parse_saved(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, v)| {
            NODE_SETTINGS.iter().any(|(n, _)| n == k) && !v.is_empty() && v.chars().all(|c| c.is_ascii_digit())
        })
        .collect()
}

/// `pmset` arguments that put the saved values back, or `None` when nothing was saved.
pub fn restore_args(saved: &[(String, String)]) -> Option<Vec<String>> {
    if saved.is_empty() {
        return None;
    }
    let mut args = vec!["-c".to_string()];
    for (key, value) in saved {
        args.push(key.clone());
        args.push(value.clone());
    }
    Some(args)
}

/// Where the Mac draws power from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerSource {
    Mains,
    Battery,
    Unknown,
}

impl PowerSource {
    /// The value of the `power:` line of `server status`.
    pub fn as_str(self) -> &'static str {
        match self {
            PowerSource::Mains => "mains",
            PowerSource::Battery => "battery",
            PowerSource::Unknown => "unknown",
        }
    }
}

/// `pmset -g batt`'s first line: `Now drawing from 'AC Power'` (or `'Battery Power'`, `'UPS Power'`).
pub fn parse_batt(text: &str) -> PowerSource {
    let Some(line) = text.lines().find(|l| l.contains("drawing from")) else { return PowerSource::Unknown };
    if line.contains("'AC Power'") {
        PowerSource::Mains
    } else if line.contains("'Battery Power'") || line.contains("'UPS Power'") {
        PowerSource::Battery
    } else {
        PowerSource::Unknown
    }
}

/// Below this charge (percent) a node on battery admits no new sessions [E: spec §4.2].
pub const MIN_CHARGE_PCT: u8 = 20;
/// How often the supervisor reads `pmset -g batt` (any user may).
pub const POLL_S: u64 = 60;

/// The internal battery's charge from `pmset -g batt`'s second line
/// (` -InternalBattery-0 (id=1)\t81%; discharging; ...`); `None` on a desktop or an unreadable line.
pub fn parse_charge(text: &str) -> Option<u8> {
    let line = text.lines().find(|l| l.contains("InternalBattery"))?;
    line.split(|c: char| c.is_whitespace() || c == ';')
        .find_map(|word| word.strip_suffix('%')?.parse::<u8>().ok())
        .filter(|pct| *pct <= 100)
}

/// The node on battery: its charge, when the Mac says, and whether it admits new sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    pub charge: Option<u8>,
    pub admitting: bool,
}

/// `None` on mains or when the source is unknown (nothing changes); on battery or UPS power the
/// charge and admission. An unknown charge (a desktop on a UPS) never closes admission.
pub fn battery(batt: &str, min_charge: u8) -> Option<Battery> {
    if parse_batt(batt) != PowerSource::Battery {
        return None;
    }
    let charge = parse_charge(batt);
    Some(Battery { charge, admitting: charge.is_none_or(|pct| pct >= min_charge) })
}

/// The state `server status` and the advertisement report: a serving engine on battery is
/// `battery`; every other engine state is reported as it is.
pub fn reported_state<'a>(engine_state: &'a str, battery: Option<&Battery>) -> &'a str {
    if battery.is_some() && engine_state == "healthy" { "battery" } else { engine_state }
}

/// The status file on battery: `state: healthy` becomes `state: battery` (the engine still serves,
/// the node no longer says ready); `charge` and `admission` follow the shared keys. Any other state
/// (starting, backoff, refused) is left as it is: it says more than the power source.
pub fn status_on_battery(status: &str, battery: &Battery) -> String {
    let mut out: String = status
        .lines()
        .map(|line| match line.strip_prefix("state: ") {
            Some(state) => format!("state: {}", reported_state(state, Some(battery))),
            None => line.to_string(),
        })
        .map(|line| line + "\n")
        .collect();
    out.push_str(&format!("charge: {}\n", battery.charge.map(|c| c.to_string()).unwrap_or_else(|| "none".into())));
    out.push_str(&format!("admission: {}\n", if battery.admitting { "open" } else { "closed" }));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // `pmset -g custom` on a Mac mini (macOS 27), verbatim.
    const MINI: &str = "AC Power:\n Sleep On Power Button 1\n autorestartatconnect 0\n powermode            0\n \
standby              0\n ttyskeepawake        1\n powernap             1\n displaysleep         10\n \
womp                 1\n networkoversleep     0\n sleep                0\n tcpkeepalive         1\n \
autorestart          1\n disksleep            0\n";

    // A laptop: two sections, the battery one first, no `autorestart`.
    const LAPTOP: &str = "Battery Power:\n lowpowermode         0\n sleep                1\n womp                 0\n \
displaysleep         2\nAC Power:\n Sleep On Power Button 1\n sleep                10\n womp                 0\n \
displaysleep         10\n";

    fn pairs(p: &[(&str, &str)]) -> Vec<(String, String)> {
        p.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn the_ac_section_is_read_in_the_node_order() {
        assert_eq!(parse_custom_ac(MINI), pairs(&[("sleep", "0"), ("autorestart", "1"), ("womp", "1")]));
        assert_eq!(parse_custom_ac(LAPTOP), pairs(&[("sleep", "10"), ("womp", "0")]));
        assert_eq!(parse_custom_ac("Battery Power:\n sleep 1\n"), Vec::new());
        assert_eq!(parse_custom_ac(""), Vec::new());
    }

    #[test]
    fn saved_values_round_trip_to_the_restore_arguments() {
        let before = parse_custom_ac(LAPTOP);
        let text = saved_text(&before);
        assert_eq!(text, "sleep 10\nwomp 0\n");
        assert_eq!(parse_saved(&text), before);
        assert_eq!(restore_args(&parse_saved(&text)).unwrap(), ["-c", "sleep", "10", "womp", "0"]);
        assert_eq!(restore_args(&[]), None);
    }

    #[test]
    fn a_damaged_saved_file_feeds_pmset_nothing_else() {
        let saved = parse_saved("sleep 5\nhibernatemode 25\nwomp ; rm -rf /\nautorestart\ngarbage\n");
        assert_eq!(saved, pairs(&[("sleep", "5")]));
    }

    #[test]
    fn the_power_source() {
        assert_eq!(parse_batt("Now drawing from 'AC Power'\n"), PowerSource::Mains);
        assert_eq!(
            parse_batt("Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t81%; discharging;\n"),
            PowerSource::Battery
        );
        assert_eq!(parse_batt("Now drawing from 'UPS Power'\n"), PowerSource::Battery);
        assert_eq!(parse_batt(""), PowerSource::Unknown);
        assert_eq!(PowerSource::Battery.as_str(), "battery");
    }

    const ON_BATTERY: &str = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=21823587)\t81%; discharging; 4:02 remaining present: true\n";
    const LOW: &str = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=21823587)\t12%; discharging; 0:41 remaining present: true\n";
    const CHARGING: &str = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=21823587)\t9%; charging; 2:10 remaining present: true\n";
    const UPS: &str = "Now drawing from 'UPS Power'\n";

    #[test]
    fn the_charge_is_read_from_the_internal_battery_line() {
        assert_eq!(parse_charge(ON_BATTERY), Some(81));
        assert_eq!(parse_charge(LOW), Some(12));
        assert_eq!(parse_charge(UPS), None, "a desktop has no internal battery");
        assert_eq!(parse_charge(" -InternalBattery-0 (id=1)\t250%; x\n"), None);
        assert_eq!(parse_charge(""), None);
    }

    #[test]
    fn admission_closes_only_on_battery_below_the_threshold() {
        assert_eq!(battery(ON_BATTERY, MIN_CHARGE_PCT), Some(Battery { charge: Some(81), admitting: true }));
        assert_eq!(battery(LOW, MIN_CHARGE_PCT), Some(Battery { charge: Some(12), admitting: false }));
        assert_eq!(battery(CHARGING, MIN_CHARGE_PCT), None, "on mains a low charge changes nothing");
        assert_eq!(battery(UPS, MIN_CHARGE_PCT), Some(Battery { charge: None, admitting: true }));
        assert_eq!(battery("", MIN_CHARGE_PCT), None, "an unknown source changes nothing");
        assert_eq!(battery(LOW, 12).map(|b| b.admitting), Some(true), "the threshold itself admits");
    }

    #[test]
    fn only_a_serving_engine_on_battery_is_reported_as_battery() {
        let b = Battery { charge: Some(50), admitting: true };
        assert_eq!(reported_state("healthy", Some(&b)), "battery");
        assert_eq!(reported_state("healthy", None), "healthy");
        assert_eq!(reported_state("starting", Some(&b)), "starting");
        assert_eq!(reported_state("refused", Some(&b)), "refused");
    }

    #[test]
    fn the_status_on_battery() {
        let status = "name: ragon-node\nstate: healthy\nengine_pid: 4\n";
        let low = Battery { charge: Some(12), admitting: false };
        assert_eq!(
            status_on_battery(status, &low),
            "name: ragon-node\nstate: battery\nengine_pid: 4\ncharge: 12\nadmission: closed\n"
        );
        let ups = Battery { charge: None, admitting: true };
        let starting = "name: ragon-node\nstate: starting\n";
        assert_eq!(status_on_battery(starting, &ups), "name: ragon-node\nstate: starting\ncharge: none\nadmission: open\n");
    }

    /// #1827: the state folder is the service account's, which may put a link at the file's name, one
    /// that leads nowhere yet too; root runs the install and the uninstall.
    #[cfg(unix)]
    #[test]
    fn the_saved_settings_go_through_no_link() {
        use std::os::unix::fs::MetadataExt;
        let base = std::env::temp_dir().join(format!("ragon-power-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let me = std::fs::metadata(&base).unwrap().uid();
        let values = parse_custom_ac("AC Power:\n sleep 10\n womp 0\n");
        assert!(!values.is_empty());
        for exists in [false, true] {
            let (state, outside) = (base.join(format!("state-{exists}")), base.join(format!("outside-{exists}")));
            std::fs::create_dir(&state).unwrap();
            if exists {
                std::fs::write(&outside, "sleep 99\n").unwrap();
            }
            std::os::unix::fs::symlink(&outside, state.join(SAVED_FILE)).unwrap();
            let folder = Folder::open(&state.canonicalize().unwrap()).unwrap();
            assert_eq!(read_saved(&folder, me).unwrap(), None, "what a link names is not read");
            write_saved(&folder, &values).unwrap();
            assert_eq!(std::fs::read_to_string(&outside).ok(), exists.then(|| "sleep 99\n".to_string()), "nothing is written there");
            assert_eq!(read_saved(&folder, me).unwrap(), Some(values.clone()));
            assert_eq!(read_saved(&folder, me + 1).unwrap(), None, "a file that the writer did not write is not its word");
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// #1827: where the state folder lies below a folder of the service's account, that account may
    /// move it away once it was checked and put a link to another one in its place.
    #[cfg(unix)]
    #[test]
    fn the_saved_settings_stay_in_the_folder_that_was_checked() {
        use std::os::unix::fs::MetadataExt;
        let base = std::env::temp_dir().join(format!("ragon-power-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("theirs/state")).unwrap();
        let base = base.canonicalize().unwrap();
        let me = std::fs::metadata(&base).unwrap().uid();
        let (state, aside, elsewhere) = (base.join("theirs/state"), base.join("theirs/aside"), base.join("elsewhere"));
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(elsewhere.join(SAVED_FILE), "sleep 99\n").unwrap();
        let folder = Folder::open(&state).unwrap();
        std::fs::rename(&state, &aside).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &state).unwrap();
        assert_eq!(read_saved(&folder, me).unwrap(), None, "another folder's file is read");
        write_saved(&folder, &pairs(&[("sleep", "10")])).unwrap();
        assert!(aside.join(SAVED_FILE).is_file(), "written beside the folder that was checked");
        folder.remove(SAVED_FILE).unwrap();
        assert_eq!(std::fs::read_to_string(elsewhere.join(SAVED_FILE)).unwrap(), "sleep 99\n");
        assert!(!aside.join(SAVED_FILE).exists());
        assert!(Folder::open(&state.join("below")).is_err() && Folder::open(&state).is_err(), "a link on the way is not followed");
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// A state folder of its own, and the account that writes in it.
    #[cfg(unix)]
    fn a_state_folder(name: &str) -> (std::path::PathBuf, Folder, u32) {
        use std::os::unix::fs::MetadataExt;
        let state = std::env::temp_dir().join(format!("ragon-power-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state);
        std::fs::create_dir_all(&state).unwrap();
        let state = state.canonicalize().unwrap();
        let me = std::fs::metadata(&state).unwrap().uid();
        (state.clone(), Folder::open(&state).unwrap(), me)
    }

    /// What `pmset -g custom` said, with a byte that is no UTF-8 in it.
    #[cfg(unix)]
    const NO_TEXT: &[u8] = b"sleep 99\n\xff\xfe\0womp 1\n";

    /// #1947: the service's account owns the folder and may put bytes at the file's name that are no
    /// text. Its file is not the writer's, whatever is in it. `me + 1` as the writer: the file is
    /// another account's without root.
    #[cfg(unix)]
    #[test]
    fn another_accounts_file_that_is_no_text_stops_no_install() {
        let (state, folder, me) = a_state_folder("install");
        std::fs::write(state.join(SAVED_FILE), NO_TEXT).unwrap();
        assert_eq!(read_saved(&folder, me + 1).map_err(|e| e.to_string()), Ok(None));
        write_saved(&folder, &pairs(&[("sleep", "10")])).unwrap();
        assert_eq!(std::fs::read_to_string(state.join(SAVED_FILE)).unwrap(), "sleep 10\n", "replaced");
        std::fs::remove_dir_all(&state).unwrap();
    }

    /// #1947: in the writer's own file such bytes are damaged lines, and the others count.
    #[cfg(unix)]
    #[test]
    fn bytes_that_are_no_text_in_the_writers_file_are_damaged_lines() {
        let (state, folder, me) = a_state_folder("damaged");
        std::fs::write(state.join(SAVED_FILE), b"sleep 10\nautorestart 1\xff\n\xff\nwomp 0\n").unwrap();
        let kept = vec![("sleep".to_string(), "10".to_string()), ("womp".to_string(), "0".to_string())];
        assert_eq!(read_saved(&folder, me).map_err(|e| e.to_string()), Ok(Some(kept)));
        std::fs::remove_dir_all(&state).unwrap();
    }

    /// The same stop by other means: a folder at the name takes no file over it.
    #[cfg(unix)]
    #[test]
    fn a_folder_at_the_files_name_stops_no_install() {
        let (state, folder, me) = a_state_folder("folder");
        std::fs::create_dir_all(state.join(SAVED_FILE).join("kept")).unwrap();
        write_saved(&folder, &pairs(&[("sleep", "10")])).unwrap();
        assert_eq!(std::fs::read_to_string(state.join(SAVED_FILE)).unwrap(), "sleep 10\n");
        std::fs::remove_dir_all(&state).unwrap();
    }

    /// What `pmset -g custom` says of a Mac as the node set it.
    #[cfg(unix)]
    const NODE: &str = "AC Power:\n sleep 0\n autorestart 1\n womp 1\n";

    /// #4443: what the person has changed since is theirs; what cannot be told is left and said.
    #[cfg(unix)]
    #[test]
    fn a_setting_changed_since_the_set_up_stays_at_the_uninstall() {
        let (state, folder, me) = a_state_folder("changed-since");
        let saved = state.join(SAVED_FILE);
        std::fs::write(&saved, "sleep 10\nwomp 0\n").unwrap();
        let mut ran = Vec::new();
        let now = NODE.replace("sleep 0", "sleep 45");
        let said = restore_saved(&folder, &saved, me, || Ok(now), |args| {
            ran = args.to_vec();
            Ok(())
        });
        let said = said.unwrap().unwrap();
        assert_eq!(ran, ["-c", "womp", "0"]);
        assert!(said.contains("sleep was changed since the set-up and stays (it was 10 before Ragon)"), "{said}");
        std::fs::write(&saved, "sleep 10\n").unwrap();
        let why = restore_saved(&folder, &saved, me, || Err("pmset is not there".into()), |_| panic!("nothing is known of now")).unwrap_err();
        assert!(why.contains("pmset is not there") && why.contains("sudo pmset -c sleep 10"), "{why}");
        std::fs::remove_dir_all(&state).unwrap();
    }

    /// #1947: the uninstall says that it restored nothing and takes the file away.
    #[cfg(unix)]
    #[test]
    fn another_accounts_file_that_is_no_text_stops_no_uninstall() {
        let (state, folder, me) = a_state_folder("uninstall");
        let saved = state.join(SAVED_FILE);
        std::fs::write(&saved, NO_TEXT).unwrap();
        let said = restore_saved(&folder, &saved, me + 1, || Ok(NODE.into()), |_| panic!("nothing of that file reaches pmset"));
        let said = said.unwrap().unwrap();
        assert!(said.starts_with("power settings not restored: "), "{said}");
        assert!(!saved.exists());
        std::fs::remove_dir_all(&state).unwrap();
    }

    /// #1947: what cannot be restored is said, with what to run by hand, and the file goes; a socket
    /// at the name is no file, for the install too.
    #[cfg(unix)]
    #[test]
    fn a_restore_that_fails_is_said_and_a_socket_is_no_file() {
        let (state, folder, me) = a_state_folder("failing");
        let saved = state.join(SAVED_FILE);
        std::fs::write(&saved, "sleep 10\n").unwrap();
        let why = restore_saved(&folder, &saved, me, || Ok(NODE.into()), |_| Err("pmset says no".into())).unwrap_err();
        assert!(why.contains("pmset says no") && why.contains("pmset -c sleep 10"), "{why}");
        assert!(!saved.exists());
        let _socket = std::os::unix::net::UnixListener::bind(&saved).unwrap();
        assert_eq!(read_saved(&folder, me).map_err(|e| e.to_string()), Ok(None));
        std::fs::remove_dir_all(&state).unwrap();
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "bug #6284: failed restore removes the saved settings"]
    fn a_failed_restore_keeps_the_saved_values() {
        let (state, folder, me) = a_state_folder("retry-restore");
        let saved = state.join(SAVED_FILE);
        std::fs::write(&saved, "sleep 10\n").unwrap();

        let query = restore_saved(&folder, &saved, me, || Err("pmset query failed".into()), |_| panic!("no current settings"));
        assert!(query.unwrap_err().contains("pmset query failed"));
        assert_eq!(std::fs::read_to_string(&saved).ok().as_deref(), Some("sleep 10\n"), "failed query discarded the saved settings");

        let apply = restore_saved(&folder, &saved, me, || Ok(NODE.into()), |_| Err("pmset apply failed".into()));
        assert!(apply.unwrap_err().contains("pmset apply failed"));
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "sleep 10\n");

        let mut applied = Vec::new();
        restore_saved(&folder, &saved, me, || Ok(NODE.into()), |args| {
            applied.extend_from_slice(args);
            Ok(())
        })
        .unwrap();
        assert_eq!(applied, ["-c", "sleep", "10"]);
        assert!(!saved.exists());
        std::fs::remove_dir_all(&state).unwrap();
    }

}
