//! Starts a stdio MCP server again that ended or did not start (tracker #5843).
//! Compiled into Codex's `codex-mcp` by codex-patches/0105.

use std::time::Duration;

use futures::future::join_all;

use super::McpConnectionSet;

impl McpConnectionSet {
    /// Runs before a step takes its tools. `restart_stopped_stdio` says which server is due and keeps
    /// the time between two starts. The step waits `grace` for a start, as for an optional
    /// server (zero: until it is done); a server that takes longer is there for the next step.
    pub(crate) async fn restart_stopped_servers(&self, grace: Duration) {
        join_all(self.servers.values().map(|view| async move {
            if let Some(restart) = view.connection.client.restart_stopped_stdio().await {
                let timeout = view.connection.startup_timeout;
                let wait = if grace.is_zero() { timeout } else { grace };
                let _ = tokio::time::timeout(wait, restart).await;
            }
        }))
        .await;
    }
}
