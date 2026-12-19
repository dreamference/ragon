//! `ragon node remote place`: where the account's next remote session goes, and the one-shot choice
//! of a node (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.2, owner ruling S22).
//!
//! The primary places every session: the node chosen for this one session if the user chose one,
//! else the node the account used last, else the least loaded. This command shows that choice
//! with the nodes the account may use, and sets the one-shot choice:
//!
//! * `ragon node remote place` shows where the next session goes and why;
//! * `ragon node remote place <node>` sends the next session to that node (for two minutes; the
//!   node then stays the account's last node, so later sessions stay there);
//! * `--auto` lets the primary take the least loaded node instead of the last one;
//! * `--clear` drops a pending choice.
//!
//! The call goes to the primary the account signed in to, under its pinned CA only, with the
//! account's own bearer (the same checks as `attach-check`, [`crate::remote_attach::prepare`]).
//! Without `--address` the primary's address is the node this client remembers
//! (`$CODEX_HOME/node.json`, written when the launcher found the node) when that node is the
//! primary the account signed in to, dialled by the name its certificate covers (`<name>.local`
//! for a node remembered by address, spec A5), never the bare address, which the certificate
//! does not name.

use serde_json::Value;

/// The primary's placement route.
pub const PATH: &str = "ragon/v1/sessions/placement";

/// What the user asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Show,
    Node(String),
    Auto,
    Clear,
}

/// `place`'s arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub choice: Choice,
    pub address: Option<String>,
}

impl Place {
    /// The arguments after `place`; None for a usage error (two choices, an unknown flag).
    pub fn from_args(args: &[String]) -> Option<Place> {
        let mut choice = None;
        let mut address = None;
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            let next = match arg.as_str() {
                "--address" => {
                    let value = rest.next()?;
                    if value.is_empty() || value.starts_with('-') || address.replace(value.clone()).is_some() {
                        return None;
                    }
                    continue;
                }
                "--auto" => Choice::Auto,
                "--clear" => Choice::Clear,
                node if !node.is_empty() && !node.starts_with('-') => Choice::Node(node.to_string()),
                _ => return None,
            };
            if choice.replace(next).is_some() {
                return None;
            }
        }
        Some(Place { choice: choice.unwrap_or(Choice::Show), address })
    }

    /// The body of the choice call; None to only show.
    pub fn body(&self) -> Option<Value> {
        match &self.choice {
            Choice::Show => None,
            Choice::Node(node) => Some(serde_json::json!({ "node": node })),
            Choice::Auto => Some(serde_json::json!({ "node": "auto" })),
            Choice::Clear => Some(serde_json::json!({ "node": null })),
        }
    }
}

/// The primary's session address from the node this client remembers, when that node is the
/// primary (`primary` is its id); None otherwise. Dialled by the name its certificate covers
/// (`<name>.local` for a node remembered by address), never the bare address.
pub fn remembered_address(primary: &str, remembered: Option<&ragon_node_locator::Node>) -> Option<String> {
    let node = remembered.filter(|node| node.node == primary && !node.address.is_empty())?;
    crate::remote_default::node_address(node)
}

/// A placement reason in words.
pub fn reason_words(reason: &str) -> String {
    let base = reason.strip_suffix("_busy");
    let words = match base.unwrap_or(reason) {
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
    if let Some(choice) = view["choice"].as_str() {
        let what = if choice == "auto" { "the least loaded node".to_string() } else { choice.to_string() };
        lines.push(format!("Pending choice for your next session: {what}."));
    }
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
    lines.push("Another node for your next session: ragon node remote place <node>; the least loaded: ragon node remote place --auto.".into());
    lines
}

/// The line `place <node>`, `--auto` or `--clear` prints.
pub fn render_set(answer: &Value) -> String {
    match answer["choice"].as_str() {
        None => "No choice pending: the primary places your next session.".into(),
        Some("auto") => "Your next session goes to the least loaded node.".into(),
        Some(node) => format!(
            "Your next session goes to {node}. The choice lasts two minutes; after that session {node} stays your last node."
        ),
    }
}

/// A refusal in one sentence.
pub fn error_line(status: u16, document: &Value) -> String {
    let error = &document["error"];
    match (status, error["code"].as_str()) {
        (401, _) => "The primary did not accept your sign-in: run ragon login, then try again.".into(),
        (404, Some("unknown_node")) => "There is no such node, or it is not one you may use.".into(),
        (404, _) => "That node does not place sessions: it has no placement set up.".into(),
        (421, _) => match error["primary"].as_str() {
            Some(primary) => format!("That address is a secondary; ask the primary {primary}."),
            None => "That address is a secondary; ask the primary.".into(),
        },
        _ => match error["message"].as_str() {
            Some(message) => message.to_string(),
            None => format!("The primary answered {status}."),
        },
    }
}

/// One call to the placement route at `base` (`https://host:port/`): a GET without `body`, else a
/// POST of it. The answer's document, or the refusal in one sentence.
pub async fn send(client: &reqwest::Client, base: &str, bearer: &str, body: Option<&Value>) -> Result<Value, String> {
    let url = format!("{base}{PATH}");
    let request = match body {
        None => client.get(&url),
        Some(body) => client.post(&url).header(reqwest::header::CONTENT_TYPE, "application/json").body(body.to_string()),
    };
    let response = request
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {}", bearer.trim()))
        .send()
        .await
        .map_err(|error| format!("The primary could not be reached: {}", error.without_url()))?;
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    let document = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
    if status != 200 {
        return Err(error_line(status, &document));
    }
    Ok(document)
}

/// One call to the placement route at `base` and the lines to print.
pub async fn call(client: &reqwest::Client, base: &str, bearer: &str, place: &Place) -> Result<Vec<String>, String> {
    let body = place.body();
    let document = send(client, base, bearer, body.as_ref()).await?;
    Ok(match body {
        None => render_view(&document),
        Some(_) => vec![render_set(&document)],
    })
}

/// The one line before a `ragon --remote` session (row 3b): where the primary sends it and why,
/// and how to choose another node. The primary places the session when it attaches; this is
/// what it would choose now.
pub fn session_notice(view: &Value) -> String {
    let next = &view["next"];
    match next["node"].as_str() {
        Some(node) => format!(
            "Session on {node} ({}). Another node: ragon --remote --node <node>, or ragon node remote place to see them.",
            reason_words(next["reason"].as_str().unwrap_or_default())
        ),
        None => format!("No node can take your session now: {}", next["message"].as_str().unwrap_or("every node is down or full.")),
    }
}

/// `ragon node remote place ...` for the primary this account signed in to.
pub async fn run(place: &Place) -> Result<Vec<String>, String> {
    use crate::remote_attach::{Refusal, pinned_client, prepare};
    let home = crate::auth::local::ragon_home().ok_or_else(|| Refusal::NoBearer.to_string())?;
    let (id, _) = crate::remote_join::pinned_primary(&home).ok_or_else(|| Refusal::NotPinned("the primary".to_string()).to_string())?;
    let bearer = crate::auth::current_bearer();
    let address = match &place.address {
        Some(address) => address.clone(),
        None => remembered_address(&id, ragon_node_locator::remembered().as_ref()).ok_or_else(|| {
            format!("This client does not remember the address of the primary {id}: run ragon once to find it, or pass --address wss://<primary>:8000/.")
        })?,
    };
    let plan = prepare(std::env::consts::OS, &home, &id, &address, bearer.as_deref(), None).map_err(|refusal| refusal.to_string())?;
    let client = pinned_client(&plan).map_err(|refusal| refusal.to_string())?;
    call(&client, &plan.target.http_url(), bearer.as_deref().unwrap_or_default(), place).await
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
        let view = serde_json::json!({ "next": { "node": "spark-2", "reason": "last" } });
        assert_eq!(
            session_notice(&view),
            "Session on spark-2 (the node you used last). Another node: ragon --remote --node <node>, or ragon node remote place to see them."
        );
        let busy = serde_json::json!({ "next": { "node": "spark-1", "reason": "least_loaded_busy" } });
        assert!(session_notice(&busy).contains("no node admits sessions now (a run, maintenance or a model down)"));
        let none = serde_json::json!({ "next": { "node": null, "message": "spark-1 is down." } });
        assert_eq!(session_notice(&none), "No node can take your session now: spark-1 is down.");
    }

    #[test]
    fn the_arguments_name_one_choice_and_at_most_one_address() {
        let place = |list: &[&str]| Place::from_args(&args(list));
        assert_eq!(place(&[]), Some(Place { choice: Choice::Show, address: None }));
        assert_eq!(place(&["spark-2"]).unwrap().choice, Choice::Node("spark-2".into()));
        assert_eq!(place(&["--auto"]).unwrap().choice, Choice::Auto);
        assert_eq!(place(&["--clear"]).unwrap().choice, Choice::Clear);
        let with = place(&["--address", "wss://p:8000/", "spark-2"]).unwrap();
        assert_eq!(with.address.as_deref(), Some("wss://p:8000/"));
        assert_eq!(with.choice, Choice::Node("spark-2".into()));
        for bad in [&["a", "b"][..], &["--auto", "x"], &["--auto", "--clear"], &["--address"], &["--address", "-x"], &["--address", "a", "--address", "b"], &["--nope"], &[""]] {
            assert_eq!(place(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_body_sends_a_node_auto_or_null() {
        let body = |choice| Place { choice, address: None }.body();
        assert_eq!(body(Choice::Show), None);
        assert_eq!(body(Choice::Node("s".into())), Some(serde_json::json!({"node": "s"})));
        assert_eq!(body(Choice::Auto), Some(serde_json::json!({"node": "auto"})));
        assert_eq!(body(Choice::Clear), Some(serde_json::json!({"node": null})));
    }

    #[test]
    fn the_address_is_the_remembered_node_only_when_it_is_the_primary() {
        let node = |id: &str, address: &str| ragon_node_locator::Node { node: id.into(), name: "spark-1".into(), address: address.into(), model_port: 8000, ..Default::default() };
        // The node's certificate names `<name>.local`, never an address.
        assert_eq!(remembered_address("P", Some(&node("P", "10.1.2.3"))).as_deref(), Some("wss://spark-1.local:8000/"));
        assert_eq!(remembered_address("P", Some(&node("P", "fd00::7"))).as_deref(), Some("wss://spark-1.local:8000/"));
        assert_eq!(remembered_address("P", Some(&node("P", "primary.example"))).as_deref(), Some("wss://primary.example:8000/"));
        assert_eq!(remembered_address("P", Some(&node("S", "10.1.2.4"))), None);
        assert_eq!(remembered_address("P", Some(&node("P", ""))), None);
        assert_eq!(remembered_address("P", None), None);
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
        assert!(lines[5].contains("ragon node remote place <node>"));
        let refused = serde_json::json!({"next": {"refused": "chosen_node_unavailable", "message": "The node you chose (S) cannot take a session now."}, "choice": "S", "nodes": []});
        let lines = render_view(&refused);
        assert_eq!(lines[0], "No node can take your next session now: The node you chose (S) cannot take a session now.");
        assert_eq!(lines[1], "Pending choice for your next session: S.");
    }

    #[test]
    fn reasons_and_refusals_read_as_sentences() {
        assert_eq!(reason_words("chosen"), "your choice");
        assert_eq!(reason_words("least_loaded_busy"), "the least loaded node; no node admits sessions now (a run, maintenance or a model down)");
        assert_eq!(render_set(&serde_json::json!({"choice": null})), "No choice pending: the primary places your next session.");
        assert_eq!(render_set(&serde_json::json!({"choice": "auto"})), "Your next session goes to the least loaded node.");
        assert!(render_set(&serde_json::json!({"choice": "S", "expires_in": 120})).starts_with("Your next session goes to S."));
        assert!(error_line(401, &Value::Null).contains("ragon login"));
        assert!(error_line(404, &serde_json::json!({"error": {"code": "unknown_node"}})).contains("no such node"));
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
    async fn a_choice_is_posted_with_the_bearer_and_its_answer_printed() {
        let (base, seen) = stand_in(r#"200 {"choice": "S", "expires_in": 120}"#);
        let place = Place { choice: Choice::Node("S".into()), address: None };
        let lines = call(&reqwest::Client::new(), &base, " sk-ragon-a ", &place).await.unwrap();
        let request = seen.join().unwrap();
        assert!(request.starts_with("POST /ragon/v1/sessions/placement HTTP/1.1"), "{request}");
        assert!(request.to_ascii_lowercase().contains("authorization: bearer sk-ragon-a\r\n"));
        assert!(request.ends_with(r#"{"node":"S"}"#), "{request}");
        assert_eq!(lines, vec![render_set(&serde_json::json!({"choice": "S"}))]);
    }

    #[test]
    async fn a_refusal_is_one_sentence_and_a_show_is_a_get() {
        let (base, seen) = stand_in(r#"503 {"error": {"message": "The node you chose (S) cannot take a session now.", "code": "chosen_node_unavailable"}}"#);
        let place = Place { choice: Choice::Show, address: None };
        let refused = call(&reqwest::Client::new(), &base, "sk-ragon-a", &place).await.unwrap_err();
        assert!(seen.join().unwrap().starts_with("GET /ragon/v1/sessions/placement HTTP/1.1"));
        assert_eq!(refused, "The node you chose (S) cannot take a session now.");
    }
}
