//! The agent table (§7.2): one row per agent, rebuilt from what each transcript gained since the
//! last check. Files are opened read-only and read from a byte offset kept in the monitor's own state;
//! a file that shrank or was replaced is read again from its start. The table keeps counts, times and
//! hashes, never message text.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::fs::File;
use std::hash::Hash;
use std::hash::Hasher;
use std::io::Read;
use std::io::Seek;
use std::path::Path;
use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;

use crate::limits;
use crate::limits::Limit;
use crate::transcript;
use crate::transcript::Entry;
use crate::transcript::Line;
use crate::transcript::LineClass;
use crate::transcript::ToolUse;
use crate::transcript::Usage;

/// The calls kept per agent for the loop checks of C4.
pub const RECENT_CALLS: usize = 20;
/// Hours of token counts kept per agent.
const HOURS_KEPT: i64 = 48;
/// An idle-wake rewrite: a response 5 minutes or more after the previous one that wrote more than
/// half its context into the cache (§2.1).
pub const IDLE_WAKE_GAP: i64 = 300;

/// What an unanswered tool call is waiting for (C2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WaitKind {
    Ci,
    Night,
    Shell,
    Subagent,
    Tool,
}

impl WaitKind {
    pub fn label(self) -> &'static str {
        match self {
            WaitKind::Ci => "CI",
            WaitKind::Night => "night window",
            WaitKind::Shell => "shell",
            WaitKind::Subagent => "subagent",
            WaitKind::Tool => "tool",
        }
    }

    /// Classes one tool call by its name and command pattern.
    pub fn of(tool: &ToolUse) -> WaitKind {
        match tool.name.as_str() {
            "Agent" | "Task" => WaitKind::Subagent,
            "TaskOutput" | "BashOutput" | "Monitor" => WaitKind::Shell,
            "Bash" => {
                let command = tool.command.as_deref().unwrap_or_default().to_ascii_lowercase();
                if ["gh run watch", "gh run view", "gh pr checks"].iter().any(|p| command.contains(p)) {
                    WaitKind::Ci
                } else if ["ragon night", "ragon-admin night", "swe-bench"].iter().any(|p| command.contains(p)) {
                    WaitKind::Night
                } else if is_wait_command(&command) {
                    WaitKind::Shell
                } else {
                    WaitKind::Tool
                }
            }
            _ => WaitKind::Tool,
        }
    }
}

/// A shell command whose purpose is to wait: `sleep`, `until`, `timeout`, a `while` loop, `wait`.
pub fn is_wait_command(command: &str) -> bool {
    let command = command.trim_start();
    ["sleep ", "until ", "timeout ", "while ", "wait"].iter().any(|p| command.starts_with(p))
        || command.contains("; sleep ")
        || command.contains("&& sleep ")
        || command.contains("gh run watch")
        || command.contains("gh run view")
}

/// A command that runs a test suite: `pytest` (or `-m pytest`) as a word, `cargo test`, `npm test`,
/// `npm run e2e`, `ctest`. A `grep` for the word "pytest.fail" is not one.
pub fn follows_one_run(command: &str) -> bool {
    let watches = command.contains("gh run watch") || (command.contains("gh run view") && !command.contains("--log"));
    watches && !command.contains("gh run list") && !command.contains("gh api")
}

fn is_test_command(command: &str) -> bool {
    let words: Vec<&str> = command.split(|c: char| c.is_whitespace() || c == ';' || c == '&' || c == '|' || c == '(').collect();
    words.iter().any(|w| *w == "pytest" || w.ends_with("/pytest") || *w == "ctest")
        || ["-m pytest", "cargo test", "npm test", "npm run e2e"].iter().any(|p| command.contains(p))
}

fn is_install_command(command: &str) -> bool {
    ["codex build", "pip install", "install.sh", "ragon update", "host setup", "cargo install", "npm run package", "ln -s", "ln -sf"]
        .iter()
        .any(|p| command.contains(p))
}

/// A tool call waiting for its result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub tool: String,
    pub wait: WaitKind,
    pub since: i64,
    /// A shell command that runs a test suite, for C5(c).
    pub test: bool,
    /// A call that follows one run to its end (`gh run watch`, or `gh run view` of one run without
    /// its log), whose result may report a release finishing. A `gh run list`, a `gh api` query or a
    /// log is history and mentions, not an event.
    pub gh_run: bool,
    /// A `git push`, whose result may carry the pre-push hook's refusal.
    #[serde(default)]
    pub push: bool,
}

/// One recent call, for C4: the kind and a hash of its normalised command or path, never the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Call {
    Command { hash: u64, wait: bool },
    Read { hash: u64 },
    Edit,
    Other,
}

/// What the agent did last.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub enum Last {
    #[default]
    Nothing,
    /// A text turn with no tool call; `question` when it ends with a question mark.
    Text { question: bool },
    /// A tool call, waiting for its result.
    Tool,
    /// A tool result: the model owes the next response.
    Result,
    /// A user turn or a notification: the model owes the next response.
    User,
    /// The owner interrupted the turn.
    Interrupted,
    /// A usage limit stopped it (its key).
    Limit(String),
    /// Another API error.
    Error,
}

/// Tokens in one hour, deduplicated by message id.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    pub usage: Usage,
    pub responses: u64,
    pub weighted: f64,
    pub idle_wakes: u64,
    pub idle_wake_weighted: f64,
}

/// One row of the agent table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Agent {
    /// The session id, for a coordinator; `<session>/<agent id>` for a subagent.
    pub key: String,
    pub session: String,
    pub subagent: bool,
    /// The subagent's type from its `.meta.json` (`general-purpose`); `coordinator` otherwise.
    pub agent_type: String,
    /// The subagent's task description from `.meta.json`: shown in the summary on this machine,
    /// never in an alert (D13).
    pub description: String,
    pub first_ts: i64,
    pub last_ts: i64,
    pub last_response_ts: i64,
    /// Context of the last response: input + cache writes + cache reads.
    pub context: u64,
    pub peak_context: u64,
    /// Since when the context has been at or over the hand-off threshold.
    pub over_handoff_since: Option<i64>,
    pub pending: BTreeMap<String, Pending>,
    pub last: Last,
    pub error_tool: String,
    pub error_streak: u32,
    pub recent: VecDeque<Call>,
    /// Recent message ids with the tokens already counted, and the hour they went into.
    pub ids: VecDeque<(String, Usage, i64)>,
    pub hours: BTreeMap<i64, Tokens>,
    /// The working directory the transcript names, for C5(a).
    pub cwd: Option<String>,
}

/// Something that happened, kept 48 hours for the checks that look back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EventKind {
    Limit(Limit),
    PushRefused,
    HomeGuard,
    Release { succeeded: bool },
    TestRun,
    Install,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub ts: i64,
    pub agent: String,
    pub kind: EventKind,
}

/// Where the reader is in one file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct FileMark {
    pub inode: u64,
    pub offset: u64,
    #[cfg(windows)]
    #[serde(default)]
    windows_id: Option<(u64, [u8; 16])>,
}

/// How the lines read in one check were classed (for `doctor` and the format-drift check).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LineCounts {
    pub used: u64,
    pub skipped: u64,
    pub unknown_type: u64,
    pub unclassed: u64,
    pub unknown_types: BTreeSet<String>,
    pub versions: BTreeSet<String>,
    pub unreadable: Vec<String>,
}

/// The whole table, as the monitor's state keeps it between checks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Table {
    pub files: BTreeMap<String, FileMark>,
    pub agents: BTreeMap<String, Agent>,
    pub events: Vec<Event>,
    #[serde(skip)]
    pub counts: LineCounts,
    /// C1's hand-off threshold, set from the config before lines are added: the clock of an agent
    /// over it starts at the response that crossed it.
    #[serde(skip, default = "default_handoff")]
    pub handoff_context: u64,
}

fn default_handoff() -> u64 {
    300_000
}

impl Default for Table {
    fn default() -> Table {
        Table {
            files: BTreeMap::new(),
            agents: BTreeMap::new(),
            events: Vec::new(),
            counts: LineCounts::default(),
            handoff_context: default_handoff(),
        }
    }
}

/// A transcript file and the agent it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    pub key: String,
    pub session: String,
    pub subagent: bool,
}

/// Every session and subagent transcript under Claude Code's projects folder.
pub fn sources(projects_dir: &Path) -> Vec<Source> {
    let mut found = Vec::new();
    let Ok(projects) = std::fs::read_dir(projects_dir) else { return found };
    for project in projects.flatten() {
        let Ok(entries) = std::fs::read_dir(project.path()) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(session) = name.strip_suffix(".jsonl") {
                found.push(Source { path, key: session.to_string(), session: session.to_string(), subagent: false });
            } else if path.is_dir() {
                let Ok(agents) = std::fs::read_dir(path.join("subagents")) else { continue };
                for agent in agents.flatten() {
                    let file = agent.file_name().to_string_lossy().into_owned();
                    if let Some(id) = file.strip_prefix("agent-").and_then(|f| f.strip_suffix(".jsonl")) {
                        found.push(Source {
                            path: agent.path(),
                            key: format!("{name}/{id}"),
                            session: name.clone(),
                            subagent: true,
                        });
                    }
                }
            }
        }
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

fn meta_of(transcript: &Path) -> (String, String) {
    let meta = transcript.with_extension("meta.json");
    let value = std::fs::read_to_string(meta).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let field = |name: &str| {
        value.as_ref().and_then(|v| v.get(name)).and_then(serde_json::Value::as_str).unwrap_or_default().to_string()
    };
    let agent_type = field("agentType");
    (if agent_type.is_empty() { "subagent".to_string() } else { agent_type }, field("description"))
}

#[cfg(unix)]
fn inode_of(meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.ino()
}

#[cfg(not(unix))]
fn inode_of(_meta: &std::fs::Metadata) -> u64 {
    0
}

#[cfg(windows)]
fn windows_file_id(file: &File) -> std::io::Result<(u64, [u8; 16])> {
    use std::mem::{MaybeUninit, size_of};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO, FileIdInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx,
    };

    let handle = file.as_raw_handle() as isize;
    let mut extended = MaybeUninit::<FILE_ID_INFO>::uninit();
    let mut legacy = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the File owns the live handle and each API initializes its buffer on success.
    unsafe {
        if GetFileInformationByHandleEx(handle, FileIdInfo, extended.as_mut_ptr().cast(), size_of::<FILE_ID_INFO>() as u32) != 0 {
            let info = extended.assume_init();
            return Ok((info.VolumeSerialNumber, info.FileId.Identifier));
        }
        // Some filesystems only support the older file index.
        if GetFileInformationByHandle(handle, legacy.as_mut_ptr()) != 0 {
            let info = legacy.assume_init();
            let index = (u128::from(info.nFileIndexHigh) << 32) | u128::from(info.nFileIndexLow);
            return Ok((u64::from(info.dwVolumeSerialNumber), index.to_le_bytes()));
        }
    }
    Err(std::io::Error::last_os_error())
}

fn hash_of(text: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// A command with what changes between repeats masked: digit runs, long hex strings, temporary paths.
pub fn normalise(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    for word in command.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        if word.starts_with("/tmp/") || word.starts_with("\"/tmp/") {
            out.push_str("/tmp/*");
            continue;
        }
        let hexish = word.len() >= 7 && word.chars().all(|c| c.is_ascii_hexdigit()) && word.chars().any(|c| c.is_ascii_digit());
        if hexish {
            out.push('#');
            continue;
        }
        let mut in_digits = false;
        for c in word.chars() {
            if c.is_ascii_digit() {
                if !in_digits {
                    out.push('#');
                }
                in_digits = true;
            } else {
                in_digits = false;
                out.push(c);
            }
        }
    }
    out
}

fn call_of(tool: &ToolUse) -> Call {
    match tool.name.as_str() {
        "Bash" => {
            let command = tool.command.as_deref().unwrap_or_default();
            Call::Command { hash: hash_of(&normalise(command)), wait: is_wait_command(&command.to_ascii_lowercase()) }
        }
        "Read" => Call::Read { hash: hash_of(tool.file_path.as_deref().unwrap_or_default()) },
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => Call::Edit,
        _ => Call::Other,
    }
}

impl Agent {
    fn new(source: &Source, ts: i64) -> Agent {
        let (agent_type, description) =
            if source.subagent { meta_of(&source.path) } else { ("coordinator".to_string(), String::new()) };
        Agent {
            key: source.key.clone(),
            session: source.session.clone(),
            subagent: source.subagent,
            agent_type,
            description,
            first_ts: ts,
            last_ts: ts,
            ..Agent::default()
        }
    }

    fn hour_mut(&mut self, hour: i64) -> &mut Tokens {
        self.hours.entry(hour).or_default()
    }

    /// Tokens in the hours that start at or after `since`.
    pub fn tokens_since(&self, since: i64) -> Tokens {
        let mut total = Tokens::default();
        for (_, t) in self.hours.range(since - since.rem_euclid(3600)..) {
            total.usage.input += t.usage.input;
            total.usage.cache_write += t.usage.cache_write;
            total.usage.cache_read += t.usage.cache_read;
            total.usage.output += t.usage.output;
            total.responses += t.responses;
            total.weighted += t.weighted;
            total.idle_wakes += t.idle_wakes;
            total.idle_wake_weighted += t.idle_wake_weighted;
        }
        total
    }
}

impl Table {
    /// Reads what every transcript gained since the last check and returns its lines with their
    /// agents, in file order. On a first sight, a file last written before `skip_before` is marked
    /// read to its end without being parsed (an agent idle for a day has nothing to report).
    pub fn read_new(&mut self, sources: &[Source], skip_before: Option<i64>) -> Vec<(Source, Line)> {
        let mut lines = Vec::new();
        for source in sources {
            let name = source.path.to_string_lossy().into_owned();
            let Ok((mut file, meta)) = File::open(&source.path)
                .and_then(|file| file.metadata().map(|meta| (file, meta)))
            else {
                self.counts.unreadable.push(name);
                continue;
            };
            #[cfg(windows)]
            let Ok(windows_id) = windows_file_id(&file) else {
                self.counts.unreadable.push(name);
                continue;
            };
            let mut current = FileMark {
                inode: inode_of(&meta),
                offset: 0,
                #[cfg(windows)]
                windows_id: Some(windows_id),
            };
            let len = meta.len();
            let mark = self.files.get(&name).copied();
            let mut offset = match mark {
                Some(mark) if mark.offset <= len && FileMark { offset: 0, ..mark } == current => mark.offset,
                Some(_) => {
                    // Shrunk or replaced: read again from the start, as a new agent.
                    self.agents.remove(&source.key);
                    0
                }
                None => {
                    let modified = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok());
                    match (skip_before, modified) {
                        (Some(before), Some(modified)) if (modified.as_secs() as i64) < before => len,
                        _ => 0,
                    }
                }
            };
            if offset < len {
                match read_complete_lines(&mut file, offset, len) {
                    Ok((text, consumed)) => {
                        offset += consumed;
                        for raw in text.lines() {
                            if raw.trim().is_empty() {
                                continue;
                            }
                            let line = transcript::parse_line(raw);
                            match line.class {
                                LineClass::Used => self.counts.used += 1,
                                LineClass::Skipped => self.counts.skipped += 1,
                                LineClass::UnknownType => {
                                    self.counts.unknown_type += 1;
                                    if let Some(kind) = &line.kind {
                                        self.counts.unknown_types.insert(kind.clone());
                                    }
                                }
                                LineClass::Unclassed => self.counts.unclassed += 1,
                            }
                            if let Some(version) = &line.version {
                                self.counts.versions.insert(version.clone());
                            }
                            if line.class == LineClass::Used && line.ts.is_some() {
                                lines.push((source.clone(), line));
                            }
                        }
                    }
                    Err(_) => self.counts.unreadable.push(name.clone()),
                }
            }
            current.offset = offset;
            self.files.insert(name, current);
        }
        lines
    }

    /// Adds one line to its agent's row.
    pub fn ingest(&mut self, source: &Source, line: &Line, zone: &limits::Zone) {
        let Some(ts) = line.ts else { return };
        let agent = self.agents.entry(source.key.clone()).or_insert_with(|| Agent::new(source, ts));
        agent.last_ts = agent.last_ts.max(ts);
        if line.cwd.is_some() {
            agent.cwd = line.cwd.clone();
        }
        for entry in &line.entries {
            match entry {
                Entry::Response { id, usage, tools, text } => {
                    let hour = ts - ts.rem_euclid(3600);
                    let known = agent.ids.iter().position(|(seen, _, _)| seen == id);
                    if let Some(usage) = usage {
                        match known {
                            Some(at) => {
                                // A later line of the same response: its output grows, and a response
                                // that made several model calls (around a server tool) sums them all
                                // on its last line. Only what grew is added.
                                let (_, counted, counted_hour) = agent.ids[at].clone();
                                let extra = Usage {
                                    input: usage.input.saturating_sub(counted.input),
                                    cache_write: usage.cache_write.saturating_sub(counted.cache_write),
                                    cache_read: usage.cache_read.saturating_sub(counted.cache_read),
                                    output: usage.output.saturating_sub(counted.output),
                                    last_call_context: None,
                                };
                                agent.ids[at].1 = Usage {
                                    input: counted.input.max(usage.input),
                                    cache_write: counted.cache_write.max(usage.cache_write),
                                    cache_read: counted.cache_read.max(usage.cache_read),
                                    output: counted.output.max(usage.output),
                                    last_call_context: None,
                                };
                                if usage.last_call_context.is_some() {
                                    agent.context = usage.context();
                                    agent.peak_context = agent.peak_context.max(agent.context);
                                }
                                let tokens = agent.hour_mut(counted_hour);
                                tokens.usage.input += extra.input;
                                tokens.usage.cache_write += extra.cache_write;
                                tokens.usage.cache_read += extra.cache_read;
                                tokens.usage.output += extra.output;
                                tokens.weighted += extra.weighted();
                            }
                            None => {
                                let context = usage.context();
                                let idle_wake = agent.last_response_ts > 0
                                    && ts - agent.last_response_ts >= IDLE_WAKE_GAP
                                    && usage.cache_write * 2 > context;
                                agent.context = context;
                                agent.peak_context = agent.peak_context.max(context);
                                if context < self.handoff_context {
                                    agent.over_handoff_since = None;
                                } else if agent.over_handoff_since.is_none() {
                                    agent.over_handoff_since = Some(ts);
                                }
                                agent.last_response_ts = ts;
                                let tokens = agent.hour_mut(hour);
                                tokens.usage.input += usage.input;
                                tokens.usage.cache_write += usage.cache_write;
                                tokens.usage.cache_read += usage.cache_read;
                                tokens.usage.output += usage.output;
                                tokens.responses += 1;
                                tokens.weighted += usage.weighted();
                                if idle_wake {
                                    tokens.idle_wakes += 1;
                                    tokens.idle_wake_weighted += 1.25 * usage.cache_write as f64;
                                }
                                agent.ids.push_back((id.clone(), *usage, hour));
                                if agent.ids.len() > 64 {
                                    agent.ids.pop_front();
                                }
                            }
                        }
                    } else if known.is_none() {
                        agent.ids.push_back((id.clone(), Usage::default(), hour));
                        if agent.ids.len() > 64 {
                            agent.ids.pop_front();
                        }
                    }
                    if let Last::Limit(_) | Last::Error = agent.last {
                        agent.last = Last::Nothing;
                    }
                    for tool in tools {
                        let command = tool.command.as_deref().unwrap_or_default().to_ascii_lowercase();
                        let test = tool.name == "Bash" && is_test_command(&command);
                        if tool.name == "Bash" && is_install_command(&command) {
                            self.events.push(Event { ts, agent: source.key.clone(), kind: EventKind::Install });
                        }
                        if test {
                            self.events.push(Event { ts, agent: source.key.clone(), kind: EventKind::TestRun });
                        }
                        agent.pending.insert(
                            tool.id.clone(),
                            Pending {
                                tool: tool.name.clone(),
                                wait: if tool.background { WaitKind::Tool } else { WaitKind::of(tool) },
                                since: ts,
                                test,
                                gh_run: follows_one_run(&command),
                                push: command.contains("git push") || command.contains("git -c") && command.contains(" push"),
                            },
                        );
                        agent.recent.push_back(call_of(tool));
                        if agent.recent.len() > RECENT_CALLS {
                            agent.recent.pop_front();
                        }
                        agent.last = Last::Tool;
                    }
                    if tools.is_empty()
                        && let Some(text) = text
                    {
                        agent.last = Last::Text { question: text.trim_end().ends_with('?') };
                    }
                }
                Entry::ApiError { error, text } => {
                    if error == "rate_limit" {
                        let limit = limits::parse(text, ts, zone);
                        agent.last = Last::Limit(limit.key());
                        self.events.push(Event { ts, agent: source.key.clone(), kind: EventKind::Limit(limit) });
                    } else {
                        agent.last = Last::Error;
                    }
                }
                Entry::ToolResult { tool_use_id, is_error, flags } => {
                    let pending = agent.pending.remove(tool_use_id);
                    let tool = pending.as_ref().map(|p| p.tool.clone()).unwrap_or_default();
                    if *is_error {
                        if agent.error_streak > 0 && agent.error_tool == tool {
                            agent.error_streak += 1;
                        } else {
                            agent.error_streak = 1;
                            agent.error_tool = tool;
                        }
                    } else {
                        agent.error_streak = 0;
                    }
                    // The hook's refusal line in the result of a push: reading the hook's source
                    // or a log that quotes it is not a refusal.
                    if flags.push_refused && pending.as_ref().is_some_and(|p| p.push) {
                        self.events.push(Event { ts, agent: source.key.clone(), kind: EventKind::PushRefused });
                    }
                    if flags.home_guard && pending.as_ref().is_some_and(|p| p.test) {
                        self.events.push(Event { ts, agent: source.key.clone(), kind: EventKind::HomeGuard });
                    }
                    if let (Some(succeeded), true, true) =
                        (flags.run_succeeded, flags.mentions_release, pending.as_ref().is_some_and(|p| p.gh_run))
                    {
                        self.events.push(Event { ts, agent: source.key.clone(), kind: EventKind::Release { succeeded } });
                    }
                    agent.last = Last::Result;
                }
                Entry::UserText { interrupted } => {
                    if *interrupted {
                        agent.pending.clear();
                        agent.last = Last::Interrupted;
                    } else {
                        agent.last = Last::User;
                    }
                }
            }
        }
    }

    /// Forgets what is too old to matter: hours past two days, agents quiet for a day, old events.
    pub fn settle(&mut self, now: i64) {
        for agent in self.agents.values_mut() {
            let oldest = now - HOURS_KEPT * 3600;
            agent.hours.retain(|hour, _| *hour >= oldest);
        }
        // An agent about to leave the table that has worked past a limit takes its hit with it:
        // without the agent, C3 could no longer tell that the limit was lifted early.
        let agents = &self.agents;
        self.events.retain(|event| {
            let EventKind::Limit(limit) = &event.kind else { return true };
            !agents.get(&event.agent).is_some_and(|agent| {
                agent.last_ts < now - 24 * 3600 && agent.last != Last::Limit(limit.key()) && agent.last_ts > event.ts + 60
            })
        });
        self.agents.retain(|_, agent| agent.last_ts >= now - 24 * 3600);
        self.events.retain(|event| {
            event.ts >= now - 48 * 3600
                || matches!(&event.kind, EventKind::Limit(limit)
                    if limit.reset_of.is_none()
                        && limit.reset.is_some_and(|reset| reset.saturating_add(3600) > now))
        });
    }
}

/// Reads `[offset, len)` and returns the text up to its last newline and the bytes consumed. A
/// line still being written is left for the next check.
fn read_complete_lines(file: &mut File, offset: u64, len: u64) -> std::io::Result<(String, u64)> {
    file.seek(std::io::SeekFrom::Start(offset))?;
    let mut bytes = Vec::with_capacity((len - offset) as usize);
    file.take(len - offset).read_to_end(&mut bytes)?;
    let Some(end) = bytes.iter().rposition(|b| *b == b'\n') else { return Ok((String::new(), 0)) };
    bytes.truncate(end + 1);
    Ok((String::from_utf8_lossy(&bytes).into_owned(), (end + 1) as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(raw: &str) -> Line {
        transcript::parse_line(raw)
    }

    fn source() -> Source {
        Source { path: PathBuf::from("/nonexistent/s.jsonl"), key: "s".into(), session: "s".into(), subagent: false }
    }

    fn response(ts: &str, id: &str, write: u64, read: u64, out: u64, tool: Option<&str>) -> String {
        let content = match tool {
            Some(command) => format!(
                r#"[{{"type":"tool_use","id":"t-{id}","name":"Bash","input":{{"command":{}}}}}]"#,
                serde_json::to_string(command).unwrap()
            ),
            None => r#"[{"type":"text","text":"Done. Shall I merge?"}]"#.to_string(),
        };
        format!(
            r#"{{"type":"assistant","timestamp":"{ts}","message":{{"id":"{id}","content":{content},"usage":{{"input_tokens":1,"cache_creation_input_tokens":{write},"cache_read_input_tokens":{read},"output_tokens":{out}}}}}}}"#
        )
    }

    #[test]
    fn responses_are_counted_once_per_id_with_their_final_output() {
        let mut table = Table::default();
        let zone = limits::Zone::fixed("Europe/Lisbon", 0);
        let s = source();
        table.ingest(&s, &line(&response("2015-10-26T10:00:00Z", "m1", 1000, 9000, 10, None)), &zone);
        table.ingest(&s, &line(&response("2015-10-26T10:00:01Z", "m1", 1000, 9000, 300, Some("ls"))), &zone);
        table.ingest(&s, &line(&response("2015-10-26T10:10:00Z", "m2", 8000, 3000, 20, Some("ls"))), &zone);
        let agent = &table.agents["s"];
        let tokens = agent.tokens_since(0);
        assert_eq!(tokens.responses, 2);
        assert_eq!(tokens.usage.output, 320);
        assert_eq!(tokens.usage.cache_read, 12_000);
        assert_eq!(agent.context, 11_001);
        // m2 came 10 minutes later and wrote most of its context: an idle-wake rewrite.
        assert_eq!(tokens.idle_wakes, 1);
        assert_eq!(agent.pending.len(), 2);
        // A response around a server tool: its last line sums two model calls; the context is the last call's.
        let two_calls = r#"{"type":"assistant","timestamp":"2015-10-26T10:11:00Z","message":{"id":"m2","content":[{"type":"text","text":"ok"}],"usage":{"input_tokens":2,"cache_creation_input_tokens":9000,"cache_read_input_tokens":6000,"output_tokens":90,"iterations":[{"type":"message","input_tokens":1,"cache_creation_input_tokens":8000,"cache_read_input_tokens":3000},{"type":"advisor_message","input_tokens":11000},{"type":"message","input_tokens":1,"cache_creation_input_tokens":1000,"cache_read_input_tokens":3000}]}}}"#;
        table.ingest(&s, &line(two_calls), &zone);
        let agent = &table.agents["s"];
        assert_eq!(agent.context, 4001);
        let tokens = agent.tokens_since(0);
        assert_eq!((tokens.responses, tokens.usage.cache_read, tokens.usage.cache_write, tokens.usage.output), (2, 15_000, 10_000, 390));
    }

    #[test]
    fn a_release_counts_only_when_the_agent_follows_one_run_to_its_end() {
        let mut table = Table::default();
        let zone = limits::Zone::fixed("Europe/Lisbon", 0);
        let s = source();
        let listed = r#"[{"conclusion":"failure","databaseId":1,"workflowName":"Release"},{"conclusion":"success"}]"#;
        let watched = "X main Release · 40000000001\nTriggered via workflow_dispatch\nrun 40000000001 completed with 'failure'";
        let cases = [
            ("gh run list -R o/r -w release.yml -L 3 --json databaseId,conclusion", listed),
            ("gh api repos/o/r/actions/runs/1/jobs --jq '.jobs[]'", listed),
            ("gh run view 40000000001 --log | grep -i release", watched),
            ("gh run watch 40000000001 --exit-status", watched),
        ];
        for (i, (command, output)) in cases.iter().enumerate() {
            table.ingest(&s, &line(&response("2015-10-27T09:00:00Z", &format!("r{i}"), 1, 1, 1, Some(command))), &zone);
            let result = format!(
                r#"{{"type":"user","timestamp":"2015-10-27T09:03:00Z","message":{{"content":[{{"type":"tool_result","tool_use_id":"t-r{i}","content":{}}}]}}}}"#,
                serde_json::to_string(output).unwrap()
            );
            table.ingest(&s, &line(&result), &zone);
        }
        let releases: Vec<_> = table.events.iter().filter(|e| matches!(e.kind, EventKind::Release { .. })).collect();
        assert_eq!(releases.len(), 1, "only the watched run");
        assert_eq!(releases[0].kind, EventKind::Release { succeeded: false });
    }

    #[test]
    fn a_refusal_counts_only_in_the_result_of_a_push() {
        let mut table = Table::default();
        let zone = limits::Zone::fixed("Europe/Lisbon", 0);
        let s = source();
        let refusal = "pre-push: tests/test_anonymity.py fails on refs/heads/x (abc); push refused. Scrub with placeholders first.";
        for (i, command) in ["cat .git/hooks/pre-push", "git push origin x"].iter().enumerate() {
            table.ingest(&s, &line(&response("2015-10-26T10:00:00Z", &format!("p{i}"), 1, 1, 1, Some(command))), &zone);
            let result = format!(
                r#"{{"type":"user","timestamp":"2015-10-26T10:00:05Z","message":{{"content":[{{"type":"tool_result","tool_use_id":"t-p{i}","is_error":true,"content":{}}}]}}}}"#,
                serde_json::to_string(refusal).unwrap()
            );
            table.ingest(&s, &line(&result), &zone);
        }
        let refusals = table.events.iter().filter(|e| e.kind == EventKind::PushRefused).count();
        assert_eq!(refusals, 1);
    }

    #[test]
    fn a_result_clears_its_call_and_errors_make_a_streak() {
        let mut table = Table::default();
        let zone = limits::Zone::fixed("Europe/Lisbon", 0);
        let s = source();
        for (i, at) in ["10:00", "10:01", "10:02"].iter().enumerate() {
            table.ingest(&s, &line(&response(&format!("2015-10-26T{at}:00Z"), &format!("m{i}"), 10, 10, 1, Some("make"))), &zone);
            let result = format!(
                r#"{{"type":"user","timestamp":"2015-10-26T{at}:30Z","message":{{"content":[{{"type":"tool_result","tool_use_id":"t-m{i}","is_error":true,"content":"exit 2"}}]}}}}"#
            );
            table.ingest(&s, &line(&result), &zone);
        }
        let agent = &table.agents["s"];
        assert!(agent.pending.is_empty());
        assert_eq!((agent.error_streak, agent.error_tool.as_str(), &agent.last), (3, "Bash", &Last::Result));
    }

    #[test]
    fn commands_are_normalised_before_they_are_compared() {
        assert_eq!(normalise("gh run view 1234567 --log"), "gh run view # --log");
        assert_eq!(normalise("cat /tmp/x/abc.log | tail -5"), "cat /tmp/* | tail -#");
        assert_eq!(normalise("git show 3fa9c2e1"), "git show #");
        assert!(is_test_command(".venv/bin/python -m pytest tests/ -q") && is_test_command("cd x && pytest -q"));
        assert!(!is_test_command("grep -n 'pytest.fail' tests/conftest.py"));
        assert_eq!(WaitKind::of(&ToolUse { id: "".into(), name: "Bash".into(), command: Some("sleep 600 && gh run view 1".into()), file_path: None, background: false }), WaitKind::Ci);
        assert_eq!(WaitKind::of(&ToolUse { id: "".into(), name: "Bash".into(), command: Some("until test -f x; do sleep 5; done".into()), file_path: None, background: false }), WaitKind::Shell);
    }

    #[test]
    fn files_are_read_from_their_offset_and_a_partial_line_waits() {
        let dir = std::env::temp_dir().join(format!("ragon-monitor-read-{}", std::process::id()));
        let subagents = dir.join("p/sess/subagents");
        std::fs::create_dir_all(&subagents).unwrap();
        std::fs::write(dir.join("p/sess.jsonl"), format!("{}\n", response("2015-10-26T10:00:00Z", "m1", 1, 1, 1, None))).unwrap();
        std::fs::write(subagents.join("agent-a1.meta.json"), r#"{"agentType":"Explore","description":"look"}"#).unwrap();
        let partial = response("2015-10-26T10:00:05Z", "m2", 1, 1, 1, None);
        std::fs::write(subagents.join("agent-a1.jsonl"), format!("{}\n{}", response("2015-10-26T10:00:01Z", "m1", 1, 1, 1, None), &partial[..20])).unwrap();
        let mut table = Table::default();
        let found = sources(&dir);
        let mut keys: Vec<_> = found.iter().map(|s| s.key.as_str()).collect();
        keys.sort();
        assert_eq!(keys, vec!["sess", "sess/a1"]);
        let lines = table.read_new(&found, None);
        assert_eq!(lines.len(), 2);
        let zone = limits::Zone::fixed("Europe/Lisbon", 0);
        for (source, line) in &lines {
            table.ingest(source, line, &zone);
        }
        assert_eq!(table.agents["sess/a1"].agent_type, "Explore");
        assert_eq!(table.read_new(&found, None).len(), 0, "the partial line is not read yet");
        let file = subagents.join("agent-a1.jsonl");
        let mut text = std::fs::read_to_string(&file).unwrap();
        text.push_str(&partial[20..]);
        text.push('\n');
        std::fs::write(&file, text).unwrap();
        assert_eq!(table.read_new(&found, None).len(), 1, "the completed line is read once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_same_length_replacement_is_read_from_the_start() {
        let dir = scratch("same-length-replacement");
        let mut source = source();
        source.path = dir.join("session.jsonl");
        let first = response("2015-10-26T10:00:00Z", "m1", 1, 1, 1, None);
        let second = response("2015-10-26T10:00:01Z", "m2", 1, 1, 1, None);
        assert_eq!(first.len(), second.len());
        std::fs::write(&source.path, format!("{first}\n")).unwrap();

        let mut table = Table::default();
        let sources = [source];
        let first_read = table.read_new(&sources, None);
        assert_eq!(first_read.len(), 1);
        assert!(table.read_new(&sources, None).is_empty());

        // Create the replacement before moving the original so the file IDs cannot be reused.
        let replacement = dir.join("replacement.jsonl");
        std::fs::write(&replacement, format!("{second}\n")).unwrap();
        std::fs::rename(&sources[0].path, dir.join("original.jsonl")).unwrap();
        std::fs::rename(replacement, &sources[0].path).unwrap();

        let reread = table.read_new(&sources, None);
        assert_eq!(reread.len(), 1, "same-length replacement must be read from its start");
        assert_ne!(reread[0].1.ts, first_read[0].1.ts);
        assert!(table.read_new(&sources, None).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn bash(command: &str) -> ToolUse {
        ToolUse {
            id: "".into(),
            name: "Bash".into(),
            command: Some(command.into()),
            file_path: None,
            background: false,
        }
    }

    #[test]
    fn a_test_run_is_pytest_as_a_word_dash_m_pytest_cargo_test_or_npm_test() {
        for yes in [
            "pytest -q",
            "cd x && .venv/bin/pytest tests",
            "python -m pytest tests/",
            "cargo test --offline",
            "npm test",
            "ctest -j4",
        ] {
            assert!(is_test_command(yes), "{yes}");
        }
        for no in [
            "grep -rn pytest.fail tests/",
            "cat pytest.ini",
            "cargo build",
            "git log --oneline",
        ] {
            assert!(!is_test_command(no), "{no}");
        }
    }

    #[test]
    fn waits_are_classed_by_the_command_pattern() {
        assert_eq!(
            WaitKind::of(&bash("gh run watch 1 --exit-status")),
            WaitKind::Ci
        );
        assert_eq!(WaitKind::of(&bash("sleep 300")), WaitKind::Shell);
        assert_eq!(WaitKind::of(&bash("timeout 60 ./x")), WaitKind::Shell);
        assert_eq!(WaitKind::of(&bash("ls")), WaitKind::Tool);
        let agent = ToolUse {
            name: "Agent".into(),
            command: None,
            ..bash("")
        };
        assert_eq!(WaitKind::of(&agent), WaitKind::Subagent);
    }

    #[test]
    fn a_file_that_shrank_or_was_replaced_is_read_again_from_the_start() {
        let dir = std::env::temp_dir().join(format!("ragon-monitor-shrink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("p")).unwrap();
        let file = dir.join("p/sess.jsonl");
        let first = format!(
            "{}\n{}\n",
            response("2015-10-26T10:00:00Z", "m1", 1, 1, 1, None),
            response("2015-10-26T10:01:00Z", "m2", 1, 1, 1, None)
        );
        std::fs::write(&file, &first).unwrap();
        let mut table = Table::default();
        let found = sources(&dir);
        assert_eq!(table.read_new(&found, None).len(), 2);
        assert_eq!(
            table.read_new(&found, None).len(),
            0,
            "nothing appended, nothing read"
        );
        // Replaced by a shorter file: read again from its start.
        std::fs::write(
            &file,
            format!(
                "{}\n",
                response("2015-10-26T11:00:00Z", "m9", 1, 1, 1, None)
            ),
        )
        .unwrap();
        assert_eq!(table.read_new(&found, None).len(), 1);
        assert_eq!(table.read_new(&found, None).len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-monitor-agents-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sources_finds_sessions_and_subagents_sorted_by_path() {
        let dir = scratch("sources");
        let project = dir.join("proj");
        std::fs::create_dir_all(project.join("sess1/subagents")).unwrap();
        std::fs::write(project.join("sess1.jsonl"), "").unwrap();
        std::fs::write(project.join("sess1/subagents/agent-ab12.jsonl"), "").unwrap();
        std::fs::write(project.join("sess1/subagents/notes.txt"), "").unwrap();
        std::fs::write(project.join("readme.md"), "").unwrap();
        let found = sources(&dir);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.windows(2).all(|w| w[0].path <= w[1].path));
        let sub = found.iter().find(|s| s.subagent).unwrap();
        assert_eq!((sub.key.as_str(), sub.session.as_str()), ("sess1/ab12", "sess1"));
        let main = found.iter().find(|s| !s.subagent).unwrap();
        assert_eq!(main.key, "sess1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sources_of_a_missing_folder_is_empty() {
        assert!(sources(Path::new("/nonexistent/ragon-monitor-projects")).is_empty());
    }

    #[test]
    fn meta_of_reads_agent_type_and_description_with_defaults() {
        let dir = scratch("meta");
        let transcript = dir.join("agent-x.jsonl");
        assert_eq!(meta_of(&transcript), ("subagent".to_string(), String::new()));
        std::fs::write(dir.join("agent-x.meta.json"), r#"{"agentType":"worker","description":"d"}"#).unwrap();
        assert_eq!(meta_of(&transcript), ("worker".to_string(), "d".to_string()));
        std::fs::write(dir.join("agent-x.meta.json"), "not json").unwrap();
        assert_eq!(meta_of(&transcript).0, "subagent");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalise_masks_digits_hashes_and_temporary_paths() {
        assert_eq!(normalise("sleep 30"), "sleep #");
        assert_eq!(normalise("git show abc1234def"), "git show #");
        assert_eq!(normalise("cat /tmp/x1/y.log"), "cat /tmp/*");
        assert_eq!(normalise("echo \"/tmp/a b\""), "echo /tmp/* b\"");
        assert_eq!(normalise("  a   b  "), "a b");
        assert_eq!(normalise(""), "");
    }

    #[test]
    fn a_word_of_letters_only_is_never_hexish() {
        assert_eq!(normalise("deadbeefcafe"), "deadbeefcafe");
        assert_eq!(normalise("v12.3.45"), "v#.#.#");
    }

    #[test]
    fn wait_commands_start_with_a_waiting_word_or_chain_a_sleep() {
        for yes in ["sleep 5", "  until x; do :; done", "timeout 9 x", "while true; do :; done", "wait $!", "make; sleep 2", "make && sleep 2", "gh run watch 1", "gh run view 1"] {
            assert!(is_wait_command(yes), "{yes}");
        }
        for no in ["ls", "echo sleeping", "cargo build"] {
            assert!(!is_wait_command(no), "{no}");
        }
    }

    #[test]
    fn install_commands_are_recognised_by_phrase() {
        for yes in ["ragon-admin codex build", "pip install x", "bash install.sh", "ragon update", "ln -sf a b"] {
            assert!(is_install_command(yes), "{yes}");
        }
        assert!(!is_install_command("cargo build"));
    }

    #[test]
    fn tools_become_calls_by_name() {
        let tool = |name: &str, command: Option<&str>, path: Option<&str>| ToolUse {
            name: name.to_string(),
            command: command.map(String::from),
            file_path: path.map(String::from),
            ..bash("x")
        };
        for edit in ["Edit", "Write", "MultiEdit", "NotebookEdit"] {
            assert!(matches!(call_of(&tool(edit, None, None)), Call::Edit), "{edit}");
        }
        assert!(matches!(call_of(&tool("Grep", None, None)), Call::Other));
        let a = call_of(&tool("Read", None, Some("/a")));
        let b = call_of(&tool("Read", None, Some("/a")));
        let c = call_of(&tool("Read", None, Some("/b")));
        assert!(matches!((&a, &b), (Call::Read { hash: x }, Call::Read { hash: y }) if x == y));
        assert!(matches!((&a, &c), (Call::Read { hash: x }, Call::Read { hash: y }) if x != y));
        assert!(matches!(call_of(&tool("Bash", Some("sleep 3"), None)), Call::Command { wait: true, .. }));
        assert!(matches!(call_of(&tool("Bash", Some("ls"), None)), Call::Command { wait: false, .. }));
    }

    #[test]
    fn repeated_commands_that_differ_only_in_numbers_hash_alike() {
        let h = |c: &str| match call_of(&ToolUse { command: Some(c.to_string()), ..bash(c) }) {
            Call::Command { hash, .. } => hash,
            _ => unreachable!(),
        };
        assert_eq!(h("tail -n 40 /tmp/a1.log"), h("tail -n 50 /tmp/b2.log"));
        assert_ne!(h("tail x"), h("head x"));
    }

    #[test]
    fn tokens_since_sums_only_hours_from_the_one_containing_since() {
        let mut agent = Agent::new(&source(), 0);
        for (hour, n) in [(0, 1u64), (3600, 2), (7200, 4)] {
            let t = agent.hour_mut(hour);
            t.usage.output = n;
            t.responses = n;
        }
        assert_eq!(agent.tokens_since(0).responses, 7);
        assert_eq!(agent.tokens_since(3600 + 10).responses, 6, "the hour containing `since` counts");
        assert_eq!(agent.tokens_since(7201).usage.output, 4);
        assert_eq!(agent.tokens_since(10_000_000).responses, 0);
    }

    #[test]
    fn read_complete_lines_stops_at_the_last_newline() {
        let dir = scratch("lines");
        let file = dir.join("t.jsonl");
        std::fs::write(&file, "one\ntwo\npart").unwrap();
        let mut file = File::open(file).unwrap();
        let len = file.metadata().unwrap().len();
        let (text, used) = read_complete_lines(&mut file, 0, len).unwrap();
        assert_eq!((text.as_str(), used), ("one\ntwo\n", 8));
        let (text, used) = read_complete_lines(&mut file, 4, len).unwrap();
        assert_eq!((text.as_str(), used), ("two\n", 4));
        drop(file);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_main_agent_is_the_coordinator_and_a_subagent_reads_its_meta() {
        let main = Agent::new(&source(), 77);
        assert_eq!((main.agent_type.as_str(), main.first_ts, main.last_ts), ("coordinator", 77, 77));
        assert!(!main.subagent);
    }
}
