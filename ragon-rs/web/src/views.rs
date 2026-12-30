//! `POST /api/views/<command>` for the phone bridges. No command yet: the tests are written first.

use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::post;

use crate::server::Server;

pub(crate) const PATH: &str = "/api/views/";

#[derive(Default)]
pub(crate) struct Stores;

pub fn routes() -> Router<Arc<Server>> {
    Router::new().route("/api/views/{command}", post(|| async { (StatusCode::NOT_FOUND, "{}") }))
}
