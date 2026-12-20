use ragon_chat::agent::{AgentCommand, AgentHandle};
use ragon_chat::groups::{Change, Groups, Role};
use ragon_chat::hub::{Hub, HubConfig, Inbound, Outbound};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

type Calls = Arc<Mutex<Vec<(String, Value)>>>;

fn link(thread: &'static str) -> (AgentHandle, Calls, mpsc::UnboundedReceiver<(Value, Value)>) {
    let (link, mut commands) = AgentHandle::channel();
    let calls = Calls::default();
    let log = calls.clone();
    let (tx, responses) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply } => {
                    let result = match method.as_str() {
                        "thread/start" => json!({"thread":{"id":thread}}),
                        "turn/start" => json!({"turn":{"id":"turn","status":"inProgress","items":[]}}),
                        _ => json!({}),
                    };
                    log.lock().unwrap().push((method, params));
                    let _ = reply.send(Ok(result));
                }
                AgentCommand::Respond { id, result } => {
                    let _ = tx.send((id, result));
                }
                AgentCommand::Web { reply, .. } => {
                    let _ = reply.send(Ok(json!({"level":"off"})));
                }
                _ => {}
            }
        }
    });
    (link, calls, responses)
}

/// Drive messages actually emitted by the adapter, in arrival order, through both hub links.
pub async fn verify(dir: &Path, chat: &str, member: &str, mut input: mpsc::UnboundedReceiver<Inbound>, answers_link: bool) {
    let (node, work, mut decisions) = link("work");
    let (ask, questions, _) = link("ask");
    let mut hub = Hub::new(HubConfig::new(dir.into()), node, Box::new(|| false));
    if answers_link {
        hub = hub.with_answers_link(ask);
    }
    let (tx, mut shown) = mpsc::unbounded_channel();
    hub.add_adapter(chat.split_once(':').unwrap().0, tx);
    for _ in 0..2 {
        hub.on_inbound(input.try_recv().unwrap()).await;
    }
    let unknown: Vec<_> = std::iter::from_fn(|| shown.try_recv().ok()).collect();
    assert!(matches!(unknown.as_slice(), [Outbound::Notice { chat: key, text }] if key == chat && text.contains("group allow")));
    assert!(work.lock().unwrap().is_empty() && questions.lock().unwrap().is_empty());

    for change in [
        Change::Allow { chat, name: "Group" },
        Change::SetFolder { chat, folder: "/srv/project" },
        Change::AddMember { chat, user: member },
    ] {
        assert!(Groups::apply(dir, &change).unwrap());
    }
    // Untagged chatter preceding the stranger's question must have produced no inbound.
    hub.on_inbound(input.try_recv().unwrap()).await;
    assert!(work.lock().unwrap().is_empty());
    if answers_link {
        assert_eq!(hub.turn_role("ask"), Some(Role::AnswersOnly));
        {
            let calls = questions.lock().unwrap();
            assert_eq!(calls[0], ("thread/start".into(), json!({"prompt":"ask"})));
            assert_eq!(calls[1].1["input"][0]["text"], "question");
        }
        let item = json!({"type":"agentMessage","id":"message","text":"group answer","phase":"final_answer"});
        hub.on_event(json!({"method":"item/completed","params":{"threadId":"ask","turnId":"turn","item":item}}))
            .await;
        hub.on_event(json!({"method":"turn/completed","params":{"threadId":"ask","turn":{"id":"turn","status":"completed","items":[]}}}))
            .await;
        assert!(
            std::iter::from_fn(|| shown.try_recv().ok())
                .any(|out| matches!(out, Outbound::Message { chat: key, markdown } if key == chat && markdown == "group answer"))
        );
    } else {
        assert!(questions.lock().unwrap().is_empty());
        assert!(hub.turn_role("ask").is_none());
        assert!(shown.try_recv().is_err());
    }

    hub.on_inbound(input.try_recv().unwrap()).await;
    assert_eq!(hub.turn_role("work"), Some(Role::Member));
    {
        let calls = work.lock().unwrap();
        assert!(calls.iter().any(|(m, p)| m == "thread/start" && p["cwd"] == "/srv/project"));
        assert!(calls.iter().any(|(m, p)| m == "turn/start" && p["input"][0]["text"] == "task"));
    }
    hub.on_event(json!({"id":8,"method":"item/commandExecution/requestApproval","params":{"threadId":"work","command":"cargo test"}}))
        .await;
    assert!(std::iter::from_fn(|| shown.try_recv().ok()).any(|out| matches!(out, Outbound::Approval { chat: key, .. } if key == chat)));
    hub.on_inbound(input.try_recv().unwrap()).await;
    assert!(
        std::iter::from_fn(|| shown.try_recv().ok())
            .any(|out| matches!(out, Outbound::Notice { text, .. } if text.contains("Only the owner or a named member")))
    );
    assert!(decisions.try_recv().is_err());
    hub.on_inbound(input.try_recv().unwrap()).await;
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(2), decisions.recv()).await.unwrap(),
        Some((json!(8), json!({"decision":"accept"})))
    );
    assert!(input.try_recv().is_err());
}
