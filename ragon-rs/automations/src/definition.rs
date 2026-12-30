//! Public Rust interface of `ragon-rs/automations` (`ragon-rs-automations@1`).
//!
//! Covers Phase 1 of `specs/DREAMFERENCE_RAGON_AUTOMATIONS.md`:
//! - Upstream `automation.toml` model with unknown keys kept and format-preserving edits (§1.2, §3.1)
//! - Heartbeat envelope, `automation_info`, and findings rules (§1.3, §4.4, §4.9)
//! - Ragon sidecar `ragon.toml`, `scheduler.json`, and `AutomationStore` (§3.2, §4.8)
//! - Run records `runs/<run_id>.json` (§3.2, §4.4, §4.5)
//! - RFC 5545 RRULE parsing and due-time calculation (§6.1)

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};

/// Reads the opt-in for same-machine chat heartbeat dispatch from the owner's config.
pub fn chat_heartbeats_enabled(codex_home: &Path) -> bool {
    std::fs::read_to_string(codex_home.join("config.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|config| {
            config
                .get("features")?
                .get("chat_heartbeats")?
                .as_bool()
        })
        .unwrap_or(false)
}

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_ID_LEN: usize = 128;
pub const HEARTBEAT_ENVELOPE_LIMIT: usize = 3_600;
pub const MAX_STANDALONE_PROMPT_CHARS: usize = 32_000;
pub const MAX_PROJECTS_PER_AUTOMATION: usize = 10;
pub const MEMORY_WARN_BYTES: u64 = 64 * 1024;
pub const DEFAULT_MAX_MINUTES: u32 = 30;
pub const MIN_MAX_MINUTES: u32 = 1;
pub const MAX_MAX_MINUTES: u32 = 90;
pub const DEFAULT_CATCH_UP_HOURS: u32 = 12;
pub const DEFAULT_HEARTBEAT_FLOOR_MINUTES: u32 = 5;
pub const DEFAULT_KEEP_WORKTREES: usize = 15;
/// AU-4: attempts of a run when the user sets none. The `night` kind keeps Night Shift's own
/// best-of-3 (`[night] best_of`); `best_of` in its sidecar is passed on when set.
pub const DEFAULT_ATTEMPTS: u32 = 1;
pub const MAX_STANDALONE_ATTEMPTS: u32 = 32;
/// AU-4: the automation Night Shift window's default end (`HH:MM`, the next morning).
pub const DEFAULT_NIGHT_WINDOW_END: &str = "08:00";
pub const RUN_RETENTION_DAYS: u32 = 90;
pub const TRASH_RETENTION_DAYS: u32 = 30;

pub const NO_FINDINGS_SENTINEL: &str = "NO_FINDINGS";
pub const THREAD_SOURCE_AUTOMATION: &str = "automation";
pub const TURN_TRIGGER_CRON: &str = "automation_cron_scheduled";
pub const TURN_TRIGGER_HEARTBEAT: &str = "automation_heartbeat_scheduled";
/// Reserved client message IDs distinguish scheduled input from arbitrary user text.
pub const HEARTBEAT_CLIENT_ID_PREFIX: &str = "ragon-heartbeat:";
pub const ADDITIONAL_CONTEXT_KEY: &str = "automation_info";

pub type Result<T> = std::result::Result<T, AutomationError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutomationError {
    InvalidId(String),
    TomlParse(String),
    Json(String),
    Validation(String),
    InvalidRrule(String),
    NotFound(String),
    Conflict(String),
    Io(String),
}

impl fmt::Display for AutomationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId(msg) => write!(f, "invalid automation id: {msg}"),
            Self::TomlParse(msg) => write!(f, "TOML parse error: {msg}"),
            Self::Json(msg) => write!(f, "JSON error: {msg}"),
            Self::Validation(msg) => write!(f, "validation error: {msg}"),
            Self::InvalidRrule(msg) => write!(f, "invalid RRULE: {msg}"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::Conflict(msg) => f.write_str(msg),
            Self::Io(msg) => write!(f, "I/O error: {msg}"),
        }
    }
}

impl std::error::Error for AutomationError {}

impl From<std::io::Error> for AutomationError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutomationKind {
    Cron,
    Heartbeat,
}

impl AutomationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cron => "cron",
            Self::Heartbeat => "heartbeat",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum AutomationStatus {
    Active,
    Paused,
}

impl AutomationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Paused => "PAUSED",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutomationCreate {
    pub id: Option<String>,
    pub kind: AutomationKind,
    pub name: String,
    pub prompt: String,
    pub status: AutomationStatus,
    pub rrule: String,
    pub cwds: Vec<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub target_thread_id: Option<String>,
    pub destination: Option<String>,
    #[serde(default)]
    pub extra: BTreeMap<String, toml::Value>,
}

/// A key that was sent, `null` included: `Some(None)` clears it, and only one that was not sent is `None`.
fn sent<'de, D: Deserializer<'de>>(value: D) -> std::result::Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(value).map(Some)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AutomationPatch {
    pub kind: Option<AutomationKind>,
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub status: Option<AutomationStatus>,
    pub rrule: Option<String>,
    pub cwds: Option<Vec<String>>,
    #[serde(default, deserialize_with = "sent", skip_serializing_if = "Option::is_none")]
    pub model: Option<Option<String>>,
    #[serde(default, deserialize_with = "sent", skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<Option<String>>,
    #[serde(default, deserialize_with = "sent", skip_serializing_if = "Option::is_none")]
    pub target_thread_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "sent", skip_serializing_if = "Option::is_none")]
    pub destination: Option<Option<String>>,
    #[serde(default)]
    pub extra: BTreeMap<String, toml::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AutomationFile {
    pub version: u32,
    pub id: String,
    pub kind: AutomationKind,
    pub name: String,
    pub prompt: String,
    pub status: AutomationStatus,
    pub rrule: String,
    pub cwds: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// The last transition from paused to active, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_at: Option<i64>,
    #[serde(default)]
    pub extra: BTreeMap<String, toml::Value>,
    #[serde(skip)]
    pub(crate) raw_toml: Option<String>,
}

impl PartialEq for AutomationFile {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version
            && self.id == other.id
            && self.kind == other.kind
            && self.name == other.name
            && self.prompt == other.prompt
            && self.status == other.status
            && self.rrule == other.rrule
            && self.cwds == other.cwds
            && self.model == other.model
            && self.reasoning_effort == other.reasoning_effort
            && self.target_thread_id == other.target_thread_id
            && self.destination == other.destination
            && self.created_at == other.created_at
            && self.updated_at == other.updated_at
            && self.resumed_at == other.resumed_at
            && self.extra == other.extra
    }
}

impl AutomationFile {
    pub fn new(input: AutomationCreate, now_ms: i64) -> Result<Self> {
        crate::engine::file_new(input, now_ms)
    }

    pub fn parse(raw: &str) -> Result<Self> {
        crate::engine::file_parse(raw, true)
    }

    pub fn parse_lenient(raw: &str) -> Result<Self> {
        crate::engine::file_parse(raw, false)
    }

    pub fn validate(&self) -> Result<()> {
        crate::engine::file_validate(self)
    }

    pub fn apply_patch(&mut self, patch: &AutomationPatch, now_ms: i64) -> Result<()> {
        crate::engine::file_apply_patch(self, patch, now_ms)
    }

    pub fn to_toml_string(&self) -> Result<String> {
        crate::engine::file_to_toml_string(self)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunMode {
    #[default]
    Worktree,
    Local,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CatchUpPolicy {
    #[default]
    Once,
    Skip,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyPolicy {
    #[default]
    Findings,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidecarKind {
    Night,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NightRole {
    Window,
    Template,
}

/// The owner that a machine without a node identity writes in the sidecar's `node`.
pub const NO_IDENTITY: &str = "local";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sidecar {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_in: Option<RunMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catch_up: Option<CatchUpPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catch_up_hours: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<NotifyPolicy>,
    /// Send one counts-and-title line per finished run to the paired phone bridges (AU-2).
    /// Off unless set to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_minutes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SidecarKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<NightRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_of: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_queued: Option<String>,
}

impl Sidecar {
    pub fn parse(raw: &str) -> Result<Self> {
        crate::engine::sidecar_parse(raw)
    }

    pub fn validate(&self) -> Result<()> {
        if !self.is_night() && self.best_of.is_some_and(|count| !(1..=MAX_STANDALONE_ATTEMPTS).contains(&count)) {
            return Err(AutomationError::Validation(format!("best_of must be in 1..={MAX_STANDALONE_ATTEMPTS}")));
        }
        crate::engine::sidecar_validate(self)
    }

    pub fn to_toml_string(&self) -> Result<String> {
        crate::engine::sidecar_to_toml_string(self)
    }

    pub fn effective_run_in(&self) -> RunMode {
        self.run_in.unwrap_or_default()
    }

    pub fn effective_catch_up(&self) -> CatchUpPolicy {
        self.catch_up.unwrap_or_default()
    }

    pub fn effective_catch_up_hours(&self) -> u32 {
        self.catch_up_hours.unwrap_or(DEFAULT_CATCH_UP_HOURS)
    }

    pub fn effective_notify(&self) -> NotifyPolicy {
        self.notify.unwrap_or_default()
    }

    pub fn effective_bridge(&self) -> bool {
        self.bridge.unwrap_or(false)
    }

    pub fn effective_max_minutes(&self) -> u32 {
        self.max_minutes.unwrap_or(DEFAULT_MAX_MINUTES)
    }

    /// AU-4: how many attempts the standalone runner makes: one unless `best_of` sets more. The
    /// `night` kind is not run by the runner; Night Shift's own best-of-3 applies to it.
    pub fn effective_attempts(&self) -> u32 {
        self.best_of.unwrap_or(DEFAULT_ATTEMPTS).max(1)
    }

    pub fn is_night(&self) -> bool {
        self.kind == Some(SidecarKind::Night)
    }

    /// AU-4: where the Night Shift window ends (`HH:MM`): the sidecar's own `window_end`, else the
    /// automation default of 08:00 (the window runs 20:00 to 08:00). `None` for anything but the
    /// window role. Night Shift's own 01:00-07:00 default does not apply to an automation.
    pub fn effective_window_end(&self) -> Option<&str> {
        if !self.is_night() || self.role != Some(NightRole::Window) {
            return None;
        }
        Some(
            self.window_end
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_NIGHT_WINDOW_END),
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulerState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tick_ms: Option<i64>,
    #[serde(default)]
    pub next_due_ms: BTreeMap<String, Option<i64>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoadedAutomation {
    pub id: String,
    pub file: Option<AutomationFile>,
    pub sidecar: Sidecar,
    pub validation_error: Option<String>,
}

impl LoadedAutomation {
    pub fn is_valid(&self) -> bool {
        self.file.is_some() && self.validation_error.is_none()
    }

    pub fn is_active(&self) -> bool {
        self.is_valid()
            && self
                .file
                .as_ref()
                .is_some_and(|f| f.status == AutomationStatus::Active)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Starting,
    Running,
    NeedsApproval,
    Done,
    Failed,
    TimedOut,
    Skipped,
    Missed,
}

/// A run record file that is there and could not be read or decoded.
#[derive(Debug)]
pub struct UnreadRun {
    pub automation_id: String,
    pub run_id: String,
    pub error: AutomationError,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    pub run_id: String,
    pub automation_id: String,
    pub scheduled_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<i64>,
    pub state: RunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    /// The app-server turn owned by this heartbeat, for clients that join mid-turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// Turns of the chat that a person's client answers, claimed while this heartbeat had not said
    /// yet which turn is its own, each with the token of the claim. The run never answers in them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub person_turns: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_stat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_policy: Option<String>,
    #[serde(default)]
    pub findings: bool,
    /// The messenger bridges may have this result: `/airgapped` was off when it was saved. A record
    /// that does not say so, as every one from before 0.9.12, stays local.
    #[serde(default)]
    pub report_eligible: bool,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub night_task_id: Option<String>,
    /// AU-4: attempts the run made (0 when not recorded, as in older records).
    #[serde(default, skip_serializing_if = "attempts_unset")]
    pub attempts: u32,
    /// AU-4: the failed attempts before the last one, each with its own checkout (evidence kept).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier_attempts: Vec<EarlierAttempt>,
}

/// One failed attempt of a run that was tried again: its own checkout and why it failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlierAttempt {
    pub attempt: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn attempts_unset(n: &u32) -> bool {
    *n == 0
}

impl RunRecord {
    /// Identity of the checkout for the current attempt, including records saved before
    /// the final attempt count was written.
    pub fn checkout_id(&self) -> String {
        let attempt = if self.attempts == 0 {
            self.earlier_attempts.last().map_or(1, |earlier| earlier.attempt.saturating_add(1))
        } else {
            self.attempts
        };
        if attempt <= 1 {
            self.run_id.clone()
        } else {
            format!("{}-a{attempt}", self.run_id)
        }
    }

    pub fn starting(
        run_id: impl Into<String>,
        automation_id: impl Into<String>,
        scheduled_at_ms: i64,
        started_at_ms: i64,
        machine: Option<String>,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            automation_id: automation_id.into(),
            scheduled_at_ms,
            started_at_ms: Some(started_at_ms),
            ended_at_ms: None,
            state: RunState::Starting,
            machine,
            thread_id: None,
            turn_id: None,
            person_turns: BTreeMap::new(),
            worktree: None,
            branch: None,
            diff_stat: None,
            final_message: None,
            error: None,
            sandbox: None,
            approval_policy: None,
            findings: false,
            report_eligible: false,
            read: false,
            archived: false,
            pinned: false,
            skip_reason: None,
            night_task_id: None,
            attempts: 0,
            earlier_attempts: Vec::new(),
        }
    }

    pub fn skipped(
        run_id: impl Into<String>,
        automation_id: impl Into<String>,
        scheduled_at_ms: i64,
        now_ms: i64,
        machine: Option<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            automation_id: automation_id.into(),
            scheduled_at_ms,
            started_at_ms: None,
            ended_at_ms: Some(now_ms),
            state: RunState::Skipped,
            machine,
            thread_id: None,
            turn_id: None,
            person_turns: BTreeMap::new(),
            worktree: None,
            branch: None,
            diff_stat: None,
            final_message: None,
            error: None,
            sandbox: None,
            approval_policy: None,
            findings: false,
            report_eligible: false,
            read: false,
            archived: true,
            pinned: false,
            skip_reason: Some(reason.into()),
            night_task_id: None,
            attempts: 0,
            earlier_attempts: Vec::new(),
        }
    }

    pub fn missed(
        run_id: impl Into<String>,
        automation_id: impl Into<String>,
        scheduled_at_ms: i64,
        now_ms: i64,
        machine: Option<String>,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            automation_id: automation_id.into(),
            scheduled_at_ms,
            started_at_ms: None,
            ended_at_ms: Some(now_ms),
            state: RunState::Missed,
            machine,
            thread_id: None,
            turn_id: None,
            person_turns: BTreeMap::new(),
            worktree: None,
            branch: None,
            diff_stat: None,
            final_message: None,
            error: None,
            sandbox: None,
            approval_policy: None,
            findings: false,
            report_eligible: false,
            read: false,
            archived: true,
            pinned: false,
            skip_reason: None,
            night_task_id: None,
            attempts: 0,
            earlier_attempts: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RruleFreq {
    Minutely,
    Hourly,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RruleWeekday {
    Mo,
    Tu,
    We,
    Th,
    Fr,
    Sa,
    Su,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByDayRule {
    pub ordinal: Option<i8>,
    pub weekday: RruleWeekday,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedRrule {
    pub freq: RruleFreq,
    pub interval: u32,
    pub count: Option<u32>,
    pub until_ms: Option<i64>,
    pub wkst: RruleWeekday,
    pub by_second: Vec<u8>,
    pub by_minute: Vec<u8>,
    pub by_hour: Vec<u8>,
    pub by_day: Vec<ByDayRule>,
    pub by_month_day: Vec<i8>,
    pub by_month: Vec<u8>,
    pub by_set_pos: Vec<i16>,
    pub had_prefix: bool,
    pub rounded_bysecond: bool,
}

pub fn parse_rrule(rrule: &str) -> Result<ParsedRrule> {
    crate::engine::parse_rrule(rrule)
}

pub fn next_occurrences(
    rrule: &str,
    tz: &str,
    anchor_ms: i64,
    after_ms: i64,
    limit: usize,
    min_interval_minutes: Option<u32>,
) -> Result<Vec<i64>> {
    crate::engine::next_occurrences(rrule, tz, anchor_ms, after_ms, limit, min_interval_minutes)
}

pub fn next_due_time(
    rrule: &str,
    tz: &str,
    anchor_ms: i64,
    after_ms: i64,
    min_interval_minutes: Option<u32>,
) -> Result<Option<i64>> {
    Ok(
        next_occurrences(rrule, tz, anchor_ms, after_ms, 1, min_interval_minutes)?
            .into_iter()
            .next(),
    )
}

pub fn due_between(
    rrule: &str,
    tz: &str,
    anchor_ms: i64,
    after_ms: i64,
    up_to_ms: i64,
    min_interval_minutes: Option<u32>,
) -> Result<Vec<i64>> {
    crate::engine::due_between(
        rrule,
        tz,
        anchor_ms,
        after_ms,
        up_to_ms,
        min_interval_minutes,
    )
}

/// Resolves the RRULE anchor timestamp in epoch milliseconds (§4.8, §6.1).
///
/// Uses `sidecar.anchor` (`YYYY-MM-DD` in `tz` or RFC 3339) when present; truncates `night`-kind
/// anchors without an explicit `anchor` to the minute so `BYHOUR`/`BYMINUTE` fire at `:00`; and
/// preserves `created_at_ms` unchanged for ordinary automations.
pub fn resolve_anchor_ms(sidecar: &Sidecar, tz: &str, created_at_ms: i64) -> Result<i64> {
    crate::engine::resolve_anchor_ms(sidecar, tz, created_at_ms)
}

/// Formats `ts_ms` as the local calendar date `YYYY-MM-DD` in `tz` (§4.8 `last_queued`).
pub fn local_date_iso(ts_ms: i64, tz: &str) -> Result<String> {
    crate::engine::local_date_iso(ts_ms, tz)
}

pub fn validate_automation_id(id: &str) -> Result<()> {
    crate::engine::validate_automation_id(id)
}

pub fn make_automation_id(name: &str) -> String {
    crate::engine::make_automation_id(name)
}

pub fn make_run_id(now_ms: i64) -> String {
    crate::engine::make_run_id(now_ms)
}

pub fn format_heartbeat_envelope(
    automation_id: &str,
    current_time_iso: &str,
    instructions: &str,
) -> Result<String> {
    crate::engine::format_heartbeat_envelope(automation_id, current_time_iso, instructions)
}

/// Validates that `instructions` fits inside the 3,600-unit heartbeat envelope for any
/// RFC 3339 timestamp up to 35 characters (`YYYY-MM-DDTHH:MM:SS.999999999+00:00`).
pub fn validate_heartbeat_prompt(automation_id: &str, instructions: &str) -> Result<()> {
    crate::engine::validate_heartbeat_prompt(automation_id, instructions)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationInfo<'a> {
    pub automation_id: &'a str,
    pub name: &'a str,
    pub run_id: &'a str,
    pub scheduled_time_iso: &'a str,
    pub memory_path: &'a Path,
    pub memory_bytes: u64,
}

pub fn format_automation_info(info: &AutomationInfo<'_>) -> String {
    crate::engine::format_automation_info(info)
}

pub fn has_findings(worktree_changed: bool, final_message: &str) -> bool {
    crate::engine::has_findings(worktree_changed, final_message)
}

#[derive(Clone, Debug)]
pub struct AutomationStore {
    pub(crate) codex_home: PathBuf,
}

impl AutomationStore {
    pub fn new(codex_home: impl Into<PathBuf>) -> Self {
        crate::engine::store_new(codex_home.into())
    }

    pub fn codex_home(&self) -> &Path {
        &self.codex_home
    }

    pub fn automations_root(&self) -> PathBuf {
        self.codex_home.join("automations")
    }

    pub fn automation_dir(&self, id: &str) -> PathBuf {
        self.automations_root().join(id)
    }

    pub fn automation_toml_path(&self, id: &str) -> PathBuf {
        self.automation_dir(id).join("automation.toml")
    }

    pub fn memory_md_path(&self, id: &str) -> PathBuf {
        self.automation_dir(id).join("memory.md")
    }

    pub fn sidecars_root(&self) -> PathBuf {
        self.codex_home.join("ragon-automations")
    }

    pub fn sidecar_dir(&self, id: &str) -> PathBuf {
        self.sidecars_root().join(id)
    }

    pub fn sidecar_toml_path(&self, id: &str) -> PathBuf {
        self.sidecar_dir(id).join("ragon.toml")
    }

    pub fn runs_dir(&self, id: &str) -> PathBuf {
        self.sidecar_dir(id).join("runs")
    }

    pub fn run_record_path(&self, id: &str, run_id: &str) -> PathBuf {
        self.runs_dir(id).join(format!("{run_id}.json"))
    }

    pub fn scheduler_state_path(&self) -> PathBuf {
        self.sidecars_root().join("scheduler.json")
    }

    pub fn lock_path(&self) -> PathBuf {
        self.sidecars_root().join(".lock")
    }

    pub fn trash_dir(&self) -> PathBuf {
        self.codex_home.join("automations-trash")
    }

    pub fn list(&self) -> Result<Vec<LoadedAutomation>> {
        crate::engine::store_list(self)
    }

    pub fn load(&self, id: &str) -> Result<LoadedAutomation> {
        crate::engine::store_load(self, id)
    }

    pub fn create(
        &self,
        file: &AutomationFile,
        sidecar: Option<&Sidecar>,
    ) -> Result<LoadedAutomation> {
        crate::engine::store_create(self, file, sidecar)
    }

    pub fn save_file(&self, file: &AutomationFile) -> Result<()> {
        crate::engine::store_save_file(self, file)
    }

    pub fn update(
        &self,
        id: &str,
        patch: &AutomationPatch,
        sidecar: Option<&Sidecar>,
        now_ms: i64,
    ) -> Result<LoadedAutomation> {
        crate::engine::store_update(self, id, patch, sidecar, now_ms)
    }

    pub fn save_sidecar(&self, id: &str, sidecar: &Sidecar) -> Result<()> {
        crate::engine::store_save_sidecar(self, id, sidecar)
    }

    /// Names `to` as the owner of every automation that names `from` now, in one step under the
    /// store's lock; `only` limits it to these ids. Nothing else of an entry changes. Returns the ids
    /// whose sidecar could not be read, so that their owner is not known.
    pub fn replace_owner(&self, from: &str, to: &str, only: Option<&[String]>) -> Result<Vec<String>> {
        crate::engine::store_replace_owner(self, from, to, only)
    }

    pub fn ensure_memory_file(&self, id: &str) -> Result<PathBuf> {
        crate::engine::store_ensure_memory_file(self, id)
    }

    pub fn remove_to_trash(&self, id: &str, now_ms: i64) -> Result<PathBuf> {
        crate::engine::store_remove_to_trash(self, id, now_ms)
    }

    pub fn prune_trash(&self, now_ms: i64) -> Result<usize> {
        crate::engine::store_prune_trash(self, now_ms)
    }

    pub fn import_from_upstream(
        &self,
        upstream_codex_home: &Path,
        now_ms: i64,
    ) -> Result<Vec<String>> {
        crate::engine::store_import_from_upstream(self, upstream_codex_home, now_ms)
    }

    /// Saves run progress while keeping the user's pin from the current record.
    pub fn save_run(&self, record: &RunRecord) -> Result<()> {
        crate::engine::store_save_run(self, record)
    }

    /// Reads and edits a run under the store lock. The editor must not call a store writer.
    /// An editor error rejects the edit without writing.
    pub fn edit_run<E>(
        &self,
        edit: impl FnOnce() -> std::result::Result<RunRecord, E>,
    ) -> Result<std::result::Result<RunRecord, E>> {
        crate::engine::store_edit_run(self, edit)
    }

    /// Finish a quiet run. Cleanup and the final record are serialized with pinning.
    pub fn finish_quiet_run(&self, record: &mut RunRecord, cleanup: impl FnOnce(&mut RunRecord)) -> Result<()> {
        crate::engine::store_finish_quiet_run(self, record, cleanup)
    }

    /// Changes the record of a run that has ended and is not pinned, as it is on disk, under the
    /// store's lock. It is written back when `change` answers `true`.
    pub fn update_ended_run(&self, automation_id: &str, run_id: &str, change: impl FnOnce(&mut RunRecord) -> bool) -> Result<()> {
        crate::engine::store_update_ended_run(self, automation_id, run_id, change)
    }

    /// Claims `turn_id` for the run and saves the record; `false`, with nothing written, when a
    /// person's client has the turn. Exactly one of this and [`Self::claim_turn_for_person`] wins.
    pub fn claim_turn(&self, record: &mut RunRecord, turn_id: &str) -> Result<bool> {
        crate::engine::store_claim_turn(self, record, turn_id)
    }

    /// Claims `turn_id` for a person's client; `false`, with nothing written, when the run has it.
    pub fn claim_turn_for_person(
        &self,
        automation_id: &str,
        run_id: &str,
        turn_id: &str,
    ) -> Result<bool> {
        self.give_turn_to_person(&[(automation_id, run_id)], turn_id, "", || true)
    }

    /// Claims `turn_id` for a person's client in all these runs (automation id, run id), then hands
    /// it over with `deliver`. `false` when a run has the turn, or when `deliver` says nobody got it:
    /// the claims written here are then taken back, unless another client took them meanwhile. The
    /// store stays locked throughout, so no run sees a claim that is taken back; `deliver` must not
    /// write to the store. `token` is this claim's own.
    pub fn give_turn_to_person(
        &self,
        runs: &[(&str, &str)],
        turn_id: &str,
        token: &str,
        deliver: impl FnOnce() -> bool,
    ) -> Result<bool> {
        crate::engine::store_give_turn_to_person(self, runs, turn_id, token, deliver)
    }

    pub fn load_run(&self, automation_id: &str, run_id: &str) -> Result<RunRecord> {
        crate::engine::store_load_run(self, automation_id, run_id)
    }

    pub fn find_run(&self, run_id: &str) -> Result<RunRecord> {
        crate::engine::store_find_run(self, run_id)
    }

    pub fn list_runs(
        &self,
        automation_id: Option<&str>,
        after_ms: Option<i64>,
    ) -> Result<Vec<RunRecord>> {
        crate::engine::store_list_runs(self, automation_id, after_ms)
    }

    /// As [`Self::list_runs`], with the records that are there and could not be read or decoded.
    pub fn list_runs_and_unread(&self, automation_id: Option<&str>) -> Result<(Vec<RunRecord>, Vec<UnreadRun>)> {
        crate::engine::store_list_runs_and_unread(self, automation_id, None)
    }

    pub fn prune_runs(&self, now_ms: i64) -> Result<usize> {
        crate::engine::store_prune_runs(self, now_ms)
    }

    pub fn load_scheduler_state(&self) -> Result<SchedulerState> {
        crate::engine::store_load_scheduler_state(self)
    }

    pub fn save_scheduler_state(&self, state: &SchedulerState) -> Result<()> {
        crate::engine::store_save_scheduler_state(self, state)
    }
}
