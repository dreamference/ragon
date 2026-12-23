//! Codex's log store, `logs_2.sqlite`, holds no text of the user (OBSERVABILITY O4, patch 0037): the
//! real layer and store, with events as Codex logs them.
#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::sync::Arc;

use codex_state::log_db;
use codex_state::{LogQuery, SqliteConfig, StateRuntime};
use codex_utils_absolute_path::AbsolutePathBuf;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

struct Silent;

impl log_db::LogWriteFailureReporter for Silent {
    fn report_failure(&self, _diagnostic: &str) {}
}

/// At the places of the pinned Codex that log a text, and at one that a later Codex may add.
fn log(secret: &str) {
    let error = std::io::Error::other(secret.to_string());
    let error: &(dyn std::error::Error + 'static) = &error;
    tracing::warn!(target: "codex_core::event_mapping", "Output text in user message: {secret}");
    tracing::trace!(target: "codex_core::spawn", "spawn_child_async: {:?}", [secret]);
    tracing::debug!(target: "codex_app_server::process", "command: {:?}", [secret]);
    tracing::info!(target: "codex_app_server::outgoing_message", "<- response: {:?}", Some(secret));
    tracing::debug!(target: "codex_core::realtime", text = %secret, "appending text input");
    tracing::error!(target: "codex_core::tools", error, "{}", secret);
    tracing::debug!(target: "codex_new::place", tool_name = secret, item = ?Some(secret), "Submission");
    let span = tracing::trace_span!(
        target: "codex_mcp::rmcp_client", "listed", server_name = "files", cwd = secret, turn_id = tracing::field::Empty
    );
    span.record("turn_id", tracing::field::display("turn-1"));
    span.record("turn_id", tracing::field::display(secret));
    span.in_scope(|| {
        tracing::info!(target: "rmcp::service", peer_info = ?Some(secret), "Service initialized as client");
        tracing::warn!(target: "codex_mcp::rmcp_client", server_name = "files", error = %secret, tries = 2, "MCP server startup failed");
    });
    tracing::info_span!(target: "codex_core", "turn", thread_id = "thread-1").in_scope(|| {
        tracing::info!(target: "codex_core::tools", "ToolCall: exec_command {}", secret);
    });
}

#[test]
async fn a_row_has_the_size_of_a_text_and_not_the_text() {
    let secret = "delete the harbour plan, please";
    let home = tempfile::tempdir().unwrap();
    let path = AbsolutePathBuf::from_absolute_path(home.path()).unwrap();
    let runtime =
        StateRuntime::init(SqliteConfig::new_for_testing(path), "provider".to_string()).await.unwrap();
    let layer = log_db::start(runtime.clone(), Arc::new(Silent));
    let guard = tracing_subscriber::registry()
        .with(layer.clone().with_filter(log_db::default_filter()))
        .set_default();
    log(secret);
    layer.flush().await;
    drop(guard);

    let rows = runtime.query_logs(&LogQuery::default()).await.unwrap();
    // The reader finds the rows of one conversation as before.
    assert_eq!(rows[9].thread_id.as_deref(), Some("thread-1"));
    let rows: Vec<String> = rows.into_iter().map(|row| row.message.unwrap_or_default()).collect();
    // Every event still has its row.
    assert_eq!(rows.len(), 10);
    assert_eq!(rows[0], "message=[60 bytes]");
    assert_eq!(rows[6], "Submission tool_name=[31 bytes] item=[39 bytes]");
    let span = "listed{server_name=files cwd=[31 bytes] turn_id=turn-1 turn_id=[31 bytes]}:";
    assert_eq!(rows[7], format!("{span} Service initialized as client peer_info=[39 bytes]"));
    assert_eq!(rows[8], format!("{span} MCP server startup failed server_name=files error=[31 bytes] tries=2"));
    let mut stores = 0;
    for entry in std::fs::read_dir(home.path()).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        stores += 1;
        assert!(!bytes.windows(7).any(|window| window == b"harbour"));
    }
    assert!(stores > 0);
}
