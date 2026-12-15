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
                (enabled(slot, &cfg) && selected).then_some(id)
            })
            .collect();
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
        if self.slots.is_empty() {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "No search engines installed",
            );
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
