//! What the primary's web gate answers about bindings is read up to a limit (tracker #7029). Each
//! reply here is whole and valid, so a reader without a limit takes it.
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::Ipv4Addr;

use axum::Router;
use axum::body::Body;
use axum::extract::Query;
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
    serve(app).await
}

async fn serve(app: Router) -> Primary {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let gate = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Primary { gate, node: "node-one".into(), service_key: "sk-ragon-service".into(), ca_pem: None, node_id: None }
}

#[tokio::test]
async fn a_pairing_reply_is_read_up_to_a_limit_for_every_messenger() {
    let mut taken = Vec::new();
    for chunked in [false, true] {
        let primary = gate(json!({ "username": "user", "key": "sk-ragon-fresh", "pad": "a".repeat(MIB) }), chunked).await;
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

fn binding(n: usize) -> Value {
    json!({ "id": format!("b{n}"), "chat_kind": "matrix", "chat_identity": format!("{n}{}", "a".repeat(250)) })
}

/// A user may bind any number of chats: a list longer than one reply may be comes in pages. The
/// stand-in answers as the gate does (tests/test_accounts_gate_real.py): the whole list when no
/// `limit` is asked for, otherwise that many entries and, when there are more, where to go on.
#[tokio::test]
async fn a_list_of_bindings_above_the_limit_of_one_reply_is_read_in_pages() {
    const COUNT: usize = 60_000;
    let all: Vec<Value> = (0..COUNT).map(binding).collect();
    assert!(json!({ "bindings": all }).to_string().len() > 16 * MIB);
    let app = Router::new().route("/ragon/v1/bindings", get(move |Query(asked): Query<HashMap<String, String>>| {
        let from = asked.get("after").map_or(0, |after| after.parse::<usize>().unwrap());
        let to = asked.get("limit").map_or(COUNT, |limit| COUNT.min(from + limit.parse::<usize>().unwrap()));
        let mut page = json!({ "bindings": all[from..to] });
        if to < COUNT { page["next"] = json!(to.to_string()); }
        async move { page.to_string() }
    }));
    let listed = serve(app).await.sessions("sk-ragon-fresh").await.expect("the whole list");
    assert_eq!(listed.len(), COUNT);
    assert!(listed.iter().enumerate().all(|(n, (id, ..))| *id == format!("b{n}")), "in the gate's order");
}

/// Pages that lead nowhere end the reading, and no part of a list is shown as the whole.
#[tokio::test]
async fn pages_of_bindings_that_lead_nowhere_are_refused() {
    for page in [json!({ "bindings": [binding(1)], "next": "same" }), json!({ "bindings": [], "next": "more" })] {
        let reading = gate(page, false).await;
        let read = tokio::time::timeout(std::time::Duration::from_secs(5), reading.sessions("sk-ragon-fresh")).await;
        assert_eq!(read.expect("the reading ends"), Err(Refused::Unreachable));
    }
}

/// A gate that always has one more page is left after the time one request has.
#[tokio::test]
async fn pages_of_bindings_without_an_end_are_left_after_the_time_limit() {
    let app = Router::new().route("/ragon/v1/bindings", get(|Query(asked): Query<HashMap<String, String>>| async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let from = asked.get("after").map_or(0, |after| after.parse::<usize>().unwrap());
        json!({ "bindings": [binding(from)], "next": (from + 1).to_string() }).to_string()
    }));
    let primary = serve(app).await;
    let read = tokio::time::timeout(std::time::Duration::from_secs(20), primary.sessions("sk-ragon-fresh")).await;
    assert_eq!(read.expect("the reading ends"), Err(Refused::Unreachable));
}

/// A malformed page after a good one refuses the whole list. The gate always sends the array, and
/// leaves `next` out on the last page.
#[tokio::test]
async fn a_malformed_later_page_of_bindings_is_refused() {
    let mut shown = Vec::new();
    for later in [
        json!({}),
        json!({ "bindings": null }),
        json!({ "bindings": { "id": "b2" } }),
        json!({ "bindings": [binding(2)], "next": 2 }),
        json!({ "bindings": [binding(2)], "next": null }),
    ] {
        let page = later.to_string();
        let app = Router::new().route("/ragon/v1/bindings", get(move |Query(asked): Query<HashMap<String, String>>| {
            let first = json!({ "bindings": [binding(1)], "next": "1" }).to_string();
            let answer = if asked.contains_key("after") { page.clone() } else { first };
            async move { answer }
        }));
        match serve(app).await.sessions("sk-ragon-fresh").await {
            Ok(listed) => shown.push((later.to_string().chars().take(40).collect::<String>(), listed.len())),
            Err(refused) => assert_eq!(refused, Refused::Unreachable),
        }
    }
    assert!(shown.is_empty(), "shown as the whole list: {shown:?}");
}
