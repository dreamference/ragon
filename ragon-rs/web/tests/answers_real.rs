//! The answers-only link (MESSENGER_GROUPS GR-9) against the built app-server: a thread starts, its
//! web search is answered by the server, and the turn completes. The Signal bridge's own code asks the
//! same way on its path (tracker #614). Only the model and the search program are stand-ins.
#![cfg(unix)]

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use futures::SinkExt;
use futures::StreamExt;
use ragon_web_server::app_server::Launch;
use ragon_web_server::ask_client;
use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::json;
use serde_json::Value;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

/// The built ragon: `RAGON_TEST_BIN`, or the one beside this test's binary.
fn built_ragon() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("RAGON_TEST_BIN") {
        let path = PathBuf::from(named);
        assert!(
            path.is_file(),
            "RAGON_TEST_BIN does not point to a file: {}",
            path.display()
        );
        return Some(path);
    }
    let exe = std::env::current_exe().unwrap();
    let found = ["ragon", "codex"]
        .iter()
        .map(|name| exe.ancestors().nth(2).unwrap().join(name))
        .find(|path| path.is_file());
    let gate = std::env::var("RAGON_RELEASE_GATE").is_ok_and(|v| v == "1");
    assert!(found.is_some() || !gate, "RAGON_RELEASE_GATE=1 but there is no built ragon beside the tests and no RAGON_TEST_BIN: this test would run nothing");
    if found.is_none() {
        eprintln!("skipped: no built ragon beside the tests and no RAGON_TEST_BIN");
    }
    found
}

/// A model that searches once and then answers; every request it was sent is kept.
async fn start_model(requests: Arc<Mutex<Vec<Value>>>) -> u16 {
    let models = json!({ "object": "list", "data": [{ "id": "stub-model", "object": "model", "owned_by": "test", "max_model_len": 32768 }] }).to_string();
    let answer = move |body: axum::body::Bytes| async move {
        let request: Value = serde_json::from_slice(&body).unwrap();
        let searched = request["input"].as_array().is_some_and(|items| {
            items
                .iter()
                .any(|item| item["type"] == "function_call_output")
        });
        requests.lock().unwrap().push(request);
        let item = if searched {
            json!({ "type": "message", "role": "assistant", "id": "msg-1", "content": [{ "type": "output_text", "text": "ANSWER_DONE" }] })
        } else {
            json!({ "type": "function_call", "id": "fc-1", "call_id": "call-1", "name": "ragon_search", "arguments": "{\"query\":\"fixture question\"}" })
        };
        let usage = json!({ "input_tokens": 1, "input_tokens_details": null, "output_tokens": 1, "output_tokens_details": null, "total_tokens": 2 });
        let mut events = vec![
            json!({ "type": "response.created", "response": { "id": "resp-1" } }),
        ];
        if searched {
            // A messenger bridge reads an answer as it is streamed.
            let empty = json!({ "type": "message", "role": "assistant", "id": "msg-1", "content": [] });
            events.push(json!({ "type": "response.output_item.added", "output_index": 0, "item": empty }));
            for part in ["ANSWER_", "DONE"] {
                events.push(json!({ "type": "response.output_text.delta", "item_id": "msg-1", "output_index": 0, "content_index": 0, "delta": part }));
            }
        }
        events.push(json!({ "type": "response.output_item.done", "item": item }));
        events.push(json!({ "type": "response.completed", "response": { "id": "resp-1", "usage": usage } }));
        let stream: String = events
            .iter()
            .map(|event| {
                format!(
                    "event: {}\ndata: {event}\n\n",
                    event["type"].as_str().unwrap()
                )
            })
            .collect();
        ([("content-type", "text/event-stream")], stream)
    };
    let app = axum::Router::new()
        .route(
            "/v1/models",
            axum::routing::get(|| async move { ([("content-type", "application/json")], models) }),
        )
        .route("/v1/responses", axum::routing::post(answer));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}

struct Link {
    ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    seen: Vec<Value>,
}

impl Link {
    async fn call(&mut self, id: u64, message: Value) {
        self.ws
            .send(Message::text(
                json!({ "call": id, "message": message }).to_string(),
            ))
            .await
            .unwrap();
        let answer = self
            .until(&format!("the answer to call {id}"), |frame| {
                frame["answer"] == id
            })
            .await;
        assert!(answer.get("error").is_none(), "{answer}");
    }
    /// Sends a request to the app-server and gives its result.
    async fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.call(id, json!({ "type": "work/send", "message": { "id": id, "method": method, "params": params } })).await;
        let payload = self
            .until(method, |frame| frame["event"]["payload"]["id"] == id)
            .await["event"]["payload"]
            .clone();
        assert!(payload.get("error").is_none(), "{method}: {payload}");
        payload["result"].clone()
    }
    /// The first frame, earlier or later, that `wanted` takes.
    async fn until(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            if let Some(at) = self.seen.iter().position(&wanted) {
                return self.seen.remove(at);
            }
            let frame = tokio::time::timeout(Duration::from_secs(60), self.ws.next())
                .await
                .unwrap_or_else(|_| panic!("no {what}: {:?}", self.seen));
            match frame {
                Some(Ok(Message::Text(text))) => {
                    self.seen.push(serde_json::from_str(&text).unwrap())
                }
                Some(Ok(_)) => {}
                end => panic!("the link closed before {what}: {end:?}"),
            }
        }
    }
}

struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `ragon web` with the built app-server, in a folder of its own.
struct Live {
    server: Arc<Server>,
    port: u16,
    requests: Arc<Mutex<Vec<Value>>>,
    stop: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<std::io::Result<()>>,
    _cleanup: Cleanup,
}

impl Live {
    async fn start(name: &str, ragon: &Path) -> Live {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("ragon-answers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cleanup = Cleanup(root.clone());
        let (home, codex_home, runtime, bin) = (
            root.join("home"),
            root.join("codex-home"),
            root.join("run"),
            root.join("bin"),
        );
        for dir in [&home, &bin] {
            std::fs::create_dir_all(dir).unwrap();
        }
        auth::private_dir(&runtime).unwrap();
        // The server runs the search program beside the ragon it was started with.
        // Codex's own tests run with this variable set, under which the launcher leaves the model's address alone.
        let start = format!("#!/bin/sh\nunset RAGON_UPSTREAM_TESTS\nexec '{}' \"$@\"\n", ragon.display());
        std::fs::write(bin.join("ragon"), start).unwrap();
        std::fs::set_permissions(bin.join("ragon"), std::fs::Permissions::from_mode(0o700)).unwrap();
        let search = bin.join("ragon-search");
        std::fs::write(&search, "#!/bin/sh\n[ \"$5\" = 'fixture question' ] && printf '%s' '{\"results\":[{\"title\":\"SEARCH_ROW\"}]}'\n").unwrap();
        std::fs::set_permissions(&search, std::fs::Permissions::from_mode(0o700)).unwrap();

        let requests = Arc::new(Mutex::new(Vec::new()));
        let model = start_model(requests.clone()).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = auth::state_dir(&codex_home);
        std::fs::create_dir_all(&state).unwrap();
        let env = [
            ("HOME", home.display().to_string()),
            ("CODEX_HOME", codex_home.display().to_string()),
            ("XDG_RUNTIME_DIR", runtime.display().to_string()),
            (
                "DREAMFERENCE_VLLM_HOST",
                format!("http://127.0.0.1:{model}"),
            ),
            ("DREAMFERENCE_RAGON_GMAIL", "0".to_string()),
            ("DREAMFERENCE_RAGON_CODE_TOOLS", "0".to_string()),
            ("DREAMFERENCE_RAGON_DOCS", "0".to_string()),
        ];
        let config = Config {
            socket: runtime.join("app-server.sock"),
            launch: Launch {
                ragon: bin.join("ragon"),
                env: env.map(|(name, value)| (name.to_string(), value)).to_vec(),
                log: state.join("app-server.log"),
            },
            ..Config::for_test(&root, codex_home.clone(), port)
        };
        let server = Server::new(config).unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
            let _ = stopped.await;
        }));
        Live { server, port, requests, stop, serving, _cleanup: cleanup }
    }

    /// The search ran, and the model was offered it and none of the owner's tools.
    fn asked_as_a_stranger(&self) {
        let requests = self.requests.lock().unwrap();
        let output = requests
            .iter()
            .flat_map(|request| request["input"].as_array().unwrap())
            .find(|item| item["type"] == "function_call_output")
            .unwrap();
        assert!(output.to_string().contains("SEARCH_ROW"), "{output}");
        let offered = requests[0]["tools"].to_string();
        assert!(offered.contains("ragon_search"), "{offered}");
        for own in ["exec_command", "shell_command", "apply_patch", "view_image"] {
            assert!(
                !offered.contains(&format!("\"{own}\"")),
                "a stranger's model is offered {own}: {offered}"
            );
        }
    }

    async fn end(self) {
        let _ = self.stop.send(());
        self.serving.await.unwrap().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answers_only_link_searches_and_answers_on_the_built_app_server() {
    let Some(ragon) = built_ragon() else { return };
    let live = Live::start("link", &ragon).await;
    let port = live.port;
    let cookie = ask_client::sign_in_answers(&live.server.config.state_dir, port)
        .await
        .unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws")
        .into_client_request()
        .unwrap();
    upgrade.headers_mut().insert(
        "origin",
        format!("http://127.0.0.1:{port}").parse().unwrap(),
    );
    upgrade
        .headers_mut()
        .insert("cookie", cookie.parse().unwrap());
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let (ws, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
    let mut link = Link {
        ws,
        seen: Vec::new(),
    };
    link.call(1, json!({ "type": "work/start" })).await;
    link.request(
        2,
        "initialize",
        json!({ "clientInfo": { "name": "bridge", "version": "1" } }),
    )
    .await;
    link.call(
        3,
        json!({ "type": "work/send", "message": { "method": "initialized" } }),
    )
    .await;
    let started = link
        .request(4, "thread/start", json!({ "prompt": "ask" }))
        .await;
    let thread = started["thread"]["id"].as_str().unwrap().to_string();
    link.request(5, "turn/start", json!({ "threadId": thread, "input": [{ "type": "text", "text": "a stranger's question", "text_elements": [] }] })).await;
    let done = link
        .until("turn/completed", |frame| {
            frame["event"]["payload"]["method"] == "turn/completed"
        })
        .await;
    assert_eq!(
        done["event"]["payload"]["params"]["turn"]["status"], "completed",
        "{done}"
    );
    assert!(
        link.seen
            .iter()
            .any(|frame| frame.to_string().contains("ANSWER_DONE")),
        "{:?}",
        link.seen
    );

    live.asked_as_a_stranger();
    live.end().await;
}

/// GR-9: what the Signal bridge does with the tag of someone who is not a named member, with its own
/// code and the credential it is paired with.
#[tokio::test(flavor = "multi_thread")]
async fn the_signal_bridge_answers_a_stranger_through_the_built_app_server() {
    let Some(ragon) = built_ragon() else { return };
    let live = Live::start("signal", &ragon).await;
    let (_, token) = auth::add_device(&live.server.config.state_dir, "signal-bridge").unwrap();
    let credential = format!("{}={token}", auth::DEVICE_COOKIE);
    let (thread, answer) = ragon_signal::agent::answer(live.port, &credential, "a stranger's question", Duration::from_secs(60))
        .await
        .unwrap();
    assert!(!thread.is_empty());
    assert_eq!(answer, "ANSWER_DONE");
    live.asked_as_a_stranger();
    live.end().await;
}
