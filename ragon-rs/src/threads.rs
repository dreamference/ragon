//! `ragon threads list|show`: what this account stored through another messenger or the web/app
//! Ask threads, read-only. A session on a phone can find an earlier thread (its user and assistant
//! messages) and the files in that thread's Ask folder (photos, notes, voice-note transcripts).
//!
//! Everything is read from `$CODEX_HOME` and nothing else: one Ragon home belongs to exactly one
//! account, so reading only the home the session runs in is the "own user only" rule. The rollout
//! files under `sessions/` are read as plain files (no database, so nothing is locked), the Ask
//! folder through `ask/<thread id>` only when the link resolves to a folder directly inside
//! `ask/`. Nothing is written and nothing leaves the machine.
//!
//! Where a thread came from is what the rollout says (`session_meta.originator`: `ragon-signal`
//! for the Signal bridge, `ragon-chat` for the Telegram, Discord and Matrix bridge) and the Ask
//! folder's name (`q-…` for an app or web tab). The chat bridge does not record which of its
//! messengers a thread came from, so `--from telegram|discord|matrix` selects the chat bridge's
//! threads as a whole and the origin of such a thread reads `chat`.

use serde_json::{Value, json};
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// The origins `--from` accepts.
const ORIGINS: &[&str] = &["signal", "telegram", "discord", "matrix", "web", "any"];
/// The most files `show` names for one folder.
const MAX_FILES: usize = 500;
/// The longest title `list` prints, in characters.
const TITLE_CHARS: usize = 70;
/// The most lines of a rollout `list` reads looking for the first user message.
const TITLE_SCAN_LINES: usize = 400;

/// One thread found under `sessions/`.
#[derive(Debug, Clone, PartialEq)]
pub struct Thread {
    pub id: String,
    pub started: String,
    pub origin: String,
    pub title: String,
    pub rollout: PathBuf,
    pub folder: Option<PathBuf>,
    pub files: usize,
}

impl Thread {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "started": self.started,
            "origin": self.origin,
            "title": self.title,
            "folder": self.folder.as_ref().map(|path| path.display().to_string()),
            "files": self.files,
        })
    }
}

/// One message of a thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub role: String,
    pub text: String,
    pub at: String,
}

/// The thread id a rollout file is named after: `rollout-<time>-<id>.jsonl`, the id being the last
/// 36 characters (a UUID).
fn id_of(path: &Path) -> Option<String> {
    let stem = path.file_name()?.to_str()?.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let id = stem.get(stem.len().checked_sub(36)?..)?;
    let shaped = id.chars().enumerate().all(|(at, c)| if matches!(at, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() });
    shaped.then(|| id.to_string())
}

/// Every rollout file under `sessions/YYYY/MM/DD/`, newest first (the file name starts with its
/// start time).
fn rollouts(home: &Path) -> Vec<PathBuf> {
    fn sub_dirs(path: &Path) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(path) else { return Vec::new() };
        let mut found: Vec<PathBuf> = entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
        found.sort();
        found
    }
    let mut files = Vec::new();
    for year in sub_dirs(&home.join("sessions")) {
        for month in sub_dirs(&year) {
            for day in sub_dirs(&month) {
                let Ok(entries) = std::fs::read_dir(&day) else { continue };
                files.extend(entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())).map(|e| e.path()).filter(|p| id_of(p).is_some()));
            }
        }
    }
    files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    files
}

/// The Ask folder of a thread: `ask/<id>` resolved, accepted only when it is a folder directly
/// inside `ask/`.
fn ask_folder(home: &Path, id: &str) -> Option<PathBuf> {
    let root = home.join("ask").canonicalize().ok()?;
    let folder = root.join(id).canonicalize().ok()?;
    (folder.is_dir() && folder.parent() == Some(root.as_path())).then_some(folder)
}

/// The regular files under a folder, links not followed, sorted.
fn files_in(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => pending.push(entry.path()),
                Ok(kind) if kind.is_file() => found.push(entry.path()),
                _ => {}
            }
        }
    }
    found.sort();
    found
}

/// The text of a message's parts, without what Ragon injects before the user's own words (the
/// project's instructions and the environment).
fn text_of(payload: &Value) -> String {
    let parts = payload["content"].as_array().map(Vec::as_slice).unwrap_or_default();
    let texts: Vec<&str> = parts
        .iter()
        .filter_map(|part| part["text"].as_str())
        .filter(|text| {
            let head = text.trim_start();
            !(head.starts_with("<environment_context>") || head.starts_with("# AGENTS.md instructions") || head.starts_with("<user_instructions>"))
        })
        .collect();
    texts.join("\n").trim().to_string()
}

/// A rollout line as a message of the user or the assistant's answer; None for everything else
/// (tools, reasoning, commentary, injected context).
fn message_of(line: &Value) -> Option<Message> {
    if line["type"] != "response_item" || line["payload"]["type"] != "message" {
        return None;
    }
    let payload = &line["payload"];
    let role = payload["role"].as_str()?;
    if !matches!(role, "user" | "assistant") || payload["phase"].as_str() == Some("commentary") {
        return None;
    }
    let text = text_of(payload);
    (!text.is_empty()).then(|| Message { role: role.to_string(), text, at: line["timestamp"].as_str().unwrap_or_default().to_string() })
}

fn trimmed_title(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= TITLE_CHARS {
        return flat;
    }
    let cut: String = flat.chars().take(TITLE_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

/// `ragon-signal` -> signal, `ragon-chat` -> chat; any other thread is an app or web one when its
/// folder is `q-…`, else `other`.
fn origin_of(originator: &str, folder: Option<&Path>) -> String {
    let named = folder.and_then(|path| path.file_name()).and_then(|name| name.to_str()).unwrap_or_default();
    match originator {
        "ragon-signal" => "signal",
        "ragon-chat" => "chat",
        _ if named.starts_with("q-") => "web",
        _ if named.starts_with("chat-") => "chat",
        _ => "other",
    }
    .to_string()
}

fn matches_from(origin: &str, from: &str) -> bool {
    match from {
        "any" => true,
        "telegram" | "discord" | "matrix" => origin == "chat",
        other => origin == other,
    }
}

/// The thread a rollout file holds: its start, origin and title (first user message). None when
/// the file does not open or has no session line.
fn thread_at(home: &Path, rollout: &Path) -> Option<Thread> {
    let id = id_of(rollout)?;
    let file = std::fs::File::open(rollout).ok()?;
    let mut lines = std::io::BufReader::new(file).lines();
    let meta: Value = serde_json::from_str(&lines.next()?.ok()?).ok()?;
    let payload = &meta["payload"];
    let started = payload["timestamp"].as_str().or_else(|| meta["timestamp"].as_str()).unwrap_or_default().to_string();
    let originator = payload["originator"].as_str().unwrap_or_default();
    let mut title = String::new();
    for line in lines.take(TITLE_SCAN_LINES).map_while(Result::ok) {
        // A cheap test before parsing: only message lines can hold the title.
        if !line.contains("\"role\":\"user\"") {
            continue;
        }
        if let Some(message) = serde_json::from_str::<Value>(&line).ok().as_ref().and_then(message_of)
            && message.role == "user"
        {
            title = trimmed_title(&message.text);
            break;
        }
    }
    let folder = ask_folder(home, &id);
    let files = folder.as_deref().map(|dir| files_in(dir).len()).unwrap_or(0);
    let origin = origin_of(originator, folder.as_deref());
    Some(Thread { id, started, origin, title, rollout: rollout.to_path_buf(), folder, files })
}

/// The threads of a home, newest first, from one origin (`any` for all), at most `limit`.
pub fn list(home: &Path, from: &str, limit: usize) -> Vec<Thread> {
    rollouts(home).iter().filter_map(|path| thread_at(home, path)).filter(|thread| matches_from(&thread.origin, from)).take(limit).collect()
}

/// The one thread whose id starts with `prefix`; an error says when there is none or several.
pub fn find(home: &Path, prefix: &str) -> Result<Thread, String> {
    let prefix = prefix.trim().to_ascii_lowercase();
    if prefix.len() < 4 || !prefix.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return Err(format!("not a thread id or the start of one: {prefix:?} (at least 4 hex characters)"));
    }
    let hits: Vec<PathBuf> = rollouts(home).into_iter().filter(|path| id_of(path).is_some_and(|id| id.starts_with(&prefix))).collect();
    match hits.as_slice() {
        [] => Err(format!("no thread {prefix} in this account")),
        [one] => thread_at(home, one).ok_or_else(|| format!("the rollout of {prefix} could not be read")),
        many => Err(format!("{} threads start with {prefix}; give more of the id", many.len())),
    }
}

/// The user's and the assistant's messages of a thread, oldest first.
pub fn messages(thread: &Thread) -> Vec<Message> {
    let Ok(file) = std::fs::File::open(&thread.rollout) else { return Vec::new() };
    std::io::BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter(|line| line.contains("\"type\":\"message\""))
        .filter_map(|line| serde_json::from_str::<Value>(&line).ok())
        .filter_map(|line| message_of(&line))
        .collect()
}

fn usage() -> i32 {
    eprintln!("usage: ragon threads list [--limit N] [--from signal|telegram|discord|matrix|web|any] [--json]");
    eprintln!("       ragon threads show <id|prefix> [--json]");
    2
}

fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

/// Why this home's threads stay closed, if they do. Reading them is "own account only", which holds
/// only where the home serves exactly one account: it must name one (`served-account.json`, or the
/// signed-in account in `auth.json`), and no Signal bridge may still reach it on a device pairing
/// from before accounts, which may be another person's bridge running in this home until its owner
/// moves it onto its own account (`ragon signal migrate`).
pub fn closed_reason(home: &Path) -> Option<String> {
    let state = ragon_web_server::auth::state_dir(home);
    if ragon_web_server::server::served_account_in(&state, home).is_none() {
        return Some("this Ragon home serves no account, so there is no \"own\" to read (sign in with `ragon login`)".to_string());
    }
    let unbound: Vec<String> = ragon_web_server::auth::load_devices(&state)
        .into_iter()
        .filter(|device| ragon_web_server::ask::is_bridge_device(&device.name))
        .map(|device| device.name)
        .collect();
    (!unbound.is_empty()).then(|| {
        format!(
            "a Signal bridge still reaches this home on a pairing from before accounts ({}); it may be another person's, so threads stay closed until it is moved onto its account with `ragon signal migrate`",
            unbound.join(", ")
        )
    })
}

/// `ragon threads …` against a home. Returns the exit code and writes the answer to `out`.
pub fn run_in(home: &Path, args: &[String], out: &mut dyn std::io::Write) -> i32 {
    let mut json_out = false;
    let mut limit = 20usize;
    let mut from = "any".to_string();
    let mut words: Vec<&str> = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--json" => json_out = true,
            "--limit" => match rest.next().and_then(|value| value.parse().ok()) {
                Some(value) => limit = value,
                None => return usage(),
            },
            "--from" => match rest.next() {
                Some(value) if ORIGINS.contains(&value.as_str()) => from = value.clone(),
                _ => return usage(),
            },
            flag if flag.starts_with('-') => return usage(),
            word => words.push(word),
        }
    }
    if let Some(reason) = closed_reason(home) {
        let _ = writeln!(out, "ragon threads: {reason}");
        return 3;
    }
    match words.as_slice() {
        ["list"] => {
            let threads = list(home, &from, limit);
            if json_out {
                let _ = writeln!(out, "{}", Value::Array(threads.iter().map(Thread::to_json).collect()));
            } else if threads.is_empty() {
                let _ = writeln!(out, "no threads");
            } else {
                for thread in &threads {
                    let _ = writeln!(out, "{}  {}  {:<6}  {} files  {}", short(&thread.id), thread.started, thread.origin, thread.files, thread.title);
                }
                let _ = writeln!(out, "(`ragon threads show <id>` reads one; the id may be its first characters)");
            }
            0
        }
        ["show", prefix] => {
            let thread = match find(home, prefix) {
                Ok(thread) => thread,
                Err(message) => {
                    eprintln!("ragon threads: {message}");
                    return 1;
                }
            };
            let all_files = thread.folder.as_deref().map(files_in).unwrap_or_default();
            let files: Vec<&PathBuf> = all_files.iter().take(MAX_FILES).collect();
            let messages = messages(&thread);
            if json_out {
                let rows: Vec<Value> = messages.iter().map(|m| json!({"role": m.role, "text": m.text, "at": m.at})).collect();
                let paths: Vec<String> = files.iter().map(|path| path.display().to_string()).collect();
                let mut head = thread.to_json();
                head["messages"] = Value::Array(rows);
                head["file_paths"] = json!(paths);
                let _ = writeln!(out, "{head}");
            } else {
                let _ = writeln!(out, "thread {}  {}  {}", thread.id, thread.started, thread.origin);
                for message in &messages {
                    let _ = writeln!(out, "\n[{}] {}\n{}", message.role, message.at, message.text);
                }
                if let Some(folder) = &thread.folder {
                    let _ = writeln!(out, "\nfolder: {}", folder.display());
                    for path in &files {
                        let _ = writeln!(out, "  {}", path.display());
                    }
                    if all_files.len() > files.len() {
                        let _ = writeln!(out, "  … and {} more", all_files.len() - files.len());
                    }
                }
            }
            0
        }
        _ => usage(),
    }
}

/// `ragon threads …` from a shell: the home is `$CODEX_HOME`.
pub fn run_cli(args: &[String]) -> i32 {
    let Ok(home) = codex_utils_home_dir::find_codex_home() else {
        eprintln!("ragon threads: no Ragon home");
        return 1;
    };
    run_in(home.as_path(), args, &mut std::io::stdout())
}

// The fixtures link Ask folders with Unix symlinks, which Windows creates only with extra rights.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const A: &str = "11111111-aaaa-4bbb-8ccc-000000000001";
    const B: &str = "22222222-aaaa-4bbb-8ccc-000000000002";
    const C: &str = "22223333-aaaa-4bbb-8ccc-000000000003";

    fn rollout(home: &Path, day: &str, time: &str, id: &str, originator: &str, user: &str) {
        let dir = home.join("sessions/2031").join(day.replace('-', "/"));
        std::fs::create_dir_all(&dir).unwrap();
        let lines = [
            json!({"timestamp": format!("2031-{day}T{time}.000Z"), "type": "session_meta", "payload": {"id": id, "timestamp": format!("2031-{day}T{time}.000Z"), "originator": originator}}),
            json!({"timestamp": "t1", "type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<environment_context>\n  <cwd>/x</cwd>"}]}}),
            json!({"timestamp": "t2", "type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": user}]}}),
            json!({"timestamp": "t3", "type": "response_item", "payload": {"type": "message", "role": "assistant", "phase": "commentary", "content": [{"type": "output_text", "text": "thinking"}]}}),
            json!({"timestamp": "t4", "type": "response_item", "payload": {"type": "message", "role": "assistant", "phase": "final_answer", "content": [{"type": "output_text", "text": format!("answer to {user}")}]}}),
        ];
        let body: Vec<String> = lines.iter().map(Value::to_string).collect();
        std::fs::write(dir.join(format!("rollout-2031-{day}T{}-{id}.jsonl", time.replace(':', "-"))), body.join("\n") + "\n").unwrap();
    }

    fn folder(home: &Path, name: &str, id: &str, files: &[&str]) {
        let dir = home.join("ask").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for file in files {
            std::fs::write(dir.join(file), b"x").unwrap();
        }
        std::os::unix::fs::symlink(name, home.join("ask").join(id)).unwrap();
    }

    /// A made-up home: a Signal thread, a chat-bridge thread and an app thread.
    fn home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        rollout(home.path(), "05-01", "08:00:00", A, "ragon-signal", "the   photo of the\nboiler");
        rollout(home.path(), "05-02", "09:00:00", B, "ragon-chat", "hello from the chat bridge");
        rollout(home.path(), "05-03", "10:00:00", C, "ragon_vscode", &"long ".repeat(40));
        folder(home.path(), "chat-0123456789abcdef", A, &["photo.jpg", "note.txt"]);
        folder(home.path(), "q-fedcba9876543210", C, &[]);
        let state = ragon_web_server::auth::state_dir(home.path());
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("served-account.json"), r#"{"user_id":"u-7","username":"ann"}"#).unwrap();
        home
    }

    fn run(home: &Path, args: &[&str]) -> (i32, String) {
        let mut out = Vec::new();
        let code = run_in(home, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &mut out);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn a_home_with_no_account_or_with_a_bridge_paired_before_accounts_stays_closed() {
        let home = home();
        let state = ragon_web_server::auth::state_dir(home.path());
        std::fs::remove_file(state.join("served-account.json")).unwrap();
        let (code, said) = run(home.path(), &["list"]);
        assert_eq!(code, 3);
        assert!(said.contains("serves no account") && !said.contains("boiler"), "{said}");

        std::fs::write(state.join("served-account.json"), r#"{"user_id":"u-7","username":"ann"}"#).unwrap();
        let device = |name: &str| json!({"id": name, "name": name, "token_sha256": "00", "created": 1, "last_used": 1});
        std::fs::write(state.join("devices.json"), json!([device("laptop"), device("signal-work")]).to_string()).unwrap();
        for args in [&["list"][..], &["show", "11111111"][..]] {
            let (code, said) = run(home.path(), args);
            assert_eq!(code, 3, "{args:?}");
            assert!(said.contains("signal-work") && !said.contains("boiler") && !said.contains("photo.jpg"), "{said}");
        }

        std::fs::write(state.join("devices.json"), json!([device("laptop")]).to_string()).unwrap();
        let (code, said) = run(home.path(), &["list"]);
        assert_eq!(code, 0);
        assert!(said.contains("boiler"), "{said}");
    }

    #[test]
    fn the_list_is_newest_first_and_names_origin_title_and_files() {
        let home = home();
        let all = list(home.path(), "any", 10);
        assert_eq!(all.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), [C, B, A]);
        assert_eq!(all.iter().map(|t| t.origin.as_str()).collect::<Vec<_>>(), ["web", "chat", "signal"]);
        assert_eq!(all[2].title, "the photo of the boiler");
        assert_eq!(all[2].files, 2);
        assert_eq!(all[1].files, 0);
        assert!(all[0].title.chars().count() <= TITLE_CHARS && all[0].title.ends_with('…'));
        assert_eq!(list(home.path(), "any", 2).len(), 2);
    }

    #[test]
    #[should_panic(expected = "the Windows marker identifies a web thread")] // bug #5839
    fn lists_windows_ask_folder_markers() {
        let home = home();
        let root = home.path().join("ask");
        std::fs::remove_file(root.join(C)).unwrap();
        std::fs::write(root.join(C), "q-fedcba9876543210").unwrap();
        std::fs::write(root.join("q-fedcba9876543210/photo.png"), b"fixture").unwrap();

        let web = list(home.path(), "web", 10);
        assert_eq!(web.len(), 1, "the Windows marker identifies a web thread");
        assert_eq!(web[0].id, C);
        assert_eq!(web[0].files, 1);
        let thread = find(home.path(), C).unwrap();
        assert_eq!(thread.origin, "web");
        assert_eq!(thread.files, 1);
    }

    #[test]
    #[should_panic(expected = "a reverted rollout belongs to its original thread")] // bug #5839
    fn resolves_reverted_rollouts_by_thread_id() {
        let home = home();
        rollout(home.path(), "05-04", "11:00:00", &format!("{C}_{A}"), "ragon_vscode", "after revert");

        let all = list(home.path(), "any", 10);
        assert_eq!(all.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), [C, B, A], "a reverted rollout belongs to its original thread");
        assert_eq!(all[0].title, "after revert");
        assert_eq!(find(home.path(), C).unwrap().title, "after revert");
        assert_eq!(find(home.path(), A).unwrap().origin, "signal");
    }

    #[test]
    fn list_takes_its_limit_from_the_command_line() {
        let home = home();
        let (code, text) = run(home.path(), &["list", "--limit", "2", "--json"]);
        assert_eq!(code, 0);
        let rows: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(rows.as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), [C, B]);
        let (code, text) = run(home.path(), &["list", "--limit", "1"]);
        assert_eq!(code, 0);
        assert_eq!(text.lines().filter(|line| line.contains(" files  ")).count(), 1, "{text}");
        assert_eq!(run(home.path(), &["list", "--limit", "many"]).0, 2);
    }

    #[test]
    fn the_list_can_be_filtered_by_where_the_thread_came_from() {
        let home = home();
        let ids = |from: &str| list(home.path(), from, 10).into_iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids("signal"), [A]);
        assert_eq!(ids("web"), [C]);
        assert_eq!(ids("telegram"), [B]);
        assert_eq!(ids("matrix"), [B]);
        let (code, text) = run(home.path(), &["list", "--from", "signal", "--json"]);
        assert_eq!(code, 0);
        let rows: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["id"], A);
        assert_eq!(rows[0]["files"], 2);
        assert_eq!(run(home.path(), &["list", "--from", "fax"]).0, 2);
    }

    #[test]
    fn show_finds_a_thread_by_prefix_and_names_its_files() {
        let home = home();
        let (code, text) = run(home.path(), &["show", "1111", "--json"]);
        assert_eq!(code, 0);
        let thread: Value = serde_json::from_str(&text).unwrap();
        let messages = thread["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2, "no injected context, no commentary: {messages:?}");
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[1]["text"], "answer to the   photo of the\nboiler");
        let paths: Vec<&str> = thread["file_paths"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert_eq!(paths.len(), 2);
        assert!(paths.iter().all(|p| Path::new(p).is_absolute() && Path::new(p).is_file()), "{paths:?}");
        let (_, plain) = run(home.path(), &["show", A]);
        assert!(plain.contains("[assistant]") && plain.contains("note.txt"), "{plain}");
    }

    #[test]
    fn a_short_or_shared_prefix_and_an_id_of_another_home_are_refused() {
        let home = home();
        assert!(find(home.path(), "2222").unwrap_err().contains("2 threads"), "B and C share a prefix");
        assert!(find(home.path(), "22223").is_ok());
        assert!(find(home.path(), "11").is_err());
        assert!(find(home.path(), "../..").is_err());
        let other = tempfile::tempdir().unwrap();
        rollout(other.path(), "05-04", "11:00:00", "99999999-aaaa-4bbb-8ccc-000000000009", "ragon-signal", "not mine");
        assert!(find(home.path(), "99999999").unwrap_err().contains("no thread"));
        assert_eq!(run(home.path(), &["show", "99999999-aaaa-4bbb-8ccc-000000000009"]).0, 1);
    }

    #[test]
    fn a_link_leaving_the_ask_folder_is_not_followed() {
        let home = home();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), b"x").unwrap();
        std::os::unix::fs::symlink(outside.path(), home.path().join("ask").join(B)).unwrap();
        assert_eq!(find(home.path(), B).unwrap().folder, None);
    }

    fn snapshot(root: &Path) -> Vec<(PathBuf, std::time::SystemTime, u64)> {
        let mut seen = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let meta = std::fs::symlink_metadata(entry.path()).unwrap();
                seen.push((entry.path(), meta.modified().unwrap(), meta.len()));
                if meta.is_dir() {
                    pending.push(entry.path());
                }
            }
            let meta = std::fs::metadata(&dir).unwrap();
            seen.push((dir, meta.modified().unwrap(), meta.len()));
        }
        seen.sort();
        seen
    }

    #[test]
    fn nothing_is_written() {
        let home = home();
        let before = snapshot(home.path());
        std::thread::sleep(std::time::Duration::from_millis(20));
        run(home.path(), &["list"]);
        run(home.path(), &["list", "--json", "--from", "any"]);
        run(home.path(), &["show", "1111"]);
        run(home.path(), &["show", "nothing-here"]);
        assert_eq!(snapshot(home.path()), before, "files, folders, sizes and mtimes");
    }
}
