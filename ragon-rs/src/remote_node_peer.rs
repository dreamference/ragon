//! The primary's own overlay peer (REMOTE_ACCESS §§0, 3). The native setup orchestrator
//! supplies its local management client and persists the confirmed label in remote.json.
use std::path::Path;
use std::time::{Duration, Instant};

use super::Bundle;

/// Both operations use the node's local control plane. A failed or malformed inventory is
/// an error, never an empty inventory. Only a definitely absent peer may be enrolled again.
pub trait Management {
    fn one_use_key(&mut self, name: &str) -> Result<String, String>;
    fn peer_names(&mut self) -> Result<Vec<(String, String)>, String>;
}

#[derive(Debug, PartialEq, Eq)]
enum Assignment {
    Absent,
    Named(String),
    Uncertain,
}

fn dns_name(name: &str) -> bool {
    name.len() <= 253
        && name.contains('.')
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

fn assignment(peers: &[(String, String)], wanted: &str) -> Assignment {
    let mut found = None;
    for (name, label) in peers {
        let label = label.strip_suffix('.').unwrap_or(label);
        if name.is_empty() || name.trim() != name || !dns_name(label) {
            return Assignment::Uncertain;
        }
        if name.eq_ignore_ascii_case(wanted) {
            if found.is_some() {
                return Assignment::Uncertain;
            }
            found = Some(label.to_ascii_lowercase());
        } else if label.split('.').next().is_some_and(|s| s.eq_ignore_ascii_case(wanted)) {
            return Assignment::Uncertain;
        }
    }
    found.map_or(Assignment::Absent, Assignment::Named)
}

fn poll(management: &mut impl Management, name: &str, wait: Duration) -> Assignment {
    let deadline = Instant::now() + wait;
    loop {
        let answer = management.peer_names().map(|p| assignment(&p, name));
        match answer {
            Ok(Assignment::Named(label)) => return Assignment::Named(label),
            Ok(Assignment::Uncertain) => return Assignment::Uncertain,
            result if Instant::now() >= deadline => return result.unwrap_or(Assignment::Uncertain),
            _ => std::thread::sleep(Duration::from_secs(2).min(deadline.saturating_duration_since(Instant::now()))),
        }
    }
}

/// Which ownership evidence setup should write. An unavailable inventory preserves a previously
/// confirmed name; a known mismatch or absence withdraws it until a later confirmation.
#[derive(Debug, PartialEq, Eq)]
pub enum Confirmation {
    Confirmed(String),
    Pending(String),
    Unavailable,
}

/// Run from the launcher's blocking worker. `bundle` contains the local CA, management URL,
/// node ID and intended overlay name (the retained name on a repeat setup). The control
/// plane mints the one-time key only if the peer needs to join. Existing keys are preserved.
pub fn ensure(
    management: &mut impl Management,
    state: &Path,
    bundle: &Bundle,
    previously_enrolled: bool,
    check_pending: bool,
    client: &reqwest::Client,
) -> Result<Confirmation, String> {
    let runtime = tokio::runtime::Handle::current();
    ensure_with(
        management,
        bundle,
        previously_enrolled,
        check_pending,
        Duration::from_secs(30),
        |material| runtime.block_on(super::join_primary_peer(state, material, client)),
    )
}

fn ensure_with(
    management: &mut impl Management,
    bundle: &Bundle,
    previously_enrolled: bool,
    check_pending: bool,
    wait: Duration,
    mut install: impl FnMut(&Bundle) -> Result<(), String>,
) -> Result<Confirmation, String> {
    let expected = bundle.overlay_name.trim_end_matches('.').to_ascii_lowercase();
    let (name, domain) = expected.split_once('.').ok_or("Missing overlay domain.")?;
    let own = super::Node {
        node: bundle.node.clone(),
        remote: expected.clone(),
        ..Default::default()
    };
    if !super::is_node_id(&bundle.node)
        || !dns_name(&expected)
        || !own.overlay_name_is_its_own()
        || !domain.eq_ignore_ascii_case(&bundle.overlay_domain)
    {
        return Err("The requested overlay name does not belong to this node.".into());
    }
    if !previously_enrolled
        && !check_pending
        && expected
            != format!(
                "{}{}.netbird.selfhosted",
                ragon_node_locator::OVERLAY_PREFIX,
                bundle.node
            )
    {
        return Err("A new primary peer must use the node's default overlay name.".into());
    }
    if previously_enrolled || check_pending {
        match poll(management, name, wait) {
            Assignment::Named(label) if label == expected => return Ok(Confirmation::Confirmed(expected)),
            Assignment::Named(_) if !check_pending => return Ok(Confirmation::Pending(expected)),
            Assignment::Uncertain => return Ok(Confirmation::Unavailable),
            _ => (),
        }
    }
    let mut material = bundle.clone();
    material.overlay_name = expected.clone();
    material.setup_key = management.one_use_key(&format!("node {}", bundle.node))?;
    install(&material)?;
    Ok(match poll(management, name, wait) {
        Assignment::Named(label) if label == expected => Confirmation::Confirmed(expected),
        Assignment::Uncertain if previously_enrolled => Confirmation::Unavailable,
        _ => Confirmation::Pending(expected),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn primary_spends_one_local_key_then_retains_the_confirmed_peer_on_rerun() {
        struct Inventory {
            keys: u8,
            reads: VecDeque<Vec<(String, String)>>,
        }
        impl Management for Inventory {
            fn one_use_key(&mut self, _: &str) -> Result<String, String> {
                self.keys += 1;
                Ok("fixture-key".into())
            }
            fn peer_names(&mut self) -> Result<Vec<(String, String)>, String> {
                self.reads.pop_front().ok_or("unavailable".into())
            }
        }
        let id = "46ee56d8-a3cf-4455-9cb4-e8cdccf57d6a";
        let name = format!("ragon-{id}");
        let domain = "netbird.selfhosted";
        let label = format!("{name}.{domain}");
        let bundle = Bundle {
            node: id.into(),
            overlay_name: label.clone(),
            overlay_domain: domain.into(),
            ..Default::default()
        };
        let row = vec![(name, label.clone())];
        let mut inventory = Inventory {
            keys: 0,
            reads: VecDeque::from([row.clone(), row]),
        };
        let confirm = ensure_with(&mut inventory, &bundle, false, false, Duration::ZERO, |joined| {
            assert_eq!(joined.setup_key, "fixture-key");
            assert_eq!(joined.overlay_name, label);
            Ok(())
        })
        .unwrap();
        assert_eq!(confirm, Confirmation::Confirmed(label.clone()));
        let confirm = ensure_with(&mut inventory, &bundle, true, false, Duration::ZERO, |_| {
            panic!("already joined")
        })
        .unwrap();
        assert_eq!(confirm, Confirmation::Confirmed(label));
        let unknown = ensure_with(&mut inventory, &bundle, true, false, Duration::ZERO, |_| {
            panic!("unknown inventory")
        })
        .unwrap();
        assert_eq!(unknown, Confirmation::Unavailable);
        assert_eq!(inventory.keys, 1);
    }
}
