//! Unattended browsing (spec DREAMFERENCE_RAGON_BROWSER_USE.md §15.2 BR-2, row BX3).
//!
//! An automation (or any run with nobody to answer) may read pages in the clean browser and
//! nothing more. The server enforces it, not the model's prompt:
//!
//! - the mode is on only when the runner names a denial log in [`LOG_ENV`]; it then wins over
//!   every other signal (a turn channel, a screen, `policy.toml`);
//! - the browser is the clean one, headless, never the user's (see `choice.rs`);
//! - only reading and navigation tools run ([`check_tool`]); click, type, fill, select, press,
//!   hand-off and opening a new tab are denied before they reach a page;
//! - every approval the gate would ask for (origin access, carry-over, downloads, submit,
//!   purchase, send, delete, grants) is denied without asking ([`crate::elicit::Elicitor`]);
//! - each denial is appended to the log, which the runner copies into the run's record.
//!
//! A GET navigation can still change state on a careless site; that residual risk is the same
//! as in an attended session (§7.1) and is stated in the docs.

use serde_json::{Value, json};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Set by the runner to the path of the denial log; its presence turns the mode on.
pub const LOG_ENV: &str = "RAGON_BROWSER_UNATTENDED_LOG";

/// The tool result for a tool the mode refuses.
pub const READ_ONLY_MESSAGE: &str =
    "not available in an unattended run: browsing here is read-only; nothing was sent";

/// Entries kept in the log; further denials are counted in one closing line.
pub const MAX_ENTRIES: usize = 100;
const MAX_LINE_CHARS: usize = 300;

/// Whether a variable lookup says this process is an unattended read-only browser server.
pub fn is_on(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    var(LOG_ENV).is_some_and(|value| !value.is_empty())
}

/// The log named by the environment, when the mode is on.
pub fn log_from_env(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<DenialLog> {
    var(LOG_ENV)
        .filter(|value| !value.is_empty())
        .map(|value| DenialLog::new(PathBuf::from(value)))
}

/// Why a tool call is refused, as the log's category.
pub fn check_tool(name: &str, arguments: &Value) -> Result<(), &'static str> {
    match name {
        // Opening in a new tab is refused (the same rule as `browser_tabs` "new").
        "browser_open"
            if arguments
                .get("new_tab")
                .is_some_and(|value| value.as_bool() != Some(false)) =>
        {
            Err("tab")
        }
        "browser_open" | "browser_back" | "browser_snapshot" | "browser_find" | "browser_read"
        | "browser_wait_for" | "browser_screenshot" | "browser_console" | "browser_close" => Ok(()),
        // Listing, selecting and closing the agent's own tabs read or tidy; a new tab is refused.
        "browser_tabs" => match arguments.get("action").and_then(Value::as_str) {
            Some("list" | "select" | "close") => Ok(()),
            _ => Err("tab"),
        },
        "browser_click" => Err("click"),
        "browser_type" => Err("type"),
        "browser_fill_form" => Err("fill form"),
        "browser_select" => Err("select"),
        "browser_press" => Err("key press"),
        "browser_handoff" => Err("hand-off"),
        // A tool this list does not know is an action until proven otherwise.
        _ => Err("unknown tool"),
    }
}

/// Strips control characters (including line breaks and bidi marks) and caps the length, so a
/// line copied from the log into a report is one plain line.
pub fn clean_line(text: &str) -> String {
    let mut out: String = text
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    if out.chars().count() > MAX_LINE_CHARS {
        out = out.chars().take(MAX_LINE_CHARS).collect();
        out.push_str("...");
    }
    out
}

/// Appends one JSON line per denied action to the run's log.
pub struct DenialLog {
    path: PathBuf,
    count: Mutex<usize>,
    /// The log file, opened once and kept: every append goes to the handle that was checked.
    file: Mutex<Option<std::fs::File>>,
}

impl DenialLog {
    pub fn new(path: PathBuf) -> Self {
        Self { path, count: Mutex::new(0), file: Mutex::new(None) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Records a denied tool call.
    pub fn record_tool(&self, tool: &str, category: &str) {
        self.record(tool, category, "", &format!("{tool} ({category}) denied: read-only unattended run, nothing was sent"));
    }

    /// Records a denied approval: what the gate wanted to ask, and for which origin.
    pub fn record_approval(&self, tool_or_kind: &str, category: &str, origin: &str) {
        let line = if origin.is_empty() {
            format!("{category} denied without asking: unattended run, nothing was sent")
        } else {
            format!("{category} on {origin} denied without asking: unattended run, nothing was sent")
        };
        self.record(tool_or_kind, category, origin, &line);
    }

    fn record(&self, tool: &str, category: &str, origin: &str, line: &str) {
        let mut count = match self.count.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *count += 1;
        let entry = if *count <= MAX_ENTRIES {
            json!({"tool": clean_line(tool), "category": clean_line(category), "origin": clean_line(origin), "line": clean_line(line)})
        } else if *count == MAX_ENTRIES + 1 {
            json!({"tool": "", "category": "more", "origin": "", "line": "further denied actions are not listed"})
        } else {
            return;
        };
        // A log that cannot be written must not let the action through: the denial already
        // happened; the loss is only in the report, so the server says so on stderr.
        if let Err(error) = self.append(&entry) {
            eprintln!("ragon browser serve: cannot write the denial log: {error}");
        }
    }

    fn append(&self, entry: &Value) -> std::io::Result<()> {
        let mut slot = match self.file.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if slot.is_none() {
            *slot = Some(open_log(&self.path)?);
        }
        let file = slot.as_mut().expect("opened above");
        let mut line = entry.to_string();
        line.push('\n');
        file.write_all(line.as_bytes())
    }
}

/// Opens the log the runner made for this run, for appending. The runner creates it exclusively
/// (an empty file with one name) and keeps its own handle for the readback, so this server never
/// creates a file: it opens what is there without following a final link or blocking, checks the
/// handle (a regular file, one name, still empty) and refuses anything else, so a link, a pipe, a
/// hard link to unrelated data or a file left from before is never appended to.
fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = OpenOptions::new();
    options.append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    if !is_single_regular(&file) || file.metadata()?.len() != 0 {
        return Err(std::io::Error::other("the denial log is not a fresh plain file with one name"));
    }
    Ok(file)
}

/// Whether the handle (not a path) is a regular file with exactly one name; on Windows also not
/// a reparse point. The link count is read from the handle on both platforms.
fn is_single_regular(file: &std::fs::File) -> bool {
    let Ok(meta) = file.metadata() else {
        return false;
    };
    if !meta.file_type().is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() == 1
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
        const REPARSE_POINT: u32 = 0x400;
        // SAFETY: the handle is valid for the call and the struct is plain data.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
        ok != 0 && info.nNumberOfLinks == 1 && info.dwFileAttributes & REPARSE_POINT == 0
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = meta;
        false
    }
}

/// Test-only readback by path. The runner never reads by path (it reads the handle it created),
/// so no production code reopens the log's pathname.
#[cfg(test)]
pub fn open_regular_for_read(path: &Path) -> Option<std::fs::File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let file = options.open(path).ok()?;
    is_single_regular(&file).then_some(file)
}

/// Bytes read from a denial log at most (the run can write to it).
#[cfg(test)]
pub const MAX_LOG_BYTES: u64 = 256 * 1024;

/// The report lines in a denial log, oldest first. The log is data the model could have written
/// to, so each line is cleaned again and the count is capped.
#[cfg(test)]
pub fn read_lines(path: &Path) -> Vec<String> {
    use std::io::{BufRead, Read};
    let Some(file) = open_regular_for_read(path) else {
        return Vec::new();
    };
    std::io::BufReader::new(file.take(MAX_LOG_BYTES))
        .split(b'\n')
        .take(MAX_ENTRIES + 1)
        .map_while(Result::ok)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
        .filter_map(|v| v.get("line").and_then(Value::as_str).map(clean_line))
        .filter(|line| !line.trim().is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The runner makes the log (empty, one name) before the server starts; so do the tests.
    fn new_log(path: PathBuf) -> DenialLog {
        if std::fs::symlink_metadata(&path).is_err() {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options.open(&path).unwrap();
        }
        DenialLog::new(path)
    }

    #[test]
    fn only_reading_and_navigation_tools_pass() {
        for ok in ["browser_open", "browser_back", "browser_snapshot", "browser_find", "browser_read", "browser_wait_for", "browser_screenshot", "browser_console", "browser_close"] {
            assert_eq!(check_tool(ok, &json!({})), Ok(()), "{ok}");
        }
        for denied in ["browser_click", "browser_type", "browser_fill_form", "browser_select", "browser_press", "browser_handoff", "browser_download", "anything_else"] {
            assert!(check_tool(denied, &json!({})).is_err(), "{denied}");
        }
        assert_eq!(check_tool("browser_open", &json!({"url": "https://a.example", "new_tab": false})), Ok(()));
        for new_tab in [json!(true), json!("true"), json!(1), json!(null)] {
            assert_eq!(
                check_tool("browser_open", &json!({"url": "https://a.example", "new_tab": new_tab})),
                Err("tab"),
                "{new_tab}"
            );
        }
        assert_eq!(check_tool("browser_tabs", &json!({"action": "list"})), Ok(()));
        assert_eq!(check_tool("browser_tabs", &json!({"action": "close"})), Ok(()));
        assert!(check_tool("browser_tabs", &json!({"action": "new"})).is_err());
        assert!(check_tool("browser_tabs", &json!({})).is_err());
        assert!(check_tool("browser_tabs", &json!({"action": 3})).is_err());
    }

    #[test]
    fn every_tool_of_the_spec_is_classified_read_or_denied() {
        // A tool added later without a decision here is denied, never allowed by default.
        for tool in crate::tools::all() {
            let verdict = check_tool(tool.name, &json!({"action": "new"}));
            let reads = matches!(tool.name, "browser_open" | "browser_back" | "browser_snapshot" | "browser_find" | "browser_read" | "browser_wait_for" | "browser_screenshot" | "browser_console" | "browser_close");
            assert_eq!(verdict.is_ok(), reads, "{}", tool.name);
        }
    }

    #[test]
    fn the_variable_name_is_the_one_the_runner_sets() {
        // `ragon-automations-runner`'s `env::BROWSER_LOG` is this literal; its test pins it too.
        assert_eq!(LOG_ENV, "RAGON_BROWSER_UNATTENDED_LOG");
    }

    #[test]
    fn mode_is_on_only_when_the_log_is_named() {
        assert!(!is_on(|_| None));
        assert!(!is_on(|_| Some(std::ffi::OsString::new())));
        assert!(is_on(|name| (name == LOG_ENV).then(|| "/x/log".into())));
        assert!(log_from_env(|_| None).is_none());
    }

    #[test]
    fn the_log_lists_each_denial_cleaned_and_capped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("denials.jsonl");
        let log = new_log(path.clone());
        log.record_tool("browser_click", "click");
        log.record_approval("approval", "submit", "https://shop.example");
        log.record_approval("approval", "download\n\u{202e}evil", "");
        for _ in 0..(MAX_ENTRIES + 20) {
            log.record_tool("browser_type", "type");
        }
        let lines = read_lines(&path);
        assert_eq!(lines.len(), MAX_ENTRIES + 1);
        assert!(lines[0].starts_with("browser_click (click) denied"));
        assert!(lines[1].contains("submit on https://shop.example denied without asking"));
        assert!(!lines[2].contains('\n') && !lines[2].contains('\u{202e}'));
        assert_eq!(lines.last().unwrap(), "further denied actions are not listed");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        }
    }

    #[test]
    fn a_forged_or_unreadable_log_gives_clean_lines_or_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_lines(&dir.path().join("none")).is_empty());
        let path = dir.path().join("forged");
        std::fs::write(&path, "not json\n{\"line\":\"a\\nb\\u202e\"}\n{\"x\":1}\n").unwrap();
        assert_eq!(read_lines(&path), vec!["a b ".to_owned()]);
    }

    #[test]
    fn an_oversized_log_is_read_only_up_to_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big");
        // One valid line far over the cap is cut and dropped; read whole it would parse.
        std::fs::write(&path, format!("{}\n", json!({"line": "z".repeat(MAX_LOG_BYTES as usize * 4)}))).unwrap();
        assert!(read_lines(&path).is_empty());
        std::fs::write(&path, format!("{}\n", json!({"line": "first"}))).unwrap();
        assert_eq!(read_lines(&path), vec!["first".to_owned()]);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_log_is_refused_for_append_and_readback_and_the_target_is_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("unrelated.txt");
        std::fs::write(&target, "keep\n").unwrap();
        let link = dir.path().join("denials.jsonl");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let log = new_log(link.clone());
        log.record_tool("browser_click", "click");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep\n");
        assert!(read_lines(&link).is_empty());
        // A directory is neither appended to nor read.
        let sub = dir.path().join("d");
        std::fs::create_dir(&sub).unwrap();
        new_log(sub.clone()).record_tool("browser_click", "click");
        assert!(read_lines(&sub).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_preexisting_or_hard_linked_log_is_never_appended_or_read() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("unrelated.txt");
        std::fs::write(&target, "keep\n").unwrap();
        let linked = dir.path().join("denials.jsonl");
        std::fs::hard_link(&target, &linked).unwrap();
        new_log(linked.clone()).record_tool("browser_click", "click");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep\n");
        assert!(read_lines(&linked).is_empty());
        // A plain file left at the path before the run, with content, is refused too.
        let old = dir.path().join("old.jsonl");
        std::fs::write(&old, "old\n").unwrap();
        new_log(old.clone()).record_tool("browser_click", "click");
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "old\n");
        // The server never creates the log: a missing path stays missing.
        let missing = dir.path().join("missing.jsonl");
        DenialLog::new(missing.clone()).record_tool("browser_click", "click");
        assert!(!missing.exists());
        // A log the run hard-links after it was written is not read back.
        let fresh = dir.path().join("fresh.jsonl");
        new_log(fresh.clone()).record_tool("browser_click", "click");
        assert_eq!(read_lines(&fresh).len(), 1);
        std::fs::hard_link(&fresh, dir.path().join("alias")).unwrap();
        assert!(read_lines(&fresh).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_at_the_log_path_is_refused_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("denials.jsonl");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        // Without O_NONBLOCK this read would wait for a writer forever.
        assert!(read_lines(&fifo).is_empty());
        new_log(fifo.clone()).record_tool("browser_click", "click");
    }

    #[cfg(unix)]
    #[test]
    fn the_log_handle_is_pinned_so_a_later_swap_to_a_link_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("unrelated.txt");
        std::fs::write(&target, "keep\n").unwrap();
        let path = dir.path().join("denials.jsonl");
        let log = new_log(path.clone());
        log.record_tool("browser_click", "click");
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        log.record_tool("browser_type", "type");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep\n");
    }

    #[cfg(unix)]
    mod loop_tests {
        use super::*;
        use crate::elicit::{ApprovalKey, ApprovalPrompt, ChoiceSet};
        use crate::mcp::{ToolOutput, run_unattended};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        fn call(id: u64, name: &str, arguments: Value) -> String {
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}}).to_string()
        }

        fn replies(output: Vec<u8>) -> Vec<Value> {
            String::from_utf8(output)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }

        #[test]
        fn an_automation_that_tries_each_gated_action_gets_a_denial_for_each_and_nothing_reaches_a_page() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("denials.jsonl");
            let log = Arc::new(new_log(path.clone()));
            let reached = AtomicUsize::new(0);
            let attempts = [
                ("browser_click", json!({"ref": "e1", "element": "Buy"})),
                ("browser_type", json!({"ref": "e2", "text": "x"})),
                ("browser_fill_form", json!({"fields": []})),
                ("browser_select", json!({"ref": "e3", "values": ["a"]})),
                ("browser_press", json!({"key": "Enter"})),
                ("browser_handoff", json!({"reason": "sign in"})),
                ("browser_tabs", json!({"action": "new"})),
            ];
            let mut input = String::new();
            for (i, (name, args)) in attempts.iter().enumerate() {
                input.push_str(&call(i as u64 + 1, name, args.clone()));
                input.push('\n');
            }
            // A reading tool whose handler asks for a gated approval (an origin, a download, a
            // submit): the elicitor denies each without a message to the client.
            for i in 0..3u64 {
                input.push_str(&call(100 + i, "browser_open", json!({"url": format!("https://x{i}.example")})));
                input.push('\n');
            }
            let keys = [
                ApprovalKey::origin_access("https://new.example").unwrap(),
                ApprovalKey::download("https://new.example").unwrap(),
                ApprovalKey::mutation("https://shop.example", "submit").unwrap(),
            ];
            let asked = AtomicUsize::new(0);
            let mut output = Vec::new();
            run_unattended(input.as_bytes(), &mut output, Arc::clone(&log), |name, _args, call| {
                reached.fetch_add(1, Ordering::SeqCst);
                assert_eq!(name, "browser_open", "an action tool reached the dispatcher");
                let key = keys[asked.fetch_add(1, Ordering::SeqCst)].clone();
                let outcome = call.authorize(&ApprovalPrompt::custom("go", ChoiceSet::once_only(), Some(key)));
                assert!(!outcome.is_approved());
                ToolOutput::denied(outcome)
            })
            .unwrap();
            let replies = replies(output);
            // No elicitation/create was written: only the ten tool results.
            assert_eq!(replies.len(), 10);
            for reply in &replies {
                assert!(reply.get("method").is_none(), "{reply}");
                assert_eq!(reply["result"]["isError"], true, "{reply}");
            }
            assert_eq!(reached.load(Ordering::SeqCst), 3);
            let lines = read_lines(&path);
            assert_eq!(lines.len(), 10, "{lines:?}");
            for (needle, n) in [("click", 1), ("type", 1), ("fill form", 1), ("select", 1), ("key press", 1), ("hand-off", 1), ("(tab)", 1), ("open origin on https://new.example", 1), ("download on https://new.example", 1), ("submit on https://shop.example", 1)] {
                assert_eq!(lines.iter().filter(|l| l.contains(needle)).count(), n, "{needle}: {lines:?}");
            }
        }
    }
}
