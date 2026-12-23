//! Node-level UTC admission shared by the code and local file indexers.

use std::io::ErrorKind;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const BLOCKED: &str = "no index start inside background quiet hours (UTC)";
const PAUSED: &str = "indexing is paused on this node";
const UNREADABLE: &str = "background quiet hours could not be read: no index start";

fn minutes(value: &str) -> Option<u64> {
    let [a, b, b':', c, d] = *value.as_bytes() else {
        return None;
    };
    if ![a, b, c, d].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let hour = u64::from((a - b'0') * 10 + b - b'0');
    let minute = u64::from((c - b'0') * 10 + d - b'0');
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

fn contains(document: &str, minute: u64) -> Result<bool, ()> {
    let config = document
        .strip_prefix('\u{feff}')
        .unwrap_or(document)
        .parse::<toml::Table>()
        .map_err(|_| ())?;
    let Some(background) = config.get("background") else {
        return Ok(false);
    };
    let Some(span) = background.as_table().ok_or(())?.get("quiet_hours") else {
        return Ok(false);
    };
    let (from, to) = span.as_str().and_then(|v| v.split_once('-')).ok_or(())?;
    let (from, to) = (minutes(from).ok_or(())?, minutes(to).ok_or(())?);
    Ok(match from.cmp(&to) {
        std::cmp::Ordering::Less => from <= minute && minute < to,
        std::cmp::Ordering::Greater => from <= minute || minute < to,
        std::cmp::Ordering::Equal => false,
    })
}

/// Reads the user-level settings for the host starting the index.
pub fn refusal(home: &Path) -> Option<&'static str> {
    refusal_with_clock(home, SystemTime::now)
}

pub(crate) fn refusal_with_clock(
    home: &Path,
    now: impl FnOnce() -> SystemTime,
) -> Option<&'static str> {
    let dir = home.join(".config/dreamference");
    if dir.join("index-paused").exists() {
        return Some(PAUSED);
    }
    let path = dir.join("config.toml");
    let document = match std::fs::read_to_string(path) {
        Ok(document) => document,
        Err(error) if error.kind() == ErrorKind::NotFound => return None,
        Err(_) => return Some(UNREADABLE),
    };
    let Ok(now) = now().duration_since(UNIX_EPOCH) else {
        return Some(UNREADABLE);
    };
    match contains(&document, now.as_secs() / 60 % 1440) {
        Ok(true) => Some(BLOCKED),
        Ok(false) => None,
        Err(()) => Some(UNREADABLE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_wraparound_uses_half_open_minutes() {
        let span = "[background]\nquiet_hours = '22:00-06:00'";
        for (minute, expected) in [
            (1319, false),
            (1320, true),
            (0, true),
            (359, true),
            (360, false),
        ] {
            assert_eq!(contains(span, minute), Ok(expected));
        }
        let off = "[background]\nquiet_hours = '00:00-00:00'";
        assert_eq!(contains(off, 0), Ok(false));
    }

    #[test]
    fn malformed_settings_are_distinct_from_absent_settings() {
        for span in ["22:00Z-06:00", "22:00:00-06:00", "2200-0600", "24:00-06:00"] {
            assert_eq!(
                contains(&format!("[background]\nquiet_hours = '{span}'"), 0),
                Err(())
            );
        }
        assert_eq!(contains("", 0), Ok(false));
    }

    #[test]
    fn an_index_paused_marker_refuses_a_start_whatever_the_settings_say() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".config/dreamference");
        std::fs::create_dir_all(&dir).unwrap();
        let now = || UNIX_EPOCH + std::time::Duration::from_secs(12 * 3600);
        assert_eq!(refusal_with_clock(home.path(), now), None);
        std::fs::write(dir.join("index-paused"), "").unwrap();
        assert_eq!(refusal_with_clock(home.path(), now), Some(PAUSED));
        // The marker wins over an unreadable settings file too, and removing it lifts the pause.
        std::fs::write(dir.join("config.toml"), "[background\nquiet_hours = ").unwrap();
        assert_eq!(refusal_with_clock(home.path(), now), Some(PAUSED));
        std::fs::remove_file(dir.join("index-paused")).unwrap();
        assert_eq!(refusal_with_clock(home.path(), now), Some(UNREADABLE));
    }
}
