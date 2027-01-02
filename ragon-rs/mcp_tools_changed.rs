//! Reads the tools of an MCP server again after it said that they changed (tracker #5849).
//! Compiled into Codex's `codex-mcp` by codex-patches/0104.

use std::sync::atomic::Ordering;
use std::time::Duration;

use futures::future::join_all;
use tracing::warn;

use super::McpConnectionSet;
use crate::rmcp_client::list_tools_for_client_uncached;

impl McpConnectionSet {
    /// Runs before a step takes its tools. However often a server said it, its list is read once.
    /// The step waits `grace` for that, as for an optional server that starts (zero: until it is
    /// done); a list that comes later is there for the next step. A client's lists are read one after
    /// the other, so an older answer never replaces a newer one.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "the next reading must wait until this one is published"
    )]
    pub(crate) async fn relist_changed_tools(&self, grace: Duration) {
        join_all(self.servers.iter().map(|(name, view)| async move {
            // The catalog of the apps has its own refresh.
            if view.connection.client.is_codex_apps_mcp_server {
                return;
            }
            let Some(client) = view.connection.client.ready_client() else {
                return;
            };
            let Some(changed) = client.client.tools_changed().await else {
                return;
            };
            // A call that still runs holds the catalog; the mark stays for a later step.
            if client.tool_catalog.in_use() || !changed.load(Ordering::Acquire) {
                return;
            }
            let (name, limit) = (name.clone(), view.catalog_item_limit);
            let timeout = view.connection.startup_timeout;
            let relist = tokio::spawn(async move {
                // While another reading runs, the mark stays for the step after it.
                let Ok(_reading) = client.tool_catalog.refresh_lock.try_lock() else {
                    return;
                };
                if !changed.swap(false, Ordering::AcqRel) {
                    return;
                }
                let listed = list_tools_for_client_uncached(
                    &name,
                    /*is_codex_apps_mcp_server*/ false,
                    /*codex_apps_refresh_trigger*/ "list_changed",
                    &client.client,
                    Some(timeout),
                    limit,
                    client.server_instructions.as_deref(),
                )
                .await;
                let published = match listed {
                    Ok(tools) => client.tool_catalog.try_replace(tools),
                    Err(error) => {
                        warn!("failed to read the changed tools of MCP server '{name}': {error:#}");
                        false
                    }
                };
                if !published {
                    changed.store(true, Ordering::Release);
                }
            });
            let wait = if grace.is_zero() { timeout } else { grace };
            let _ = tokio::time::timeout(wait, relist).await;
        }))
        .await;
    }
}
