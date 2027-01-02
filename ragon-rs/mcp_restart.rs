//! Starts a stdio MCP server again that ended or did not start (tracker #5843).
//! Compiled into Codex's `codex-mcp` by codex-patches/0105.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use codex_rmcp_client::RmcpClient;
use futures::FutureExt;
use futures::future::join_all;

use super::McpConnectionSet;
use crate::rmcp_client::{ManagedClientFuture, StartupOutcomeError};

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

/// The client of a stdio server's last start, whether or not that start succeeded.
#[derive(Clone, Default)]
pub(crate) struct LastStdioClient(Arc<Mutex<Option<Arc<RmcpClient>>>>);

impl LastStdioClient {
    fn get(&self) -> Option<Arc<RmcpClient>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn set(&self, client: &Arc<RmcpClient>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(client));
    }

    /// Ends a server whose start failed now, not at the next start.
    pub(crate) fn end(&self) {
        if let Some(client) = self.get() {
            tokio::spawn(async move { client.shutdown().await });
        }
    }

    /// Starts the server when nothing of its predecessor runs any more: the two may need the same
    /// file or port. While something may still run there is no start, and the caller tries again later.
    pub(crate) fn start_again(
        self,
        start: impl FnOnce() -> ManagedClientFuture + Send + 'static,
    ) -> ManagedClientFuture {
        async move {
            if let Some(client) = self.get() {
                client.stop().await.map_err(|error| {
                    StartupOutcomeError::from(anyhow::anyhow!("the server's last process did not end: {error}"))
                })?;
            }
            start().await
        }
        .boxed()
        .shared()
    }
}
