use super::{
    gate::Slot,
    query::{Format, Params},
    rank::rank,
    settings::Settings,
};
use crate::{Category, Engine, EngineCtx, Query};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, RawQuery, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use futures::{StreamExt, stream};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

#[derive(Eq, PartialEq, Hash)]
struct CacheKey {
    query: Query,
    engines: Vec<&'static str>,
    ttl: u64,
    credential_revision: u64,
}
type Cache = Mutex<HashMap<CacheKey, (Instant, Arc<Value>)>>;

struct Service {
    ctx: EngineCtx,
    slots: BTreeMap<&'static str, Slot>,
    cache: Cache,
    capacity: Semaphore,
}

/// Construct the same HTTP service for production or an offline set of adapters.
/// Duplicate IDs would share provenance and suspension state, so reject them.
pub fn router(engines: Vec<Box<dyn Engine>>, ctx: EngineCtx) -> Result<Router, &'static str> {
    let mut slots = BTreeMap::new();
    for e in engines {
        if e.id().is_empty() || slots.insert(e.id(), Slot::new(e)).is_some() {
            return Err("invalid or duplicate search engine ID");
        }
    }
    let service = Arc::new(Service {
        ctx,
        slots,
        cache: Mutex::default(),
        capacity: Semaphore::new(4),
    });
    let janitor = Arc::downgrade(&service);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let Some(s) = janitor.upgrade() else { break };
            s.cache
                .lock()
                .unwrap()
                .retain(|_, (expiry, _)| *expiry > Instant::now());
        }
    });
    Ok(Router::new()
        .route("/healthz", get(|| async { "OK\n" }))
        .route("/config", get(config))
        .route(
            "/search",
            get(get_search)
                .post(post_search)
                .route_layer(axum::middleware::from_fn_with_state(
                    service.clone(),
                    require_network,
                )),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(axum::middleware::map_response(
            |mut r: Response| async move {
                r.headers_mut().insert(
                    header::CACHE_CONTROL,
                    header::HeaderValue::from_static("no-store"),
                );
                r
            },
        ))
        .with_state(service))
}

fn enabled(slot: &Slot, settings: &Settings) -> bool {
    let name = slot.engine.id();
    let categories = slot.engine.categories();
    categories.iter().any(|c| {
        if *c == Category::General {
            settings.general
        } else {
            settings.verticals
        }
    }) && !settings.disabled_engines.iter().any(|s| s == name)
        && settings
            .enabled_engines
            .as_ref()
            .is_none_or(|names| names.iter().any(|s| s == name))
}

fn error(status: StatusCode, text: &str) -> Response {
    (status, Json(json!({"error":text}))).into_response()
}

impl Service {
    async fn search(&self, params: Params) -> Response {
        let Some(format) = params.format() else {
            return (StatusCode::FORBIDDEN, Html("Forbidden")).into_response();
        };
        let (q, requested) = match params.parse() {
            Ok(v) => v,
            Err(e) => return error(StatusCode::BAD_REQUEST, &e),
        };
        let Ok(cfg) = Settings::read() else {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Invalid search configuration",
            );
        };
        let Ok((ctx, credential_revision)) = self.ctx.snapshot() else {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Cannot read search credentials",
            );
        };
        let engines: Vec<_> = self
            .slots
            .iter()
            .filter_map(|(&id, slot)| {
                let selected = if requested.is_empty() {
                    slot.engine.categories().iter().any(|c| {
                        q.categories.contains(c)
                            && if *c == Category::General {
                                cfg.general
                            } else {
                                cfg.verticals
                            }
                    })
                } else {
                    requested.iter().any(|v| v == id)
                };
                let date_filter = q.time_range.as_deref().is_none_or(|range| {
                    slot.engine.supports_time_range(range)
                        && (!slot.engine.needs_key() || ctx.configured(id))
                });
                (enabled(slot, &cfg) && selected && date_filter).then_some(id)
            })
            .collect();
        if self.slots.is_empty() {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "No search engines installed",
            );
        }
        if q.time_range.is_some() && engines.is_empty() {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "No selected search engine can apply the requested time range",
            );
        }
        // Not 503 here or below: `ragon-search` reads that as an outage that passes within hours.
        if requested.is_empty() && !q.categories.is_empty() && engines.is_empty() {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                &format!(
                    "No enabled search engines for categories {}",
                    json!(q.categories)
                ),
            );
        }
        // A name no engine has stays an empty answer; a known engine that is off does not.
        if engines.is_empty()
            && requested
                .iter()
                .any(|name| self.slots.contains_key(name.as_str()))
        {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "The requested search engines are not enabled",
            );
        }
        let key = CacheKey {
            query: q,
            engines,
            ttl: cfg.cache_seconds.min(120),
            credential_revision,
        };
        let cached = self
            .cache
            .lock()
            .unwrap()
            .get(&key)
            .filter(|(t, _)| *t > Instant::now())
            .map(|(_, v)| v.clone());
        if let Some(body) = cached {
            return response(&body, format);
        }
        let Ok(_permit) = self.capacity.try_acquire() else {
            return error(StatusCode::TOO_MANY_REQUESTS, "Search busy");
        };
        let mut requests = Vec::with_capacity(key.engines.len());
        for &id in &key.engines {
            let slot = &self.slots[id];
            let query = &key.query;
            let ctx = &ctx;
            requests.push(async move { (id, slot.run(query, ctx).await) });
        }
        let mut replies = stream::iter(requests).buffer_unordered(16);
        let mut groups = Vec::new();
        let mut failures = Vec::new();
        while let Some((id, result)) = replies.next().await {
            match result {
                Ok(hits) => groups.push((id, hits)),
                Err(reason) => failures.push((id, reason)),
            }
        }
        drop(replies);
        if self.ctx.airgapped() {
            return error(StatusCode::SERVICE_UNAVAILABLE, "air-gapped");
        }
        groups.sort_by_key(|(id, _)| *id);
        failures.sort_by_key(|(id, _)| *id);
        let rows = rank(groups);
        let cacheable = !rows.is_empty() && key.ttl > 0;
        let body = Arc::new(
            json!({"query":key.query.q,"number_of_results":0,"results":rows,
            "answers":[],"corrections":[],"infoboxes":[],"suggestions":[],"unresponsive_engines":failures}),
        );
        if cacheable && body.to_string().len() <= 128 * 1024 {
            let expiry = Instant::now() + Duration::from_secs(key.ttl);
            let mut cache = self.cache.lock().unwrap();
            if cache.len() >= 64
                && let Some(old) = cache.values().map(|(t, _)| *t).min()
            {
                cache.retain(|_, (t, _)| *t != old);
            }
            cache.insert(key, (expiry, Arc::clone(&body)));
        }
        response(&body, format)
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn response(body: &Value, format: Format) -> Response {
    if matches!(format, Format::Json) {
        return Json(body).into_response();
    }
    let mut html = String::from(
        "<!doctype html><meta charset=utf-8><title>Search</title><form action='/search'><input name='q'><button>Search</button></form><ol>",
    );
    for r in body["results"].as_array().into_iter().flatten() {
        if let (Some(url), Some(title)) = (r["url"].as_str(), r["title"].as_str()) {
            html.push_str(&format!(
                "<li><a href=\"{}\">{}</a><p>{}</p></li>",
                escape(url),
                escape(title),
                escape(r["content"].as_str().unwrap_or_default())
            ));
        }
    }
    html.push_str("</ol>");
    Html(html).into_response()
}

// A supervised air gap takes precedence over parsing, body limits and cached results.
async fn require_network(
    State(service): State<Arc<Service>>,
    request: Request,
    next: axum::middleware::Next,
) -> Response {
    if service.ctx.airgapped() {
        error(StatusCode::SERVICE_UNAVAILABLE, "air-gapped")
    } else {
        next.run(request).await
    }
}

async fn get_search(State(s): State<Arc<Service>>, RawQuery(query): RawQuery) -> Response {
    s.search(Params::from_request(query.as_deref(), &[])).await
}

async fn post_search(
    State(s): State<Arc<Service>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let is_form = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| {
            v.trim()
                .eq_ignore_ascii_case("application/x-www-form-urlencoded")
        });
    s.search(Params::from_request(
        query.as_deref(),
        if is_form { &body } else { &[] },
    ))
    .await
}
async fn config(State(s): State<Arc<Service>>) -> Response {
    let Ok(cfg) = Settings::read() else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Invalid search configuration",
        );
    };
    let Ok((ctx, _)) = s.ctx.snapshot() else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Cannot read search credentials",
        );
    };
    let engines = s
        .slots
        .iter()
        .map(|(id, slot)| {
            let on = enabled(slot, &cfg);
            let (state, reason) = if !on {
                ("disabled", None)
            } else if slot.engine.needs_key() && !ctx.configured(id) {
                ("missing key", Some("API key required"))
            } else {
                slot.state()
            };
            json!({"name":id,"categories":slot.engine.categories(),"enabled":on,"state":state,"reason":reason,"needs_key":slot.engine.needs_key()})
        })
        .collect::<Vec<_>>();
    Json(json!({"engines":engines, "configured":{
        "brave": ctx.configured("brave"),
        "yep": ctx.configured("yep"),
        "google": ctx.configured("google cse"),
    }}))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EngineError, RawResult, async_trait};
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fake {
        id: &'static str,
        keyed: bool,
        fail: Option<u16>,
        calls: Arc<AtomicUsize>,
    }

    fn fake(id: &'static str) -> (Box<dyn Engine>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let engine = Fake {
            id,
            keyed: false,
            fail: None,
            calls: calls.clone(),
        };
        (Box::new(engine), calls)
    }

    #[async_trait]
    impl Engine for Fake {
        fn supports_time_range(&self, _range: &str) -> bool {
            self.id == "filtered"
        }
        fn id(&self) -> &'static str {
            self.id
        }
        fn categories(&self) -> &'static [Category] {
            &[Category::General]
        }
        fn needs_key(&self) -> bool {
            self.keyed
        }
        async fn search(&self, q: &Query, _: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(code) = self.fail {
                return Err(EngineError::Http(code));
            }
            Ok(vec![RawResult::new(
                "https://example.org/a?x=1&y=2",
                "<b>Title</b> \"q\"",
                format!("about {}", q.q),
                self.id,
                Category::General,
            )])
        }
    }

    async fn serve(engines: Vec<Box<dyn Engine>>) -> (String, reqwest::Client) {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = router(engines, EngineCtx::new(Default::default()).unwrap()).unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (base, reqwest::Client::builder().no_proxy().build().unwrap())
    }

    #[test]
    fn escape_covers_html_metacharacters_once() {
        assert_eq!(
            escape("<a href=\"x\">&</a>"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&lt;/a&gt;"
        );
        assert_eq!(escape("&amp;"), "&amp;amp;");
    }

    #[tokio::test]
    async fn the_html_page_escapes_every_field_and_skips_rows_without_a_title_or_url() {
        let body = json!({"results": [
            {"url": "https://e.org/?a=1&b=\"2\"", "title": "<script>x</script>", "content": "a & b"},
            {"url": "https://e.org/no-title"},
            {"title": "no url"},
        ]});
        let page = response(&body, Format::Html);
        assert_eq!(page.status(), StatusCode::OK);
        let html = axum::body::to_bytes(page.into_body(), usize::MAX)
            .await
            .unwrap();
        let html = String::from_utf8(html.to_vec()).unwrap();
        assert!(html.contains(
            "<li><a href=\"https://e.org/?a=1&amp;b=&quot;2&quot;\">&lt;script&gt;x&lt;/script&gt;</a><p>a &amp; b</p></li>"
        ), "{html}");
        assert_eq!(html.matches("<li>").count(), 1, "{html}");
        let empty = response(&json!({}), Format::Html);
        assert_eq!(empty.status(), StatusCode::OK);
        let json_page = response(&body, Format::Json);
        assert_eq!(json_page.headers()["content-type"], "application/json");
    }

    #[tokio::test]
    async fn the_router_refuses_empty_and_duplicate_engine_ids() {
        let ctx = || EngineCtx::new(Default::default()).unwrap();
        assert!(router(vec![fake("").0], ctx()).is_err());
        assert!(router(vec![fake("same").0, fake("same").0], ctx()).is_err());
        assert!(router(vec![fake("one").0, fake("two").0], ctx()).is_ok());
    }

    #[tokio::test]
    async fn search_validates_parameters_and_marks_every_reply_uncacheable() {
        let (engine, calls) = fake("fake");
        let (base, client) = serve(vec![engine]).await;
        let health = client.get(format!("{base}/healthz")).send().await.unwrap();
        assert_eq!(health.headers()["cache-control"], "no-store");
        assert_eq!(health.text().await.unwrap(), "OK\n");
        let get = |query: &[(&str, &str)]| client.get(format!("{base}/search")).query(query).send();
        assert_eq!(
            get(&[("q", "x"), ("format", "xml")])
                .await
                .unwrap()
                .status(),
            403
        );
        for bad in [
            vec![("q", "")],
            vec![("q", "   ")],
            vec![("q", "x"), ("pageno", "0")],
            vec![("q", "x"), ("pageno", "101")],
            vec![("q", "x"), ("time_range", "decade")],
            vec![("q", "x"), ("language", "english")],
            vec![("q", "x"), ("format", "json"), ("language", "en-USA")],
        ] {
            let reply = get(&bad).await.unwrap();
            assert_eq!(reply.status(), 400, "{bad:?}");
            assert_eq!(reply.headers()["cache-control"], "no-store");
            assert!(reply.json::<Value>().await.unwrap()["error"].is_string());
        }
        let long = "a".repeat(2049);
        assert_eq!(get(&[("q", long.as_str())]).await.unwrap().status(), 400);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_time_limited_search_skips_engines_without_the_filter() {
        let (engine, calls) = fake("fake");
        let (base, client) = serve(vec![engine]).await;
        let reply = client
            .get(format!("{base}/search"))
            .query(&[("q", "basalt"), ("time_range", "day"), ("format", "json")])
            .send()
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        // Not 503: `ragon-search` reads that as an outage that passes within hours.
        assert_eq!(reply.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = reply.json::<Value>().await.unwrap();
        assert!(body["error"].as_str().unwrap().contains("time range"));

        let (unfiltered, unfiltered_calls) = fake("fake");
        let (filtered, filtered_calls) = fake("filtered");
        let (base, client) = serve(vec![unfiltered, filtered]).await;
        let reply = client
            .get(format!("{base}/search"))
            .query(&[("q", "basalt"), ("time_range", "day"), ("format", "json")])
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        assert_eq!(unfiltered_calls.load(Ordering::SeqCst), 0);
        assert_eq!(filtered_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn search_returns_json_and_escaped_html_and_serves_repeats_from_the_cache() {
        let (engine, calls) = fake("fake");
        let (base, client) = serve(vec![engine]).await;
        let url = format!("{base}/search");
        let json: Value = client
            .get(&url)
            .query(&[("q", "basalt"), ("format", "json")])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(json["query"], "basalt");
        assert_eq!(json["results"][0]["title"], "<b>Title</b> \"q\"");
        assert_eq!(json["results"][0]["content"], "about basalt");
        assert_eq!(json["unresponsive_engines"], json!([]));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // The same query is cached; another page or query is not.
        for _ in 0..2 {
            client
                .get(&url)
                .query(&[("q", "basalt"), ("format", "json")])
                .send()
                .await
                .unwrap();
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        client
            .get(&url)
            .query(&[("q", "basalt"), ("format", "json"), ("pageno", "2")])
            .send()
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let html = client
            .get(&url)
            .query(&[("q", "basalt")])
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(
            html.contains("&lt;b&gt;Title&lt;/b&gt; &quot;q&quot;"),
            "{html}"
        );
        assert!(html.contains("https://example.org/a?x=1&amp;y=2"), "{html}");
        assert!(!html.contains("<b>Title</b>"));
    }

    #[tokio::test]
    async fn a_posted_form_overrides_the_url_and_a_non_form_body_is_ignored() {
        let (engine, calls) = fake("fake");
        let (base, client) = serve(vec![engine]).await;
        let url = format!("{base}/search?q=fromurl&format=json");
        let form: Value = client
            .post(&url)
            .header(
                "content-type",
                "Application/X-WWW-Form-Urlencoded; charset=utf-8",
            )
            .body("q=fromform")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(form["query"], "fromform");
        let plain: Value = client
            .post(&url)
            .header("content-type", "text/plain")
            .body("q=fromform")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(plain["query"], "fromurl");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let huge = client
            .post(&url)
            .body(vec![b'a'; 17 * 1024])
            .send()
            .await
            .unwrap();
        assert_eq!(huge.status(), 413);
    }

    #[tokio::test]
    async fn the_engines_parameter_selects_engines_and_failures_are_reported_and_not_cached() {
        let (good, good_calls) = fake("good");
        let bad_calls = Arc::new(AtomicUsize::new(0));
        let bad = Fake {
            id: "bad",
            keyed: false,
            fail: Some(404),
            calls: bad_calls.clone(),
        };
        let (base, client) = serve(vec![good, Box::new(bad)]).await;
        let url = format!("{base}/search");
        let ask = |engines: &'static str| {
            let client = client.clone();
            let url = url.clone();
            async move {
                client
                    .get(&url)
                    .query(&[("q", "x"), ("format", "json"), ("engines", engines)])
                    .send()
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap()
            }
        };
        let only_good = ask("good").await;
        assert_eq!(only_good["results"].as_array().unwrap().len(), 1);
        assert_eq!(bad_calls.load(Ordering::SeqCst), 0);
        let only_bad = ask("BAD").await;
        assert_eq!(only_bad["results"], json!([]));
        assert_eq!(
            only_bad["unresponsive_engines"],
            json!([["bad", "HTTP 404"]])
        );
        // An empty answer is never cached, so a repeat asks the engine again.
        ask("bad").await;
        assert_eq!(bad_calls.load(Ordering::SeqCst), 2);
        // No such engine: nothing is asked and nothing is returned.
        let none = ask("nope").await;
        assert_eq!(none["results"], json!([]));
        assert_eq!(good_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_recognized_category_without_an_enabled_engine_is_unavailable() {
        let (general, calls) = fake("general");
        let (base, client) = serve(vec![general]).await;
        let reply = client
            .get(format!("{base}/search?q=x&format=json&categories=videos"))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body: Value = reply.json().await.unwrap();
        assert!(body["error"].as_str().unwrap().contains("videos"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_router_with_no_engines_says_so_and_config_lists_engine_state() {
        let (base, client) = serve(vec![]).await;
        let reply = client
            .get(format!("{base}/search?q=x&format=json"))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 503);
        let config: Value = client
            .get(format!("{base}/config"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(config["engines"], json!([]));

        let keyed = Fake {
            id: "keyed",
            keyed: true,
            fail: None,
            calls: Arc::default(),
        };
        let (open, _) = fake("open");
        let (base, client) = serve(vec![open, Box::new(keyed)]).await;
        let config: Value = client
            .get(format!("{base}/config"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let engines = config["engines"].as_array().unwrap();
        assert_eq!(engines.len(), 2);
        let state = |name: &str| {
            engines
                .iter()
                .find(|e| e["name"] == name)
                .map(|e| (e["state"].clone(), e["needs_key"].clone()))
                .unwrap()
        };
        assert_eq!(state("open"), (json!("ready"), json!(false)));
        assert_eq!(state("keyed"), (json!("missing key"), json!(true)));
        assert_eq!(config["configured"]["brave"], false);
        // A keyed engine without its key is reported, not called.
        let reply: Value = client
            .get(format!("{base}/search?q=x&format=json&engines=keyed"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            reply["unresponsive_engines"],
            json!([["keyed", "API key required"]])
        );
    }

    /// An engine whose behaviour the test steers: it can hold every call until
    /// released, return a huge body, or return nothing.
    struct Steered {
        id: &'static str,
        calls: Arc<AtomicUsize>,
        gate: Option<Arc<tokio::sync::Semaphore>>,
        content_len: usize,
        empty: bool,
    }

    #[async_trait]
    impl Engine for Steered {
        fn id(&self) -> &'static str {
            self.id
        }
        fn categories(&self) -> &'static [Category] {
            &[Category::General]
        }
        fn needs_key(&self) -> bool {
            false
        }
        async fn search(&self, q: &Query, _: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = &self.gate {
                let _ = gate.acquire().await.unwrap();
            }
            if self.empty {
                return Ok(vec![]);
            }
            Ok(vec![RawResult::new(
                "https://example.org/a",
                "title",
                format!("{}{}", q.q, "x".repeat(self.content_len)),
                self.id,
                Category::General,
            )])
        }
    }

    fn steered(content_len: usize, empty: bool) -> (Box<dyn Engine>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let e = Steered {
            id: "steered",
            calls: calls.clone(),
            gate: None,
            content_len,
            empty,
        };
        (Box::new(e), calls)
    }

    async fn ask(client: &reqwest::Client, base: &str, q: &str) -> reqwest::Response {
        client
            .get(format!("{base}/search"))
            .query(&[("q", q), ("format", "json")])
            .send()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_fifth_concurrent_search_is_refused_as_busy_and_the_slot_frees_afterwards() {
        // One engine runs one search at a time, so each held request selects its own engine.
        let calls = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let engines: Vec<Box<dyn Engine>> = ["a", "b", "c", "d"]
            .into_iter()
            .map(|id| {
                Box::new(Steered {
                    id,
                    calls: calls.clone(),
                    gate: Some(gate.clone()),
                    content_len: 0,
                    empty: false,
                }) as Box<dyn Engine>
            })
            .collect();
        let (base, client) = serve(engines).await;
        let held: Vec<_> = (0..4)
            .map(|i| {
                let (c, b) = (client.clone(), base.clone());
                let id = ["a", "b", "c", "d"][i];
                tokio::spawn(async move {
                    c.get(format!("{b}/search"))
                        .query(&[("q", "held"), ("format", "json"), ("engines", id)])
                        .send()
                        .await
                        .unwrap()
                        .status()
                })
            })
            .collect();
        while calls.load(Ordering::SeqCst) < 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let busy = ask(&client, &base, "fifth").await;
        assert_eq!(busy.status(), 429);
        assert_eq!(busy.json::<Value>().await.unwrap()["error"], "Search busy");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            4,
            "a refused search never reaches an engine"
        );
        gate.add_permits(100);
        for h in held {
            assert_eq!(h.await.unwrap(), 200);
        }
        assert_eq!(ask(&client, &base, "after").await.status(), 200);
    }

    #[tokio::test]
    async fn an_empty_reply_is_never_cached_but_a_row_is() {
        let (empty, empty_calls) = steered(0, true);
        let (base, client) = serve(vec![empty]).await;
        for _ in 0..2 {
            let body: Value = ask(&client, &base, "none").await.json().await.unwrap();
            assert_eq!(body["results"], json!([]));
        }
        assert_eq!(empty_calls.load(Ordering::SeqCst), 2);

        // A reply with a row is kept for the next identical query.
        let (small, small_calls) = steered(10, false);
        let (base, client) = serve(vec![small]).await;
        for _ in 0..2 {
            assert_eq!(ask(&client, &base, "small").await.status(), 200);
        }
        assert_eq!(small_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_full_cache_drops_its_oldest_entry_to_admit_a_new_one() {
        let (engine, calls) = steered(0, false);
        let (base, client) = serve(vec![engine]).await;
        for i in 0..64 {
            ask(&client, &base, &format!("q{i}")).await;
        }
        assert_eq!(calls.load(Ordering::SeqCst), 64);
        // The 65th distinct query evicts the entry that expires first (q0).
        ask(&client, &base, "q64").await;
        assert_eq!(calls.load(Ordering::SeqCst), 65);
        ask(&client, &base, "q64").await;
        ask(&client, &base, "q63").await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            65,
            "newer entries stay cached"
        );
        ask(&client, &base, "q0").await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            66,
            "the oldest entry was evicted"
        );
    }
}
