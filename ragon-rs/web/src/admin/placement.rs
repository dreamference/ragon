//! Placement for Admin mode (row A47, ADMIN_UI §9 `placement.show` and `placement.set`, RQ-46.1,
//! RQ-46.2): per node "accepts sessions", "reserved for a user or group" and "drained", and the
//! reason each recent task went where it did.
//!
//! The decision mirrors `dreamference/node/group_endpoint/placement.py` (SINGLE_ENDPOINT §2.1 to
//! §2.3) and adds the three rules that row does not have yet: drained, not accepting and
//! reserved. Until SINGLE_ENDPOINT stores those rules this module is their stand-in: the facts
//! come through [`PlacementStore`] (one seam; tests plug a mock) and the reason of every outcome is
//! a code that names the rule that decided it. Pure: no I/O, no clock.

use std::collections::HashMap;

use serde_json::Value;
use serde_json::json;

use super::seams::Directory;

/// Seconds a task waits on a busy holder before it moves (SINGLE_ENDPOINT §2.1).
pub const BUSY_HOLDER_WAIT_S: f64 = 5.0;
/// A batch task that has waited this long counts as interactive (§2.3).
pub const BATCH_PROMOTION_S: f64 = 60.0;
/// From this many sessions one seat is kept for typing: batch cannot take the last one.
pub const RESERVE_MIN_SESSIONS: u32 = 3;
/// Longest group or user name a rule may carry.
pub const NAME_MAX: usize = 64;

/// Whom a node is reserved for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reserved {
    Group(String),
    User(String),
}

/// The stored rule of one node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub accepts: bool,
    pub reserved_for: Option<Reserved>,
}

impl Default for Rule {
    fn default() -> Rule {
        Rule { accepts: true, reserved_for: None }
    }
}

/// What the primary knows of one node at the moment of a decision.
#[derive(Clone, Debug)]
pub struct NodeFacts {
    pub id: String,
    pub name: String,
    pub rule: Rule,
    pub drained: bool,
    pub healthy: bool,
    pub sessions_total: u32,
    pub sessions_busy: u32,
    pub lru_age_s: Option<f64>,
    pub ttft_ms: Option<f64>,
    pub models: Vec<String>,
    pub max_context: u64,
}

impl NodeFacts {
    fn free(&self) -> u32 {
        self.sessions_total.saturating_sub(self.sessions_busy)
    }
}

/// One task to place.
#[derive(Clone, Debug)]
pub struct Task {
    pub key: String,
    pub user: String,
    pub groups: Vec<String>,
    pub model: String,
    pub tokens: u64,
    pub interactive: bool,
    pub waited_s: f64,
    pub holder_wait_s: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Sticky,
    New,
    Moved,
    Wait,
    Queue,
    Refuse,
}

/// The rule that decided the outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Holder,
    HolderBusy,
    BestScore,
    HolderUnavailable,
    NoSeat,
    ModelNotFound,
    ContextTooLong,
    NoNodeAllowed,
}

/// Why one node was left out of a decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    Unhealthy,
    Drained,
    NotAccepting,
    Reserved,
    WrongModel,
    TooLong,
    Full,
}

impl Skip {
    /// A rule of the operator that stays until changed (as opposed to a state that passes).
    fn standing(self) -> bool {
        matches!(self, Skip::NotAccepting | Skip::Reserved)
    }
}

/// A decision with its reasons.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub action: Action,
    pub node: Option<String>,
    pub why: Why,
    pub wait_s: f64,
    /// Every node left out, by node id, with the first rule that left it out.
    pub skipped: Vec<(String, Skip)>,
}

/// A recorded placement of a recent task.
#[derive(Clone, Debug)]
pub struct Recorded {
    pub key: String,
    pub placed: Placed,
}

/// The facts and the stored rules; SINGLE_ENDPOINT owns the real one.
pub trait PlacementStore: Send + Sync {
    fn nodes(&self) -> Vec<NodeFacts>;
    fn recent(&self) -> Vec<Recorded>;
    fn set_rule(&self, node: &str, rule: Rule) -> Result<(), String>;
    /// Group names that exist (for `reservedFor`).
    fn groups(&self) -> Vec<String>;
}

/// Why `placement.set` refused its inputs, as a key of [`text`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetError {
    UnknownNode,
    BadAccepts,
    BadReserved,
    UnknownGroup,
    UnknownUser,
    Store,
}

impl SetError {
    pub fn key(self) -> &'static str {
        match self {
            SetError::UnknownNode => "admin.placement.err.unknownNode",
            SetError::BadAccepts => "admin.placement.err.badAccepts",
            SetError::BadReserved => "admin.placement.err.badReserved",
            SetError::UnknownGroup => "admin.placement.err.unknownGroup",
            SetError::UnknownUser => "admin.placement.err.unknownUser",
            SetError::Store => "admin.placement.err.store",
        }
    }
}

fn interactive(task: &Task) -> bool {
    task.interactive || task.waited_s >= BATCH_PROMOTION_S
}

fn permitted(rule: &Rule, task: &Task) -> bool {
    match &rule.reserved_for {
        None => true,
        Some(Reserved::User(user)) => *user == task.user,
        Some(Reserved::Group(group)) => task.groups.iter().any(|g| g == group),
    }
}

/// The first rule that leaves the node out for this task, or None when it may take it.
fn gate(node: &NodeFacts, task: &Task) -> Option<Skip> {
    if !node.healthy {
        return Some(Skip::Unhealthy);
    }
    if node.drained {
        return Some(Skip::Drained);
    }
    if !node.rule.accepts {
        return Some(Skip::NotAccepting);
    }
    if !permitted(&node.rule, task) {
        return Some(Skip::Reserved);
    }
    if !node.models.iter().any(|m| *m == task.model) {
        return Some(Skip::WrongModel);
    }
    if node.max_context < task.tokens {
        return Some(Skip::TooLong);
    }
    None
}

fn has_seat(node: &NodeFacts, task: &Task) -> bool {
    let needed = if !interactive(task) && node.sessions_total >= RESERVE_MIN_SESSIONS { 2 } else { 1 };
    node.free() >= needed
}

fn score(node: &NodeFacts) -> (i64, f64, f64, String) {
    (
        -i64::from(node.free()),
        -node.lru_age_s.unwrap_or(f64::INFINITY),
        node.ttft_ms.unwrap_or(f64::INFINITY),
        node.id.clone(),
    )
}

fn better(a: &NodeFacts, b: &NodeFacts) -> bool {
    let (x, y) = (score(a), score(b));
    x.0.cmp(&y.0).then(x.1.total_cmp(&y.1)).then(x.2.total_cmp(&y.2)).then(x.3.cmp(&y.3)).is_lt()
}

/// Chooses a node for a task and says which rule decided it. `table` is the sticky table, key to
/// node id.
pub fn place(task: &Task, nodes: &[NodeFacts], table: &HashMap<String, String>) -> Placed {
    let mut skipped: Vec<(String, Skip)> = Vec::new();
    let mut candidates: Vec<&NodeFacts> = Vec::new();
    for node in nodes {
        match gate(node, task) {
            Some(skip) => skipped.push((node.id.clone(), skip)),
            None if !has_seat(node, task) => skipped.push((node.id.clone(), Skip::Full)),
            None => candidates.push(node),
        }
    }
    let out = |action, node: Option<&str>, why, wait_s, skipped| Placed {
        action,
        node: node.map(str::to_string),
        why,
        wait_s,
        skipped,
    };
    // No node could ever serve the model or the length, whatever the rules say.
    let serving: Vec<&NodeFacts> = nodes.iter().filter(|n| n.models.iter().any(|m| *m == task.model)).collect();
    if serving.is_empty() {
        return out(Action::Refuse, None, Why::ModelNotFound, 0.0, skipped);
    }
    if serving.iter().all(|n| n.max_context < task.tokens) {
        return out(Action::Refuse, None, Why::ContextTooLong, 0.0, skipped);
    }
    // Every node that could serve it is out by a standing rule: waiting would never help.
    let fits: Vec<&&NodeFacts> = serving.iter().filter(|n| n.max_context >= task.tokens).collect();
    let standing = |n: &NodeFacts| skipped.iter().any(|(id, s)| *id == n.id && s.standing());
    if fits.iter().all(|n| standing(n)) {
        return out(Action::Refuse, None, Why::NoNodeAllowed, 0.0, skipped);
    }
    let holder_id = table.get(&task.key);
    if let Some(holder) = holder_id.and_then(|id| nodes.iter().find(|n| n.id == *id))
        && gate(holder, task).is_none()
    {
        if has_seat(holder, task) {
            return out(Action::Sticky, Some(&holder.id), Why::Holder, 0.0, skipped);
        }
        let remaining = BUSY_HOLDER_WAIT_S - task.holder_wait_s;
        if remaining > 0.0 {
            return out(Action::Wait, Some(&holder.id), Why::HolderBusy, remaining, skipped);
        }
    }
    let mut best: Option<&NodeFacts> = None;
    for node in candidates {
        if best.is_none_or(|b| better(node, b)) {
            best = Some(node);
        }
    }
    match best {
        None => out(Action::Queue, None, Why::NoSeat, 0.0, skipped),
        Some(node) if holder_id.is_some() => out(Action::Moved, Some(&node.id), Why::HolderUnavailable, 0.0, skipped),
        Some(node) => out(Action::New, Some(&node.id), Why::BestScore, 0.0, skipped),
    }
}

// Every sentence of this page, in one place (A3's table takes the keys over in one step).

pub fn why_key(why: Why) -> &'static str {
    match why {
        Why::Holder => "admin.placement.why.holder",
        Why::HolderBusy => "admin.placement.why.holderBusy",
        Why::BestScore => "admin.placement.why.bestScore",
        Why::HolderUnavailable => "admin.placement.why.holderUnavailable",
        Why::NoSeat => "admin.placement.why.noSeat",
        Why::ModelNotFound => "admin.placement.why.modelNotFound",
        Why::ContextTooLong => "admin.placement.why.contextTooLong",
        Why::NoNodeAllowed => "admin.placement.why.noNodeAllowed",
    }
}

pub fn skip_key(skip: Skip) -> &'static str {
    match skip {
        Skip::Unhealthy => "admin.placement.skip.unhealthy",
        Skip::Drained => "admin.placement.skip.drained",
        Skip::NotAccepting => "admin.placement.skip.notAccepting",
        Skip::Reserved => "admin.placement.skip.reserved",
        Skip::WrongModel => "admin.placement.skip.wrongModel",
        Skip::TooLong => "admin.placement.skip.tooLong",
        Skip::Full => "admin.placement.skip.full",
    }
}

/// English source of a key.
pub fn text(key: &str) -> &'static str {
    match key {
        "admin.placement.why.holder" => "It went back to the node that already holds its session.",
        "admin.placement.why.holderBusy" => "Its node is busy, so it waits a few seconds for a seat there.",
        "admin.placement.why.bestScore" => "It went to the node with the most free sessions.",
        "admin.placement.why.holderUnavailable" => "Its node could not take it, so it moved to the best other node.",
        "admin.placement.why.noSeat" => "No node had a free seat, so it waits in the queue.",
        "admin.placement.why.modelNotFound" => "No node serves the model it asked for.",
        "admin.placement.why.contextTooLong" => "It is longer than any node serving its model can take.",
        "admin.placement.why.noNodeAllowed" => "Every node that could serve it is closed to this user by a placement rule.",
        "admin.placement.skip.unhealthy" => "not healthy",
        "admin.placement.skip.drained" => "drained",
        "admin.placement.skip.notAccepting" => "does not accept sessions",
        "admin.placement.skip.reserved" => "reserved for someone else",
        "admin.placement.skip.wrongModel" => "does not serve the model",
        "admin.placement.skip.tooLong" => "its context is too short",
        "admin.placement.skip.full" => "no free seat",
        "admin.placement.err.unknownNode" => "That node is not in the group.",
        "admin.placement.err.badAccepts" => "Say whether the node accepts sessions: yes or no.",
        "admin.placement.err.badReserved" => "Reserve a node for one group or one user, by name.",
        "admin.placement.err.unknownGroup" => "That group does not exist.",
        "admin.placement.err.unknownUser" => "That user does not exist.",
        "admin.placement.err.store" => "The placement rule could not be saved.",
        _ => "",
    }
}

fn placed_json(placed: &Placed, names: &HashMap<&str, &str>) -> Value {
    let name = |id: &str| names.get(id).copied().unwrap_or(id).to_string();
    json!({
        "action": format!("{:?}", placed.action).to_lowercase(),
        "node": placed.node.as_deref().map(name),
        "why": why_key(placed.why),
        "text": text(why_key(placed.why)),
        "waitSeconds": placed.wait_s,
        "skipped": placed.skipped.iter().map(|(id, skip)| json!({
            "node": name(id), "why": skip_key(*skip), "text": text(skip_key(*skip)),
        })).collect::<Vec<_>>(),
    })
}

fn reserved_json(rule: &Rule) -> Value {
    match &rule.reserved_for {
        None => Value::Null,
        Some(Reserved::Group(name)) => json!({ "kind": "group", "name": name }),
        Some(Reserved::User(name)) => json!({ "kind": "user", "name": name }),
    }
}

/// The result of `placement.show`: per node the stored rule and the drain, and the reason of every
/// recent placement. Node ids never leave: people see names.
pub fn show(store: &dyn PlacementStore) -> Value {
    let nodes = store.nodes();
    let names: HashMap<&str, &str> = nodes.iter().map(|n| (n.id.as_str(), n.name.as_str())).collect();
    let rows: Vec<Value> = nodes
        .iter()
        .map(|n| {
            json!({
                "node": n.name,
                "accepts": n.rule.accepts,
                "reservedFor": reserved_json(&n.rule),
                "drained": n.drained,
            })
        })
        .collect();
    let recent: Vec<Value> = store
        .recent()
        .iter()
        .map(|r| {
            let mut value = placed_json(&r.placed, &names);
            value["task"] = json!(r.key);
            value
        })
        .collect();
    json!({ "nodes": rows, "recent": recent })
}

fn clean_name(value: &Value) -> Option<String> {
    let name = value.as_str()?.trim();
    (!name.is_empty() && name.chars().count() <= NAME_MAX && !name.chars().any(char::is_control)).then(|| name.to_string())
}

/// Checks the inputs of `placement.set` and stores the rule. `reservedFor` is `{"group": name}` or
/// `{"user": name}`; a group must exist and a user must be known to the directory.
pub fn set(store: &dyn PlacementStore, directory: &dyn Directory, inputs: &Value) -> Result<Value, SetError> {
    let node_name = inputs.get("node").and_then(Value::as_str).ok_or(SetError::UnknownNode)?;
    let node = store.nodes().into_iter().find(|n| n.name == node_name).ok_or(SetError::UnknownNode)?;
    let accepts = inputs.get("accepts").and_then(Value::as_bool).ok_or(SetError::BadAccepts)?;
    let reserved_for = match inputs.get("reservedFor") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) if map.len() == 1 => {
            if let Some(group) = map.get("group") {
                let group = clean_name(group).ok_or(SetError::BadReserved)?;
                if !store.groups().contains(&group) {
                    return Err(SetError::UnknownGroup);
                }
                Some(Reserved::Group(group))
            } else if let Some(user) = map.get("user") {
                let user = clean_name(user).ok_or(SetError::BadReserved)?;
                directory.role_of(&user).ok_or(SetError::UnknownUser)?;
                Some(Reserved::User(user))
            } else {
                return Err(SetError::BadReserved);
            }
        }
        Some(_) => return Err(SetError::BadReserved),
    };
    let rule = Rule { accepts, reserved_for };
    store.set_rule(&node.id, rule.clone()).map_err(|_| SetError::Store)?;
    Ok(json!({ "node": node.name, "accepts": rule.accepts, "reservedFor": reserved_json(&rule) }))
}
