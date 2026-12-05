//! Own the browser turn sockets at Codex's actual lifecycle boundary.

use codex_analytics::TurnAnalyticsMetadata;
use codex_config::McpServerTransportConfig;
use codex_core::config::Config;
use codex_extension_api::{
    ExtensionFuture, ExtensionRegistryBuilder, McpServerContribution, McpServerContributionContext,
    McpServerContributor, ThreadLifecycleContributor, ThreadStartInput, TurnAbortInput,
    TurnLifecycleContributor, TurnStartInput, TurnStopInput,
};
use ragon_browser::turn::{CHANNEL_ENV, CHECK, INTERRUPT, SOCKET_TIMEOUT, WATCH, socket_path};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixListener as StdListener;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;
use tokio::task::JoinHandle;

const SERVER: &str = "ragon_browser";
const MAX_WATCHERS: usize = 64;

struct BrowserTurns;
struct Channel(String);

pub(crate) fn install(registry: &mut ExtensionRegistryBuilder<Config>) {
    registry.mcp_server_contributor(Arc::new(BrowserTurns));
    registry.thread_lifecycle_contributor(Arc::new(BrowserTurns));
    registry.turn_lifecycle_contributor(Arc::new(BrowserTurns));
}

fn channel(config: &Config) -> Option<&str> {
    let server = config.mcp_servers.get().get(SERVER)?;
    let McpServerTransportConfig::Stdio {
        command, args, env, ..
    } = &server.transport
    else {
        return None;
    };
    if !server.enabled
        || std::env::current_exe().ok()?.to_str()? != command
        || args.iter().map(String::as_str).ne(["browser", "serve"])
    {
        return None;
    }
    env.as_ref()?.get(CHANNEL_ENV).map(String::as_str)
}

impl McpServerContributor<Config> for BrowserTurns {
    fn id(&self) -> &'static str {
        SERVER
    }

    fn contribute<'a>(
        &'a self,
        context: McpServerContributionContext<'a, Config>,
    ) -> ExtensionFuture<'a, Vec<McpServerContribution>> {
        Box::pin(async move {
            if context
                .session_source()
                .is_some_and(|source| !source.is_non_root_agent())
                && channel(context.config()).is_some()
            {
                return Vec::new();
            }
            vec![McpServerContribution::Remove {
                name: SERVER.into(),
            }]
        })
    }
}

impl ThreadLifecycleContributor<Config> for BrowserTurns {
    fn on_thread_start<'a>(
        &'a self,
        input: ThreadStartInput<'a, Config>,
    ) -> ExtensionFuture<'a, ()> {
        Box::pin(async move {
            if !input.session_source.is_non_root_agent()
                && let Some(channel) = channel(input.config)
            {
                input.thread_store.insert(Channel(channel.into()));
            }
        })
    }
}

impl TurnLifecycleContributor for BrowserTurns {
    fn on_turn_start<'a>(&'a self, input: TurnStartInput<'a>) -> ExtensionFuture<'a, ()> {
        Box::pin(async move {
            let Some(channel) = input.thread_store.get::<Channel>() else {
                return;
            };
            // Recovery reuses an interrupted turn ID. It must not restore browser access
            // under the ID whose pending work and approvals were already cancelled.
            if let Some(metadata) = input.turn_store.get::<Arc<dyn TurnAnalyticsMetadata>>()
                && metadata.turn_trigger().as_deref() == Some("retry")
            {
                return;
            }
            let Some(socket) = socket_path(&channel.0, input.turn_id) else {
                return;
            };
            match TurnSocket::bind(socket) {
                Ok(owner) => {
                    input.turn_store.insert(owner);
                }
                Err(error) => eprintln!("ragon browser turn lifecycle: {error}"),
            }
        })
    }

    fn on_turn_stop<'a>(&'a self, input: TurnStopInput<'a>) -> ExtensionFuture<'a, ()> {
        Box::pin(async move {
            input.turn_store.remove::<TurnSocket>();
        })
    }

    fn on_turn_abort<'a>(&'a self, input: TurnAbortInput<'a>) -> ExtensionFuture<'a, ()> {
        Box::pin(async move {
            input.turn_store.remove::<TurnSocket>();
        })
    }
}

struct TurnSocket {
    path: PathBuf,
    listener: JoinHandle<()>,
}

impl TurnSocket {
    fn bind(path: PathBuf) -> io::Result<Self> {
        let directory = path
            .parent()
            .ok_or_else(|| io::Error::other("missing turn socket directory"))?;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(directory)?;
        let listener = StdListener::bind(&path)?;
        let listener = listener
            .set_nonblocking(true)
            .and_then(|()| UnixListener::from_std(listener));
        let listener = match listener {
            Ok(listener) => listener,
            Err(error) => {
                let _ = std::fs::remove_file(&path);
                return Err(error);
            }
        };
        let listener = tokio::spawn(listen(listener, path.clone()));
        Ok(Self { path, listener })
    }
}

impl Drop for TurnSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        self.listener.abort();
    }
}

async fn listen(listener: UnixListener, path: PathBuf) {
    let mut watchers = Vec::new();
    while let Ok((mut stream, _)) = listener.accept().await {
        let Ok(Ok(command)) = tokio::time::timeout(SOCKET_TIMEOUT, stream.read_u8()).await else {
            continue;
        };
        match command {
            WATCH if watchers.len() < MAX_WATCHERS => {
                if stream.write_u8(WATCH).await.is_ok() {
                    watchers.push(stream);
                }
            }
            CHECK => {
                let _ = stream.write_u8(CHECK).await;
            }
            INTERRUPT => {
                let _ = std::fs::remove_file(&path);
                drop(listener);
                drop(watchers);
                let _ = stream.write_u8(INTERRUPT).await;
                return;
            }
            _ => {}
        }
    }
    let _ = std::fs::remove_file(path);
}
