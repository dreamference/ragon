//! The node's access log of the public listener (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §9,
//! PW-47): one line per request, sign-in attempt and Full Access or "never ask" choice, in
//! `~/.local/state/dreamference/web-public/`, mode 0600 in a 0700 folder, one file a day, cut by
//! size, kept 30 days. The old days go on a timer ([`keep_expiring`]), with or without traffic, and
//! whenever `ragon-admin web public log` runs (`remote_public_web_admin.py`, the same names and days).
//!
//! What a line can hold is fixed by [`AccessLog::write`]'s callers: a time, an address, a method, a
//! path without its query, a status, an account name, a sign-in's result. No password, cookie,
//! token, prompt or reply is handed to it.

use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::PoisonError;

/// Under the home folder.
pub const FOLDER: &str = ".local/state/dreamference/web-public";
pub const KEPT_DAYS: i64 = 30;
/// A day's file is cut at this size, and this many cuts are kept: a flood cannot fill the disk.
const MAX_FILE: u64 = 10 << 20;
const CUTS: u32 = 5;
const MAX_VALUE: usize = 200;

pub struct AccessLog {
    folder: PathBuf,
    writing: Mutex<()>,
}

impl AccessLog {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder, writing: Mutex::new(()) }
    }

    /// Appends one line. A log that cannot be written never fails the request.
    pub fn write(&self, fields: &[(&str, &str)]) {
        let now = time::OffsetDateTime::now_utc();
        let mut line = format!(
            "{}T{:02}:{:02}:{:02}Z",
            day(now.date()),
            now.hour(),
            now.minute(),
            now.second()
        );
        for (name, value) in fields {
            let clean: String = value
                .chars()
                .take(MAX_VALUE)
                .map(|c| if c.is_control() || c.is_whitespace() { '?' } else { c })
                .collect();
            line.push_str(&format!(" {name}={clean}"));
        }
        line.push('\n');
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = self.append(now.date(), &line) {
            eprintln!("public access log: {error}");
        }
    }

    fn append(&self, today: time::Date, line: &str) -> std::io::Result<()> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&self.folder)?;
        let path = self.folder.join(format!("access-{}.log", day(today)));
        match std::fs::metadata(&path) {
            Ok(meta) if meta.len() + line.len() as u64 > MAX_FILE => cut(&path),
            _ => {}
        }
        let mut options = std::fs::OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(path)?.write_all(line.as_bytes())
    }
}

/// Removes the days past [`KEPT_DAYS`] at once and again every `every`, for as long as the process runs:
/// nobody has to visit the page, and it may be off. A node without the folder gets none.
pub async fn keep_expiring(folder: PathBuf, every: std::time::Duration) {
    let mut said = None;
    loop {
        let failed = expire(&folder, time::OffsetDateTime::now_utc().date()).err().map(|error| error.to_string());
        if failed != said {
            if let Some(error) = &failed {
                eprintln!("public access log: an expired file stays: {error}");
            }
            said = failed;
        }
        tokio::time::sleep(every).await;
    }
}

/// Tries every expired file; Err is the last that could not be removed.
fn expire(folder: &Path, today: time::Date) -> std::io::Result<()> {
    let oldest = day(today.saturating_sub(time::Duration::days(KEPT_DAYS - 1)));
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut result = Ok(());
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(date) = day_of(&name) else { continue };
        if date < oldest.as_str()
            && let Err(error) = std::fs::remove_file(entry.path())
            && error.kind() != std::io::ErrorKind::NotFound
        {
            result = Err(error);
        }
    }
    result
}

/// The day in `access-YYYY-MM-DD.log` and its cuts; None for any other file.
fn day_of(name: &str) -> Option<&str> {
    let (date, rest) = name.strip_prefix("access-")?.split_at_checked(10)?;
    let shaped = date.bytes().enumerate().all(|(at, b)| if at == 4 || at == 7 { b == b'-' } else { b.is_ascii_digit() });
    (shaped && rest.starts_with(".log")).then_some(date)
}

fn day(date: time::Date) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), u8::from(date.month()), date.day())
}

/// `x.log` to `x.log.1`, and each older cut one further; the oldest goes.
fn cut(path: &Path) {
    let numbered = |n: u32| PathBuf::from(format!("{}.{n}", path.display()));
    for n in (1..CUTS).rev() {
        let _ = std::fs::rename(numbered(n), numbered(n + 1));
    }
    let _ = std::fs::rename(path, numbered(1));
}
