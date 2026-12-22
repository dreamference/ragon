//! The primary's own overlay peer (REMOTE_ACCESS §§0, 3). The native setup orchestrator
//! supplies its local management client and persists the confirmed label in remote.json.
use std::path::Path;
use std::time::{Duration, Instant};

use super::Bundle;

struct LocalInventory<'a, T> {
    transport: &'a mut T,
    token: &'a str,
}

impl<T: ragon_remote_node::management::Transport> LocalInventory<'_, T> {
    fn one_use_key(&mut self, name: &str) -> Result<String, String> {
        use ragon_remote_node::management::{SETUP_KEY_MINUTES, setup_key};
        setup_key(self.transport, self.token, name, SETUP_KEY_MINUTES, false)
            .map_err(|_| "Could not mint the node's one-time setup key.".into())
    }

    fn peer_names(&mut self) -> Result<Vec<(String, String)>, String> {
        #[derive(serde::Deserialize)]
        struct Entry {
            name: String,
            dns_label: String,
        }
        // The display inventory skips malformed rows. An ownership decision must see a
        // complete inventory; dropping one row could turn an uncertain answer into absence.
        let (status, json) = self.transport.request("GET", "/api/peers", None, Some(self.token));
        if status != 200 {
            return Err("Management did not answer the peer inventory.".into());
        }
        let entries: Vec<Entry> = serde_json::from_str(&json).map_err(|_| "Incomplete management peer inventory.")?;
        Ok(entries.into_iter().map(|p| (p.name, p.dns_label)).collect())
    }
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

fn poll(
    management: &mut LocalInventory<'_, impl ragon_remote_node::management::Transport>,
    name: &str,
    wait: Duration,
) -> Assignment {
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
    transport: &mut impl ragon_remote_node::management::Transport,
    token: &str,
    state: &Path,
    bundle: &Bundle,
    previously_enrolled: bool,
    check_pending: bool,
    client: &reqwest::Client,
) -> Result<Confirmation, String> {
    let runtime = tokio::runtime::Handle::current();
    ensure_with(
        &mut LocalInventory { transport, token },
        bundle,
        previously_enrolled,
        check_pending,
        Duration::from_secs(30),
        |material| runtime.block_on(super::join_primary_peer(state, material, client)),
    )
}

fn ensure_with(
    management: &mut LocalInventory<'_, impl ragon_remote_node::management::Transport>,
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
        && expected != format!("{}{}.{domain}", ragon_node_locator::OVERLAY_PREFIX, bundle.node)
    {
        return Err("A new primary peer must use the node's default overlay name.".into());
    }
    if previously_enrolled || check_pending {
        match poll(management, name, wait) {
            Assignment::Named(label) if label == expected => {
                return Ok(Confirmation::Confirmed(expected));
            }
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

    fn peer(name: &str, label: &str) -> (String, String) {
        (name.to_string(), label.to_string())
    }

    #[test]
    fn dns_name_accepts_only_dotted_ldh_labels_within_the_length_limits() {
        assert!(dns_name("ragon-1.overlay.example"));
        assert!(!dns_name("single"));
        assert!(!dns_name("a..b"));
        assert!(!dns_name("-a.example"));
        assert!(!dns_name("a-.example"));
        assert!(!dns_name("a_b.example"));
        assert!(!dns_name(&format!("{}.example", "a".repeat(64))));
        assert!(dns_name(&format!("{}.example", "a".repeat(63))));
        assert!(!dns_name(&format!("{}.{}", "a".repeat(63).repeat(2), "b".repeat(63).repeat(2))));
    }

    #[test]
    fn assignment_names_one_exact_peer_and_is_uncertain_on_any_ambiguity() {
        let wanted = "ragon-1";
        assert!(matches!(assignment(&[], wanted), Assignment::Absent));
        let other = peer("other", "other.overlay.example");
        assert!(matches!(assignment(&[other.clone()], wanted), Assignment::Absent));
        // Case and one trailing dot are normalised; the label comes back lower case.
        match assignment(&[other.clone(), peer("RAGON-1", "Ragon-1.Overlay.Example.")], wanted) {
            Assignment::Named(label) => assert_eq!(label, "ragon-1.overlay.example"),
            _ => panic!("expected a named peer"),
        }
        // Two peers with the wanted name.
        let twice = [peer("ragon-1", "ragon-1.a.example"), peer("ragon-1", "ragon-1-b.a.example")];
        assert!(matches!(assignment(&twice, wanted), Assignment::Uncertain));
        // Another peer already holds the wanted DNS label.
        let taken = [peer("impostor", "ragon-1.overlay.example")];
        assert!(matches!(assignment(&taken, wanted), Assignment::Uncertain));
        // A blank or padded name, or a label that is no DNS name, makes the whole read uncertain.
        for bad in [peer("", "x.example"), peer(" ragon-1", "ragon-1.example"), peer("ragon-1", "nodot")] {
            assert!(matches!(assignment(&[bad], wanted), Assignment::Uncertain));
        }
    }

    #[test]
    fn primary_spends_one_local_key_then_retains_the_confirmed_peer_on_rerun() {
        struct Inventory {
            keys: u8,
            reads: VecDeque<String>,
        }
        impl ragon_remote_node::management::Transport for Inventory {
            fn request(&mut self, method: &str, path: &str, body: Option<&str>, token: Option<&str>) -> (u16, String) {
                assert_eq!(token, Some("fixture"));
                match (method, path) {
                    ("POST", "/api/setup-keys") => {
                        let body: serde_json::Value = serde_json::from_str(body.unwrap()).unwrap();
                        assert_eq!(body["type"], "one-off");
                        assert_eq!(body["usage_limit"], 1);
                        assert_eq!(body["expires_in"], 600);
                        self.keys += 1;
                        (200, serde_json::json!({"key":"fixture-key"}).to_string())
                    }
                    ("GET", "/api/peers") => (200, self.reads.pop_front().unwrap()),
                    _ => panic!("unexpected management request"),
                }
            }
        }
        let id = "46ee56d8-a3cf-4455-9cb4-e8cdccf57d6a";
        let name = format!("ragon-{id}");
        for domain in ["netbird.selfhosted", "overlay.example"] {
            let label = format!("{name}.{domain}");
            let bundle = Bundle {
                node: id.into(),
                overlay_name: label.clone(),
                overlay_domain: domain.into(),
                ..Default::default()
            };
            let row = serde_json::json!([{"name":name, "dns_label":label}]).to_string();
            let mut transport = Inventory {
                keys: 0,
                reads: VecDeque::from([row.clone(), row, "[{}]".into()]),
            };
            let mut inventory = LocalInventory {
                transport: &mut transport,
                token: "fixture",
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
            assert_eq!(transport.keys, 1);
        }
    }
}
