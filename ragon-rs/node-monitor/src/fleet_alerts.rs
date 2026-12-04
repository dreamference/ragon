//! Episode rules of the fleet monitor (specs/DREAMFERENCE_FLEET_MONITORING.md, row FM-02a, §8.2,
//! §8.3, §8.7): the message at once after hysteresis, the morning message with day counts, the one
//! green line, quiet hours, and acknowledge/silence state.
//!
//! This module emits typed [`Event`]s, never text. One renderer maps a [`Kind`] to the message key
//! `fleet.<kind>` ([`Kind::key`]); the table behind the keys is `messages/en.json` (row FM-01).
//! The clock is injected ([`Clock`]); nothing here reads the system clock. The state
//! ([`AlertState`]) is a plain struct so row FM-02b can persist it. Hysteresis (MONITORING §4.2)
//! happens before this module: an [`Obs`] is already a confirmed red or green.
//!
//! Not here (FM-02b): restart carry-over, per-admin "after 24 h", grouping, rate caps and the
//! dependency rule. The 4-hour reminder for `down` items is not a FM-02a kind either.

use std::collections::BTreeMap;

/// The injected clock: seconds since the epoch and the primary's offset from UTC.
pub trait Clock {
    fn now(&self) -> u64;
    fn utc_offset_secs(&self) -> i64;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Red,
    StillRed,
    MorningFirst,
    Green,
    /// A silence listed at the foot of the morning message (§8.7); `reason` is the silence's.
    Silenced,
    /// Reserved for FM-11.
    FirstContact,
    /// Reserved for FM-11.
    PhonePath,
}

impl Kind {
    /// The message-table key, `fleet.<kind>`.
    pub fn key(self) -> &'static str {
        match self {
            Kind::Red => "fleet.red",
            Kind::StillRed => "fleet.still_red",
            Kind::MorningFirst => "fleet.morning_first",
            Kind::Green => "fleet.green",
            Kind::Silenced => "fleet.still_red.silenced",
            Kind::FirstContact => "fleet.first_contact",
            Kind::PhonePath => "fleet.phone_path",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    Critical,
    Notice,
}

/// One typed message event.
///
/// `MorningFirst` names the worst red; with nothing red its `node` and `component` are empty and
/// `day` is 0 (the renderer says "all green"). `more` counts the other reds, `ring` is false for a
/// morning message whose reds are all acknowledged, silenced or notices. `Green` lines are quiet
/// (`ring` false, §8.6). `Green` carries the whole days it
/// was red in `day` and the seconds in `red_secs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: Kind,
    pub node: String,
    pub component: String,
    pub day: u32,
    pub reason: String,
    pub more: u32,
    pub ring: bool,
    /// The component is acknowledged: the morning line says so (§8.7).
    pub acked: bool,
    /// `MorningFirst` only: the worst red was not sent before, so the line says "red", not
    /// "still red" (§8.3).
    pub fresh: bool,
    pub red_secs: u64,
}

impl Event {
    fn new(kind: Kind, k: &Key, day: u32, reason: &str) -> Event {
        Event {
            kind,
            node: k.0.clone(),
            component: k.1.clone(),
            day,
            reason: reason.to_string(),
            more: 0,
            ring: true,
            acked: false,
            fresh: false,
            red_secs: 0,
        }
    }
}

/// A confirmed state of one component, after hysteresis. A component absent from a tick keeps its
/// state (unknown never changes a colour, §8.1).
#[derive(Clone, Debug)]
pub struct Obs {
    pub node: String,
    pub component: String,
    pub red: bool,
    pub class: Class,
    /// MONITORING's urgent items (node down, memory down, disk down) break through quiet hours.
    pub urgent: bool,
    pub reason: String,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// `[monitor.fleet] enabled`; default off.
    pub enabled: bool,
    /// Minute of the local day, default 23:00 to 07:00.
    pub quiet_start_min: u32,
    pub quiet_end_min: u32,
    /// The daily hour as a minute of the local day, default 08:00.
    pub daily_min: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config { enabled: false, quiet_start_min: 23 * 60, quiet_end_min: 7 * 60, daily_min: 8 * 60 }
    }
}

/// Reads `[monitor.fleet] enabled` from config text; stands in for FM-09's switch until it lands.
pub fn fleet_enabled(config_toml: &str) -> bool {
    let mut in_section = false;
    for line in config_toml.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            in_section = line == "[monitor.fleet]";
        } else if in_section {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == "enabled" {
                    return v.trim() == "true";
                }
            }
        }
    }
    false
}

pub type Key = (String, String);

#[derive(Clone, Debug)]
pub struct Episode {
    pub red_since: u64,
    pub class: Class,
    pub urgent: bool,
    pub reason: String,
    /// A red message (at once, or as the morning message's first) was sent.
    pub sent: bool,
    pub acked: bool,
    pub silenced_until: Option<u64>,
    pub silence_reason: String,
}

/// Everything the rules remember; plain data for FM-02b to persist.
#[derive(Clone, Debug, Default)]
pub struct AlertState {
    pub episodes: BTreeMap<Key, Episode>,
    /// Local calendar day number of the last morning message.
    pub last_morning_day: Option<i64>,
}

pub struct Alerts {
    pub cfg: Config,
    pub state: AlertState,
}

fn local_day(clock: &dyn Clock, t: u64) -> i64 {
    (t as i64 + clock.utc_offset_secs()).div_euclid(86_400)
}

impl Alerts {
    pub fn new(cfg: Config) -> Alerts {
        Alerts { cfg, state: AlertState::default() }
    }

    fn quiet(&self, min: u32) -> bool {
        let (s, e) = (self.cfg.quiet_start_min, self.cfg.quiet_end_min);
        if s > e { min >= s || min < e } else { min >= s && min < e }
    }

    fn silenced(ep: &Episode, now: u64) -> bool {
        ep.silenced_until.is_some_and(|u| now < u)
    }

    /// `ack`: holds the reminder, keeps the component in the morning message without ringing.
    pub fn ack(&mut self, node: &str, component: &str) -> bool {
        match self.state.episodes.get_mut(&(node.into(), component.into())) {
            Some(ep) => {
                ep.acked = true;
                true
            }
            None => false,
        }
    }

    /// Silence for a component until `until`; a reason is required (§8.7). The caller bounds the
    /// duration (24 h per component).
    pub fn silence(&mut self, node: &str, component: &str, until: u64, reason: &str) -> bool {
        if reason.trim().is_empty() {
            return false;
        }
        match self.state.episodes.get_mut(&(node.into(), component.into())) {
            Some(ep) => {
                ep.silenced_until = Some(until);
                ep.silence_reason = reason.to_string();
                true
            }
            None => false,
        }
    }

    /// Active silences as (node, component, reason), for the morning message's tail.
    pub fn silences(&self, now: u64) -> Vec<(String, String, String)> {
        self.state
            .episodes
            .iter()
            .filter(|(_, ep)| Self::silenced(ep, now))
            .map(|(k, ep)| (k.0.clone(), k.1.clone(), ep.silence_reason.clone()))
            .collect()
    }

    /// One pass: apply the confirmed states, then the morning message, then release held reds.
    pub fn tick(&mut self, clock: &dyn Clock, obs: &[Obs]) -> Vec<Event> {
        if !self.cfg.enabled {
            return Vec::new();
        }
        let now = clock.now();
        let today = local_day(clock, now);
        let min = ((now as i64 + clock.utc_offset_secs()).rem_euclid(86_400) / 60) as u32;
        let quiet = self.quiet(min);
        let mut out = Vec::new();
        // The first pass ever, past the daily hour, does not send that day's morning message.
        if self.state.last_morning_day.is_none() {
            let past = min >= self.cfg.daily_min;
            self.state.last_morning_day = Some(if past { today } else { today - 1 });
        }

        for o in obs {
            let key: Key = (o.node.clone(), o.component.clone());
            if o.red {
                let new = !self.state.episodes.contains_key(&key);
                let ep = self.state.episodes.entry(key.clone()).or_insert_with(|| Episode {
                    red_since: now,
                    class: o.class,
                    urgent: o.urgent,
                    reason: o.reason.clone(),
                    sent: false,
                    acked: false,
                    silenced_until: None,
                    silence_reason: String::new(),
                });
                ep.class = o.class;
                ep.urgent = o.urgent;
                ep.reason = o.reason.clone();
                let silenced = Self::silenced(ep, now);
                let go = (new && !quiet) || ep.urgent;
                if !ep.sent && ep.class == Class::Critical && !silenced && go {
                    ep.sent = true;
                    let d = (today - local_day(clock, ep.red_since)) as u32 + 1;
                    out.push(Event::new(Kind::Red, &key, d, &ep.reason));
                } else if new && silenced {
                    // Told by its silence; it lists as "still red" and gets a green line later.
                    ep.sent = true;
                }
            } else if let Some(ep) = self.state.episodes.remove(&key) {
                if ep.sent && !Self::silenced(&ep, now) {
                    let secs = now.saturating_sub(ep.red_since);
                    let days = (secs / 86_400) as u32;
                    let mut e = Event::new(Kind::Green, &key, days, &ep.reason);
                    e.red_secs = secs;
                    e.ring = false;
                    out.push(e);
                }
            }
        }

        // The morning message waits for the end of quiet hours, so it never sends a held red inside them.
        if min >= self.cfg.daily_min && !quiet && self.state.last_morning_day != Some(today) {
            self.state.last_morning_day = Some(today);
            out.extend(self.morning(clock, now, today));
        }

        // Quiet hours over: release held reds, unless the morning message is within the hour and
        // still due today, which then carries them as its first message (§8.3).
        let near = (self.cfg.daily_min as i64 - self.cfg.quiet_end_min as i64).abs() <= 60;
        let morning_due = self.state.last_morning_day != Some(today);
        if !quiet && !(near && morning_due) {
            for (key, ep) in self.state.episodes.iter_mut() {
                if ep.class == Class::Critical && !ep.sent && !Self::silenced(ep, now) {
                    ep.sent = true;
                    let d = (today - local_day(clock, ep.red_since)) as u32 + 1;
                    out.push(Event::new(Kind::Red, key, d, &ep.reason));
                }
            }
        }
        out
    }

    /// The morning message: the first event names the worst red; one line per red follows.
    fn morning(&mut self, clock: &dyn Clock, now: u64, today: i64) -> Vec<Event> {
        let mut reds: Vec<(Key, u32)> = Vec::new();
        for (k, ep) in &self.state.episodes {
            reds.push((k.clone(), (today - local_day(clock, ep.red_since)) as u32 + 1));
        }
        let eps = &self.state.episodes;
        // Worst first, silenced last: urgent, critical before notice, longest red, then by name.
        reds.sort_by(|a, b| {
            let (ea, eb) = (&eps[&a.0], &eps[&b.0]);
            let (sa, sb) = (Self::silenced(ea, now), Self::silenced(eb, now));
            (sa, !ea.urgent, ea.class, ea.red_since, &a.0)
                .cmp(&(sb, !eb.urgent, eb.class, eb.red_since, &b.0))
        });
        let mut out = Vec::new();
        let Some((wk, wd)) = reds.first().cloned() else {
            let mut e = Event::new(Kind::MorningFirst, &(String::new(), String::new()), 0, "");
            e.ring = false;
            return vec![e];
        };
        let ring = reds.iter().any(|(k, _)| {
            let ep = &eps[k];
            ep.class == Class::Critical && !ep.acked && !Self::silenced(ep, now)
        });
        let mut first = Event::new(Kind::MorningFirst, &wk, wd, &eps[&wk].reason);
        first.more = reds.len() as u32 - 1;
        first.fresh = eps[&wk].class == Class::Critical && !eps[&wk].sent && !Self::silenced(&eps[&wk], now);
        first.ring = ring;
        out.push(first);
        for (k, d) in &reds {
            let ep = self.state.episodes.get_mut(k).unwrap();
            if Self::silenced(ep, now) {
                continue;
            }
            let kind = if ep.class == Class::Critical && !ep.sent { Kind::Red } else { Kind::StillRed };
            if kind == Kind::Red {
                ep.sent = true;
            }
            let mut e = Event::new(kind, k, *d, &ep.reason);
            e.ring = ep.class == Class::Critical && !ep.acked;
            e.acked = ep.acked;
            out.push(e);
        }
        // Every silence, with its reason, so a silence is never invisible (§8.7).
        for (k, d) in &reds {
            let ep = &self.state.episodes[k];
            if Self::silenced(ep, now) {
                let mut e = Event::new(Kind::Silenced, k, *d, &ep.silence_reason);
                e.ring = false;
                out.push(e);
            }
        }
        out
    }
}

/// The English message table (row FM-01).
pub const EN_TABLE: &str = include_str!("../messages/en.json");

fn fill(tpl: &str, e: &Event) -> String {
    tpl.replace("{node}", &e.node)
        .replace("{component}", &e.component)
        .replace("{day}", &e.day.to_string())
        .replace("{count}", &e.more.to_string())
        .replace("{reason}", &e.reason)
}

/// The one renderer: an event to its lines (the first line is the only one a lock screen shows),
/// by the keys of `table` (a JSON object, `EN_TABLE` for English). A missing key renders as the
/// key itself, so a gap shows in the message and in the key-coverage test.
pub fn render(e: &Event, table: &serde_json::Value) -> Vec<String> {
    let get = |k: &str| -> String {
        table.get(k).and_then(|v| v.as_str()).unwrap_or(k).to_string()
    };
    let line = |k: &str| fill(&get(k), e);
    match e.kind {
        Kind::Red => vec![line("fleet.red"), line("fleet.red.reason"), line("fleet.red.hint")],
        Kind::StillRed => {
            let first = if e.acked { "fleet.still_red.acked" } else { "fleet.still_red" };
            vec![line(first), line("fleet.still_red.reason")]
        }
        Kind::MorningFirst => {
            let mut v = Vec::new();
            if e.node.is_empty() {
                v.push(line("fleet.morning_first.green"));
            } else if e.fresh {
                v.push(line("fleet.red"));
            } else {
                v.push(line("fleet.morning_first"));
            }
            if e.more > 0 {
                v.push(line("fleet.morning_first.more"));
            }
            v
        }
        Kind::Green => {
            vec![line(if e.day == 1 { "fleet.green.one" } else { "fleet.green" })]
        }
        Kind::Silenced => vec![line("fleet.still_red.silenced")],
        Kind::FirstContact => vec![line("fleet.first_contact")],
        Kind::PhonePath => vec![line("fleet.phone_path")],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Fake(Cell<u64>);
    impl Clock for Fake {
        fn now(&self) -> u64 {
            self.0.get()
        }
        fn utc_offset_secs(&self) -> i64 {
            0
        }
    }
    const H: u64 = 3600;
    const D: u64 = 86_400;
    // Day 0 starts at 0; times are day*D + hour*H.
    fn at(c: &Fake, day: u64, h: u64, m: u64) {
        c.0.set(day * D + h * H + m * 60);
    }
    fn alerts() -> Alerts {
        Alerts::new(Config { enabled: true, ..Config::default() })
    }
    fn red(node: &str, comp: &str, class: Class, urgent: bool) -> Obs {
        Obs { node: node.into(), component: comp.into(), red: true, class, urgent, reason: "r".into() }
    }
    fn green(node: &str, comp: &str) -> Obs {
        Obs { red: false, ..red(node, comp, Class::Critical, false) }
    }
    /// The stub renderer: a kind's key plus its fields.
    fn render(e: &Event) -> String {
        let t: serde_json::Value = serde_json::from_str(EN_TABLE).unwrap();
        super::render(e, &t)[0].clone()
    }
    impl Event {
        fn class_is_acked(&self) -> bool {
            self.acked
        }
    }
    fn kinds(v: &[Event]) -> Vec<Kind> {
        v.iter().map(|e| e.kind).collect()
    }

    #[test]
    fn rendering_uses_only_keys_of_the_table_and_first_lines_fit() {
        let t: serde_json::Value = serde_json::from_str(EN_TABLE).unwrap();
        for k in [Kind::Red, Kind::StillRed, Kind::MorningFirst, Kind::Green, Kind::Silenced,
                  Kind::FirstContact, Kind::PhonePath] {
            assert!(t.get(k.key()).is_some(), "{}", k.key());
        }
        let mut e = Event::new(Kind::Red, &("node-b".into(), "backup".into()), 1, "the folder is empty");
        e.more = 2;
        for kind in [Kind::Red, Kind::StillRed, Kind::MorningFirst, Kind::Green, Kind::Silenced] {
            e.kind = kind;
            for l in super::render(&e, &t) {
                assert!(!l.contains("fleet.") && !l.contains('{'), "{l}");
            }
        }
        e.kind = Kind::MorningFirst;
        assert_eq!(super::render(&e, &t)[1], "+2 more");
        e.acked = true;
        e.kind = Kind::StillRed;
        assert!(super::render(&e, &t)[0].ends_with("acknowledged"));
    }

    #[test]
    fn disabled_is_silent() {
        let c = Fake(Cell::new(12 * H));
        let mut a = Alerts::new(Config::default());
        assert!(a.tick(&c, &[red("n", "backup", Class::Critical, false)]).is_empty());
        assert!(fleet_enabled("[monitor.fleet]\nenabled = true # on\n"));
        assert!(!fleet_enabled("[monitor]\nenabled = true\n"));
        assert!(!fleet_enabled(""));
    }

    #[test]
    fn at_once_then_daily_then_one_green_line() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        let r = [red("node-b", "backup", Class::Critical, false)];
        at(&c, 0, 12, 0);
        let v = a.tick(&c, &r);
        assert_eq!(kinds(&v), [Kind::Red]);
        assert_eq!(render(&v[0]), "node-b: red, backup");
        // Hourly rounds to the evening: nothing.
        for h in 13..23 {
            at(&c, 0, h, 0);
            assert!(a.tick(&c, &r).is_empty(), "hour {h}");
        }
        // Day 1 (second day), 08:00: morning message, day 2.
        at(&c, 1, 7, 59);
        assert!(a.tick(&c, &r).is_empty());
        at(&c, 1, 8, 0);
        let v = a.tick(&c, &r);
        assert_eq!(kinds(&v), [Kind::MorningFirst, Kind::StillRed]);
        assert_eq!(render(&v[0]), "Ragon fleet: still red, backup on node-b, day 2");
        assert!(v[0].ring);
        // The next 23 hours: nothing.
        for h in 1..24 {
            c.0.set(D + 8 * H + h * H);
            assert!(a.tick(&c, &r).is_empty(), "+{h}h");
        }
        at(&c, 2, 8, 0);
        let v = a.tick(&c, &r);
        assert_eq!(v[0].day, 3);
        assert_eq!(v[1].kind, Kind::StillRed);
        // Green: one line naming how long it was red; the next morning says all green.
        at(&c, 2, 14, 0);
        let v = a.tick(&c, &[green("node-b", "backup")]);
        assert_eq!(kinds(&v), [Kind::Green]);
        assert_eq!(v[0].day, 2, "whole days red");
        assert_eq!(v[0].red_secs, 2 * D + 2 * H);
        at(&c, 3, 8, 0);
        let v = a.tick(&c, &[]);
        assert_eq!(render(&v[0]), "Ragon fleet: all green");
        assert!(!v[0].ring && v.len() == 1);
    }

    #[test]
    fn first_line_names_worst_red_and_ring_needs_unacked_critical() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        at(&c, 0, 12, 0);
        let obs = [
            red("a", "cert", Class::Notice, false),
            red("b", "backup", Class::Critical, false),
            red("c", "disk /", Class::Critical, true),
        ];
        a.tick(&c, &obs);
        at(&c, 1, 8, 0);
        let v = a.tick(&c, &obs);
        assert_eq!(v[0].kind, Kind::MorningFirst);
        assert_eq!((v[0].node.as_str(), v[0].more), ("c", 2));
        assert!(v[0].ring);
        assert_eq!(v.len(), 4);
        // Ack the critical ones: the notice never rings, acked reds stay listed.
        a.ack("b", "backup");
        a.ack("c", "disk /");
        at(&c, 2, 8, 0);
        let v = a.tick(&c, &obs);
        assert!(!v[0].ring);
        assert_eq!(v.len(), 4);
        assert!(v.iter().filter(|e| e.kind == Kind::StillRed && e.class_is_acked()).count() == 2);
    }

    #[test]
    fn silenced_red_is_listed_with_its_reason_never_as_all_green() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        let r = [red("n", "backup", Class::Critical, false)];
        at(&c, 0, 12, 0);
        a.tick(&c, &r);
        assert!(a.silence("n", "backup", 3 * D, "planned move"));
        at(&c, 1, 8, 0);
        let v = a.tick(&c, &r);
        assert_eq!(kinds(&v), [Kind::MorningFirst, Kind::Silenced]);
        assert!(!v[0].ring && v[0].component == "backup");
        assert_eq!(v[1].reason, "planned move");
    }

    #[test]
    fn green_in_quiet_hours_is_quiet_and_urgent_while_held_goes_at_once() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        at(&c, 0, 12, 0);
        a.tick(&c, &[red("n", "backup", Class::Critical, false)]);
        at(&c, 0, 23, 30);
        a.tick(&c, &[red("n", "disk /", Class::Critical, false)]);
        at(&c, 0, 23, 40);
        let v = a.tick(&c, &[red("n", "disk /", Class::Critical, true), green("n", "backup")]);
        assert_eq!(kinds(&v), [Kind::Red, Kind::Green]);
        assert!(!v[1].ring && v[0].component == "disk /");
    }

    #[test]
    fn red_in_quiet_hours_opens_the_next_morning_message() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        let r = [red("node-b", "backup", Class::Critical, false)];
        at(&c, 0, 3, 10);
        assert!(a.tick(&c, &r).is_empty());
        at(&c, 0, 7, 0); // quiet ends within an hour of 08:00: held for the morning
        assert!(a.tick(&c, &r).is_empty());
        at(&c, 0, 8, 0);
        let v = a.tick(&c, &r);
        assert_eq!(kinds(&v), [Kind::MorningFirst, Kind::Red]);
        assert_eq!((v[1].day, v[0].day), (1, 1));
        assert!(v[0].fresh);
        // It is sent now: the next morning is "still red, day 2".
        at(&c, 1, 8, 0);
        let v = a.tick(&c, &r);
        assert_eq!(kinds(&v), [Kind::MorningFirst, Kind::StillRed]);
        assert!(!v[0].fresh);
    }

    #[test]
    fn quiet_hours_hold_backup_but_not_node_down() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        at(&c, 0, 23, 30);
        let v = a.tick(
            &c,
            &[red("n", "backup", Class::Critical, false), red("n", "reach", Class::Critical, true)],
        );
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].component, "reach");
    }

    #[test]
    fn held_red_is_released_when_quiet_ends_far_from_the_daily_hour() {
        let c = Fake(Cell::new(0));
        let mut a = Alerts::new(Config { enabled: true, daily_min: 12 * 60, ..Config::default() });
        let r = [red("n", "backup", Class::Critical, false)];
        at(&c, 0, 23, 30);
        assert!(a.tick(&c, &r).is_empty());
        at(&c, 1, 7, 0);
        let v = a.tick(&c, &r);
        assert_eq!(kinds(&v), [Kind::Red]);
        assert_eq!(v[0].day, 2);
    }

    #[test]
    fn notice_never_sends_alone_and_silence_removes_it() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        at(&c, 0, 12, 0);
        let n = [red("n", "cert", Class::Notice, false), red("n", "backup", Class::Critical, false)];
        assert_eq!(kinds(&a.tick(&c, &n)), [Kind::Red]);
        assert!(!a.silence("n", "backup", 2 * D, " "), "a reason is required");
        assert!(a.silence("n", "backup", 2 * D, "planned move"));
        assert_eq!(a.silences(c.now()).len(), 1);
        at(&c, 1, 8, 0);
        let v = a.tick(&c, &n);
        assert_eq!(v[0].component, "cert");
        assert!(!v[0].ring);
        assert_eq!(kinds(&v), [Kind::MorningFirst, Kind::StillRed, Kind::Silenced]);
        assert_eq!(v[2].reason, "planned move");
        // A notice going green sends nothing.
        at(&c, 1, 9, 0);
        assert!(a.tick(&c, &[green("n", "cert")]).is_empty());
    }
}
