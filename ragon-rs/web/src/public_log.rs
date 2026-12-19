//! The node's access log of the public listener (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §9, PW-47):
//! one line per sign-in attempt, refusal and admin action, in
//! `~/.local/state/dreamference/web-public/`, mode 0600 in a 0700 directory, rotated by day and by
//! size, kept 30 days by default.
//!
//! What a line can hold is fixed by the functions that build it: a time, an address, a route or an
//! action, a status or result and reason, and an account name. There is no way to pass a password,
//! a cookie, a token, a prompt or a reply to it. A name as typed is cut at 64 characters and every
//! control character, quote and backslash in it is escaped, so no input can start a line of its own.
//!
//! A line that cannot be written is counted ([`FileLog::dropped`]) and does not stop the sign-in
//! (the spec is silent; a full disk must not lock the owner out of the node, and the limits, not the
//! log, are the guard); the wiring's timer reports a non-zero count on the node's stderr.

use std::fs::File;
use std::fs::OpenOptions;
use std::io::Write;
use std::net::IpAddr;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use crate::public_limits::NAME_CHARS;
use crate::public_limits::Reason;
use crate::public_signin::Why;

/// Where the log of a node's home lives.
pub fn dir_for(state_dir: &Path) -> PathBuf {
    state_dir.join("web-public")
}

/// What the rest of the listener calls. Every method is infallible for the caller.
pub trait AccessLog: Send + Sync + 'static {
    /// One line, already built by [`line`]. `now` is unix seconds.
    fn write(&self, now: u64, line: &str);
}

/// A log that keeps nothing (tests that do not look at it).
pub struct NoLog;

impl AccessLog for NoLog {
    fn write(&self, _now: u64, _line: &str) {}
}

/// The words of a sign-in's outcome: (result, reason). The client never sees them.
pub fn why_words(why: Why) -> (&'static str, &'static str) {
    match why {
        Why::Signed => ("ok", "signed_in"),
        Why::Refused(Reason::TooManyRequests) => ("refused", "too_many_requests"),
        Why::Refused(Reason::AddressRefused) => ("refused", "address_refused"),
        Why::Refused(Reason::Locked) => ("refused", "account_locked"),
        Why::Refused(Reason::Waiting) => ("refused", "pair_waiting"),
        Why::Refused(Reason::Busy) => ("refused", "table_full"),
        Why::BadName => ("fail", "bad_name"),
        Why::UnknownAccount => ("fail", "unknown_account"),
        Why::Barred => ("fail", "barred"),
        Why::PasswordPolicy => ("fail", "password_policy"),
        Why::InFlight => ("fail", "in_flight"),
        Why::WrongPassword => ("fail", "wrong_password"),
        Why::Unavailable => ("fail", "primary_unavailable"),
        Why::RevokeBacklog => ("fail", "revoke_backlog"),
        Why::StoreFull => ("fail", "session_store_full"),
        Why::Journal => ("fail", "journal_failed"),
    }
}

/// `text` for a log line: cut at `max` characters, control characters, quotes and backslashes
/// escaped, never anything that could end the line.
pub fn clean(text: &str, max: usize) -> String {
    let mut out = String::new();
    for c in text.chars().take(max) {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}') || ('\u{202a}'..='\u{202e}').contains(&c) || ('\u{2066}'..='\u{2069}').contains(&c) => {
                out.push_str(&format!("\\u{{{:x}}}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// `2026-12-08T09:37:07Z` from unix seconds.
pub fn stamp(secs: u64) -> String {
    let (y, m, d) = civil(secs / 86_400);
    let t = secs % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", t / 3600, (t % 3600) / 60, t % 60)
}

/// The proleptic Gregorian date of a day count since 1970-01-01.
fn civil(days: u64) -> (i64, u32, u32) {
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// The line of a sign-in attempt.
pub fn signin_line(now: u64, addr: IpAddr, name: &str, why: Why) -> String {
    let (result, reason) = why_words(why);
    format!("{} {addr} signin name=\"{}\" result={result} reason={reason}", stamp(now), clean(name, NAME_CHARS))
}

/// The line of a refused request or one that ended a session (a refusal of §8 outside sign-in).
pub fn request_line(now: u64, addr: Option<IpAddr>, route: &str, status: u16, account: Option<&str>, reason: &str) -> String {
    let who = addr.map_or_else(|| "-".to_string(), |a| a.to_string());
    let acct = account.map_or_else(String::new, |a| format!(" account=\"{}\"", clean(a, NAME_CHARS)));
    format!("{} {who} request route=\"{}\" status={status}{acct} reason={}", stamp(now), clean(route, 128), clean(reason, 48))
}

/// The line of an admin action taken through the control files (`deny`, `allow`, `unlock`).
pub fn admin_line(now: u64, action: &str, account: &str, detail: &str) -> String {
    format!("{} - admin action={} account=\"{}\" result={}", stamp(now), clean(action, 24), clean(account, NAME_CHARS), clean(detail, 48))
}

struct State {
    file: Option<File>,
    path: PathBuf,
    day: u64,
    size: u64,
    part: u32,
}

/// The rotating file log.
pub struct FileLog {
    dir: PathBuf,
    retention_days: u32,
    max_file_bytes: u64,
    state: Mutex<State>,
    dropped: AtomicU64,
}

impl FileLog {
    /// Opens (creating, 0700) the directory. Old files are pruned here and at every rotation.
    pub fn open(dir: &Path, retention_days: u32, max_file_bytes: u64) -> std::io::Result<FileLog> {
        create_private_dir(dir)?;
        Ok(FileLog {
            dir: dir.to_path_buf(),
            retention_days,
            max_file_bytes,
            state: Mutex::new(State { file: None, path: PathBuf::new(), day: u64::MAX, size: 0, part: 0 }),
            dropped: AtomicU64::new(0),
        })
    }

    /// Lines that could not be written since the last call.
    pub fn dropped(&self) -> u64 {
        self.dropped.swap(0, Ordering::Relaxed)
    }

    fn file_name(day: u64, part: u32) -> String {
        let (y, m, d) = civil(day);
        if part == 0 { format!("access-{y:04}-{m:02}-{d:02}.log") } else { format!("access-{y:04}-{m:02}-{d:02}.{part}.log") }
    }

    fn prune(&self, today: u64) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        let oldest = today.saturating_sub(u64::from(self.retention_days));
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(date) = name.strip_prefix("access-").and_then(|r| r.get(..10)) else { continue };
            if !name.ends_with(".log") {
                continue;
            }
            let parts: Vec<&str> = date.split('-').collect();
            let [y, m, d] = parts[..] else { continue };
            let (Ok(y), Ok(m), Ok(d)) = (y.parse::<i64>(), m.parse::<u32>(), d.parse::<u32>()) else { continue };
            if days_from_civil(y, m, d).is_some_and(|day| day < oldest) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    fn append(&self, now: u64, line: &str) -> std::io::Result<()> {
        let day = now / 86_400;
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let bytes = line.len() as u64 + 1;
        if s.file.is_none() || s.day != day || s.size + bytes > self.max_file_bytes {
            let new_day = s.day != day;
            if new_day {
                s.part = 0;
            } else {
                s.part += 1;
            }
            // A rotation by size starts the next part of the same day; never reuse a file name.
            let path = loop {
                let p = self.dir.join(Self::file_name(day, s.part));
                if new_day && s.part == 0 || !p.exists() {
                    break p;
                }
                s.part += 1;
            };
            let file = open_private_append(&path)?;
            s.size = file.metadata().map(|m| m.len()).unwrap_or(0);
            s.file = Some(file);
            s.path = path;
            s.day = day;
            drop(s);
            self.prune(day);
            s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        }
        let file = s.file.as_mut().expect("opened above");
        file.write_all(format!("{line}\n").as_bytes())?;
        s.size += bytes;
        Ok(())
    }
}

impl AccessLog for FileLog {
    fn write(&self, now: u64, line: &str) {
        // A line is one line: whatever built it, nothing here may start another.
        if line.contains(['\n', '\r']) || self.append(now, line).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn days_from_civil(y: i64, m: u32, d: u32) -> Option<u64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    u64::try_from(era * 146_097 + doe - 719_468).ok()
}

/// A directory only the owner can enter, created if missing.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn open_private_append(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ragon-public-log-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn the_stamp_and_the_civil_date_agree_with_known_days() {
        assert_eq!(stamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(stamp(1_796_722_627), "2026-12-08T09:37:07Z");
        assert_eq!(stamp(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(days_from_civil(2026, 12, 8), Some(1_796_722_627 / 86_400));
    }

    #[test]
    fn a_name_cannot_forge_a_line_or_run_long() {
        let l = signin_line(0, "203.0.113.5".parse().unwrap(), "bob\n1970-01-01T00:00:00Z 10.0.0.1 signin result=ok\r\"x\\", Why::WrongPassword);
        assert!(!l.contains('\n') && !l.contains('\r'));
        assert!(l.contains("\\u{a}") && l.contains("\\\"x\\\\"));
        let long = "é".repeat(500);
        let l = signin_line(0, "203.0.113.5".parse().unwrap(), &long, Why::Barred);
        assert_eq!(l.matches('é').count(), NAME_CHARS);
        let bidi = signin_line(0, "::1".parse().unwrap(), "a\u{202e}b\u{2028}c", Why::Signed);
        assert!(!bidi.contains('\u{202e}') && !bidi.contains('\u{2028}'));
    }

    #[test]
    fn every_outcome_has_words_and_no_password_has_a_place() {
        for why in [Why::Signed, Why::BadName, Why::UnknownAccount, Why::Barred, Why::PasswordPolicy, Why::InFlight, Why::WrongPassword, Why::Unavailable, Why::StoreFull, Why::Journal] {
            let (r, why_text) = why_words(why);
            assert!(!r.is_empty() && !why_text.is_empty());
        }
        let l = signin_line(5, "::1".parse().unwrap(), "amy", Why::Refused(Reason::Locked));
        assert!(l.ends_with("result=refused reason=account_locked"), "{l}");
        // The builders take no password, cookie or token parameter at all.
        let r = request_line(5, None, "/auth/sessions", 429, Some("amy"), "api_rate");
        assert!(r.contains("route=\"/auth/sessions\" status=429 account=\"amy\" reason=api_rate"), "{r}");
    }

    #[test]
    fn the_file_is_private_rotated_by_day_and_size_and_old_files_go() {
        let d = dir("files");
        let log = FileLog::open(&d.join("web-public"), 2, 64 * 1024).unwrap();
        let day = 20_000u64;
        log.write(day * 86_400, "one");
        log.write(day * 86_400 + 5, "two");
        let first = d.join("web-public").join(FileLog::file_name(day, 0));
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "one\ntwo\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&first).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(d.join("web-public")).unwrap().permissions().mode() & 0o777, 0o700);
        }
        // Size rotation: the next part of the same day.
        let big = "x".repeat(40_000);
        log.write(day * 86_400 + 6, &big);
        log.write(day * 86_400 + 7, &big);
        assert!(d.join("web-public").join(FileLog::file_name(day, 1)).exists());
        // A new day, then two more days: the first day is past the retention.
        log.write((day + 1) * 86_400, "next");
        assert!(first.exists());
        log.write((day + 3) * 86_400, "later");
        assert!(!first.exists(), "older than retention");
        assert!(d.join("web-public").join(FileLog::file_name(day + 1, 0)).exists());
        assert_eq!(log.dropped(), 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_line_with_a_newline_is_dropped_and_counted() {
        let d = dir("drop");
        let log = FileLog::open(&d.join("w"), 30, 1 << 20).unwrap();
        log.write(100_000, "a\nb");
        assert_eq!(log.dropped(), 1);
        assert_eq!(log.dropped(), 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_unwritable_directory_counts_a_drop_and_does_not_panic() {
        let d = dir("gone");
        let log = FileLog::open(&d.join("w"), 30, 1 << 20).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
        log.write(100_000, "line");
        assert_eq!(log.dropped(), 1);
    }
}
