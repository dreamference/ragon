//! The forge's role, decided once and kept, as on Linux (ForgeService.decide_role): the first node
//! set up is the forge of record; a node that finds another node's forge of record advertised
//! becomes a mirror. A browse that misses the record later never turns a mirror into a second
//! writable forge, because the decision is kept in `state.json`.
//!
//! A native node runs the forge of record only in 0.9.11 (mirror sync is not ported yet), so a node
//! whose role is `mirror` does not start its forge: `prepare` exits with the reason as its last line,
//! and the framework shows it in the status line.

use std::path::Path;

use serde_json::{Value, json};

use crate::settings::{ROLE_MIRROR, ROLE_RECORD, write_private};

/// Another node's `_ragon-forge._tcp` record, as browsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advertised {
    pub node: String,
    pub name: String,
    pub role: String,
}

/// Reads the browse result handed to `serve --found FILE`: a JSON list of `{node, name, role}`,
/// every field a string, `node` not empty and `role` one of `record` and `mirror`. An empty list is an answer (the browse
/// found no forge); anything else that is not such a list is an error, never an empty browse,
/// so a malformed file cannot make a fresh node elect itself.
pub fn parse_found(text: &str) -> Result<Vec<Advertised>, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("the browse result is not JSON: {e}"))?;
    let list = value.as_array().ok_or("the browse result is not a list of {node, name, role}")?;
    list.iter()
        .enumerate()
        .map(|(i, entry)| {
            let field = |k: &str| {
                entry
                    .get(k)
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| format!("browse entry {i} has no string {k}"))
            };
            let a = Advertised { node: field("node")?, name: field("name")?, role: field("role")? };
            if a.node.is_empty() {
                return Err(format!("browse entry {i} has an empty node"));
            }
            // Only the two wire values: an unknown role (`recrod`, `record `) is not "no record".
            if a.role != ROLE_RECORD && a.role != ROLE_MIRROR {
                return Err(format!("browse entry {i} has the role {:?}, not record or mirror", a.role));
            }
            Ok(a)
        })
        .collect()
}

/// The role kept in `state.json`; None only when there is no file (a node never set up). A file
/// that is there but does not read, is not JSON or holds no known role is an error: deciding again
/// would write over a kept `mirror` and make a second forge of record.
pub fn kept(state: &Path) -> std::io::Result<Option<String>> {
    let text = match std::fs::read_to_string(state) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(std::io::Error::new(e.kind(), format!("{} does not read: {e}", state.display()))),
    };
    let role = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.get("role").and_then(Value::as_str).map(str::to_string))
        .filter(|r| r == ROLE_RECORD || r == ROLE_MIRROR);
    role.map(Some).ok_or_else(|| {
        std::io::Error::other(format!(
            "{} holds no record or mirror role; it is kept as it is (fix or remove it to decide again)",
            state.display()
        ))
    })
}

/// Decides the role once (kept in `state`), from what the browse found. Without a browse
/// (`found` is None: nothing told this node which forges the LAN advertises) a node that kept a
/// role keeps it, and a node that has none refuses: electing itself could make a second forge of
/// record beside one that already runs, and pushes would split between them. An empty browse
/// (`Some(&[])`) is an answer, as on Linux: no forge of record, so this node becomes it.
pub fn decide(state: &Path, mine: &str, found: Option<&[Advertised]>) -> std::io::Result<String> {
    if let Some(role) = kept(state)? {
        return Ok(role);
    }
    let Some(found) = found else {
        return Err(std::io::Error::other(
            "no LAN browse result was handed over (--found), so this node cannot tell whether another \
             node's forge of record runs; the forge starts once the supervisor passes the browse",
        ));
    };
    let record = found.iter().find(|a| a.role == ROLE_RECORD && !a.node.is_empty() && a.node != mine);
    let value = match record {
        Some(r) => json!({"role": ROLE_MIRROR, "record_node": r.node, "record_name": r.name}),
        None => json!({"role": ROLE_RECORD}),
    };
    write_private(state, &serde_json::to_string_pretty(&value).unwrap_or_default())?;
    Ok(value["role"].as_str().unwrap_or(ROLE_RECORD).to_string())
}

/// Whether this node's forge may start, and why not.
pub fn may_start(role: &str, state: &Path) -> Result<(), String> {
    if role == ROLE_RECORD {
        return Ok(());
    }
    let record = std::fs::read_to_string(state)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("record_name").and_then(Value::as_str).map(str::to_string))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "another node".to_string());
    Err(format!("not started: {record} holds the forge of record, and a mirror forge does not run on this node yet"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_malformed_browse_is_an_error_and_an_empty_list_an_answer() {
        assert_eq!(super::parse_found("[]").unwrap(), []);
        let ok = super::parse_found(r#"[{"node": "a", "name": "A", "role": "record"}]"#).unwrap();
        assert_eq!(ok[0].role, "record");
        for bad in [
            "",
            "{}",
            r#"{"node": "a"}"#,
            "null",
            r#"[{"node": "a", "role": "record"}]"#,
            r#"[{"name": "A", "role": "record"}]"#,
            r#"[{"node": "", "name": "A", "role": "record"}]"#,
            r#"[{"node": "a", "name": "A", "role": 1}]"#,
            r#"[{"node": "a", "name": "A", "role": "recrod"}]"#,
            r#"[{"node": "a", "name": "A", "role": "record "}]"#,
            r#"[{"node": "a", "name": "A", "role": ""}]"#,
            r#"["a"]"#,
        ] {
            assert!(super::parse_found(bad).is_err(), "{bad:?} must not read as a browse");
        }
    }

    #[test]
    fn a_state_file_that_does_not_read_is_never_decided_over() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.json");
        for bad in [&b"{\"role\": \"mir"[..], b"{}", b"{\"role\": \"recrod\"}", b"\xff\xfe"] {
            std::fs::write(&state, bad).unwrap();
            assert!(super::decide(&state, "me", Some(&[][..])).is_err(), "{bad:?}");
            assert_eq!(std::fs::read(&state).unwrap(), bad, "the file stays as it was");
        }
    }

    #[test]
    fn without_a_browse_a_fresh_node_refuses_and_a_kept_role_stays() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.json");
        let err = super::decide(&state, "win", None).unwrap_err().to_string();
        assert!(err.contains("browse"), "{err}");
        assert!(!state.exists());
        super::decide(&state, "win", Some(&[][..])).unwrap();
        assert_eq!(super::decide(&state, "win", None).unwrap(), super::ROLE_RECORD);
    }

    use super::*;

    fn rec(node: &str, role: &str) -> Advertised {
        Advertised { node: node.into(), name: format!("{node}-name"), role: role.into() }
    }

    #[test]
    fn the_first_node_is_the_record_and_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.json");
        assert_eq!(decide(&state, "me", Some(&[][..])).unwrap(), "record");
        // A record seen later never changes a kept decision.
        assert_eq!(decide(&state, "me", Some(&[rec("other", "record")][..])).unwrap(), "record");
        assert!(may_start("record", &state).is_ok());
    }

    #[test]
    fn another_record_makes_this_node_a_mirror_that_does_not_start() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.json");
        assert_eq!(decide(&state, "me", Some(&[rec("me", "record"), rec("other", "record")][..])).unwrap(), "mirror");
        assert_eq!(decide(&state, "me", Some(&[][..])).unwrap(), "mirror");
        let why = may_start("mirror", &state).unwrap_err();
        assert!(why.contains("other-name holds the forge of record"), "{why}");
    }

    #[test]
    fn its_own_record_or_a_mirror_elsewhere_leaves_it_the_record() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.json");
        assert_eq!(decide(&state, "me", Some(&[rec("me", "record"), rec("x", "mirror")][..])).unwrap(), "record");
    }
}
