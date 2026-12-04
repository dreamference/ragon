//! Fleet alert rules (FM-02a and FM-02b). The injected clock drives episodes and per-admin
//! delivery. Observations have already passed hysteresis. The store checkpoints this state;
//! the caller supplies the current bound admins and delivers the typed notices.

use std::collections::{BTreeMap, BTreeSet};

use ragon_monitor::alerts::{expire_sends, rate_limit};
use serde::{Deserialize, Serialize};

/// The injected clock: seconds since the epoch and the primary's offset from UTC.
pub trait Clock {
    fn now(&self) -> u64;
    fn utc_offset_secs(&self) -> i64;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub kind: Kind,
    pub node: String,
    pub component: String,
    pub day: u32,
    pub reason: String,
    pub more: u32,
    /// Red descendants covered by this page.
    pub children: u32,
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
            children: 0,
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
    /// Immediate dependency (for example the container runtime for a container).
    /// A red node reach check takes precedence over local dependencies.
    pub parent: Option<Key>,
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
        Config {
            enabled: false,
            quiet_start_min: 23 * 60,
            quiet_end_min: 7 * 60,
            daily_min: 8 * 60,
        }
    }
}

pub use crate::fleet_config::fleet_enabled;

pub type Key = (String, String);

/// Maximum time from the first eligible page to the message for its group.
pub const GROUP_SECS: u64 = 30;
const DAY_SECS: u64 = 86_400;
const MAX_MESSAGES_PER_HOUR: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Timing {
    #[default]
    AtOnce,
    After24Hours,
}

/// A bound admin supplied by the recipient lookup. The id is stable across monitor restarts.
pub struct Recipient<'a> {
    pub id: &'a str,
    pub timing: Timing,
}

/// One message for one recipient. The first event supplies the preview and ring flag.
#[derive(Debug)]
pub struct Notice<'a> {
    pub recipient: &'a str,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Episode {
    red_since: u64,
    class: Class,
    urgent: bool,
    reason: String,
    parent: Option<Key>,
    acked: bool,
    silenced_until: Option<u64>,
    silence_reason: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Delivery {
    /// Episodes visible to this admin, by first page or morning message.
    reported: BTreeSet<Key>,
    /// First notices that named the episode in its own right.
    paged: BTreeSet<Key>,
    last_morning_day: Option<i64>,
    /// First eligible time of each page waiting for its grouping window or a rate slot.
    pending: Vec<(u64, Key)>,
    recoveries: Vec<Event>,
    component_sends: Vec<(i64, Key)>,
    /// Physical messages, so a group consumes one slot regardless of its size.
    message_sends: Vec<(i64, ())>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct AlertState {
    #[serde(with = "episode_entries")]
    episodes: BTreeMap<Key, Episode>,
    deliveries: BTreeMap<String, Delivery>,
}

// JSON object keys are strings. Encode the tuple keys as entries without joining their parts.
mod episode_entries {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        state: &BTreeMap<Key, Episode>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.collect_seq(state)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<BTreeMap<Key, Episode>, D::Error> {
        Vec::<(Key, Episode)>::deserialize(d).map(|entries| entries.into_iter().collect())
    }
}

pub struct Alerts {
    pub cfg: Config,
    pub(crate) state: AlertState,
    restarted: bool,
}

fn local_day(clock: &dyn Clock, t: u64) -> i64 {
    (t as i64 + clock.utc_offset_secs()).div_euclid(DAY_SECS as i64)
}

fn day_number(clock: &dyn Clock, red_since: u64, today: i64) -> u32 {
    (today - local_day(clock, red_since)).max(0) as u32 + 1
}

impl Alerts {
    pub fn new(cfg: Config) -> Alerts {
        Alerts {
            cfg,
            state: AlertState::default(),
            restarted: false,
        }
    }

    pub(crate) fn restore(cfg: Config, state: AlertState) -> Alerts {
        Alerts {
            cfg,
            state,
            restarted: true,
        }
    }

    fn silenced(ep: &Episode, now: u64) -> bool {
        ep.silenced_until.is_some_and(|u| now < u)
    }

    /// `ack`: holds the reminder, keeps the component in the morning message without ringing.
    pub fn ack(&mut self, node: &str, component: &str) -> bool {
        match self
            .state
            .episodes
            .get_mut(&(node.into(), component.into()))
        {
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
        match self
            .state
            .episodes
            .get_mut(&(node.into(), component.into()))
        {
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

    /// Apply confirmed states and return one message per recipient and group.
    ///
    /// Call again with no observations at the grouping deadline to release a pending group
    /// between probe rounds. The daily morning message has its own schedule.
    pub fn tick<'a>(
        &mut self,
        clock: &dyn Clock,
        obs: &[Obs],
        recipients: &[Recipient<'a>],
    ) -> Vec<Notice<'a>> {
        if !self.cfg.enabled {
            return Vec::new();
        }
        let now = clock.now();
        let today = local_day(clock, now);
        let minute = minute_at(clock, now);
        let quiet = episode_in_quiet_hours(&self.cfg, minute);
        let carried: BTreeSet<Key> = if std::mem::take(&mut self.restarted) {
            self.state.episodes.keys().cloned().collect()
        } else {
            BTreeSet::new()
        };

        self.apply_observations(now, obs);
        let episodes = &self.state.episodes;
        let parents = covering_parents(episodes);
        let ids: BTreeSet<&str> = recipients.iter().map(|r| r.id).collect();
        self.state
            .deliveries
            .retain(|id, _| ids.contains(id.as_str()));
        let mut notices = Vec::new();

        for recipient in recipients {
            let red_age = match recipient.timing {
                Timing::AtOnce => 0,
                Timing::After24Hours => DAY_SECS,
            };
            let eligible: BTreeSet<Key> = episodes
                .iter()
                .filter(|(_, ep)| now.saturating_sub(ep.red_since) >= red_age)
                .map(|(key, _)| key.clone())
                .collect();
            let delivery = self
                .state
                .deliveries
                .entry(recipient.id.into())
                .or_default();
            let last = delivery.last_morning_day.get_or_insert_with(|| {
                if minute >= self.cfg.daily_min {
                    today
                } else {
                    today - 1
                }
            });
            let morning_due = *last < today;
            if morning_due && minute >= self.cfg.daily_min && !quiet && carried.is_empty() {
                *last = today;
                notices.push(Notice {
                    recipient: recipient.id,
                    events: morning(episodes, &eligible, &parents, delivery, clock, now, today),
                });
            }

            let near_morning = self.cfg.daily_min.abs_diff(self.cfg.quiet_end_min) <= 60;
            let due: BTreeSet<Key> = eligible
                .into_iter()
                .filter(|key| {
                    let ep = &episodes[key];
                    let eligible_minute = minute_at(clock, ep.red_since.saturating_add(red_age));
                    let held_for_morning = near_morning
                        && morning_due
                        && episode_in_quiet_hours(&self.cfg, eligible_minute);
                    ep.class == Class::Critical
                        && !Self::silenced(ep, now)
                        && !delivery.paged.contains(key)
                        && !parents.contains_key(key)
                        && (ep.urgent || (!quiet && !held_for_morning))
                })
                .collect();

            delivery.send(
                recipient.id,
                clock,
                &due,
                episodes,
                &parents,
                &carried,
                &mut notices,
            );
        }
        notices
    }

    fn apply_observations(&mut self, now: u64, obs: &[Obs]) {
        for o in obs {
            let key = (o.node.clone(), o.component.clone());
            if o.red {
                let ep = self.state.episodes.entry(key).or_insert_with(|| Episode {
                    red_since: now,
                    class: o.class,
                    urgent: o.urgent,
                    reason: String::new(),
                    parent: None,
                    acked: false,
                    silenced_until: None,
                    silence_reason: String::new(),
                });
                ep.class = o.class;
                ep.urgent = o.urgent;
                ep.reason.clone_from(&o.reason);
                ep.parent.clone_from(&o.parent);
            } else if let Some(ep) = self.state.episodes.remove(&key) {
                for delivery in self.state.deliveries.values_mut() {
                    delivery.paged.remove(&key);
                    delivery.pending.retain(|(_, pending)| pending != &key);
                    if delivery.reported.remove(&key) && !Self::silenced(&ep, now) {
                        let secs = now.saturating_sub(ep.red_since);
                        let mut e = Event::new(
                            Kind::Green,
                            &key,
                            ((secs / DAY_SECS) as u32).max(1),
                            &ep.reason,
                        );
                        e.red_secs = secs;
                        e.ring = false;
                        delivery.recoveries.push(e);
                    }
                }
            }
        }
    }
}

fn minute_at(clock: &dyn Clock, t: u64) -> u32 {
    ((t as i64 + clock.utc_offset_secs()).rem_euclid(DAY_SECS as i64) / 60) as u32
}

fn episode_in_quiet_hours(cfg: &Config, min: u32) -> bool {
    let (s, e) = (cfg.quiet_start_min, cfg.quiet_end_min);
    if s > e {
        min >= s || min < e
    } else {
        min >= s && min < e
    }
}

fn severity<'a>(key: &'a Key, ep: &Episode) -> (bool, Class, u64, &'a Key) {
    (!ep.urgent, ep.class, ep.red_since, key)
}

/// Resolve each covered component to the highest red ancestor; reject dependency cycles.
fn covering_parents(episodes: &BTreeMap<Key, Episode>) -> BTreeMap<Key, Key> {
    let mut parents = BTreeMap::new();
    for (key, ep) in episodes {
        let reach = (key.0.clone(), "reach".to_string());
        if *key != reach && episodes.contains_key(&reach) {
            parents.insert(key.clone(), reach);
            continue;
        }
        let mut parent = ep.parent.as_ref();
        let mut covered_by = None;
        let mut seen = BTreeSet::from([key]);
        while let Some((id, ancestor)) = parent.and_then(|id| episodes.get_key_value(id)) {
            if !seen.insert(id) {
                covered_by = None;
                break;
            }
            covered_by = Some(id);
            parent = ancestor.parent.as_ref();
        }
        if let Some(ancestor) = covered_by {
            parents.insert(key.clone(), ancestor.clone());
        }
    }
    parents
}

impl Delivery {
    fn send<'a>(
        &mut self,
        recipient: &'a str,
        clock: &dyn Clock,
        due: &BTreeSet<Key>,
        episodes: &BTreeMap<Key, Episode>,
        parents: &BTreeMap<Key, Key>,
        carried: &BTreeSet<Key>,
        notices: &mut Vec<Notice<'a>>,
    ) {
        let now = clock.now();
        expire_sends(&mut self.component_sends, now as i64);
        expire_sends(&mut self.message_sends, now as i64);
        self.pending.retain(|(_, key)| due.contains(key));
        let queued: BTreeSet<Key> = self.pending.iter().map(|(_, key)| key.clone()).collect();
        self.pending
            .extend(due.difference(&queued).cloned().map(|key| (now, key)));
        self.pending.sort_unstable();

        for e in std::mem::take(&mut self.recoveries) {
            let key = (e.node.clone(), e.component.clone());
            if carried.contains(&key) || !self.can_send(&key) {
                self.recoveries.push(e);
            } else {
                self.component_sends.push((now as i64, key));
                self.message_sends.push((now as i64, ()));
                notices.push(Notice {
                    recipient,
                    events: vec![e],
                });
            }
        }

        // A window starts at the first page that became due. Membership is fixed by due
        // time even when the next tick (or a rate slot) arrives later than its deadline.
        let mut waiting = Vec::new();
        let pending = std::mem::take(&mut self.pending);
        let mut remaining = pending.as_slice();
        while let Some((first, _)) = remaining.first() {
            let close = first.saturating_add(GROUP_SECS);
            if now < close || self.message_sends.len() >= MAX_MESSAGES_PER_HOUR {
                waiting.extend_from_slice(remaining);
                break;
            }
            let end = remaining.partition_point(|(at, _)| *at <= close);
            let mut keys = Vec::new();
            for (at, key) in &remaining[..end] {
                if !carried.contains(key) && self.can_send(key) {
                    keys.push(key);
                } else {
                    waiting.push((*at, key.clone()));
                }
            }
            remaining = &remaining[end..];
            if keys.is_empty() {
                continue;
            }

            keys.sort_by_key(|key| severity(key, &episodes[*key]));
            let today = local_day(clock, now);
            let mut events = Vec::with_capacity(keys.len());
            for key in keys {
                let ep = &episodes[key];
                let mut e = Event::new(
                    Kind::Red,
                    key,
                    day_number(clock, ep.red_since, today),
                    &ep.reason,
                );
                e.children = parents.values().filter(|parent| *parent == key).count() as u32;
                e.acked = ep.acked;
                e.ring = !ep.acked;
                events.push(e);
                self.reported.insert(key.clone());
                self.paged.insert(key.clone());
                self.component_sends.push((now as i64, key.clone()));
            }
            events[0].ring = events.iter().any(|e| e.ring);
            self.message_sends.push((now as i64, ()));
            notices.push(Notice { recipient, events });
        }
        self.pending = waiting;
    }

    fn can_send(&self, key: &Key) -> bool {
        rate_limit(
            &self.component_sends,
            key,
            self.message_sends.len(),
            MAX_MESSAGES_PER_HOUR,
        )
        .is_none()
    }
}

/// The daily digest lists every eligible red, including covered children, and the active silences.
fn morning(
    episodes: &BTreeMap<Key, Episode>,
    eligible: &BTreeSet<Key>,
    parents: &BTreeMap<Key, Key>,
    delivery: &mut Delivery,
    clock: &dyn Clock,
    now: u64,
    today: i64,
) -> Vec<Event> {
    let mut reds: Vec<_> = eligible.iter().collect();
    reds.sort_by_key(|key| {
        let ep = &episodes[*key];
        (Alerts::silenced(ep, now), severity(key, ep))
    });
    let day = |ep: &Episode| day_number(clock, ep.red_since, today);
    let live = reds
        .iter()
        .take_while(|key| !Alerts::silenced(&episodes[**key], now))
        .count();
    let mut first = if live == 0 {
        Event::new(Kind::MorningFirst, &(String::new(), String::new()), 0, "")
    } else {
        let key = reds[0];
        let ep = &episodes[key];
        let mut e = Event::new(Kind::MorningFirst, key, day(ep), &ep.reason);
        e.more = (live - 1) as u32;
        e.fresh = ep.class == Class::Critical
            && !delivery.paged.contains(key)
            && !parents.contains_key(key);
        e
    };
    first.ring = reds[..live].iter().any(|key| {
        let ep = &episodes[*key];
        ep.class == Class::Critical && !ep.acked
    });
    let mut events = vec![first];
    for key in reds {
        let ep = &episodes[key];
        let (kind, reason) = if Alerts::silenced(ep, now) {
            (Kind::Silenced, ep.silence_reason.as_str())
        } else if ep.class == Class::Critical
            && !parents.contains_key(key)
            && delivery.paged.insert(key.clone())
        {
            (Kind::Red, ep.reason.as_str())
        } else {
            (Kind::StillRed, ep.reason.as_str())
        };
        let mut e = Event::new(kind, key, day(ep), reason);
        e.ring = kind != Kind::Silenced && ep.class == Class::Critical && !ep.acked;
        e.acked = ep.acked;
        if kind != Kind::Silenced && ep.class == Class::Critical {
            delivery.reported.insert(key.clone());
        }
        events.push(e);
    }
    events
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
        Kind::Red => {
            let mut lines = vec![line("fleet.red")];
            if e.children != 0 {
                lines.push(get("fleet.morning_first.more").replace("{count}", &e.children.to_string()));
            }
            lines.extend([line("fleet.red.reason"), line("fleet.red.hint")]);
            lines
        },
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
    const ADMIN: Recipient<'static> = Recipient { id: "operator", timing: Timing::AtOnce };

    fn tick(a: &mut Alerts, clock: &Fake, obs: &[Obs]) -> Vec<Event> {
        let start = clock.now();
        let mut notices = a.tick(clock, obs, &[ADMIN]);
        clock.0.set(start + GROUP_SECS);
        notices.extend(a.tick(clock, &[], &[ADMIN]));
        clock.0.set(start);
        notices.into_iter().flat_map(|notice| notice.events).collect()
    }

    fn red(node: &str, comp: &str, class: Class, urgent: bool) -> Obs {
        Obs { node: node.into(), component: comp.into(), red: true, class, urgent, parent: None, reason: "r".into() }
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
        assert!(tick(&mut a, &c, &[red("n", "backup", Class::Critical, false)]).is_empty());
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
        let v = tick(&mut a, &c, &r);
        assert_eq!(kinds(&v), [Kind::Red]);
        assert_eq!(render(&v[0]), "node-b: red, backup");
        // Hourly rounds to the evening: nothing.
        for h in 13..23 {
            at(&c, 0, h, 0);
            assert!(tick(&mut a, &c, &r).is_empty(), "hour {h}");
        }
        // Day 1 (second day), 08:00: morning message, day 2.
        at(&c, 1, 7, 59);
        assert!(tick(&mut a, &c, &r).is_empty());
        at(&c, 1, 8, 0);
        let v = tick(&mut a, &c, &r);
        assert_eq!(kinds(&v), [Kind::MorningFirst, Kind::StillRed]);
        assert_eq!(render(&v[0]), "Ragon fleet: still red, backup on node-b, day 2");
        assert!(v[0].ring);
        // The next 23 hours: nothing.
        for h in 1..24 {
            c.0.set(D + 8 * H + h * H);
            assert!(tick(&mut a, &c, &r).is_empty(), "+{h}h");
        }
        at(&c, 2, 8, 0);
        let v = tick(&mut a, &c, &r);
        assert_eq!(v[0].day, 3);
        assert_eq!(v[1].kind, Kind::StillRed);
        // Green: one line naming how long it was red; the next morning says all green.
        at(&c, 2, 14, 0);
        let v = tick(&mut a, &c, &[green("node-b", "backup")]);
        assert_eq!(kinds(&v), [Kind::Green]);
        assert_eq!(v[0].day, 2, "whole days red");
        assert_eq!(v[0].red_secs, 2 * D + 2 * H);
        at(&c, 3, 8, 0);
        let v = tick(&mut a, &c, &[]);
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
        tick(&mut a, &c, &obs);
        at(&c, 1, 8, 0);
        let v = tick(&mut a, &c, &obs);
        assert_eq!(v[0].kind, Kind::MorningFirst);
        assert_eq!((v[0].node.as_str(), v[0].more), ("c", 2));
        assert!(v[0].ring);
        assert_eq!(v.len(), 4);
        // Ack the critical ones: the notice never rings, acked reds stay listed.
        a.ack("b", "backup");
        a.ack("c", "disk /");
        at(&c, 2, 8, 0);
        let v = tick(&mut a, &c, &obs);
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
        tick(&mut a, &c, &r);
        assert!(a.silence("n", "backup", 3 * D, "planned move"));
        at(&c, 1, 8, 0);
        let v = tick(&mut a, &c, &r);
        assert_eq!(kinds(&v), [Kind::MorningFirst, Kind::Silenced]);
        assert!(!v[0].ring && v[0].node.is_empty());
        assert_eq!(v[1].reason, "planned move");
    }

    #[test]
    fn green_in_quiet_hours_is_quiet_and_urgent_while_held_goes_at_once() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        at(&c, 0, 12, 0);
        tick(&mut a, &c, &[red("n", "backup", Class::Critical, false)]);
        at(&c, 0, 23, 30);
        tick(&mut a, &c, &[red("n", "disk /", Class::Critical, false)]);
        at(&c, 0, 23, 40);
        let v = tick(&mut a, &c, &[red("n", "disk /", Class::Critical, true), green("n", "backup")]);
        assert_eq!(kinds(&v), [Kind::Green, Kind::Red]);
        assert!(!v[0].ring && v[1].component == "disk /");
    }

    #[test]
    fn red_in_quiet_hours_opens_the_next_morning_message() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        let r = [red("node-b", "backup", Class::Critical, false)];
        at(&c, 0, 3, 10);
        assert!(tick(&mut a, &c, &r).is_empty());
        at(&c, 0, 7, 0); // quiet ends within an hour of 08:00: held for the morning
        assert!(tick(&mut a, &c, &r).is_empty());
        at(&c, 0, 8, 0);
        let v = tick(&mut a, &c, &r);
        assert_eq!(kinds(&v), [Kind::MorningFirst, Kind::Red]);
        assert_eq!((v[1].day, v[0].day), (1, 1));
        assert!(v[0].fresh);
        // It is sent now: the next morning is "still red, day 2".
        at(&c, 1, 8, 0);
        let v = tick(&mut a, &c, &r);
        assert_eq!(kinds(&v), [Kind::MorningFirst, Kind::StillRed]);
        assert!(!v[0].fresh);
    }

    #[test]
    fn quiet_hours_hold_backup_but_not_node_down() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        at(&c, 0, 23, 30);
        let v = tick(
            &mut a,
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
        assert!(tick(&mut a, &c, &r).is_empty());
        at(&c, 1, 7, 0);
        let v = tick(&mut a, &c, &r);
        assert_eq!(kinds(&v), [Kind::Red]);
        assert_eq!(v[0].day, 2);
    }

    #[test]
    fn notice_never_sends_alone_and_silence_removes_it() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        at(&c, 0, 12, 0);
        let n = [red("n", "cert", Class::Notice, false), red("n", "backup", Class::Critical, false)];
        assert_eq!(kinds(&tick(&mut a, &c, &n)), [Kind::Red]);
        assert!(!a.silence("n", "backup", 2 * D, " "), "a reason is required");
        assert!(a.silence("n", "backup", 2 * D, "planned move"));
        assert_eq!(a.silences(c.now()).len(), 1);
        at(&c, 1, 8, 0);
        let v = tick(&mut a, &c, &n);
        assert_eq!(v[0].component, "cert");
        assert!(!v[0].ring);
        assert_eq!(kinds(&v), [Kind::MorningFirst, Kind::StillRed, Kind::Silenced]);
        assert_eq!(v[2].reason, "planned move");
        // A notice going green sends nothing.
        at(&c, 1, 9, 0);
        assert!(tick(&mut a, &c, &[green("n", "cert")]).is_empty());
    }

    #[test]
    fn restart_preserves_age_and_skips_first_round_for_carried_reds() {
        let c = Fake(Cell::new(12 * H));
        let folder = std::env::temp_dir().join(format!("fleet-restart-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("monitor.sqlite");
        let store = crate::store::Store::open(&path).unwrap();
        let r = [red("n", "backup", Class::Critical, false)];
        let mut a = store.load_fleet_alerts(alerts().cfg).unwrap();
        assert_eq!(kinds(&tick(&mut a, &c, &r)), [Kind::Red]);
        assert!(a.ack("n", "backup"));
        store.save_fleet_alerts(&a).unwrap();
        drop(store);

        let store = crate::store::Store::open(&path).unwrap();
        let mut resumed = store.load_fleet_alerts(a.cfg).unwrap();
        at(&c, 2, 8, 0);
        assert!(resumed.tick(&c, &r, &[ADMIN]).is_empty());
        c.0.set(c.now() + 1);
        let v = resumed.tick(&c, &r, &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::MorningFirst, Kind::StillRed]);
        assert_eq!(v[0].events[0].day, 3);
        assert!(!v[0].events[0].ring);
        store.save_fleet_alerts(&resumed).unwrap();
        let mut resumed = store.load_fleet_alerts(resumed.cfg).unwrap();
        assert!(resumed.tick(&c, &r, &[ADMIN]).is_empty());
        assert!(resumed.tick(&c, &r, &[ADMIN]).is_empty());
        drop(store);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn delayed_admin_has_independent_first_notice_and_recovery() {
        let c = Fake(Cell::new(12 * H));
        let mut a = alerts();
        let admins = [
            ADMIN,
            Recipient {
                id: "delayed",
                timing: Timing::After24Hours,
            },
        ];
        let r = [
            red("n", "backup", Class::Critical, false),
            red("n", "certificate", Class::Critical, false),
        ];
        assert!(a.tick(&c, &r, &admins).is_empty());
        c.0.set(12 * H + GROUP_SECS);
        let v = a.tick(&c, &[], &admins);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].recipient, "operator");
        assert_eq!(v[0].events.len(), 2);

        at(&c, 0, 15, 0);
        let v = a.tick(&c, &[green("n", "certificate")], &admins);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].recipient, "operator");
        assert_eq!(kinds(&v[0].events), [Kind::Green]);
        at(&c, 1, 8, 0);
        let v = a.tick(&c, &[], &admins);
        assert_eq!(v.len(), 2);
        assert_eq!(kinds(&v[1].events), [Kind::MorningFirst]);
        assert!(!v[1].events[0].ring);

        c.0.set(D + 12 * H - 1);
        assert!(a.tick(&c, &[], &admins).is_empty());
        c.0.set(c.now() + 1);
        assert!(a.tick(&c, &[], &admins).is_empty());
        c.0.set(c.now() + GROUP_SECS);
        let v = a.tick(&c, &[], &admins);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].recipient, "delayed");
        assert_eq!(kinds(&v[0].events), [Kind::Red]);
        assert_eq!(v[0].events[0].day, 2);
    }

    #[test]
    fn storm_groups_worst_first_and_suppresses_children_and_fast_recovery() {
        let c = Fake(Cell::new(12 * H));
        let mut a = alerts();
        let runtime = red("a", "docker", Class::Critical, false);
        let mut container = red("a", "model", Class::Critical, false);
        container.parent = Some(("a".into(), "docker".into()));
        let mut engine = red("a", "engine", Class::Critical, false);
        engine.parent = Some(("a".into(), "model".into()));
        let first = [
            runtime,
            container,
            engine,
            red("b", "backup", Class::Critical, false),
        ];
        assert!(a.tick(&c, &first, &[ADMIN]).is_empty());
        c.0.set(c.now() + 25);
        let second = [
            green("b", "backup"),
            red("c", "reach", Class::Critical, true),
            red("c", "backup", Class::Critical, false),
        ];
        assert!(a.tick(&c, &second, &[ADMIN]).is_empty());
        c.0.set(c.now() + 5);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Red, Kind::Red]);
        assert_eq!(v[0].events[0].component, "reach");
        assert_eq!(v[0].events[0].children, 1);
        assert_eq!(v[0].events[1].component, "docker");
        assert_eq!(v[0].events[1].children, 2);

        at(&c, 0, 14, 0);
        let v = tick(&mut a, &c, &[green("a", "docker")]);
        assert_eq!(kinds(&v), [Kind::Green, Kind::Red]);
        assert_eq!(v[1].component, "model");
        assert_eq!(v[1].children, 1);
    }

    #[test]
    fn storm_holds_seventh_message_and_repeat_component_until_hour_expires() {
        let c = Fake(Cell::new(12 * H));
        let mut a = alerts();
        for n in 0..6 {
            // Different grouping windows. The first message includes two components.
            c.0.set(12 * H + n * 60);
            let mut reds = vec![red("n", &format!("item-{n}"), Class::Critical, true)];
            if n == 0 {
                reds.push(red("n", "extra", Class::Critical, false));
            }
            assert!(a.tick(&c, &reds, &[ADMIN]).is_empty());
            c.0.set(c.now() + GROUP_SECS);
            let v = a.tick(&c, &[], &[ADMIN]);
            assert_eq!(v.len(), 1);
            assert_eq!(v[0].events.len(), if n == 0 { 2 } else { 1 });
        }
        let storm = [
            red("n", "item-6", Class::Critical, true),
            green("n", "item-1"),
        ];
        c.0.set(12 * H + 6 * 60);
        assert!(a.tick(&c, &storm, &[ADMIN]).is_empty());
        c.0.set(13 * H + GROUP_SECS - 1);
        assert!(a.tick(&c, &[], &[ADMIN]).is_empty());

        let store = crate::store::Store::in_memory().unwrap();
        store.save_fleet_alerts(&a).unwrap();
        let mut a = store.load_fleet_alerts(a.cfg).unwrap();
        assert!(a.tick(&c, &[], &[ADMIN]).is_empty());
        c.0.set(13 * H + GROUP_SECS);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].events[0].component, "item-6");

        c.0.set(13 * H + 60 + GROUP_SECS);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Green]);
        assert_eq!(v[0].events[0].component, "item-1");
    }

    #[test]
    fn persisted_unsent_red_has_no_first_page_in_restart_round() {
        let c = Fake(Cell::new(12 * H));
        let mut a = alerts();
        let old_red = red("n", "backup", Class::Critical, true);
        let store = crate::store::Store::in_memory().unwrap();
        assert!(
            a.tick(&c, std::slice::from_ref(&old_red), &[ADMIN])
                .is_empty()
        );
        store.save_fleet_alerts(&a).unwrap();
        let mut a = store.load_fleet_alerts(a.cfg).unwrap();
        c.0.set(c.now() + GROUP_SECS);
        assert!(a.tick(&c, &[old_red], &[ADMIN]).is_empty());
        c.0.set(c.now() + 1);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Red]);
    }
}
