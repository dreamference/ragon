//! The look reminder hook (`specs/DREAMFERENCE_RAGON_DESK_WORK.md` §5.2): `ragon desk look-hook`.
//!
//! One command serves two hook events of the launcher's plan:
//!
//! - `PostToolUse` on the shell: a `ragon desk check` run whose output lists rendered page images
//!   (`page-N.png`) is recorded for the turn. A text-only run (§5.3) lists none and records nothing.
//! - `Stop`: when pages were rendered this turn and the transcript holds no `view_image` call on
//!   one of them after the check, the hook blocks the end of the turn **once** with a reason that
//!   names the pages. The reason is what the model receives (Codex shows a `systemMessage` to the
//!   user only), so the answer carries both. A second `Stop` in the same turn, a `Stop` that is
//!   already a continuation (`stop_hook_active`) and a new turn never remind again.
//!
//! The pinned Codex also runs `PostToolUse` for `view_image` (and may run calls in parallel), so the
//! hook updates the turn's state under a lock; the viewed pages are additionally read from the
//! session transcript, from the byte offset the check was recorded at. State lives in
//! `$CODEX_HOME/desk/look/`, one small file per turn, bounded in number and size. The hook never
//! fails a turn: every problem is silence and exit code 0.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Turn files kept in the state directory; the oldest go first.
const KEEP_TURNS: usize = 64;
/// Rendered pages remembered per turn.
const MAX_PATHS: usize = 100;
/// A state file or hook input larger than this is ignored.
const MAX_STATE_BYTES: u64 = 256 * 1024;
/// The tail of the transcript read at a `Stop`.
const MAX_TRANSCRIPT_BYTES: u64 = 8 * 1024 * 1024;
/// Pages named in the reminder.
const NAMED_PATHS: usize = 12;

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
struct Rendered {
    path: String,
    /// The transcript length when the check was recorded; a view must come after it.
    offset: u64,
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
struct TurnState {
    reminded: bool,
    rendered: Vec<Rendered>,
}

/// `ragon desk look-hook`: the hook input on standard input, the answer (if any) on standard output.
pub fn run_hook(codex_home: Option<&Path>) -> i32 {
    let Some(dir) = codex_home
        .filter(|path| !path.as_os_str().is_empty())
        .map(|path| path.join("desk").join("look"))
    else {
        return 0;
    };
    let mut text = String::new();
    if std::io::stdin().take(MAX_STATE_BYTES * 8).read_to_string(&mut text).is_err() {
        return 0;
    }
    let Ok(input) = serde_json::from_str::<Value>(&text) else {
        return 0;
    };
    if let Some(answer) = handle(&input, &dir) {
        println!("{answer}");
    }
    0
}

/// One hook event; the answer to print, if the hook has one.
pub fn handle(input: &Value, dir: &Path) -> Option<Value> {
    let session = input.get("session_id")?.as_str()?;
    let turn = input.get("turn_id")?.as_str()?;
    let file = state_file(dir, session, turn);
    // Parallel hook processes of one turn serialize their read-modify-write here.
    let _lock = lock_state(dir);
    match input.get("hook_event_name")?.as_str()? {
        "PostToolUse" => {
            post_tool_use(input, dir, &file);
            None
        }
        "Stop" => stop(input, &file),
        _ => None,
    }
}

fn post_tool_use(input: &Value, dir: &Path, file: &Path) {
    let tool = input.get("tool_name").and_then(Value::as_str).unwrap_or_default();
    let mut state = read_state(file);
    let cwd = input.get("cwd").and_then(Value::as_str).map(Path::new);
    if tool == "view_image" {
        // A Codex that runs this hook for `view_image` makes the transcript scan unnecessary.
        if let Some(path) = input.get("tool_input").and_then(view_path) {
            state.rendered.retain(|item| !same_page(&item.path, &path, cwd));
            write_state(dir, file, &state);
        }
        return;
    }
    let command = input.pointer("/tool_input/command").and_then(Value::as_str).unwrap_or_default();
    if !runs_desk_check(command) {
        return;
    }
    let Some(response) = input.get("tool_response") else { return };
    let mut text = String::new();
    collect_text(response, &mut text, 0);
    let pages = rendered_pages(&text);
    if pages.is_empty() {
        // A text-only run (§5.3) or a file that could not be opened: nothing to look at.
        return;
    }
    let offset = transcript_len(input);
    for page in pages {
        state.rendered.retain(|item| item.path != page);
        if state.rendered.len() < MAX_PATHS {
            state.rendered.push(Rendered { path: page, offset });
        }
    }
    write_state(dir, file, &state);
}

fn stop(input: &Value, file: &Path) -> Option<Value> {
    if input.get("stop_hook_active").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let cwd = input.get("cwd").and_then(Value::as_str).map(Path::new);
    let mut state = read_state(file);
    if state.reminded || state.rendered.is_empty() {
        return None;
    }
    let transcript = PathBuf::from(input.get("transcript_path")?.as_str()?);
    let from = state.rendered.iter().map(|item| item.offset).min()?;
    let views = views_in(&transcript, from)?;
    let unseen: Vec<&Rendered> = state
        .rendered
        .iter()
        .filter(|item| !views.iter().any(|(at, path)| *at >= item.offset && same_page(&item.path, path, cwd)))
        .collect();
    if unseen.is_empty() {
        return None;
    }
    let mut lines: Vec<String> = unseen.iter().take(NAMED_PATHS).map(|item| item.path.clone()).collect();
    if unseen.len() > NAMED_PATHS {
        lines.push(format!("... and {} more", unseen.len() - NAMED_PATHS));
    }
    let reason = format!(
        "You ran `ragon desk check` and have not looked at the pages it rendered. Call `view_image` on each of them, \
         then describe what you see and fix what is wrong before you finish:\n{}",
        lines.join("\n")
    );
    state.reminded = true;
    // Written before the answer: a failed write must not leave a reminder that can repeat.
    if !persist(file, &state) {
        return None;
    }
    Some(json!({
        "decision": "block",
        "reason": reason,
        "systemMessage": "Ragon asked the model to look at the rendered pages before finishing.",
    }))
}

// -- reading the input ------------------------------------------------------------------------

/// Whether a shell command line runs `ragon desk check` (the words `desk check`, in a row).
pub fn runs_desk_check(command: &str) -> bool {
    let words: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')'))
        .map(|word| word.trim_matches(|c| c == '"' || c == '\''))
        .filter(|word| !word.is_empty())
        .collect();
    words.windows(2).any(|pair| pair == ["desk", "check"])
}

/// The rendered page images a `ragon desk check` printed: one path per line (`page-N.png`), or
/// `Preview image: "<json string>"` for a path that holds a line break.
pub fn rendered_pages(output: &str) -> Vec<String> {
    let mut pages = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        let path = match line.strip_prefix("Preview image: ") {
            Some(json) => serde_json::from_str::<String>(json).unwrap_or_default(),
            None => line.to_string(),
        };
        let name = path.rsplit(['/', '\\']).next().unwrap_or_default().to_ascii_lowercase();
        if name.starts_with("page-") && name.ends_with(".png") && !pages.contains(&path) {
            pages.push(path);
        }
    }
    pages
}

/// Every string of a tool response, one per line; a string that is itself JSON is opened too.
fn collect_text(value: &Value, out: &mut String, depth: usize) {
    if depth > 6 || out.len() > MAX_STATE_BYTES as usize * 4 {
        return;
    }
    match value {
        Value::String(text) => {
            out.push_str(text);
            out.push('\n');
            let trimmed = text.trim_start();
            if (trimmed.starts_with('{') || trimmed.starts_with('['))
                && let Ok(inner) = serde_json::from_str::<Value>(text)
            {
                collect_text(&inner, out, depth + 1);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_text(item, out, depth + 1)),
        Value::Object(map) => map.values().for_each(|item| collect_text(item, out, depth + 1)),
        _ => {}
    }
}

fn view_path(arguments: &Value) -> Option<String> {
    match arguments {
        Value::String(text) => view_path(&serde_json::from_str::<Value>(text).ok()?),
        Value::Object(map) => map.get("path")?.as_str().map(str::to_owned),
        _ => None,
    }
}

/// A viewed path (maybe relative to the turn's `cwd`) names a rendered page: both are anchored at
/// the `cwd`, normalized, and compared canonically when they exist on disk.
fn same_page(rendered: &str, viewed: &str, cwd: Option<&Path>) -> bool {
    let (Some(rendered), Some(viewed)) = (anchored(rendered, cwd), anchored(viewed, cwd)) else {
        return false;
    };
    if rendered == viewed {
        return true;
    }
    matches!((fs::canonicalize(&rendered), fs::canonicalize(&viewed)), (Ok(a), Ok(b)) if a == b)
}

/// The path made absolute against `cwd` with `.` and `..` folded away; `None` when it stays relative.
fn anchored(path: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    use std::path::Component;
    let path = Path::new(path);
    let full = if path.is_absolute() { path.to_path_buf() } else { cwd.filter(|dir| dir.is_absolute())?.join(path) };
    let mut out = PathBuf::new();
    for part in full.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

fn transcript_len(input: &Value) -> u64 {
    input
        .get("transcript_path")
        .and_then(Value::as_str)
        .and_then(|path| fs::metadata(path).ok())
        .map_or(0, |meta| meta.len())
}

/// The `view_image` calls in the transcript from a byte offset on: (offset of the line, path).
fn views_in(transcript: &Path, from: u64) -> Option<Vec<(u64, String)>> {
    let mut file = fs::File::open(transcript).ok()?;
    let len = file.metadata().ok()?.len();
    let start = from.max(len.saturating_sub(MAX_TRANSCRIPT_BYTES));
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_TRANSCRIPT_BYTES).read_to_end(&mut bytes).ok()?;
    let mut views = Vec::new();
    let mut at = start;
    for line in bytes.split(|byte| *byte == b'\n') {
        let line_at = at;
        at += line.len() as u64 + 1;
        // A partial first line (a cut at `start`) simply fails to parse.
        if !String::from_utf8_lossy(line).contains("view_image") {
            continue;
        }
        if let Ok(item) = serde_json::from_slice::<Value>(line) {
            collect_views(&item, line_at, &mut views, 0);
        }
    }
    Some(views)
}

fn collect_views(value: &Value, at: u64, views: &mut Vec<(u64, String)>, depth: usize) {
    if depth > 6 {
        return;
    }
    match value {
        Value::Object(map) => {
            if map.get("name").and_then(Value::as_str) == Some("view_image")
                && let Some(path) = map.get("arguments").and_then(view_path)
            {
                views.push((at, path));
            }
            map.values().for_each(|item| collect_views(item, at, views, depth + 1));
        }
        Value::Array(items) => items.iter().for_each(|item| collect_views(item, at, views, depth + 1)),
        _ => {}
    }
}

// -- the state --------------------------------------------------------------------------------

fn state_file(dir: &Path, session: &str, turn: &str) -> PathBuf {
    let mut hash = Sha256::new();
    hash.update(session.as_bytes());
    hash.update([0]);
    hash.update(turn.as_bytes());
    let name: String = hash.finalize().iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    dir.join(format!("{name}.json"))
}

fn read_state(file: &Path) -> TurnState {
    let Ok(meta) = fs::metadata(file) else { return TurnState::default() };
    if meta.len() > MAX_STATE_BYTES {
        return TurnState::default();
    }
    fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_state(dir: &Path, file: &Path, state: &TurnState) {
    if persist(file, state) {
        prune(dir);
    }
}

fn persist(file: &Path, state: &TurnState) -> bool {
    let Some(dir) = file.parent() else { return false };
    if !private_dir(dir) {
        return false;
    }
    let Ok(text) = serde_json::to_string(state) else { return false };
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temporary = file.with_extension(format!("{}.{nanos:x}.{count}.tmp", std::process::id()));
    let done = fs::write(&temporary, text).is_ok() && fs::rename(&temporary, file).is_ok();
    if !done {
        let _ = fs::remove_file(&temporary);
    }
    done
}

fn private_dir(dir: &Path) -> bool {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).is_ok()
}

/// An exclusive lock on the state directory's sibling `look.lock`, held until the guard drops.
/// `None` (no lock, best effort) when the file cannot be opened or locked.
fn lock_state(dir: &Path) -> Option<fs::File> {
    if !private_dir(dir) {
        return None;
    }
    let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.parent()?.join("look.lock")).ok()?;
    file.lock().ok()?;
    Some(file)
}

/// Keeps the newest [`KEEP_TURNS`] turn files.
fn prune(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json" || ext == "tmp"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    if files.len() <= KEEP_TURNS {
        return;
    }
    files.sort();
    for (_, path) in files.iter().take(files.len() - KEEP_TURNS) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path under the folder these tests work in, absolute on the platform they run on.
    #[cfg(not(windows))]
    macro_rules! data {
        ($rest:literal) => {
            concat!("/data", $rest)
        };
    }
    #[cfg(windows)]
    macro_rules! data {
        ($rest:literal) => {
            concat!("C:/data", $rest)
        };
    }

    const TEXT_ONLY: &str = "Looked at as text only: LibreOffice is not installed";
    const CHECK_OUTPUT: &str = concat!(
        "Report.docx: 2 pages\n\n",
        data!("/render/page-1.png\n"),
        data!("/render/page-2.png\n"),
        "View each image with `view_image` before answering.\n"
    );

    struct Fixture {
        root: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            Self { root: tempfile::TempDir::new().unwrap() }
        }

        fn dir(&self) -> PathBuf {
            self.root.path().join("desk/look")
        }

        fn transcript(&self) -> PathBuf {
            self.root.path().join("rollout.jsonl")
        }

        fn append(&self, line: &str) {
            use std::io::Write;
            let mut file = fs::OpenOptions::new().create(true).append(true).open(self.transcript()).unwrap();
            writeln!(file, "{line}").unwrap();
        }

        fn view(&self, path: &str) {
            let arguments = json!({"path": path}).to_string();
            let item = json!({"type": "response_item", "payload": {"type": "function_call", "name": "view_image", "arguments": arguments}});
            self.append(&item.to_string());
        }

        fn event(&self, name: &str, turn: &str) -> Value {
            json!({
                "hook_event_name": name, "session_id": "s1", "turn_id": turn,
                "transcript_path": self.transcript(), "cwd": data!(""),
            })
        }

        fn check(&self, turn: &str, command: &str, response: Value) -> Option<Value> {
            self.append(r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command"}}"#);
            let mut input = self.event("PostToolUse", turn);
            input["tool_name"] = json!("Bash");
            input["tool_input"] = json!({"command": command});
            input["tool_response"] = response;
            handle(&input, &self.dir())
        }

        fn stop(&self, turn: &str) -> Option<Value> {
            handle(&self.event("Stop", turn), &self.dir())
        }
    }

    #[test]
    fn a_desk_check_command_is_found_in_a_command_line() {
        assert!(runs_desk_check("ragon desk check /tmp/a.docx"));
        assert!(runs_desk_check("cd /tmp && 'ragon' \"desk\" check 'a b.docx'"));
        assert!(runs_desk_check("/home/u/.local/bin/ragon desk check x.pdf | head"));
        assert!(!runs_desk_check("ragon desk undo"));
        assert!(!runs_desk_check("ls desk; cat check.txt"));
    }

    #[test]
    fn rendered_pages_are_read_from_the_checkers_output() {
        assert_eq!(rendered_pages(CHECK_OUTPUT), [data!("/render/page-1.png"), data!("/render/page-2.png")]);
        let line_break = r#"Preview image: "/data/a\nb/page-1.png""#;
        assert_eq!(rendered_pages(line_break), ["/data/a\nb/page-1.png"]);
        assert_eq!(rendered_pages("/data/render/page-1.png\n/data/render/page-1.png"), ["/data/render/page-1.png"]);
        assert!(rendered_pages("/data/notes.png\nLooked at as text only: LibreOffice is not installed").is_empty());
    }

    #[test]
    fn a_check_without_a_view_is_reminded_once_with_the_pages_named() {
        let fixture = Fixture::new();
        assert!(fixture.check("t1", "ragon desk check Report.docx", json!(CHECK_OUTPUT)).is_none());
        let answer = fixture.stop("t1").unwrap();
        assert_eq!(answer["decision"], "block");
        let reason = answer["reason"].as_str().unwrap();
        assert!(reason.contains(data!("/render/page-1.png")) && reason.contains(data!("/render/page-2.png")));
        assert!(reason.contains("view_image"));
        assert!(answer["systemMessage"].as_str().is_some_and(|text| !text.is_empty()));
    }

    #[test]
    fn the_reminder_never_repeats_in_a_turn() {
        let fixture = Fixture::new();
        fixture.check("t1", "ragon desk check Report.docx", json!(CHECK_OUTPUT));
        assert!(fixture.stop("t1").is_some());
        assert!(fixture.stop("t1").is_none());
        // Another check in the same turn adds pages but the turn was already reminded.
        fixture.check("t1", "ragon desk check Report.docx", json!(CHECK_OUTPUT));
        assert!(fixture.stop("t1").is_none());
    }

    #[test]
    fn a_continuation_stop_is_never_reminded() {
        let fixture = Fixture::new();
        fixture.check("t1", "ragon desk check Report.docx", json!(CHECK_OUTPUT));
        let mut input = fixture.event("Stop", "t1");
        input["stop_hook_active"] = json!(true);
        assert!(handle(&input, &fixture.dir()).is_none());
        assert!(fixture.stop("t1").is_some());
    }

    #[test]
    fn viewing_every_page_after_the_check_satisfies_the_hook() {
        let fixture = Fixture::new();
        fixture.check("t1", "ragon desk check Report.docx", json!(CHECK_OUTPUT));
        fixture.view(data!("/render/page-1.png"));
        fixture.view(data!("/render/page-2.png"));
        assert!(fixture.stop("t1").is_none());
    }

    #[test]
    fn one_unviewed_page_is_named_and_the_viewed_one_is_not() {
        let fixture = Fixture::new();
        fixture.check("t1", "ragon desk check Report.docx", json!(CHECK_OUTPUT));
        fixture.view(data!("/render/page-1.png"));
        let reason = fixture.stop("t1").unwrap()["reason"].as_str().unwrap().to_string();
        assert!(reason.contains("page-2.png") && !reason.contains("page-1.png"));
    }

    #[test]
    fn a_view_before_the_check_does_not_count() {
        let fixture = Fixture::new();
        fixture.view(data!("/render/page-1.png"));
        fixture.view(data!("/render/page-2.png"));
        fixture.check("t1", "ragon desk check Report.docx", json!(CHECK_OUTPUT));
        assert!(fixture.stop("t1").is_some());
    }

    #[test]
    fn a_relative_view_path_names_the_rendered_page() {
        let fixture = Fixture::new();
        fixture.check("t1", "ragon desk check Report.docx", json!(CHECK_OUTPUT));
        fixture.view("render/page-1.png");
        fixture.view("./render/page-2.png");
        assert!(fixture.stop("t1").is_none());
    }

    #[test]
    fn a_post_tool_use_for_view_image_also_satisfies_the_hook() {
        let fixture = Fixture::new();
        fixture.check("t1", "ragon desk check Report.docx", json!(CHECK_OUTPUT));
        for page in [data!("/render/page-1.png"), data!("/render/page-2.png")] {
            let mut input = fixture.event("PostToolUse", "t1");
            input["tool_name"] = json!("view_image");
            input["tool_input"] = json!({"path": page});
            assert!(handle(&input, &fixture.dir()).is_none());
        }
        assert!(fixture.stop("t1").is_none());
    }

    #[test]
    fn a_text_only_check_or_another_command_asks_for_nothing() {
        let fixture = Fixture::new();
        let text_only = format!("Report.docx\n{TEXT_ONLY}\nText excerpt\nhello");
        fixture.check("t1", "ragon desk check Report.docx", json!(text_only));
        fixture.check("t1", "ls /data/render", json!(CHECK_OUTPUT));
        assert!(fixture.stop("t1").is_none());
        assert!(!fixture.dir().exists() || fs::read_dir(fixture.dir()).unwrap().count() == 0);
    }

    #[test]
    fn a_tool_response_object_or_json_string_is_read() {
        let fixture = Fixture::new();
        let wrapped = json!({"output": CHECK_OUTPUT, "exit_code": 0}).to_string();
        fixture.check("t1", "ragon desk check Report.docx", json!(wrapped));
        assert!(fixture.stop("t1").is_some());
        fixture.check("t2", "ragon desk check Report.docx", json!({"output": CHECK_OUTPUT}));
        assert!(fixture.stop("t2").is_some());
    }

    #[test]
    fn a_new_turn_starts_clean() {
        let fixture = Fixture::new();
        fixture.check("t1", "ragon desk check Report.docx", json!(CHECK_OUTPUT));
        assert!(fixture.stop("t1").is_some());
        assert!(fixture.stop("t2").is_none());
        fixture.check("t2", "ragon desk check Report.docx", json!(CHECK_OUTPUT));
        assert!(fixture.stop("t2").is_some());
        let sessions = json!({"hook_event_name": "Stop", "session_id": "s2", "turn_id": "t2"});
        assert!(handle(&sessions, &fixture.dir()).is_none());
    }

    #[test]
    fn without_a_readable_transcript_the_stop_is_silent() {
        let fixture = Fixture::new();
        fixture.check("t1", "ragon desk check Report.docx", json!(CHECK_OUTPUT));
        fs::remove_file(fixture.transcript()).unwrap();
        assert!(fixture.stop("t1").is_none());
        let mut input = fixture.event("Stop", "t1");
        input.as_object_mut().unwrap().remove("transcript_path");
        assert!(handle(&input, &fixture.dir()).is_none());
    }

    #[test]
    fn unknown_events_and_malformed_input_are_silent() {
        let fixture = Fixture::new();
        assert!(handle(&json!({}), &fixture.dir()).is_none());
        assert!(handle(&fixture.event("SessionStart", "t1"), &fixture.dir()).is_none());
        assert_eq!(run_hook(None), 0);
        assert_eq!(run_hook(Some(Path::new(""))), 0);
    }

    #[test]
    fn the_state_is_private_bounded_and_pruned() {
        let fixture = Fixture::new();
        for turn in 0..(KEEP_TURNS + 5) {
            fixture.check(&format!("t{turn}"), "ragon desk check Report.docx", json!(CHECK_OUTPUT));
        }
        assert_eq!(fs::read_dir(fixture.dir()).unwrap().count(), KEEP_TURNS);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(fixture.dir()).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let many: String = (0..MAX_PATHS + 20).map(|n| format!("/r/page-{n}.png\n")).collect();
        fixture.check("big", "ragon desk check Report.docx", json!(many));
        let reason = fixture.stop("big").unwrap()["reason"].as_str().unwrap().to_string();
        assert!(reason.contains(&format!("... and {} more", MAX_PATHS - NAMED_PATHS)));
        // Hostile ids never reach a path.
        let evil = state_file(&fixture.dir(), "../../x", "/etc/passwd");
        assert_eq!(evil.parent().unwrap(), fixture.dir());
    }

    #[test]
    fn same_page_is_anchored_at_the_cwd() {
        let cwd = Some(Path::new(data!("")));
        let rendered = data!("/render/page-1.png");
        assert!(same_page(rendered, "render/page-1.png", cwd));
        assert!(same_page(rendered, "./render/../render/page-1.png", cwd));
        assert!(same_page(rendered, rendered, cwd));
        assert!(!same_page(rendered, "page-1.png", cwd));
        assert!(!same_page(rendered, "xpage-1.png", cwd));
        assert!(!same_page(rendered, "render/page-1.png", None));
    }

    #[cfg(unix)]
    #[test]
    fn same_page_follows_symlinks_to_the_same_file() {
        let root = tempfile::TempDir::new().unwrap();
        let real = root.path().join("real");
        fs::create_dir_all(&real).unwrap();
        fs::write(real.join("page-1.png"), b"x").unwrap();
        std::os::unix::fs::symlink(&real, root.path().join("link")).unwrap();
        let rendered = real.join("page-1.png");
        let rendered = rendered.to_str().unwrap();
        let via_link = root.path().join("link/page-1.png");
        assert!(same_page(rendered, via_link.to_str().unwrap(), Some(root.path())));
        assert!(same_page(rendered, "link/page-1.png", Some(root.path())));
        assert!(!same_page(rendered, "link/page-2.png", Some(root.path())));
    }

    #[test]
    fn parallel_post_tool_use_calls_keep_every_update() {
        let fixture = std::sync::Arc::new(Fixture::new());
        let handles: Vec<_> = (0..8)
            .map(|n| {
                let fixture = fixture.clone();
                std::thread::spawn(move || {
                    let out = format!("Report.docx: 1 page\n\n/data/r{n}/page-1.png\n");
                    fixture.check("t1", "ragon desk check Report.docx", json!(out));
                })
            })
            .collect();
        handles.into_iter().for_each(|h| h.join().unwrap());
        let file = state_file(&fixture.dir(), "s1", "t1");
        assert_eq!(read_state(&file).rendered.len(), 8);
    }
}
