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
    /// Set on a notice about a service that Ragon repairs. Older stores have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<Urgency>,
}

/// How a repair notice meets the quiet hours (NODE_HEALTH N5). No urgency passes a muted phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Urgency {
    /// A start or an end: it waits until they are over.
    Waits,
    /// The repair failed: it does not wait.
    Now,
}

/// The recipient of a notice for every bound admin (a node-wide condition no one admin owns, such as
/// the public page's certificate, PUBLIC_WEB PW-24). The feed's own check that the reader is a bound
/// admin still applies.
pub const BROADCAST: &str = "*";

impl Event {
    /// A ringing notice about `component` of `node` whose text is `reason`.
    pub fn notice(node: &str, component: &str, reason: &str) -> Event {
        Event::new(Kind::Red, &(node.to_string(), component.to_string()), 0, reason)
    }

    /// A quiet line that `component` of `node` works again after `red_secs`.
    pub fn recovered(node: &str, component: &str, red_secs: u64) -> Event {
        let days = u32::try_from(red_secs / DAY_SECS).unwrap_or(u32::MAX);
        let mut event = Event::new(
            Kind::Green,
            &(node.to_string(), component.to_string()),
            days,
            "",
        );
        event.ring = false;
        event.red_secs = red_secs;
        event
    }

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
            repair: None,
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

/// One message for one recipient. Use `render` for the preview and body.
/// The first event supplies the ring flag for the whole message.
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
    /// Active child episodes included in this admin's grouped parent pages.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    covered: BTreeSet<Key>,
    last_morning_day: Option<i64>,
    /// Pending windows retain their original start even if their first item is removed.
    #[serde(default)]
    groups: Vec<PendingGroup>,
    // Checkpoints written before pages and recoveries shared a queue.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending: Vec<(u64, Key)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    recoveries: Vec<Event>,
    component_sends: Vec<(i64, Key)>,
    /// Physical messages, so a group consumes one slot regardless of its size.
    message_sends: Vec<(i64, ())>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PendingGroup {
    start: u64,
    pages: BTreeSet<Key>,
    recoveries: Vec<Recovery>,
}

impl PendingGroup {
    fn deadline(&self) -> u64 {
        self.start.saturating_add(GROUP_SECS)
    }

    fn is_empty(&self) -> bool {
        self.pages.is_empty() && self.recoveries.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Recovery {
    key: Key,
    event: Event,
    urgent: bool,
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
    /// between probe rounds. An empty tick does not complete the first observation round.
    /// The morning message becomes due at the daily hour and shares the hourly rate limits.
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
        let awaiting_first_round = self.restarted && obs.is_empty();
        let carried: BTreeSet<Key> = if self.restarted {
            self.state.episodes.keys().cloned().collect()
        } else {
            BTreeSet::new()
        };

        if !awaiting_first_round {
            self.restarted = false;
        }
        for delivery in self.state.deliveries.values_mut() {
            delivery.migrate_pending(now);
        }
        self.apply_observations(now, obs);
        let episodes = &self.state.episodes;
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
            expire_sends(&mut delivery.component_sends, now as i64);
            expire_sends(&mut delivery.message_sends, now as i64);
            let last = delivery.last_morning_day.get_or_insert_with(|| {
                if minute >= self.cfg.daily_min {
                    today
                } else {
                    today - 1
                }
            });
            let morning_due = *last < today;
            let near_morning = self.cfg.daily_min.abs_diff(self.cfg.quiet_end_min) <= 60;
            let is_held = |ep: &Episode| {
                let eligible_minute = minute_at(clock, ep.red_since.saturating_add(red_age));
                let held_for_morning = near_morning
                    && morning_due
                    && episode_in_quiet_hours(&self.cfg, eligible_minute);
                !ep.urgent && (quiet || held_for_morning)
            };
            let parents = covering_parents(episodes, &eligible, &delivery.paged, now, is_held);
            let due: BTreeSet<Key> = eligible
                .iter()
                .filter(|&key| {
                    let ep = &episodes[key];
                    ep.class == Class::Critical
                        && !Self::silenced(ep, now)
                        && !delivery.has_first_notice(key)
                        && !parents.contains_key(key)
                        && !is_held(ep)
                })
                .cloned()
                .collect();

            delivery.queue_pages(now, &due);
            let morning_ready = morning_due && minute >= self.cfg.daily_min && !quiet;
            if morning_ready && !awaiting_first_round && carried.is_empty() {
                let grouping = delivery
                    .groups
                    .iter()
                    .any(|group| now < group.deadline() && !group.pages.is_empty());
                // Digest-only reds have no page group to give them a recovery window.
                let fresh_digest_only = eligible.iter().any(|key| {
                    !due.contains(key)
                        && !delivery.reported.contains(key)
                        && !delivery.covered.contains(key)
                        && now.saturating_sub(episodes[key].red_since) < GROUP_SECS
                });
                if !grouping
                    && !fresh_digest_only
                    && delivery.message_sends.len() < MAX_MESSAGES_PER_HOUR
                    && eligible.iter().all(|key| delivery.can_send(key))
                {
                    notices.push(Notice {
                        recipient: recipient.id,
                        events: morning(episodes, &eligible, delivery, clock, now, today),
                    });
                    delivery.last_morning_day = Some(today);
                    delivery.record_send(now, eligible.iter().cloned());
                }
            }

            delivery.send(
                recipient.id,
                clock,
                episodes,
                &parents,
                &carried,
                awaiting_first_round,
                &mut notices,
            );
        }
        notices
    }

    fn apply_observations(&mut self, now: u64, obs: &[Obs]) {
        for o in obs {
            let key = (o.node.clone(), o.component.clone());
            if o.red {
                for delivery in self.state.deliveries.values_mut() {
                    for group in &mut delivery.groups {
                        group.recoveries.retain(|recovery| recovery.key != key);
                    }
                }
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
                    delivery.covered.remove(&key);
                    for group in &mut delivery.groups {
                        group.pages.remove(&key);
                    }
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
                        delivery.group_at(now).recoveries.push(Recovery {
                            key: key.clone(),
                            event: e,
                            urgent: ep.urgent,
                        });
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

/// Resolve each covered component to its highest eligible, unsilenced critical red ancestor;
/// reject dependency cycles.
fn covering_parents(
    episodes: &BTreeMap<Key, Episode>,
    eligible: &BTreeSet<Key>,
    paged: &BTreeSet<Key>,
    now: u64,
    is_held: impl Fn(&Episode) -> bool,
) -> BTreeMap<Key, Key> {
    let can_cover = |ancestor_id: &Key, ancestor: &Episode, child: &Episode| {
        eligible.contains(ancestor_id)
            && ancestor.class == Class::Critical
            && !Alerts::silenced(ancestor, now)
            && (!is_held(ancestor) || paged.contains(ancestor_id) || is_held(child))
    };
    let mut parents = BTreeMap::new();
    for key in eligible {
        let ep = &episodes[key];
        if Alerts::silenced(ep, now) {
            continue;
        }
        let reach = (key.0.clone(), "reach".to_string());
        if *key != reach
            && let Some(reach_ep) = episodes.get(&reach)
            && can_cover(&reach, reach_ep, ep)
        {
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
            if can_cover(id, ancestor, ep) {
                covered_by = Some(id);
            }
            parent = ancestor.parent.as_ref();
        }
        if let Some(ancestor) = covered_by {
            parents.insert(key.clone(), ancestor.clone());
        }
    }
    parents
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum GroupRank<'a> {
    Page((bool, Class, u64, &'a Key)),
    Recovery((bool, std::cmp::Reverse<u64>, &'a Key)),
}

impl Delivery {
    fn group_at(&mut self, now: u64) -> &mut PendingGroup {
        if self
            .groups
            .last()
            .is_none_or(|group| now > group.deadline())
        {
            self.groups.push(PendingGroup {
                start: now,
                pages: BTreeSet::new(),
                recoveries: Vec::new(),
            });
        }
        self.groups.last_mut().expect("group for this timestamp")
    }

    fn migrate_pending(&mut self, now: u64) {
        let mut pending = std::mem::take(&mut self.pending);
        pending.sort_unstable();
        for (at, key) in pending {
            self.group_at(at).pages.insert(key);
        }
        for event in std::mem::take(&mut self.recoveries) {
            self.group_at(now).recoveries.push(Recovery {
                key: (event.node.clone(), event.component.clone()),
                event,
                urgent: false,
            });
        }
    }

    fn queue_pages(&mut self, now: u64, due: &BTreeSet<Key>) {
        let mut queued = BTreeSet::new();
        for group in &mut self.groups {
            group.pages.retain(|key| due.contains(key));
            queued.extend(group.pages.iter().cloned());
        }
        self.groups.retain(|group| !group.is_empty());
        for key in due.difference(&queued) {
            self.group_at(now).pages.insert(key.clone());
        }
    }

    fn send<'a>(
        &mut self,
        recipient: &'a str,
        clock: &dyn Clock,
        episodes: &BTreeMap<Key, Episode>,
        parents: &BTreeMap<Key, Key>,
        blocked_pages: &BTreeSet<Key>,
        awaiting_first_round: bool,
        notices: &mut Vec<Notice<'a>>,
    ) {
        let now = clock.now();
        for group in &mut self.groups {
            group
                .pages
                .retain(|key| !self.paged.contains(key) && !self.covered.contains(key));
            // Also reconcile checkpoints written with the old recovery queue.
            group
                .recoveries
                .retain(|recovery| !episodes.contains_key(&recovery.key));
        }
        self.groups.retain(|group| !group.is_empty());

        // A later tick or rate slot can delay a group without changing its membership;
        // overdue groups drain worst-first so earlier recoveries cannot starve critical pages.
        while self.message_sends.len() < MAX_MESSAGES_PER_HOUR {
            let best = self
                .groups
                .iter()
                .enumerate()
                .filter(|(_, group)| now >= group.deadline())
                .filter_map(|(idx, group)| {
                    let best_page = group
                        .pages
                        .iter()
                        .filter(|key| !blocked_pages.contains(*key) && self.can_send(key))
                        .map(|key| GroupRank::Page(severity(key, &episodes[key])))
                        .min();
                    let rank = best_page.or_else(|| {
                        group
                            .recoveries
                            .iter()
                            .filter(|r| !awaiting_first_round && self.can_send(&r.key))
                            .map(|r| {
                                GroupRank::Recovery((
                                    !r.urgent,
                                    std::cmp::Reverse(r.event.red_secs),
                                    &r.key,
                                ))
                            })
                            .min()
                    })?;
                    Some(((rank, group.start), idx))
                })
                .min_by(|a, b| a.0.cmp(&b.0))
                .map(|(_, idx)| idx);
            let Some(idx) = best else {
                break;
            };

            let mut group = self.groups.remove(idx);
            let mut keys = Vec::new();
            group.pages.retain(|key| {
                if blocked_pages.contains(key) || !self.can_send(key) {
                    return true;
                }
                keys.push(key.clone());
                false
            });
            keys.sort_by(|a, b| severity(a, &episodes[a]).cmp(&severity(b, &episodes[b])));
            let today = local_day(clock, now);
            let mut events = Vec::new();
            for key in &keys {
                let ep = &episodes[key];
                let mut e = Event::new(
                    Kind::Red,
                    key,
                    day_number(clock, ep.red_since, today),
                    &ep.reason,
                );
                for (child, parent) in parents {
                    if parent == key {
                        self.covered.insert(child.clone());
                        e.children += 1;
                    }
                }
                e.acked = ep.acked;
                e.ring = !ep.acked;
                events.push(e);
                self.reported.insert(key.clone());
                self.paged.insert(key.clone());
            }

            let mut recoveries: Vec<_> = group
                .recoveries
                .extract_if(.., |recovery| {
                    !awaiting_first_round && self.can_send(&recovery.key)
                })
                .collect();
            recoveries.sort_by(|a, b| {
                (!a.urgent, std::cmp::Reverse(a.event.red_secs), &a.key).cmp(&(
                    !b.urgent,
                    std::cmp::Reverse(b.event.red_secs),
                    &b.key,
                ))
            });
            for recovery in recoveries {
                keys.push(recovery.key);
                events.push(recovery.event);
            }

            if !group.is_empty() {
                self.groups.insert(idx, group);
            }
            if !events.is_empty() {
                events[0].ring = events.iter().any(|e| e.ring);
                self.record_send(now, keys);
                notices.push(Notice { recipient, events });
            }
        }
    }

    fn record_send(&mut self, now: u64, keys: impl IntoIterator<Item = Key>) {
        self.message_sends.push((now as i64, ()));
        self.component_sends
            .extend(keys.into_iter().map(|key| (now as i64, key)));
    }

    fn has_first_notice(&self, key: &Key) -> bool {
        self.paged.contains(key) || self.covered.contains(key)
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
        e.fresh = ep.class == Class::Critical && !delivery.has_first_notice(key);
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
        } else if ep.class == Class::Critical && !delivery.has_first_notice(key) {
            (Kind::Red, ep.reason.as_str())
        } else {
            (Kind::StillRed, ep.reason.as_str())
        };
        let mut e = Event::new(kind, key, day(ep), reason);
        e.ring = kind != Kind::Silenced && ep.class == Class::Critical && !ep.acked;
        e.acked = ep.acked;
        if kind != Kind::Silenced && ep.class == Class::Critical {
            delivery.reported.insert(key.clone());
            delivery.paged.insert(key.clone());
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

impl Notice<'_> {
    /// Render the lock-screen preview and the following lines of this message.
    pub fn render(&self, table: &serde_json::Value) -> Vec<String> {
        if self.events.len() <= 1 || self.events[0].kind == Kind::MorningFirst {
            return self
                .events
                .iter()
                .flat_map(|event| render(event, table))
                .collect();
        }

        let reds: Vec<_> = self
            .events
            .iter()
            .filter(|event| event.kind == Kind::Red)
            .collect();
        let mut lines = Vec::new();
        if reds.len() > 1 {
            let nodes: BTreeSet<_> = reds.iter().map(|event| &event.node).collect();
            let template = if nodes.len() == 1 {
                "fleet.red.group.one"
            } else {
                "fleet.red.group"
            };
            let mut preview = reds[0].clone();
            preview.more = reds.len() as u32;
            lines.push(
                table_line(template, &preview, table).replace("{nodes}", &nodes.len().to_string()),
            );
        }
        for event in &self.events {
            if event.kind == Kind::Red {
                let mut line = table_line("fleet.red", event, table);
                if event.children > 0 {
                    let mut children = event.clone();
                    children.more = event.children;
                    line.push(' ');
                    line.push_str(&table_line("fleet.morning_first.more", &children, table));
                }
                lines.push(line);
            } else {
                lines.extend(render(event, table));
            }
        }
        lines
    }
}

fn table_line(key: &str, event: &Event, table: &serde_json::Value) -> String {
    fill(
        table
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or(key),
        event,
    )
}

/// The one renderer: an event to its lines (the first line is the only one a lock screen shows),
/// by the keys of `table` (a JSON object, `EN_TABLE` for English). A missing key renders as the
/// key itself, so a gap shows in the message and in the key-coverage test.
pub fn render(e: &Event, table: &serde_json::Value) -> Vec<String> {
    let get = |k: &str| -> String {
        table.get(k).and_then(|v| v.as_str()).unwrap_or(k).to_string()
    };
    let line = |k: &str| table_line(k, e, table);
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
        assert_eq!(kinds(&v), [Kind::Red, Kind::Green]);
        assert!(v[0].ring && !v[1].ring && v[0].component == "disk /");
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
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("monitor.sqlite");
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
        assert!(a.tick(&c, &[green("n", "certificate")], &admins).is_empty());
        c.0.set(c.now() + GROUP_SECS);
        let v = a.tick(&c, &[], &admins);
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
        let table = serde_json::from_str(EN_TABLE).unwrap();
        assert_eq!(
            v[0].render(&table),
            [
                "2 red on 2 nodes",
                "c: red, reach +1 more",
                "a: red, docker +2 more"
            ]
        );

        at(&c, 0, 14, 0);
        let v = tick(&mut a, &c, &[green("a", "docker")]);
        assert_eq!(kinds(&v), [Kind::Green]);
        assert_eq!(v[0].component, "docker");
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
            if n == 0 {
                let table = serde_json::from_str(EN_TABLE).unwrap();
                assert_eq!(
                    v[0].render(&table),
                    ["2 red on n", "n: red, item-0", "n: red, extra"]
                );
            }
        }
        let storm = [
            red("n", "item-6", Class::Critical, true),
            green("n", "item-0"),
            green("n", "extra"),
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
        assert!(a.tick(&c, &storm, &[ADMIN]).is_empty());
        c.0.set(13 * H + GROUP_SECS);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Red, Kind::Green, Kind::Green]);
        assert_eq!(v[0].events[0].component, "item-6");
        assert_eq!(v[0].events[1].component, "item-0");
        assert_eq!(v[0].events[2].component, "extra");
        let table = serde_json::from_str(EN_TABLE).unwrap();
        assert_eq!(
            v[0].render(&table),
            [
                "n: red, item-6",
                "n: green again, item-0 (red 1 day)",
                "n: green again, extra (red 1 day)",
            ],
        );

        c.0.set(13 * H + 60 + GROUP_SECS);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Green]);
        assert_eq!(v[0].events[0].component, "item-1");
    }

    #[test]
    fn morning_waits_for_a_message_slot_and_accounts_for_first_reds() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        let held = red("n", "held", Class::Critical, false);
        at(&c, 0, 6, 50);
        assert!(a.tick(&c, &[held], &[ADMIN]).is_empty());
        at(&c, 0, 7, 50);
        let first = c.now();
        for n in 0..6 {
            c.0.set(first + n * 60);
            assert_eq!(
                kinds(&tick(
                    &mut a,
                    &c,
                    &[red("n", &format!("item-{n}"), Class::Critical, true)]
                )),
                [Kind::Red]
            );
        }

        at(&c, 0, 8, 0);
        assert!(a.tick(&c, &[], &[ADMIN]).is_empty());

        // The global rate has room as early as 08:50:30, but printing every red
        // in the digest would still repeat a component until the last cooldown ends.
        c.0.set(first + 5 * 60 + GROUP_SECS + H - 1);
        assert!(a.tick(&c, &[], &[ADMIN]).is_empty());
        c.0.set(c.now() + 1);
        let morning = c.now();
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].events[0].kind, Kind::MorningFirst);
        assert_eq!(
            v[0].events
                .iter()
                .find(|e| e.component == "held")
                .unwrap()
                .kind,
            Kind::Red
        );

        c.0.set(morning + 1);
        assert!(a.tick(&c, &[green("n", "held")], &[ADMIN]).is_empty());
        c.0.set(morning + H - 1);
        assert!(a.tick(&c, &[], &[ADMIN]).is_empty());
        c.0.set(morning + H);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Green]);
    }

    #[test]
    fn morning_cannot_hold_an_unrelated_urgent_page_with_capacity() {
        let c = Fake(Cell::new(8 * H - 600));
        let mut a = alerts();
        assert_eq!(
            kinds(&tick(&mut a, &c, &[red("n", "disk", Class::Critical, true)])),
            [Kind::Red]
        );
        c.0.set(8 * H);
        assert!(
            a.tick(&c, &[red("n", "reach", Class::Critical, true)], &[ADMIN])
                .is_empty()
        );
        c.0.set(8 * H + GROUP_SECS);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Red]);
        assert_eq!(v[0].events[0].component, "reach");

        // The digest still observes both component cooldowns.
        c.0.set(9 * H + GROUP_SECS - 1);
        assert!(a.tick(&c, &[], &[ADMIN]).is_empty());
        c.0.set(9 * H + GROUP_SECS);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(
            kinds(&v[0].events),
            [Kind::MorningFirst, Kind::StillRed, Kind::StillRed]
        );
    }

    #[test]
    fn morning_first_red_respects_the_fast_recovery_window() {
        let c = Fake(Cell::new(8 * H - 1));
        let mut a = alerts();
        assert!(a.tick(&c, &[], &[ADMIN]).is_empty());
        c.0.set(8 * H);
        assert!(
            a.tick(&c, &[red("n", "reach", Class::Critical, true)], &[ADMIN])
                .is_empty()
        );
        c.0.set(8 * H + 15);
        let mut notices = a.tick(&c, &[green("n", "reach")], &[ADMIN]);
        c.0.set(8 * H + GROUP_SECS);
        notices.extend(a.tick(&c, &[], &[ADMIN]));
        c.0.set(9 * H);
        notices.extend(a.tick(&c, &[], &[ADMIN]));
        assert_eq!(notices.len(), 1);
        assert_eq!(kinds(&notices[0].events), [Kind::MorningFirst]);
        assert!(notices[0].events[0].component.is_empty());
        assert!(!notices[0].events[0].ring);
    }

    #[test]
    fn morning_consumes_one_physical_message_slot() {
        let c = Fake(Cell::new(0));
        let mut a = alerts();
        at(&c, 0, 7, 59);
        assert!(a.tick(&c, &[], &[ADMIN]).is_empty());
        at(&c, 0, 8, 0);
        assert_eq!(
            kinds(&a.tick(&c, &[], &[ADMIN])[0].events),
            [Kind::MorningFirst]
        );
        for n in 1..=6 {
            at(&c, 0, 8, n);
            let v = tick(
                &mut a,
                &c,
                &[red("n", &format!("item-{n}"), Class::Critical, true)],
            );
            assert_eq!(v.len(), usize::from(n < 6));
        }
        at(&c, 0, 9, 0);
        assert_eq!(kinds(&a.tick(&c, &[], &[ADMIN])[0].events), [Kind::Red]);
    }

    #[test]
    fn reopening_discards_a_queued_recovery_before_and_after_restart() {
        for restart in [false, true] {
            let start = 12 * H;
            let c = Fake(Cell::new(start));
            let mut a = alerts();
            let r = red("n", "backup", Class::Critical, true);
            assert_eq!(
                kinds(&tick(&mut a, &c, std::slice::from_ref(&r))),
                [Kind::Red]
            );
            for n in 1..6 {
                c.0.set(start + n * 60);
                let obs = red("n", &format!("item-{n}"), Class::Critical, true);
                assert_eq!(kinds(&tick(&mut a, &c, &[obs])), [Kind::Red]);
            }
            c.0.set(start + H + GROUP_SECS - 31);
            assert!(a.tick(&c, &[green("n", "backup")], &[ADMIN]).is_empty());

            let store = crate::store::Store::in_memory().unwrap();
            if restart {
                store.save_fleet_alerts(&a).unwrap();
                a = store.load_fleet_alerts(a.cfg).unwrap();
            }
            c.0.set(start + H + GROUP_SECS - 1);
            // The recovery is due, but all slots are still occupied.
            assert!(a.tick(&c, &[], &[ADMIN]).is_empty());
            c.0.set(c.now() + 1);
            if restart {
                // Capacity has returned. Wait for the first probe before releasing greens.
                assert!(a.tick(&c, &[], &[ADMIN]).is_empty());
            }
            assert!(a.tick(&c, std::slice::from_ref(&r), &[ADMIN]).is_empty());
            if restart {
                // Persist the cancellation along with the newly opened red.
                store.save_fleet_alerts(&a).unwrap();
                a = store.load_fleet_alerts(a.cfg).unwrap();
            }
            c.0.set(c.now() + GROUP_SECS);
            if restart {
                assert!(a.tick(&c, &[r], &[ADMIN]).is_empty());
            }
            let v = a.tick(&c, &[], &[ADMIN]);
            assert_eq!(v.len(), 1);
            assert_eq!(kinds(&v[0].events), [Kind::Red]);
            assert_eq!(v[0].events[0].component, "backup");
        }
    }

    #[test]
    fn group_keeps_its_deadline_after_the_first_page_recovers() {
        let start = 12 * H;
        let c = Fake(Cell::new(start));
        let mut a = alerts();
        assert!(
            a.tick(&c, &[red("n", "a", Class::Critical, true)], &[ADMIN])
                .is_empty()
        );
        c.0.set(start + 25);
        assert!(
            a.tick(&c, &[red("n", "b", Class::Critical, true)], &[ADMIN])
                .is_empty()
        );
        c.0.set(start + 29);
        assert!(a.tick(&c, &[green("n", "a")], &[ADMIN]).is_empty());
        let store = crate::store::Store::in_memory().unwrap();
        store.save_fleet_alerts(&a).unwrap();
        let mut a = store.load_fleet_alerts(a.cfg).unwrap();
        assert!(a.tick(&c, &[green("n", "a")], &[ADMIN]).is_empty());

        // The next probe is late. It must release b without putting c in b's old window.
        c.0.set(start + 40);
        let v = a.tick(&c, &[red("n", "c", Class::Critical, true)], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].events.len(), 1);
        assert_eq!(v[0].events[0].component, "b");
        c.0.set(start + 70);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].events[0].component, "c");
    }

    #[test]
    fn legacy_checkpoint_keeps_pending_pages_and_drops_stale_greens() {
        let c = Fake(Cell::new(12 * H));
        let mut a = alerts();
        let r = red("n", "backup", Class::Critical, true);
        let key = (r.node.clone(), r.component.clone());
        assert!(a.tick(&c, std::slice::from_ref(&r), &[ADMIN]).is_empty());
        let delivery = a.state.deliveries.get_mut(ADMIN.id).unwrap();
        delivery.groups.clear();
        delivery.pending.push((c.now(), key.clone()));
        delivery
            .recoveries
            .push(Event::new(Kind::Green, &key, 1, ""));

        let store = crate::store::Store::in_memory().unwrap();
        store.save_fleet_alerts(&a).unwrap();
        let mut a = store.load_fleet_alerts(a.cfg).unwrap();
        c.0.set(c.now() + GROUP_SECS);
        assert!(a.tick(&c, &[r], &[ADMIN]).is_empty());
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Red]);
        c.0.set(c.now() + H);
        assert!(a.tick(&c, &[], &[ADMIN]).is_empty());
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
        assert!(a.tick(&c, &[], &[ADMIN]).is_empty());
        assert!(a.tick(&c, &[old_red], &[ADMIN]).is_empty());
        c.0.set(c.now() + 1);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Red]);
    }

    #[test]
    fn morning_cooldown_wait_never_holds_critical_page_or_drops_red_and_green() {
        let c = Fake(Cell::new(8 * H - 300));
        let mut a = alerts();
        assert_eq!(
            kinds(&tick(&mut a, &c, &[red("n", "disk", Class::Critical, true)])),
            [Kind::Red]
        );

        // Non-urgent critical alert opens at 08:01 while digest waits on disk's cooldown.
        c.0.set(8 * H + 60);
        assert!(
            a.tick(&c, &[red("n", "backup", Class::Critical, false)], &[ADMIN])
                .is_empty()
        );
        c.0.set(8 * H + 60 + GROUP_SECS);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Red]);
        assert_eq!(v[0].events[0].component, "backup");

        // Outage clears before the digest sends; neither red nor green is dropped.
        c.0.set(8 * H + 600);
        assert!(a.tick(&c, &[green("n", "backup")], &[ADMIN]).is_empty());

        c.0.set(9 * H - 300 + GROUP_SECS);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::MorningFirst, Kind::StillRed]);
        assert_eq!(v[0].events[1].component, "disk");

        c.0.set(9 * H + 60 + GROUP_SECS);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Green]);
        assert_eq!(v[0].events[0].component, "backup");
    }

    #[test]
    fn overdue_rate_held_groups_drain_worst_first_ahead_of_recoveries_and_lower_pages() {
        let c = Fake(Cell::new(10 * H));
        let mut a = alerts();
        for n in 0..6 {
            c.0.set(10 * H + n * 60);
            assert_eq!(
                kinds(&tick(
                    &mut a,
                    &c,
                    &[red("n", &format!("old-{n}"), Class::Critical, n == 5)]
                )),
                [Kind::Red]
            );
        }

        // Fill all 6 hourly message slots between 12:00:30 and 12:05:30.
        for n in 0..6 {
            c.0.set(12 * H + n * 60);
            assert_eq!(
                kinds(&tick(
                    &mut a,
                    &c,
                    &[red("n", &format!("cap-{n}"), Class::Critical, true)]
                )),
                [Kind::Red]
            );
        }

        // Queue six staggered recoveries, then a non-urgent critical red, then an urgent red.
        for n in 0..6 {
            c.0.set(12 * H + (10 + n) * 60);
            assert!(a.tick(&c, &[green("n", &format!("old-{n}"))], &[ADMIN]).is_empty());
        }
        c.0.set(12 * H + 16 * 60);
        assert!(
            a.tick(&c, &[red("node-b", "backup", Class::Critical, false)], &[ADMIN])
                .is_empty()
        );
        c.0.set(12 * H + 17 * 60);
        assert!(
            a.tick(&c, &[red("node-c", "reach", Class::Critical, true)], &[ADMIN])
                .is_empty()
        );

        // First reopened slot at 13:00:30 goes to urgent critical Red, not FIFO recoveries.
        c.0.set(13 * H + GROUP_SECS);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Red]);
        assert_eq!(v[0].events[0].component, "reach");

        // Second reopened slot at 13:01:30 goes to non-urgent critical Red ahead of recoveries.
        c.0.set(13 * H + 60 + GROUP_SECS);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Red]);
        assert_eq!(v[0].events[0].component, "backup");

        // Next reopened slot goes to the urgent recovery (`old-5`) ahead of earlier non-urgent ones.
        c.0.set(13 * H + 2 * 60 + GROUP_SECS);
        let v = a.tick(&c, &[], &[ADMIN]);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::Green]);
        assert_eq!(v[0].events[0].component, "old-5");
    }

    #[test]
    fn notice_and_silenced_parents_do_not_suppress_critical_children() {
        let c = Fake(Cell::new(12 * H));
        let mut a = alerts();

        let notice_parent = red("a", "runtime", Class::Notice, false);
        let mut child_of_notice = red("a", "service", Class::Critical, false);
        child_of_notice.parent = Some(("a".into(), "runtime".into()));

        let silenced_parent = red("b", "docker", Class::Critical, false);
        let mut child_of_silenced = red("b", "model", Class::Critical, false);
        child_of_silenced.parent = Some(("b".into(), "docker".into()));

        let silenced_reach = red("c", "reach", Class::Critical, true);
        let child_of_reach = red("c", "backup", Class::Critical, false);

        assert!(
            a.tick(
                &c,
                &[silenced_parent.clone(), silenced_reach.clone()],
                &[ADMIN]
            )
            .is_empty()
        );
        assert!(a.silence("b", "docker", 2 * D, "maintenance"));
        assert!(a.silence("c", "reach", 2 * D, "maintenance"));

        let v = tick(
            &mut a,
            &c,
            &[notice_parent, child_of_notice, child_of_silenced, child_of_reach],
        );
        let comps: Vec<_> = v.iter().map(|e| (&e.node[..], &e.component[..])).collect();
        assert_eq!(
            comps,
            [("a", "service"), ("b", "model"), ("c", "backup")]
        );
        assert!(v.iter().all(|e| e.kind == Kind::Red));
    }

    #[test]
    fn delayed_admin_pages_24h_child_under_younger_parent_without_duplicate_red() {
        let c = Fake(Cell::new(12 * H));
        let mut a = alerts();
        let admins = [
            ADMIN,
            Recipient {
                id: "delayed",
                timing: Timing::After24Hours,
            },
        ];

        let mut model = red("a", "model", Class::Critical, false);
        model.parent = Some(("a".into(), "docker".into()));
        let backup = red("b", "backup", Class::Critical, false);
        assert!(a.tick(&c, &[model, backup], &admins).is_empty());
        c.0.set(12 * H + GROUP_SECS);
        let v = a.tick(&c, &[], &admins);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].recipient, "operator");

        // Morning digest on day 1 before 24h has elapsed for delayed admin.
        at(&c, 1, 8, 0);
        let v = a.tick(&c, &[], &admins);
        assert_eq!(v.len(), 2);

        // Two hours before the 24h mark, both explicit and reach parents turn red (< 24h).
        c.0.set(D + 10 * H);
        let parents_obs = [
            red("a", "docker", Class::Critical, false),
            red("b", "reach", Class::Critical, true),
        ];
        assert!(a.tick(&c, &parents_obs, &admins).is_empty());
        c.0.set(D + 10 * H + GROUP_SECS);
        let v = a.tick(&c, &[], &admins);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].recipient, "operator");

        // At 24h, delayed admin receives the due child pages despite < 24h red parents.
        c.0.set(D + 12 * H);
        assert!(a.tick(&c, &[], &admins).is_empty());
        c.0.set(D + 12 * H + GROUP_SECS);
        let v = a.tick(&c, &[], &admins);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].recipient, "delayed");
        assert_eq!(kinds(&v[0].events), [Kind::Red, Kind::Red]);
        let comps: Vec<_> = v[0].events.iter().map(|e| e.component.as_str()).collect();
        assert_eq!(comps, ["model", "backup"]);

        // Clearing the < 24h parents does not trigger duplicate Red pages for delayed admin.
        c.0.set(D + 14 * H);
        assert!(
            a.tick(&c, &[green("a", "docker"), green("b", "reach")], &admins)
                .is_empty()
        );
        c.0.set(D + 14 * H + GROUP_SECS);
        let v = a.tick(&c, &[], &admins);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].recipient, "operator");
        assert_eq!(kinds(&v[0].events), [Kind::Green, Kind::Green]);
    }

    #[test]
    fn grouped_parent_pages_only_cover_children_eligible_for_that_recipient() {
        let c = Fake(Cell::new(12 * H));
        let mut a = alerts();
        let delayed = Recipient {
            id: "delayed",
            timing: Timing::After24Hours,
        };
        let docker = red("a", "docker", Class::Critical, false);
        let mut model = red("a", "model", Class::Critical, false);
        model.parent = Some(("a".into(), "docker".into()));
        assert!(
            a.tick(&c, &[docker], std::slice::from_ref(&delayed))
                .is_empty()
        );

        // The operator binds after both episodes are present and sees the grouped parent page.
        at(&c, 1, 8, 0);
        let admins = [delayed, ADMIN];
        let v = a.tick(&c, &[model], &admins);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].recipient, "delayed");
        assert_eq!(kinds(&v[0].events), [Kind::MorningFirst]);
        c.0.set(c.now() + GROUP_SECS);
        let v = a.tick(&c, &[], &admins);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].recipient, ADMIN.id);
        assert_eq!(kinds(&v[0].events), [Kind::Red]);
        assert_eq!(v[0].events[0].component, "docker");
        assert_eq!(v[0].events[0].children, 1);

        // Only Docker is 24 hours old when the delayed recipient gets its grouped page.
        at(&c, 1, 12, 0);
        assert!(a.tick(&c, &[], &admins).is_empty());
        c.0.set(c.now() + GROUP_SECS);
        let v = a.tick(&c, &[], &admins);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].recipient, "delayed");
        assert_eq!(kinds(&v[0].events), [Kind::Red]);
        assert_eq!(v[0].events[0].component, "docker");
        assert_eq!(v[0].events[0].children, 0);

        at(&c, 2, 8, 0);
        let v = a.tick(&c, &[], &admins);
        assert_eq!(v.len(), 2);
        for notice in v {
            let model = notice.events.iter().find(|e| e.component == "model").unwrap();
            let expected = if notice.recipient == "delayed" {
                Kind::Red
            } else {
                Kind::StillRed
            };
            assert_eq!(model.kind, expected, "{}", notice.recipient);
        }
    }

    #[test]
    fn grouped_parent_page_suppresses_duplicate_child_page_after_recovery_and_restart() {
        let c = Fake(Cell::new(0));
        for restart in [false, true] {
            at(&c, 0, 12, 0);
            let mut a = alerts();
            let docker = red("a", "docker", Class::Critical, false);
            let mut model = red("a", "model", Class::Critical, false);
            model.parent = Some(("a".into(), "docker".into()));
            let v = tick(&mut a, &c, &[docker.clone(), model.clone()]);
            assert_eq!(kinds(&v), [Kind::Red]);
            assert_eq!(v[0].component, "docker");
            assert_eq!(v[0].children, 1);

            if restart {
                let store = crate::store::Store::in_memory().unwrap();
                store.save_fleet_alerts(&a).unwrap();
                a = store.load_fleet_alerts(a.cfg).unwrap();
            }

            // The first observation round can report Docker's recovery after a restart.
            at(&c, 0, 14, 0);
            let v = tick(&mut a, &c, &[green("a", "docker"), model.clone()]);
            assert_eq!(kinds(&v), [Kind::Green], "restart={restart}");
            assert_eq!(v[0].component, "docker");

            // Clearing the child ends the covered episode. Its next red gets a first page.
            at(&c, 0, 15, 0);
            tick(&mut a, &c, &[green("a", "model")]);
            at(&c, 0, 16, 0);
            let v = tick(&mut a, &c, &[model]);
            assert_eq!(kinds(&v), [Kind::Red], "restart={restart}");
            assert_eq!(v[0].component, "model");
        }
    }

    #[test]
    fn morning_records_covered_children_as_paged_so_parent_recovery_never_duplicates_red() {
        let c = Fake(Cell::new(12 * H));
        let mut a = alerts();
        let docker = red("a", "docker", Class::Critical, false);
        let mut model = red("a", "model", Class::Critical, false);
        model.parent = Some(("a".into(), "docker".into()));
        let v = tick(&mut a, &c, &[docker.clone(), model.clone()]);
        assert_eq!(kinds(&v), [Kind::Red]);
        assert_eq!(v[0].component, "docker");
        assert_eq!(v[0].children, 1);

        at(&c, 1, 8, 0);
        let v = tick(&mut a, &c, &[docker, model]);
        assert_eq!(kinds(&v), [Kind::MorningFirst, Kind::StillRed, Kind::StillRed]);

        at(&c, 1, 10, 0);
        let v = tick(&mut a, &c, &[green("a", "docker")]);
        assert_eq!(kinds(&v), [Kind::Green]);
        assert_eq!(v[0].component, "docker");

        // Also check quiet-hours 24h child under < 24h parent delivered first via morning digest.
        let delayed = [Recipient {
            id: "delayed",
            timing: Timing::After24Hours,
        }];
        let mut a2 = alerts();
        at(&c, 0, 6, 30);
        let mut child = red("a", "model", Class::Critical, false);
        child.parent = Some(("a".into(), "docker".into()));
        assert!(a2.tick(&c, &[child], &delayed).is_empty());
        at(&c, 0, 8, 0);
        assert_eq!(a2.tick(&c, &[], &delayed).len(), 1);
        at(&c, 1, 5, 0);
        assert!(a2.tick(&c, &[red("a", "docker", Class::Critical, false)], &delayed).is_empty());
        at(&c, 1, 6, 30);
        assert!(a2.tick(&c, &[], &delayed).is_empty());
        at(&c, 1, 8, 0);
        let v = a2.tick(&c, &[], &delayed);
        assert_eq!(v.len(), 1);
        assert_eq!(kinds(&v[0].events), [Kind::MorningFirst, Kind::Red]);
        assert!(v[0].events[0].fresh);
        assert_eq!(v[0].events[1].component, "model");
        at(&c, 1, 10, 0);
        assert!(a2.tick(&c, &[green("a", "docker")], &delayed).is_empty());
        c.0.set(c.now() + GROUP_SECS);
        assert!(a2.tick(&c, &[], &delayed).is_empty());
    }
}
