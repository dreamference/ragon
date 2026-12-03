//! The five alert kinds of Admin mode (specs/DREAMFERENCE_RAGON_ADMIN_UI.md row A36, RQ-20.1,
//! RQ-34.2): node down, disk nearly full, memory pressure, failed backup, failed update. The node's
//! probe items give the first three; a backup or update outcome is a fact the caller passes in.
//! Pure functions, no clock and no host: the web crate's `admin/alerts.rs` keeps the same kind ids.

use crate::{Item, State};

/// The kinds, in the order the dashboard shows them.
pub const KINDS: [&str; 5] = [
    "node-down",
    "disk-full",
    "memory-pressure",
    "backup-failed",
    "update-failed",
];

/// One active alert on one node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub kind: &'static str,
    pub node: String,
    pub detail: String,
}

fn bad(state: State) -> bool {
    matches!(state, State::Degraded | State::Down)
}

/// The alerts a node's probe items raise. `unknown` and `off` never raise one (§4.1: a probe that
/// could not run is not a finding).
pub fn from_items(node: &str, items: &[Item]) -> Vec<Alert> {
    let mut out = Vec::new();
    let mut push = |kind: &'static str, item: &Item| {
        out.push(Alert { kind, node: node.into(), detail: item.detail.clone() });
    };
    if let Some(i) = items.iter().find(|i| i.name == "liveness" && i.state == State::Down) {
        push(KINDS[0], i);
    }
    if let Some(i) = items.iter().find(|i| i.name.starts_with("disk:") && bad(i.state)) {
        push(KINDS[1], i);
    }
    if let Some(i) = items
        .iter()
        .find(|i| (i.name == "psi" || i.name == "mem_available") && bad(i.state))
    {
        push(KINDS[2], i);
    }
    out
}

/// A failed backup or update the node reported: `ok == false` raises it.
pub fn from_outcome(node: &str, kind: &'static str, ok: bool, detail: &str) -> Option<Alert> {
    let known = kind == KINDS[3] || kind == KINDS[4];
    (known && !ok).then(|| Alert { kind, node: node.into(), detail: detail.into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Weight;

    fn item(name: &str, state: State) -> Item {
        Item::new(name, state, Weight::Node, "d")
    }

    #[test]
    fn items_raise_the_three_probe_kinds() {
        let items = [
            item("liveness", State::Down),
            item("disk:/home", State::Degraded),
            item("psi", State::Down),
        ];
        let kinds: Vec<_> = from_items("n1", &items).iter().map(|a| a.kind).collect();
        assert_eq!(kinds, ["node-down", "disk-full", "memory-pressure"]);
    }

    #[test]
    fn unknown_off_and_ok_raise_nothing() {
        let items = [
            item("liveness", State::Ok),
            item("disk:/", State::Unknown),
            item("psi", State::Off),
            item("mem_available", State::Ok),
        ];
        assert!(from_items("n1", &items).is_empty());
    }

    #[test]
    fn outcomes_raise_only_their_two_kinds_when_failed() {
        assert!(from_outcome("n", "backup-failed", true, "").is_none());
        assert!(from_outcome("n", "disk-full", false, "").is_none());
        assert_eq!(from_outcome("n", "update-failed", false, "x").unwrap().kind, "update-failed");
    }
}
