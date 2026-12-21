//! NetBird's management API, as the node uses it (dreamference/remote/remote_control_plane.py,
//! "the management API"; spec §2 "The management token", §3, §4.4): the first setup, the node's
//! 365-day token and its renewal, one-time setup keys, the peers and revocation.
//!
//! The requests and the rules are here; the HTTPS itself is the caller's ([`Transport`]): the
//! launcher's TLS client on a node, `curl` in the integration test. Either one reaches the control
//! plane on loopback (127.0.0.1:33073, control_plane.rs) under the box's name, with the certificate checked against
//! the node's CA or the system store (spec §15), and sends the token as `Authorization: Token …`.

use ragon_supervisor::json::{self, Value};

use crate::confine::Confined;

/// The node's token lasts a year; `remote setup` renews it when run again.
pub const TOKEN_DAYS: u64 = 365;
/// The name `/api/setup` gives the one-day token it hands out.
pub const SETUP_TOKEN_NAME: &str = "setup-token";
/// The prefix of the node's own tokens' names.
pub const NODE_TOKEN_PREFIX: &str = "ragon-node-";
/// A setup key's default life, and the longest a key for a machine at another site may wait.
pub const SETUP_KEY_MINUTES: u64 = 10;
pub const SETUP_KEY_MAX_MINUTES: u64 = 24 * 60;

/// One JSON request to management. `token` goes into `Authorization: Token <token>`, never into a
/// command line. Returns the status (0 when nothing answered) and the body's text.
pub trait Transport {
    fn request(&mut self, method: &str, path: &str, body: Option<&str>, token: Option<&str>) -> (u16, String);
}

/// What went wrong, worded for the console (as the Python's `❌` lines).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub String);

/// What went wrong, in fixed words from the HTTP status alone: an answer to a setup, token or key
/// request can carry a credential, even an error or an incomplete one, so no text the server sent
/// ever reaches the console.
fn refused(what: &str, status: u16) -> Refused {
    let why = match status {
        0 => return Refused(format!("The control plane did not answer {what}")),
        200..=299 => "its answer was incomplete",
        400 | 422 => "it found the request invalid",
        401 | 403 => "the token was not accepted",
        404 => "it does not know what was asked for",
        409 | 412 => "it was already done",
        500..=599 => "it failed on its side",
        _ => "for a reason it gave",
    };
    Refused(format!("The control plane refused {what} ({status}): {why}"))
}

fn call(transport: &mut impl Transport, method: &str, path: &str, body: Option<&Value>, token: Option<&str>) -> (u16, Option<Value>) {
    let text = body.map(Value::to_json);
    let (status, raw) = transport.request(method, path, text.as_deref(), token);
    let parsed = if raw.trim().is_empty() { Some(Value::Object(Vec::new())) } else { json::parse(&raw).ok() };
    (status, parsed)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// `GET /api/instance`: Some(true) while the instance still needs its first setup, Some(false)
/// once it is set up, None when it did not answer (the caller waits and asks again).
pub fn setup_required(transport: &mut impl Transport) -> Option<bool> {
    match call(transport, "GET", "/api/instance", None, None) {
        (200, Some(body)) if matches!(body, Value::Object(_)) => Some(body.get("setup_required").is_some_and(Value::truthy)),
        _ => None,
    }
}

/// The first setup's answer: the one-day token and the owner's user id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirstSetup {
    pub token: String,
    pub user_id: String,
}

/// `POST /api/setup`: makes the instance's owner, once (the server refuses a second one). The
/// password is random, used by nobody, and kept by the caller beside the token (`owner-password`)
/// as the way back should the token ever be lost. `_confined` is the proof the first start needed:
/// whoever reaches the server first becomes its owner.
pub fn first_setup(transport: &mut impl Transport, _confined: &Confined, node_peer_name: &str, password: &str) -> Result<FirstSetup, Refused> {
    let body = Value::Object(vec![
        ("email".into(), Value::str(format!("owner@{node_peer_name}.invalid"))),
        ("password".into(), Value::str(password)),
        ("name".into(), Value::str("Ragon node")),
        ("create_pat".into(), Value::Bool(true)),
        ("pat_expire_in".into(), Value::num(1)),
    ]);
    let (status, parsed) = call(transport, "POST", "/api/setup", Some(&body), None);
    match (status, parsed.as_ref().and_then(|b| text(b, "personal_access_token")), parsed.as_ref().and_then(|b| text(b, "user_id"))) {
        (200, Some(token), Some(user_id)) => Ok(FirstSetup { token, user_id }),
        _ => Err(refused("its first setup", status)),
    }
}

/// The owner's user id, for a token whose user is not known (a renewal from a stored token).
pub fn owner_id(transport: &mut impl Transport, token: &str) -> Result<String, Refused> {
    let (status, parsed) = call(transport, "GET", "/api/users", None, Some(token));
    let owner = parsed
        .as_ref()
        .and_then(Value::as_array)
        .and_then(|users| users.iter().find(|u| u.get("role").and_then(Value::as_str) == Some("owner") && text(u, "id").is_some()))
        .and_then(|u| text(u, "id"));
    match (status, owner) {
        (200, Some(id)) => Ok(id),
        _ => Err(refused("the list of users", status)),
    }
}

/// A new 365-day token made with a valid one (`POST /api/users/<id>/tokens`), after which the
/// node's older tokens and the one-day setup token are deleted, so one is left. `today` is the
/// date in the token's name (`YYYYMMDD`).
///
/// A caller that keeps the token in a file uses [`new_token`], writes the file, and only then
/// [`prune_tokens`]: pruning deletes the token that was used to make this one.
pub fn renew_token(transport: &mut impl Transport, token: &str, user_id: &str, today: &str) -> Result<String, Refused> {
    let (plain, keep) = new_token(transport, token, user_id, today)?;
    if let Some(keep) = keep {
        prune_tokens(transport, &plain, user_id, &keep);
    }
    Ok(plain)
}

/// [`renew_token`] without the deletion: the new token and the id to keep when pruning.
pub fn new_token(transport: &mut impl Transport, token: &str, user_id: &str, today: &str) -> Result<(String, Option<String>), Refused> {
    let body = Value::Object(vec![
        ("name".into(), Value::str(format!("{NODE_TOKEN_PREFIX}{today}"))),
        ("expires_in".into(), Value::num(TOKEN_DAYS as f64)),
    ]);
    let (status, parsed) = call(transport, "POST", &format!("/api/users/{user_id}/tokens"), Some(&body), Some(token));
    let parsed = match parsed {
        Some(parsed) if status == 200 => parsed,
        _ => return Err(refused("a management token", status)),
    };
    let Some(plain) = text(&parsed, "plain_token") else {
        return Err(refused("a management token", status));
    };
    let keep = parsed.get("personal_access_token").and_then(|p| text(p, "id"));
    Ok((plain, keep))
}

/// Deletes the node's tokens other than `keep`, and the setup token. Tokens of anyone else stay.
pub fn prune_tokens(transport: &mut impl Transport, token: &str, user_id: &str, keep: &str) {
    let (status, parsed) = call(transport, "GET", &format!("/api/users/{user_id}/tokens"), None, Some(token));
    let Some(list) = parsed.as_ref().and_then(Value::as_array).filter(|_| status == 200) else {
        return;
    };
    let doomed: Vec<String> = list
        .iter()
        .filter_map(|entry| {
            let id = text(entry, "id")?;
            let name = text(entry, "name").unwrap_or_default();
            (id != keep && (name.starts_with(NODE_TOKEN_PREFIX) || name == SETUP_TOKEN_NAME)).then_some(id)
        })
        .collect();
    for id in doomed {
        let _ = call(transport, "DELETE", &format!("/api/users/{user_id}/tokens/{id}"), None, Some(token));
    }
}

/// `POST /api/setup-keys`: a one-time key, one use, `minutes` long (ten by default, a day at most),
/// no groups beyond the default; `ephemeral` makes management delete the peer ten minutes after it
/// goes offline (the off-LAN acceptance runner's).
pub fn setup_key(transport: &mut impl Transport, token: &str, name: &str, minutes: u64, ephemeral: bool) -> Result<String, Refused> {
    if minutes == 0 || minutes > SETUP_KEY_MAX_MINUTES {
        return Err(Refused(format!("A setup key lives 1 to {SETUP_KEY_MAX_MINUTES} minutes, not {minutes}")));
    }
    let body = Value::Object(vec![
        ("name".into(), Value::str(name)),
        ("type".into(), Value::str("one-off")),
        ("expires_in".into(), Value::num((minutes * 60) as f64)),
        ("auto_groups".into(), Value::Array(Vec::new())),
        ("usage_limit".into(), Value::num(1)),
        ("ephemeral".into(), Value::Bool(ephemeral)),
    ]);
    let (status, parsed) = call(transport, "POST", "/api/setup-keys", Some(&body), Some(token));
    match (status, parsed.as_ref().and_then(|b| text(b, "key"))) {
        (200, Some(key)) => Ok(key),
        _ => Err(refused("a setup key", status)),
    }
}

/// One peer of the overlay, as `remote peers` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub id: String,
    pub name: String,
    /// The overlay name (`<label>.netbird.selfhosted`).
    pub dns_label: String,
    pub connected: bool,
    pub last_seen: String,
    pub os: String,
}

/// `GET /api/peers`: every peer, or None when management did not answer.
pub fn peers(transport: &mut impl Transport, token: &str) -> Option<Vec<Peer>> {
    let (status, parsed) = call(transport, "GET", "/api/peers", None, Some(token));
    let list = parsed.as_ref().and_then(Value::as_array).filter(|_| status == 200)?;
    Some(
        list.iter()
            .filter_map(|p| {
                Some(Peer {
                    id: text(p, "id")?,
                    name: text(p, "name").unwrap_or_default(),
                    dns_label: text(p, "dns_label").unwrap_or_default(),
                    connected: p.get("connected").is_some_and(Value::truthy),
                    last_seen: text(p, "last_seen").unwrap_or_default(),
                    os: text(p, "os").unwrap_or_default(),
                })
            })
            .collect(),
    )
}

/// `DELETE /api/peers/<id>`: the peer's key is forgotten and its address released.
pub fn delete_peer(transport: &mut impl Transport, token: &str, peer_id: &str) -> bool {
    call(transport, "DELETE", &format!("/api/peers/{peer_id}"), None, Some(token)).0 == 200
}

/// Which peer `remote revoke <name>` means (remote_access.py `revoke`): a peer whose name or
/// overlay name starts with `wanted`, case aside; an exact match wins over a prefix; anything but
/// one match deletes nothing; the node itself is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick<'a> {
    One(&'a Peer),
    None,
    Several(Vec<&'a Peer>),
    ThisNode,
}

pub fn pick_peer<'a>(peers: &'a [Peer], wanted: &str, node_overlay_name: &str) -> Pick<'a> {
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        return Pick::None;
    }
    let matches: Vec<&Peer> = peers
        .iter()
        .filter(|p| p.name.to_lowercase().starts_with(&wanted) || p.dns_label.to_lowercase().starts_with(&wanted))
        .collect();
    let exact: Vec<&Peer> = matches.iter().copied().filter(|p| p.name.to_lowercase() == wanted || p.dns_label.to_lowercase() == wanted).collect();
    let chosen = if exact.is_empty() { matches } else { exact };
    match chosen.as_slice() {
        [] => Pick::None,
        [one] if !node_overlay_name.is_empty() && one.dns_label.starts_with(node_overlay_name) => Pick::ThisNode,
        [one] => Pick::One(one),
        _ => Pick::Several(chosen),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Replays answers in order and records every request.
    #[derive(Default)]
    struct Script {
        answers: VecDeque<(u16, String)>,
        seen: Vec<(String, String, Option<String>, Option<String>)>,
    }

    impl Script {
        fn new(answers: &[(u16, &str)]) -> Self {
            Script { answers: answers.iter().map(|(s, b)| (*s, b.to_string())).collect(), seen: Vec::new() }
        }
    }

    impl Transport for Script {
        fn request(&mut self, method: &str, path: &str, body: Option<&str>, token: Option<&str>) -> (u16, String) {
            self.seen.push((method.into(), path.into(), body.map(str::to_string), token.map(str::to_string)));
            self.answers.pop_front().unwrap_or((0, String::new()))
        }
    }

    #[test]
    fn an_error_never_repeats_an_answer_that_carries_a_credential() {
        let confined = Confined::for_test(std::path::Path::new("/opt/ragon/netbird-server"));
        let setup = |status: u16, body: &str| first_setup(&mut Script::new(&[(status, body)]), &confined, "ragon-abc", "pw").unwrap_err().0;
        // A setup answer with the token and no user id: refused in fixed words.
        assert_eq!(setup(200, r#"{"personal_access_token":"nbp_SECRET"}"#), "The control plane refused its first setup (200): its answer was incomplete");
        // Nothing the server wrote is shown, not even its own error message.
        assert_eq!(setup(412, r#"{"message":"setup already completed","code":412}"#), "The control plane refused its first setup (412): it was already done");
        for (status, body) in [
            (500, r#"{"message":"x","personal_access_token":"nbp_SECRET"}"#),
            (400, r#"{"message":"bad token SECRET"}"#),
            (502, "upstream said SECRET"),
            (418, "SECRET"),
        ] {
            let error = setup(status, body);
            assert!(!error.contains("SECRET") && !error.contains("upstream") && !error.contains("bad token"), "{error}");
        }
        let key = setup_key(&mut Script::new(&[(201, r#"{"key":"ABCD-SECRET","id":"k1"}"#)]), "nbp_t", "laptop", 10, false).unwrap_err();
        assert!(!key.0.contains("SECRET"), "{}", key.0);
        let token = renew_token(&mut Script::new(&[(200, r#"{"plain_token":"","personal_access_token":{"id":"nbp_SECRET"}}"#)]), "nbp_t", "u1", "20261215").unwrap_err();
        assert!(!token.0.contains("SECRET"), "{}", token.0);
        let users = owner_id(&mut Script::new(&[(401, r#"{"message":"token nbp_SECRET expired"}"#)]), "nbp_t").unwrap_err();
        assert_eq!(users.0, "The control plane refused the list of users (401): the token was not accepted");
        assert_eq!(first_setup(&mut Script::new(&[]), &confined, "ragon-abc", "pw").unwrap_err().0, "The control plane did not answer its first setup");
    }

    #[test]
    fn the_instance_says_whether_it_needs_its_first_setup() {
        assert_eq!(setup_required(&mut Script::new(&[(200, r#"{"setup_required":true}"#)])), Some(true));
        assert_eq!(setup_required(&mut Script::new(&[(200, r#"{"setup_required":false}"#)])), Some(false));
        assert_eq!(setup_required(&mut Script::new(&[(0, "")])), None);
        assert_eq!(setup_required(&mut Script::new(&[(502, "bad gateway")])), None);
    }

    #[test]
    fn the_first_setup_asks_for_a_one_day_token_for_the_nodes_owner() {
        let mut t = Script::new(&[(200, r#"{"user_id":"u1","personal_access_token":"nbp_day"}"#)]);
        let first = first_setup(&mut t, &Confined::for_test(std::path::Path::new("/opt/ragon/netbird-server")), "ragon-abc", "pw").unwrap();
        assert_eq!(first, FirstSetup { token: "nbp_day".into(), user_id: "u1".into() });
        let (method, path, body, token) = &t.seen[0];
        assert_eq!((method.as_str(), path.as_str(), token), ("POST", "/api/setup", &None));
        let body = json::parse(body.as_ref().unwrap()).unwrap();
        assert_eq!(body.get("email").and_then(Value::as_str), Some("owner@ragon-abc.invalid"));
        assert_eq!(body.get("pat_expire_in").and_then(Value::as_u64), Some(1));
        assert_eq!(body.get("create_pat"), Some(&Value::Bool(true)));
        assert!(first_setup(&mut Script::new(&[(412, r#"{"message":"setup already completed"}"#)]), &Confined::for_test(std::path::Path::new("/opt/ragon/netbird-server")), "ragon-abc", "pw").is_err());
    }

    #[test]
    fn a_renewal_keeps_one_node_token_and_deletes_the_setup_token() {
        let mut t = Script::new(&[
            (200, r#"{"plain_token":"nbp_year","personal_access_token":{"id":"t-new"}}"#),
            (200, r#"[{"id":"t-new","name":"ragon-node-20261215"},{"id":"t-old","name":"ragon-node-20251215"},
                     {"id":"t-setup","name":"setup-token"},{"id":"t-user","name":"my laptop"}]"#),
            (200, "{}"),
            (200, "{}"),
        ]);
        assert_eq!(renew_token(&mut t, "nbp_day", "u1", "20261215").unwrap(), "nbp_year");
        let paths: Vec<(&str, &str, Option<&str>)> = t.seen.iter().map(|(m, p, _, tok)| (m.as_str(), p.as_str(), tok.as_deref())).collect();
        assert_eq!(
            paths,
            vec![
                ("POST", "/api/users/u1/tokens", Some("nbp_day")),
                ("GET", "/api/users/u1/tokens", Some("nbp_year")),
                ("DELETE", "/api/users/u1/tokens/t-old", Some("nbp_year")),
                ("DELETE", "/api/users/u1/tokens/t-setup", Some("nbp_year")),
            ]
        );
        let body = json::parse(t.seen[0].2.as_ref().unwrap()).unwrap();
        assert_eq!(body.get("name").and_then(Value::as_str), Some("ragon-node-20261215"));
        assert_eq!(body.get("expires_in").and_then(Value::as_u64), Some(365));
    }

    #[test]
    fn pruning_deletes_nothing_when_the_token_list_is_not_read() {
        for answer in [(500, "[]"), (200, r#"{"not":"a list"}"#), (0, "")] {
            let mut t = Script::new(&[answer]);
            prune_tokens(&mut t, "tok", "u1", "t-keep");
            assert_eq!(t.seen.len(), 1, "{answer:?}: only the list was asked for");
        }
        // A token without a name is not the node's: it stays; the kept one stays whatever its name.
        let mut t = Script::new(&[
            (200, r#"[{"id":"t-keep","name":"setup-token"},{"id":"t-anon"},{"id":"t-old","name":"ragon-node-1"}]"#),
            (200, "{}"),
        ]);
        prune_tokens(&mut t, "tok", "u1", "t-keep");
        let deletes: Vec<&str> = t.seen.iter().filter(|r| r.0 == "DELETE").map(|r| r.1.as_str()).collect();
        assert_eq!(deletes, vec!["/api/users/u1/tokens/t-old"]);
    }

    #[test]
    fn the_owner_is_found_for_a_stored_token() {
        let mut t = Script::new(&[(200, r#"[{"id":"u2","role":"user"},{"id":"u1","role":"owner"}]"#)]);
        assert_eq!(owner_id(&mut t, "tok").unwrap(), "u1");
        assert!(owner_id(&mut Script::new(&[(200, r#"[{"id":"u2","role":"user"}]"#)]), "tok").is_err());
    }

    #[test]
    fn a_setup_key_is_one_use_and_short_lived() {
        let mut t = Script::new(&[(200, r#"{"key":"A1B2-C3"}"#)]);
        assert_eq!(setup_key(&mut t, "tok", "laptop", 10, false).unwrap(), "A1B2-C3");
        let body = json::parse(t.seen[0].2.as_ref().unwrap()).unwrap();
        assert_eq!(body.get("type").and_then(Value::as_str), Some("one-off"));
        assert_eq!(body.get("usage_limit").and_then(Value::as_u64), Some(1));
        assert_eq!(body.get("expires_in").and_then(Value::as_u64), Some(600));
        assert_eq!(body.get("ephemeral"), Some(&Value::Bool(false)));
        assert!(setup_key(&mut Script::new(&[]), "tok", "x", 0, false).is_err());
        assert!(setup_key(&mut Script::new(&[]), "tok", "x", 24 * 60 + 1, false).is_err());
    }

    fn peer(id: &str, name: &str, label: &str) -> Peer {
        Peer { id: id.into(), name: name.into(), dns_label: label.into(), connected: false, last_seen: String::new(), os: String::new() }
    }

    #[test]
    fn revoke_picks_one_peer_exact_first_and_never_the_node() {
        let list = vec![
            peer("1", "laptop", "laptop.netbird.selfhosted"),
            peer("2", "laptop-2", "laptop-2.netbird.selfhosted"),
            peer("3", "phone", "phone.netbird.selfhosted"),
            peer("4", "ragon-abc", "ragon-abc.netbird.selfhosted"),
        ];
        let node = "ragon-abc.netbird.selfhosted";
        assert_eq!(pick_peer(&list, "LAPTOP", node), Pick::One(&list[0]));
        assert_eq!(pick_peer(&list, "pho", node), Pick::One(&list[2]));
        assert_eq!(pick_peer(&list, "phone.netbird.selfhosted", node), Pick::One(&list[2]));
        assert!(matches!(pick_peer(&list, "lap", node), Pick::Several(v) if v.len() == 2));
        assert_eq!(pick_peer(&list, "tablet", node), Pick::None);
        assert_eq!(pick_peer(&list, "", node), Pick::None);
        assert_eq!(pick_peer(&list, "ragon", node), Pick::ThisNode);
    }

    #[test]
    fn peers_are_read_and_a_silent_management_is_none() {
        let mut t = Script::new(&[(200, r#"[{"id":"1","name":"laptop","dns_label":"laptop.netbird.selfhosted","connected":true,"os":"Windows"}]"#)]);
        let list = peers(&mut t, "tok").unwrap();
        assert_eq!(list.len(), 1);
        assert!(list[0].connected);
        assert_eq!(peers(&mut Script::new(&[(0, "")]), "tok"), None);
        assert!(delete_peer(&mut Script::new(&[(200, "")]), "tok", "1"));
        assert!(!delete_peer(&mut Script::new(&[(404, "")]), "tok", "1"));
    }
}
