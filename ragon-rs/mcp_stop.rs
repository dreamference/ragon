//! Waits until a stdio MCP server is gone, so that its successor can start (tracker #5843).
//! Compiled into Codex's `codex-rmcp-client` by codex-patches/0105.

use std::io;
use std::time::Duration;

use codex_exec_server::ExecProcessEvent;
#[cfg(unix)]
use codex_utils_pty::process_group::process_group_exists;
use tokio::sync::broadcast::error::RecvError;
#[cfg(unix)]
use tokio::time::sleep;
use tokio::time::timeout;

use super::{StdioServerProcessHandle, StdioServerProcessKind};

/// Longer than the grace period after which a process group is killed.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

impl StdioServerProcessHandle {
    /// Terminates the server and waits until it is gone. Only a success is kept: after an error the
    /// next call tries again.
    pub(crate) async fn stop(&self) -> io::Result<()> {
        let stop = || async { timeout(STOP_TIMEOUT, self.terminate_and_wait()).await? };
        self.inner.stopped.get_or_try_init(stop).await.copied()
    }

    async fn terminate_and_wait(&self) -> io::Result<()> {
        self.terminate().await?;
        match &self.inner.kind {
            // A child that left the server's process group is out of reach.
            #[cfg(unix)]
            StdioServerProcessKind::Local(Some(process)) => {
                while process_group_exists(process.process_group_id)? {
                    sleep(Duration::from_millis(20)).await;
                }
            }
            // On Windows `terminate` itself ends the job and reports an error.
            StdioServerProcessKind::Local(_) => {}
            StdioServerProcessKind::Executor(process) => {
                // Starts with the events so far.
                let mut events = process.subscribe_events();
                loop {
                    match events.recv().await {
                        Ok(ExecProcessEvent::Exited { .. } | ExecProcessEvent::Closed { .. }) => break,
                        Ok(ExecProcessEvent::Failed(error)) => return Err(io::Error::other(error)),
                        Ok(ExecProcessEvent::Output(_)) | Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => return Err(io::Error::other("the executor is gone")),
                    }
                }
            }
        }
        Ok(())
    }
}
