use super::response;
use crate::{
    Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait, core::router,
};
use axum::{http::StatusCode, response::Html, routing::get};
use serde_json::{Value, json};
use std::net::Ipv4Addr;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct RecordedSearch {
    endpoint: String,
}

#[async_trait]
impl Engine for RecordedSearch {
    fn id(&self) -> &'static str {
        "duckduckgo web"
    }

    fn categories(&self) -> &'static [Category] {
        &[Category::General]
    }

    fn needs_key(&self) -> bool {
        false
    }

    async fn search(&self, _: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        response(ctx, ctx.get(&self.endpoint)).await?;
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn recorded_challenge_suspends_engine_before_next_query() {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let engine = RecordedSearch {
        endpoint: format!("http://{addr}/recording"),
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let app = router(
        vec![Box::new(engine)],
        EngineCtx::new(Default::default()).unwrap(),
    )
    .unwrap()
    .route(
        "/recording",
        get(move || async move {
            observed.fetch_add(1, Ordering::SeqCst);
            (
                StatusCode::ACCEPTED,
                Html(include_str!(
                    "../../../tests/fixtures/duckduckgo-web/challenge.html"
                )),
            )
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // Distinct queries keep the response cache out of the suspension check.
    for query in ["basalt", "granite"] {
        let reply: Value = client
            .get(format!("http://{addr}/search"))
            .query(&[
                ("q", query),
                ("engines", "duckduckgo web"),
                ("format", "json"),
            ])
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            reply["unresponsive_engines"],
            json!([["duckduckgo web", "Suspended: access denied"]])
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
    let config: Value = client
        .get(format!("http://{addr}/config"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let engine = &config["engines"][0];
    assert_eq!(engine["name"], "duckduckgo web");
    assert_eq!(engine["state"], "suspended");
    assert_eq!(engine["reason"], "access denied");
    server.abort();
}
