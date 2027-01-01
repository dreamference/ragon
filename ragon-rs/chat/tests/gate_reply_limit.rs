//! What the primary's web gate answers about bindings is read up to a limit (tracker #7029). Each
//! reply here is whole and valid, so a reader without a limit takes it.
use std::convert::Infallible;

use axum::Router;
use axum::body::Body;
use axum::routing::get;
use axum::routing::post;
use ragon_chat::bindings::Primary;
use ragon_chat::bindings::Refused;
use serde_json::Value;
use serde_json::json;

const MIB: usize = 1024 * 1024;

/// A primary whose gate gives `reply` to both calls, with its length or, when `chunked`, without.
async fn gate(reply: Value, chunked: bool) -> Primary {
    let text = reply.to_string();
    let answer = move || {
        let text = text.clone();
        async move { if chunked { Body::from_stream(futures::stream::iter([Ok::<_, Infallible>(text)])) } else { Body::from(text) } }
    };
    let app = Router::new().route("/ragon/v1/bindings/redeem", post(answer.clone())).route("/ragon/v1/bindings", get(answer));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gate = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Primary { gate, node: "node-one".into(), service_key: "sk-ragon-service".into(), ca_pem: None, node_id: None }
}

#[tokio::test]
#[ignore = "bug #7029"]
async fn a_pairing_reply_is_read_up_to_a_limit_for_every_messenger() {
    let mut taken = Vec::new();
    for chunked in [false, true] {
        let primary = gate(json!({ "username": "ada", "key": "sk-ragon-fresh", "pad": "a".repeat(MIB) }), chunked).await;
        for kind in ["telegram", "discord", "matrix", "signal", "wechat", "wecom", "kakao"] {
            match primary.redeem("ABC234", kind, "42").await {
                Ok(_) => taken.push((kind, chunked)),
                Err(refused) => assert_eq!(refused, Refused::Unreachable, "{kind}"),
            }
        }
    }
    assert!(taken.is_empty(), "taken whole: {taken:?}");
}

#[tokio::test]
#[ignore = "bug #7029"]
async fn the_list_of_bindings_is_read_up_to_a_limit() {
    for chunked in [false, true] {
        let primary = gate(json!({ "bindings": [], "pad": "a".repeat(17 * MIB) }), chunked).await;
        assert_eq!(primary.sessions("sk-ragon-fresh").await, Err(Refused::Unreachable), "chunked: {chunked}");
    }
}

/// The gate sets no number of bindings for a user: a long list is still shown whole.
#[tokio::test]
async fn a_long_list_of_bindings_is_read_whole() {
    let item = |n: usize| json!({ "id": format!("b{n}"), "chat_kind": "matrix", "chat_identity": "a".repeat(256) });
    let primary = gate(json!({ "bindings": (0..5000).map(item).collect::<Vec<_>>() }), true).await;
    assert_eq!(primary.sessions("sk-ragon-fresh").await.unwrap().len(), 5000);
}
