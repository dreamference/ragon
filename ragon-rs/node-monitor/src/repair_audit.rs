//! A repair in the admin audit (tracker #163): every restart this monitor asked for is one line of
//! `~/.local/state/dreamference/admin-audit.jsonl`, which Admin's audit page shows. The line has the
//! keys of `dreamference/audit/admin_audit.py` and names the service and the try, nothing else.

use crate::repair::{Outcome, ServiceKey};
use serde_json::json;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;

/// The audit of the account whose home is `home`.
pub const AUDIT_FILE: &str = ".local/state/dreamference/admin-audit.jsonl";
const USER: &str = "node monitor";

/// `YYYY-MM-DDThh:mm:ssZ` of a time in Unix seconds.
fn stamp(at: i64) -> String {
    let (days, seconds) = (at.div_euclid(86_400), at.rem_euclid(86_400));
    // Days to a civil date, with years that begin on 1 March.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = (month_from_march + 2) % 12 + 1;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// Appends the line of one try under the lock the other writers of the audit take.
pub fn record(
    home: &Path,
    node: &str,
    service: ServiceKey,
    attempt: usize,
    outcome: Outcome,
    now: i64,
) -> io::Result<()> {
    let result = match outcome {
        Outcome::Running | Outcome::Starting => "ok",
        _ => "failed",
    };
    let mut line = json!({
        "time": stamp(now), "user": USER, "userId": "", "client": "cli", "from": "node",
        "via": "page", "key": null, "node": node, "action": "service.restart",
        "inputs": {"service": service.as_str(), "try": attempt}, "risk": "change",
        "stepUp": false, "result": result, "job": null,
    })
    .to_string();
    line.push('\n');
    append(&home.join(AUDIT_FILE), line.as_bytes())
}

#[cfg(unix)]
fn append(path: &Path, line: &[u8]) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    loop {
        let mut file = OpenOptions::new().append(true).create(true).mode(0o600).open(path)?;
        // SAFETY: flock on a descriptor this function owns.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // A rotation may have replaced the file while this writer waited.
        if std::fs::metadata(path).is_ok_and(|now| now.ino() == file.metadata().map_or(0, |m| m.ino()))
        {
            return file.write_all(line);
        }
    }
}

/// Only Linux has a service manager that the monitor asks, so only there is there a line to write.
#[cfg(not(unix))]
fn append(path: &Path, line: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    OpenOptions::new().append(true).create(true).open(path)?.write_all(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_try_is_one_audit_line_with_the_keys_of_the_admin_audit() {
        let home = std::env::temp_dir().join(format!("ragon-repair-audit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        record(&home, "node-a", ServiceKey::parse("web").unwrap(), 2, Outcome::Failed, 1_766_480_400)
            .unwrap();
        // Admin's audit search reads this very line (`tests/test_fleet_nodes.py`).
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(
                std::fs::read_to_string(home.join(AUDIT_FILE)).unwrap().trim()
            )
            .unwrap(),
            serde_json::from_str::<serde_json::Value>(include_str!(
                "../tests/fixtures/repair-audit-v1.json"
            ))
            .unwrap()
        );
        record(&home, "node-a", ServiceKey::parse("chat").unwrap(), 1, Outcome::Running, 0).unwrap();
        let text = std::fs::read_to_string(home.join(AUDIT_FILE)).unwrap();
        let lines: Vec<serde_json::Value> =
            text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["time"], "2025-12-23T09:00:00Z");
        assert_eq!(lines[0]["action"], "service.restart");
        assert_eq!(lines[0]["inputs"], json!({"service": "web", "try": 2}));
        assert_eq!((&lines[0]["result"], &lines[1]["result"]), (&json!("failed"), &json!("ok")));
        assert_eq!(lines[1]["time"], "1970-01-01T00:00:00Z");
        let keys: Vec<&str> = lines[0].as_object().unwrap().keys().map(String::as_str).collect();
        for key in ["time", "user", "userId", "client", "from", "via", "key", "node", "action",
            "inputs", "risk", "stepUp", "result", "job"]
        {
            assert!(keys.contains(&key), "{key}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
