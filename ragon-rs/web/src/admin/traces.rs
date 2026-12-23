//! `GET /nodes/{nodeId}/traces` and `/traces/{id}`: the telemetry of the primary, read for the Admin
//! page (specs/DREAMFERENCE_OBSERVABILITY.md, O-D1). Names, times and counts only: the store holds no
//! words. While `[features] telemetry` is off the routes do not exist; the switch is read per request.
use super::{Caller, Record, Server, answer, authoritative_primary, failure, not_found, registry, text};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use ragon_log::telemetry::view;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Semaphore;

const DAYS_MAX: u64 = 14;

/// Reading the store parses all of it, so one read at a time.
static READING: Semaphore = Semaphore::const_new(1);

pub(super) fn handles(id: &str) -> bool {
    matches!(id, "localTraces" | "localTrace")
}

/// 32 lowercase hexadecimal digits, not all zero: what a trace is called in the store.
fn is_trace_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) && id.bytes().any(|b| b != b'0')
}

/// `days=N` (1 to 14, 1 by default) and nothing else.
fn days(uri: &Uri) -> Option<u64> {
    match uri.query() {
        None => Some(1),
        Some(query) => crate::ascii_uint(query.strip_prefix("days=")?).filter(|days| (1..=DAYS_MAX).contains(days)),
    }
}

/// An admin key, another node, and a switch that is off all answer as a path that does not exist.
pub(super) async fn serve(
    server: &Arc<Server>,
    caller: &Caller,
    headers: &HeaderMap,
    uri: &Uri,
    op: &registry::Operation,
    node: &str,
    id: Option<&str>,
) -> Response {
    let primary = authoritative_primary(server.admin.parts().fleet.as_ref());
    if caller.key.is_some() || primary.as_deref() != Some(node) {
        return not_found();
    }
    let Some(dir) = server.telemetry.store() else { return not_found() };
    if let Some(refused) = super::rate_limited(server, caller, headers, false, &op.id) {
        return refused;
    }
    let audit = |inputs: Value, result: &str| {
        server.admin.write(caller, Record { node, action: &op.id, inputs, risk: "read", step_up: false, result: result.into(), job: None });
    };
    let now_ms = server.admin.clock.now() * 1000;
    let Ok(_one) = READING.acquire().await else { return unavailable() };
    if op.id == "localTrace" {
        let Some(id) = id.filter(|id| is_trace_id(id)) else { return not_found() };
        if uri.query().is_some() {
            audit(json!({}), "refused: invalid_request");
            return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
        }
        let wanted = id.to_string();
        return match tokio::task::spawn_blocking(move || view::trace(&dir, now_ms, &wanted)).await {
            Ok(Some(found)) => {
                audit(json!({ "trace": id }), "ok");
                answer(StatusCode::OK, found)
            }
            Ok(None) => not_found(),
            Err(_) => unavailable(),
        };
    }
    let Some(days) = days(uri) else {
        audit(json!({}), "refused: invalid_request");
        return failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
    };
    let (seen, node_charts) = tokio::join!(tokio::task::spawn_blocking(move || view::overview(&dir, now_ms, days)), node_charts(server, days));
    let Ok(mut seen) = seen else { return unavailable() };
    seen["nodeCharts"] = node_charts;
    audit(json!({ "days": days }), "ok");
    answer(StatusCode::OK, seen)
}

fn unavailable() -> Response {
    failure(StatusCode::SERVICE_UNAVAILABLE, text::NOT_READY, json!({}))
}

/// The node monitor's samples as instruments; null when there is no monitor or it does not answer.
async fn node_charts(server: &Server, days: u64) -> Value {
    let Some(program) = server.config.monitor.as_deref() else { return Value::Null };
    let days = days.to_string();
    match crate::monitor_status::run(program, &["instruments", "--days", &days]).await {
        Ok(charts) if charts.is_object() => charts,
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trace_id_is_32_lowercase_hex_digits_and_not_all_zero() {
        assert!(is_trace_id("0af7651916cd43dd8448eb211c80319c"));
        for bad in ["", "0af7", "0AF7651916CD43DD8448EB211C80319C", "00000000000000000000000000000000", "..%2f..%2fcounters.json", "0af7651916cd43dd8448eb211c80319g"] {
            assert!(!is_trace_id(bad), "{bad}");
        }
    }

    #[test]
    fn days_are_one_to_fourteen() {
        let of = |uri: &str| days(&uri.parse().unwrap());
        assert_eq!((of("/t"), of("/t?days=1"), of("/t?days=14")), (Some(1), Some(1), Some(14)));
        for bad in ["/t?", "/t?days=0", "/t?days=15", "/t?days=+2", "/t?days=2&days=3", "/t?day=2"] {
            assert_eq!(of(bad), None, "{bad}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_monitors_charts_are_shown_and_a_monitor_that_fails_shows_none() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("monitor");
        let charts = |script: &str| {
            std::fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
            let config = crate::server::Config { monitor: Some(program.clone()), ..crate::server::Config::for_test(dir.path(), dir.path().join("home"), 3100) };
            async move { node_charts(&Server::new(config).unwrap(), 2).await }
        };
        assert_eq!(charts(r#"[ "$*" = "instruments --days 2" ] && echo '{"ragon.node.power":{}}'"#).await, json!({ "ragon.node.power": {} }));
        for failing in ["exit 1", "echo no", "echo '[]'"] {
            assert_eq!(charts(failing).await, Value::Null, "{failing}");
        }
    }
}
