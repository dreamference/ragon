//! Per-user limits of the web crate (specs/DREAMFERENCE_RAGON_ADMIN_UI.md §12.4, RQ-29.1, RQ-29.2,
//! RQ-60.1): sessions at once and tokens per UTC day, from the user, their group or the fleet
//! default, in that order. The table is the file `dreamference/accounts/groups.py` writes.
//!
//! Every limit fails closed: a table that cannot be read, a name that breaks the account name
//! rule and a field that is out of range all refuse the session, never allow it. A limit of 0
//! allows nothing; "no limit" is only a limit that is absent at every level. A user in two
//! groups gets the stricter of them. The refusal is a plain message that names the limit and
//! when it resets. The module has no clock of its own: the caller passes the time.

use serde::Deserialize;
use std::collections::BTreeMap;

use crate::usage::utc_day;
use crate::usage::valid_user;

/// Highest sessions limit the table may hold.
pub const MAX_SESSIONS: u64 = 64;
/// Highest tokens-per-day limit the table may hold.
pub const MAX_TOKENS_PER_DAY: u64 = 100_000_000;
/// The version of the table's shape.
pub const VERSION: u64 = 1;

/// The words of every refusal, in one place so a translation table can take them in one step.
pub mod text {
    pub const SESSIONS: &str = "You have reached your limit of {limit} sessions at once. Close a session to start another; the limit is checked again as soon as one ends.";
    pub const TOKENS: &str = "You have used your {limit} tokens for today. The count restarts at {reset} UTC.";
    pub const CLOSED: &str = "Limits cannot be checked right now, so no new session can start. Ask an administrator.";
    pub const UNKNOWN_USER: &str = "This account name cannot be checked against the limits, so no new session can start. Ask an administrator.";
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Pair {
    pub sessions: Option<u64>,
    #[serde(rename = "tokensPerDay")]
    pub tokens_per_day: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupRow {
    members: Vec<String>,
    sessions: Option<u64>,
    #[serde(rename = "tokensPerDay")]
    tokens_per_day: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    version: u64,
    fleet: Pair,
    groups: BTreeMap<String, GroupRow>,
    users: BTreeMap<String, Pair>,
}

/// The limits that count for one user; `None` is no limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Effective {
    pub sessions: Option<u32>,
    pub tokens_per_day: Option<u64>,
}

/// The answer to "may this user start a session now".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Refused, with the message the user reads.
    Refuse(String),
}

/// The table, or the closed state when it could not be read.
#[derive(Clone, Debug)]
pub enum Limits {
    Open {
        fleet: Pair,
        groups: Vec<(Pair, Vec<String>)>,
        users: BTreeMap<String, Pair>,
    },
    /// The table was missing or malformed: every check refuses.
    Closed,
}

fn in_range(p: &Pair) -> bool {
    p.sessions.is_none_or(|n| n <= MAX_SESSIONS) && p.tokens_per_day.is_none_or(|n| n <= MAX_TOKENS_PER_DAY)
}

impl Limits {
    /// Parses the table; an error names nothing a person wrote.
    pub fn parse(json: &str) -> Result<Limits, &'static str> {
        let raw: Raw = serde_json::from_str(json).map_err(|_| "limits table is malformed")?;
        if raw.version != VERSION || !in_range(&raw.fleet) {
            return Err("limits table is malformed");
        }
        let mut groups = Vec::new();
        for (name, g) in &raw.groups {
            let pair = Pair { sessions: g.sessions, tokens_per_day: g.tokens_per_day };
            if !valid_user(name) || !in_range(&pair) || g.members.iter().any(|m| !valid_user(m)) {
                return Err("limits table is malformed");
            }
            groups.push((pair, g.members.clone()));
        }
        for (name, p) in &raw.users {
            if !valid_user(name) || !in_range(p) {
                return Err("limits table is malformed");
            }
        }
        Ok(Limits::Open { fleet: raw.fleet, groups, users: raw.users })
    }

    /// Parses the table, or is closed; the one door a caller should use.
    pub fn from_json_or_closed(json: Option<&str>) -> Limits {
        json.and_then(|j| Limits::parse(j).ok()).unwrap_or(Limits::Closed)
    }

    /// The limits for `user`: their own, else their group's (the stricter of two), else the fleet's.
    /// `None` when the table is closed or the name breaks the account name rule.
    pub fn effective(&self, user: &str) -> Option<Effective> {
        let Limits::Open { fleet, groups, users } = self else {
            return None;
        };
        if !valid_user(user) {
            return None;
        }
        let own = users.get(user).copied().unwrap_or_default();
        let mut group = Pair::default();
        for (pair, members) in groups {
            if members.iter().any(|m| m == user) {
                group.sessions = strictest(group.sessions, pair.sessions);
                group.tokens_per_day = strictest(group.tokens_per_day, pair.tokens_per_day);
            }
        }
        let sessions = own.sessions.or(group.sessions).or(fleet.sessions);
        let tokens = own.tokens_per_day.or(group.tokens_per_day).or(fleet.tokens_per_day);
        Some(Effective { sessions: sessions.map(|n| n as u32), tokens_per_day: tokens })
    }

    /// May `user` start a session now? `running` is the sessions they have, `tokens_today` the
    /// tokens they used on the UTC day of `now_secs`.
    pub fn check_start(&self, user: &str, running: u32, tokens_today: u64, now_secs: u64) -> Verdict {
        let Some(eff) = self.effective(user) else {
            let msg = if matches!(self, Limits::Closed) { text::CLOSED } else { text::UNKNOWN_USER };
            return Verdict::Refuse(msg.to_string());
        };
        if let Some(max) = eff.sessions {
            if running >= max {
                return Verdict::Refuse(text::SESSIONS.replace("{limit}", &max.to_string()));
            }
        }
        if let Some(max) = eff.tokens_per_day {
            if tokens_today >= max {
                let reset = utc_day((now_secs / 86_400 + 1) * 86_400);
                return Verdict::Refuse(
                    text::TOKENS.replace("{limit}", &max.to_string()).replace("{reset}", &format!("{reset} 00:00")),
                );
            }
        }
        Verdict::Allow
    }
}

fn strictest(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, None) => x,
        (None, y) => y,
    }
}
