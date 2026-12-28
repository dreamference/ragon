//! `ragon node remote place`: where the account's next remote session goes.
//!
//! Every session runs on the primary; its nodes only compute the model. The command shows the
//! primary's state. Naming another node than the primary is refused with the reason
//! ([`node_refusal`]).
//!
//! The call goes to the primary the account signed in to, under its pinned CA only, with the
//! account's own bearer (the same checks as `attach-check`, [`crate::remote_attach::prepare`]).
//! Without `--address` the primary's address is the node this client remembers
//! (`$CODEX_HOME/node.json`, written when the launcher found the node) when that node is the
//! primary the account signed in to, dialled by the name its certificate covers (`<name>.local`
//! for a node remembered by address, spec A5), never the bare address, which the certificate
//! does not name.

use std::path::Path;

use serde_json::Value;

/// The primary's placement route.
pub const PATH: &str = "ragon/v1/sessions/placement";

/// Why the session cannot go to the node `named` (`NODE_REFUSED` in model_gate_placement.py); None
/// when no node is named, or the primary itself. `pinned` is the id of the primary this account
/// signed in to.
fn node_refusal(named: Option<&str>, pinned: Option<&str>) -> Option<String> {
    if named.is_none() || named == pinned {
        return None;
    }
    let primary = pinned.map(|id| format!(", {id}")).unwrap_or_default();
    Some(format!("A session cannot run on another node: nodes only compute the model, and every session runs on the primary{primary}. Start it without naming a node."))
}

/// [`node_refusal`] of a node named on this machine.
pub fn refusal_of(named: &str) -> Option<String> {
    let pinned = crate::auth::local::ragon_home().and_then(|home| crate::remote_join::pinned_primary(&home));
    node_refusal(Some(named), pinned.as_ref().map(|(id, _)| id.as_str()))
}

/// The view of the primary `id` when its gate has no placement set up (404): a single box, which
/// runs every session itself.
fn single_box_view(id: &str) -> Value {
    serde_json::json!({ "next": { "node": id, "reason": "primary" }, "nodes": [] })
}

/// `place`'s arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The node the user named: only the primary is accepted ([`node_refusal`]).
    pub node: Option<String>,
    pub address: Option<String>,
}

impl Place {
    /// The arguments after `place`; None for a usage error (two nodes, an unknown flag).
    pub fn from_args(args: &[String]) -> Option<Place> {
        let mut named = None;
        let mut address = None;
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            match arg.as_str() {
                "--address" => {
                    let value = rest.next()?;
                    if value.is_empty() || value.starts_with('-') || address.replace(value.clone()).is_some() {
                        return None;
                    }
                }
                // From when the primary chose among its nodes: there is nothing left to choose.
                "--auto" | "--clear" => {}
                node if !node.is_empty() && !node.starts_with('-') && named.is_none() => named = Some(node.to_string()),
                _ => return None,
            }
        }
        Some(Place { node: named, address })
    }
}

/// The primary's session address from the node this client remembers, when that node is the
/// primary (`primary` is its id); None otherwise. Dialled by the name its certificate covers
/// (`<name>.local` for a node remembered by address), never the bare address, and at its door while
/// its model port is closed (`home` holds the pin it proves itself under there).
async fn remembered_address(home: &Path, primary: &str, remembered: Option<&ragon_node_locator::Node>) -> Result<Option<String>, String> {
    let Some(node) = remembered.filter(|node| node.node == primary && !node.address.is_empty()) else { return Ok(None) };
    crate::remote_default::reached_address(home, node).await.map_err(|error| error.to_string())
}

/// A placement reason in words.
pub fn reason_words(reason: &str) -> String {
    let base = reason.strip_suffix("_busy");
    let words = match base.unwrap_or(reason) {
        "primary" => "the primary runs every session",
        "chosen" => "your choice",
        "last" => "the node you used last",
        "least_loaded" => "the least loaded node",
        other => other,
    };
    match base {
        Some(_) => format!("{words}; no node admits sessions now (a run, maintenance or a model down)"),
        None => words.to_string(),
    }
}

/// The lines `place` prints for the primary's view.
pub fn render_view(view: &Value) -> Vec<String> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let next = &view["next"];
    let mut lines = vec![match next["node"].as_str() {
        Some(node) => format!("Your next session goes to {node} ({}).", reason_words(&text(&next["reason"]))),
        None => format!("No node can take your next session now: {}", text(&next["message"])),
    }];
    for node in view["nodes"].as_array().into_iter().flatten() {
        let state = if node["up"] != Value::Bool(true) {
            "down"
        } else if node["model_up"] == Value::Bool(false) {
            // Sent by a gate that checks its engine (placement row 5); an older one sends nothing.
            "its model is not up"
        } else if node["admitting"] != Value::Bool(true) {
            "busy with a run"
        } else if node["room"] != Value::Bool(true) {
            "full"
        } else {
            "ready"
        };
        let load = node["load"].as_f64().map(|load| format!("{:.0}% of its sessions", load * 100.0));
        let memory = node["memory_available_mb"].as_u64().map(|mb| format!("{:.1} GiB free", mb as f64 / 1024.0));
        let primary = if node["primary"] == Value::Bool(true) { " (primary)" } else { "" };
        let details = [Some(state.to_string()), load, memory].into_iter().flatten().collect::<Vec<_>>().join(", ");
        lines.push(format!("  {}{primary}: {details}", text(&node["node"])));
    }
    lines
}

/// A refusal in one sentence.
pub fn error_line(status: u16, document: &Value) -> String {
    let error = &document["error"];
    match status {
        401 => "The primary did not accept your sign-in: run ragon login, then try again.".into(),
        404 => "That node does not place sessions: it has no placement set up.".into(),
        421 => match error["primary"].as_str() {
            Some(primary) => format!("That address is a secondary; ask the primary {primary}."),
            None => "That address is a secondary; ask the primary.".into(),
        },
        _ => match error["message"].as_str() {
            Some(message) => message.to_string(),
            None => format!("The primary answered {status}."),
        },
    }
}

/// Asks the placement route at `base` (`https://host:port/`): the answer's document, or the refusal
/// in one sentence.
pub async fn send(client: &reqwest::Client, base: &str, bearer: &str) -> anyhow::Result<Value> {
    let (status, document) = ask(client, base, bearer).await?;
    if status == 200 { Ok(document) } else { Err(anyhow::Error::msg(error_line(status, &document))) }
}

/// The placement route's status and document.
async fn ask(client: &reqwest::Client, base: &str, bearer: &str) -> anyhow::Result<(u16, Value)> {
    let response = client
        .get(format!("{base}{PATH}"))
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {}", bearer.trim()))
        .send()
        .await
        .map_err(|error| anyhow::Error::from(error.without_url()).context("The primary could not be reached"))?;
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    Ok((status, serde_json::from_str::<Value>(&text).unwrap_or(Value::Null)))
}

/// The one line before a `ragon --remote` session (row 3b): where the primary runs it and why.
pub fn session_notice(view: &Value) -> String {
    let next = &view["next"];
    match next["node"].as_str() {
        Some(node) => format!(
            "Session on {node} ({}).",
            reason_words(next["reason"].as_str().unwrap_or_default())
        ),
        None => format!("No node can take your session now: {}", next["message"].as_str().unwrap_or("every node is down or full.")),
    }
}

/// `ragon node remote place ...` for the primary this account signed in to.
pub async fn run(place: &Place) -> Result<Vec<String>, String> {
    use crate::remote_attach::{Refusal, pinned_client, prepare};
    let home = crate::auth::local::ragon_home();
    let pinned = home.as_deref().and_then(crate::remote_join::pinned_primary);
    if let Some(refusal) = node_refusal(place.node.as_deref(), pinned.as_ref().map(|(id, _)| id.as_str())) {
        return Err(refusal);
    }
    let home = home.ok_or_else(|| Refusal::NoBearer.to_string())?;
    let (id, _) = pinned.ok_or_else(|| Refusal::NotPinned("the primary".to_string()).to_string())?;
    let bearer = crate::auth::current_bearer();
    let address = match &place.address {
        Some(address) => address.clone(),
        None => remembered_address(&home, &id, ragon_node_locator::remembered().as_ref()).await?.ok_or_else(|| {
            format!("This client does not remember the address of the primary {id}: run ragon once to find it, or pass --address wss://<primary>:8000/.")
        })?,
    };
    let plan = prepare(std::env::consts::OS, &home, &id, &address, bearer.as_deref(), None).map_err(|refusal| refusal.to_string())?;
    let client = pinned_client(&plan).map_err(|refusal| refusal.to_string())?;
    match ask(&client, &plan.target.http_url(), bearer.as_deref().unwrap_or_default()).await.map_err(|error| format!("{error:#}"))? {
        (200, view) => Ok(render_view(&view)),
        (404, _) => Ok(render_view(&single_box_view(&id))),
        (status, document) => Err(error_line(status, &document)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_session_notice_names_the_node_and_why() {
        let view = serde_json::json!({ "next": { "node": "spark-2", "reason": "primary" } });
        assert_eq!(
            session_notice(&view),
            "Session on spark-2 (the primary runs every session)."
        );
        let busy = serde_json::json!({ "next": { "node": "spark-1", "reason": "least_loaded_busy" } });
        assert!(session_notice(&busy).contains("no node admits sessions now (a run, maintenance or a model down)"));
        let none = serde_json::json!({ "next": { "node": null, "message": "spark-1 is down." } });
        assert_eq!(session_notice(&none), "No node can take your session now: spark-1 is down.");
    }

    #[test]
    fn the_arguments_name_at_most_one_node_and_one_address() {
        let place = |list: &[&str]| Place::from_args(&args(list));
        assert_eq!(place(&[]), Some(Place { node: None, address: None }));
        assert_eq!(place(&["spark-2"]).unwrap().node.as_deref(), Some("spark-2"));
        assert_eq!(place(&["--auto"]), place(&[]));
        assert_eq!(place(&["--clear"]), place(&[]));
        let with = place(&["--address", "wss://p:8000/", "spark-2"]).unwrap();
        assert_eq!(with.address.as_deref(), Some("wss://p:8000/"));
        assert_eq!(with.node.as_deref(), Some("spark-2"));
        for bad in [&["a", "b"][..], &["--address"], &["--address", "-x"], &["--address", "a", "--address", "b"], &["--nope"], &[""]] {
            assert_eq!(place(bad), None, "{bad:?}");
        }
    }

    #[test]
    async fn a_named_node_is_refused_with_the_reason() {
        let place = Place { node: Some("spark-2".into()), address: None };
        let refused = run(&place).await.unwrap_err();
        assert!(refused.contains("cannot run on another node") && refused.contains("runs on the primary"), "{refused}");
    }

    #[test]
    fn the_primarys_own_id_is_accepted_and_another_node_is_told_the_primary() {
        assert_eq!(node_refusal(None, Some("P")), None);
        assert_eq!(node_refusal(Some("P"), Some("P")), None, "the primary of a single box is no other node");
        let refused = node_refusal(Some("S"), Some("P")).unwrap_or_default();
        assert!(refused.contains("runs on the primary, P."), "{refused}");
        assert_eq!(render_view(&single_box_view("P")), ["Your next session goes to P (the primary runs every session)."]);
        assert!(node_refusal(Some("S"), None).is_some_and(|text| text.contains("runs on the primary.")));
    }

    #[test]
    async fn the_address_is_the_remembered_node_only_when_it_is_the_primary() {
        let node = |id: &str, address: &str| ragon_node_locator::Node { node: id.into(), name: "spark-1".into(), address: address.into(), model_port: 8000, ..Default::default() };
        // No pin is held here, so no door is asked.
        let home = Path::new("/nowhere");
        let address = async |node: Option<&ragon_node_locator::Node>| remembered_address(home, "P", node).await.unwrap();
        // The node's certificate names `<name>.local`, never an address.
        assert_eq!(address(Some(&node("P", "10.1.2.3"))).await.as_deref(), Some("wss://spark-1.local:8000/"));
        assert_eq!(address(Some(&node("P", "fd00::7"))).await.as_deref(), Some("wss://spark-1.local:8000/"));
        assert_eq!(address(Some(&node("P", "primary.example"))).await.as_deref(), Some("wss://primary.example:8000/"));
        assert_eq!(address(Some(&node("S", "10.1.2.4"))).await, None);
        assert_eq!(address(Some(&node("P", ""))).await, None);
        assert_eq!(address(None).await, None);
    }

    #[test]
    fn the_view_says_where_and_why_and_lists_each_node() {
        let view = serde_json::json!({
            "primary": "P", "last": "S", "choice": null,
            "next": {"node": "S", "reason": "last"},
            "nodes": [
                {"node": "P", "primary": true, "up": true, "admitting": false, "room": true, "load": 0.25, "memory_available_mb": 8192},
                {"node": "S", "primary": false, "up": true, "admitting": true, "room": true, "load": 0.0, "memory_available_mb": null},
                {"node": "T", "primary": false, "up": false, "admitting": false, "room": false, "load": 1.0, "memory_available_mb": null},
                {"node": "U", "primary": false, "up": true, "admitting": false, "model_up": false, "room": true, "load": 0.0, "memory_available_mb": null}
            ]
        });
        let lines = render_view(&view);
        assert_eq!(lines[0], "Your next session goes to S (the node you used last).");
        assert_eq!(lines[1], "  P (primary): busy with a run, 25% of its sessions, 8.0 GiB free");
        assert_eq!(lines[2], "  S: ready, 0% of its sessions");
        assert_eq!(lines[3], "  T: down, 100% of its sessions");
        assert_eq!(lines[4], "  U: its model is not up, 0% of its sessions");
        assert_eq!(lines.len(), 5, "no choice of a node is offered");
        let refused = serde_json::json!({"next": {"refused": "maintenance", "message": "The primary is in maintenance."}, "nodes": []});
        assert_eq!(render_view(&refused), vec!["No node can take your next session now: The primary is in maintenance."]);
    }

    #[test]
    fn reasons_and_refusals_read_as_sentences() {
        assert_eq!(reason_words("chosen"), "your choice");
        assert_eq!(reason_words("least_loaded_busy"), "the least loaded node; no node admits sessions now (a run, maintenance or a model down)");
        assert!(error_line(401, &Value::Null).contains("ragon login"));
        assert_eq!(error_line(421, &serde_json::json!({"error": {"primary": "P"}})), "That address is a secondary; ask the primary P.");
        let busy = serde_json::json!({"error": {"code": "busy", "message": "Too many pending choices."}});
        assert_eq!(error_line(503, &busy), "Too many pending choices.");
        assert_eq!(error_line(500, &Value::Null), "The primary answered 500.");
    }

    /// A loopback stand-in for the primary: answers one request with `answer` and hands back what it got.
    fn stand_in(answer: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let seen = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut got = Vec::new();
            let mut buffer = [0u8; 4096];
            while let Ok(read) = stream.read(&mut buffer) {
                got.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&got).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                    if got.len() >= end + 4 + length || read == 0 {
                        break;
                    }
                }
            }
            let body = answer.split_once(' ').map(|(_, rest)| rest).unwrap_or_default();
            let status = &answer[..3];
            let reply = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            stream.write_all(reply.as_bytes()).unwrap();
            String::from_utf8_lossy(&got).to_string()
        });
        (base, seen)
    }

    #[test]
    async fn a_refusal_is_one_sentence_and_a_show_is_a_get() {
        let (base, seen) = stand_in(r#"503 {"error": {"message": "The node you chose (S) cannot take a session now.", "code": "chosen_node_unavailable"}}"#);
        let refused = send(&reqwest::Client::new(), &base, " sk-ragon-a ").await.unwrap_err();
        let request = seen.join().unwrap();
        assert!(request.starts_with("GET /ragon/v1/sessions/placement HTTP/1.1"), "{request}");
        assert!(request.to_ascii_lowercase().contains("authorization: bearer sk-ragon-a\r\n"), "{request}");
        assert_eq!(refused.to_string(), "The node you chose (S) cannot take a session now.");
    }
}
