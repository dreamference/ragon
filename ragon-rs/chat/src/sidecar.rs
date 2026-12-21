//! Native sidecar entry point for the Telegram bridge (`bridge-telegram`, interfaces I1, I2, I7).
//!
//! Supervised by `ragon server run` as `ragon chat telegram serve --port <port> --data-dir <dir>
//! --state-dir <dir>`:
//! - Binds a loopback-only HTTP health and status server on `127.0.0.1:<port>` (default 3192):
//!   - `GET /healthz` answers `200 OK` `{"ok": true}` once ready;
//!   - `GET /status` answers `200 OK` `{"detail": "..."}` using Linux status wording (Q32).
//! - Stays alive with zero outbound network traffic (`detail = "off"`) when no bot token is
//!   configured in the node's secret store (so Q43's "all sidecars on at
//!   install" never triggers W9's 5-failure crash-loop), starting the Telegram adapter as soon as
//!   a token is configured and stopping it at once when `ragon chat telegram off` deletes it.
//! - Pauses all outbound Bot API traffic (`detail = "paused (air-gapped)"`) while `RAGON_AIRGAPPED=1`
//!   or the user-level air gap is `on` (W12 / Q40).
//! - Refuses any `--token` / `--bot-token` argument on the command line (I2, Q63).

use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};

use crate::agent::{AgentHandle, WebTarget};
use crate::bindings::Bindings;
use crate::cli::{Environment, SupervisedDirs, chat_flag, hub_config_in, mode_line};
use crate::hub::Hub;
use crate::store::TelegramConfig;
use crate::telegram::{self, RuntimeState, SupervisedTelegram};

/// Descriptor id for the native Telegram bridge sidecar (I1).
pub const SIDECAR_ID: &str = "bridge-telegram";

/// Default loopback port for `bridge-telegram`'s `/healthz` and `/status` endpoints.
pub const DEFAULT_PORT: u16 = 3192;

const USAGE: &str = "Usage: ragon chat telegram serve [--port <port>] [--data-dir <dir>] [--state-dir <dir>] [--web-state <dir>] [--api-root <url>]";

/// Parsed command-line options for `ragon chat telegram serve`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidecarOptions {
    pub port: u16,
    pub data_dir: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    pub web_state: Option<PathBuf>,
    pub api_root: String,
    pub poll_interval: Duration,
}

impl Default for SidecarOptions {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            data_dir: None,
            state_dir: None,
            web_state: None,
            api_root: telegram::API_ROOT.to_string(),
            poll_interval: Duration::from_secs(2),
        }
    }
}

impl SidecarOptions {
    /// Parses arguments after `ragon chat telegram serve`. Refuses secret flags on argv (I2).
    pub fn parse(args: &[String]) -> Result<SidecarOptions, String> {
        let mut opts = SidecarOptions::default();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            if arg == "--token"
                || arg == "--bot-token"
                || arg.starts_with("--token=")
                || arg.starts_with("--bot-token=")
            {
                return Err(
                    "refused: secrets come from the secret store, never from command-line arguments"
                        .to_string(),
                );
            }
            match arg.as_str() {
                "--port" => {
                    let raw = iter
                        .next()
                        .ok_or_else(|| format!("--port needs a port number\n{USAGE}"))?;
                    opts.port = ragon_web_server::ascii_uint::<u16>(&raw)
                        .ok_or_else(|| format!("invalid --port {raw:?}\n{USAGE}"))?;
                }
                "--data-dir" => {
                    let dir = iter
                        .next()
                        .filter(|v| !v.is_empty() && !v.starts_with("--"))
                        .ok_or_else(|| format!("--data-dir needs a folder\n{USAGE}"))?;
                    opts.data_dir = Some(PathBuf::from(dir));
                }
                "--state-dir" => {
                    let dir = iter
                        .next()
                        .filter(|v| !v.is_empty() && !v.starts_with("--"))
                        .ok_or_else(|| format!("--state-dir needs a folder\n{USAGE}"))?;
                    opts.state_dir = Some(PathBuf::from(dir));
                }
                "--web-state" => {
                    let dir = iter
                        .next()
                        .filter(|v| !v.is_empty() && !v.starts_with("--"))
                        .ok_or_else(|| format!("--web-state needs a folder\n{USAGE}"))?;
                    opts.web_state = Some(PathBuf::from(dir));
                }
                "--api-root" => {
                    let url = iter
                        .next()
                        .filter(|v| !v.is_empty() && !v.starts_with("--"))
                        .ok_or_else(|| format!("--api-root needs a URL\n{USAGE}"))?;
                    opts.api_root = url.clone();
                }
                "-h" | "--help" => return Err(USAGE.to_string()),
                other => return Err(format!("unknown argument {other:?}\n{USAGE}")),
            }
        }
        Ok(opts)
    }
}

/// Tracks live air-gap state for a long-running `"network": "local"` sidecar (I2 line 36).
///
/// The supervisor passes `RAGON_AIRGAPPED=1|0` at process start and leaves `local` sidecars
/// running when the operator later changes the node's air-gap setting. [`AirgapWatch`] respects an
/// inherited `RAGON_AIRGAPPED=1` at boot while no configuration file has changed since startup, and
/// follows live `config.toml` / `DREAMFERENCE_RAGON_AIRGAPPED` transitions (`on -> off` and
/// `off -> on`) thereafter.
pub struct AirgapWatch {
    paths: Vec<PathBuf>,
    startup_sup_env: bool,
    initial_files: Vec<(PathBuf, Option<std::time::SystemTime>, Option<String>)>,
    config_changed: std::sync::atomic::AtomicBool,
}

impl AirgapWatch {
    pub fn new(node_dir: Option<&Path>, home: &Path) -> Self {
        let mut paths = Vec::new();
        if let Some(explicit) = std::env::var_os("DREAMFERENCE_CONFIG_PATH")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
        {
            paths.push(explicit);
        }
        if let Some(node) = node_dir {
            let node_cfg = node.join("config.toml");
            if !paths.contains(&node_cfg) {
                paths.push(node_cfg);
            }
        }
        let user_cfg = home.join(".config/dreamference/config.toml");
        if !paths.contains(&user_cfg) {
            paths.push(user_cfg);
        }
        let startup_sup_env =
            supervisor_env_airgapped(std::env::var("RAGON_AIRGAPPED").ok().as_deref());
        let initial_files = Self::snapshot(&paths);
        Self {
            paths,
            startup_sup_env,
            initial_files,
            config_changed: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn snapshot(
        paths: &[PathBuf],
    ) -> Vec<(PathBuf, Option<std::time::SystemTime>, Option<String>)> {
        paths
            .iter()
            .map(|p| {
                let mtime = std::fs::metadata(p).and_then(|m| m.modified()).ok();
                let text = std::fs::read_to_string(p).ok();
                (p.clone(), mtime, text)
            })
            .collect()
    }

    pub fn is_airgapped(&self) -> bool {
        use std::sync::atomic::Ordering;
        let current = Self::snapshot(&self.paths);
        if !self.config_changed.load(Ordering::SeqCst) && current != self.initial_files {
            self.config_changed.store(true, Ordering::SeqCst);
        }
        let configs: Vec<(PathBuf, String)> = current
            .into_iter()
            .filter_map(|(path, _, text)| text.map(|t| (path, t)))
            .collect();
        let env_override = std::env::var(ragon_airgapped::ENV_VAR).ok();
        let resolved = ragon_airgapped::resolve_from(None, env_override.as_deref(), &configs);
        if resolved.level == ragon_airgapped::Level::On {
            return true;
        }
        if self.config_changed.load(Ordering::SeqCst)
            && resolved.source != ragon_airgapped::Source::Default
        {
            return false;
        }
        self.startup_sup_env
            && supervisor_env_airgapped(std::env::var("RAGON_AIRGAPPED").ok().as_deref())
    }
}
/// Whether `RAGON_AIRGAPPED` from the supervisor environment marks this sidecar air-gapped (I2).
pub fn supervisor_env_airgapped(raw: Option<&str>) -> bool {
    matches!(
        raw.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true" | "on" | "yes")
    )
}

/// Resolves the `ragon web` state directory on a node (`--web-state`, else `<node_dir>/web/.ragon/web`,
/// `<node_dir>/web`, or `<codex_home>/web`).
pub fn resolve_web_state(
    explicit: Option<&Path>,
    node_dir: Option<&Path>,
    codex_home: &Path,
) -> PathBuf {
    if let Some(dir) = explicit {
        return dir.to_path_buf();
    }
    if let Some(node) = node_dir {
        let node_web_ragon = node.join("web").join(".ragon").join("web");
        if node_web_ragon.exists() || node.join("web").exists() {
            return node_web_ragon;
        }
    }
    ragon_web_server::auth::state_dir(codex_home)
}

/// Reads whether `id` is currently running from the supervisor's state files (`sidecars.json` per I2
/// or `sidecars-state.json`).
pub fn sidecar_running_in_state(state_dir: &Path, id: &str) -> Option<bool> {
    for name in ["sidecars.json", "sidecars-state.json"] {
        let Ok(text) = std::fs::read_to_string(state_dir.join(name)) else {
            continue;
        };
        let Ok(doc) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if let Some(running) = extract_sidecar_running(&doc, id) {
            return Some(running);
        }
    }
    None
}

fn entry_is_running(entry: &Value) -> bool {
    if let Some(flag) = entry.get("running").and_then(Value::as_bool) {
        return flag;
    }
    matches!(
        entry.get("state").and_then(Value::as_str),
        Some("running" | "healthy" | "starting")
    )
}

fn extract_sidecar_running(doc: &Value, id: &str) -> Option<bool> {
    if let Some(items) = doc.as_array() {
        return items
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
            .map(entry_is_running);
    }
    if let Some(items) = doc.get("sidecars").and_then(Value::as_array) {
        return items
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
            .map(entry_is_running);
    }
    if let Some(entry) = doc.get(id).filter(|v| v.is_object()) {
        return Some(entry_is_running(entry));
    }
    None
}

/// Requests `start` or `stop` of `id` through `ragon server sidecar <action> <id>` (I2).
pub fn control_sidecar(
    ragon: &Path,
    state_dir: Option<&Path>,
    action: &str,
    id: &str,
) -> Result<(), String> {
    if !matches!(action, "start" | "stop") {
        return Err(format!("invalid sidecar action {action:?}"));
    }
    let mut cmd = std::process::Command::new(ragon);
    cmd.args(["server", "sidecar", action, id]);
    if let Some(dir) = state_dir {
        cmd.arg("--state-dir").arg(dir);
    }
    let status = cmd
        .status()
        .map_err(|err| format!("could not run {}: {err}", ragon.display()))?;
    if status.success() {
        return Ok(());
    }
    Err(format!(
        "`{} server sidecar {action} {id}` failed ({status})",
        ragon.display()
    ))
}

/// Formats the `/status` detail line for `bridge-telegram`, matching Linux wording (Q32).
pub fn format_status_detail(
    secondary: bool,
    configured: bool,
    airgapped: bool,
    runtime: Option<&RuntimeState>,
    paired_count: usize,
) -> String {
    if secondary {
        return "off (secondary node)".to_string();
    }
    if !configured {
        return "off".to_string();
    }
    if airgapped || matches!(runtime, Some(RuntimeState::PausedAirgapped)) {
        return "paused (air-gapped)".to_string();
    }
    match runtime {
        Some(RuntimeState::PausedAirgapped) => "paused (air-gapped)".to_string(),
        Some(RuntimeState::Unauthorized) => "refused: Telegram refused the bot token".to_string(),
        Some(RuntimeState::Answering(username)) if !username.is_empty() => {
            format!("on (less private), @{username}, {paired_count} paired user(s)")
        }
        Some(RuntimeState::Answering(_)) => {
            format!("on (less private), {paired_count} paired user(s)")
        }
        Some(RuntimeState::Retrying) => {
            format!("on (less private), retrying, {paired_count} paired user(s)")
        }
        Some(RuntimeState::Connecting) | None => {
            format!("on (less private), connecting, {paired_count} paired user(s)")
        }
    }
}

async fn serve_http_connection(mut stream: tokio::net::TcpStream, detail: Arc<RwLock<String>>) {
    let mut buf = [0_u8; 4096];
    let Ok(Ok(read)) =
        tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf)).await
    else {
        return;
    };
    if read == 0 {
        return;
    }
    let request = String::from_utf8_lossy(&buf[..read]);
    let first_line = request.lines().next().unwrap_or_default();
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let raw_path = parts.next().unwrap_or_default();
    let path = raw_path.split('?').next().unwrap_or(raw_path);

    let (status_line, body) = match (method, path) {
        ("GET", "/healthz") => ("200 OK", json!({ "ok": true }).to_string()),
        ("GET", "/status") => {
            let current = detail
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            ("200 OK", json!({ "detail": current }).to_string())
        }
        _ => ("404 Not Found", json!({ "error": "not found" }).to_string()),
    };
    let response = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

struct ActiveSession {
    token: String,
    telegram: SupervisedTelegram,
    stop_hub: oneshot::Sender<()>,
}

impl ActiveSession {
    fn stop(self) {
        self.telegram.stop();
        let _ = self.stop_hub.send(());
    }
}

fn paired_user_count(dir: &Path, accounts: bool, config: &TelegramConfig) -> usize {
    if accounts {
        Bindings::load(dir).identities("telegram").len()
    } else {
        config.users.len()
    }
}

/// Runs the supervised Telegram bridge sidecar until `ctrl_c` arrives.
pub async fn run_cli(args: &[String], environment: &Environment, dirs: &SupervisedDirs) -> i32 {
    let options = match SidecarOptions::parse(args) {
        Ok(opts) => opts,
        Err(msg) => {
            eprintln!("{msg}");
            return if msg.starts_with("Usage:") { 0 } else { 2 };
        }
    };
    let listener = match TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], options.port))).await {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!(
                "bridge-telegram: could not listen on 127.0.0.1:{}: {err}",
                options.port
            );
            return 1;
        }
    };
    run_with_listener_asking(listener, options, environment.clone(), dirs.clone(), async {
        let _ = tokio::signal::ctrl_c().await;
    }, GATE_ASK.get().cloned())
    .await
}

/// Runs the supervised Telegram bridge sidecar on an already-bound loopback `listener` until
/// `shutdown` completes. Exposed so tests can bind port 0 and shut down deterministically.
pub async fn run_with_listener(
    listener: TcpListener,
    options: SidecarOptions,
    environment: Environment,
    dirs: SupervisedDirs,
    shutdown: impl Future<Output = ()>,
) -> i32 {
    run_with_listener_asking(listener, options, environment, dirs, shutdown, None).await
}

/// What asks the node's web gate once whether it has accounts (`None`: no answer yet).
pub type GateAsk = Arc<dyn Fn() -> std::pin::Pin<Box<dyn Future<Output = Option<bool>> + Send>> + Send + Sync>;

static GATE_ASK: std::sync::OnceLock<GateAsk> = std::sync::OnceLock::new();

/// Registers how the bridge re-asks the gate after it has bound (the binary sets it before `run_cli`).
pub fn set_gate_ask(ask: GateAsk) {
    let _ = GATE_ASK.set(ask);
}

/// First and longest pause between two re-asks of a gate that has not answered.
const REASK_FIRST: Duration = Duration::from_secs(2);
const REASK_MAX: Duration = Duration::from_secs(60);

/// Asks `ask` again and again (2 s, doubling to 60 s) until it answers, then sends the answer.
fn reask_gate(ask: GateAsk, first: Duration, max: Duration) -> oneshot::Receiver<bool> {
    let (mut tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let mut pause = first;
        loop {
            // A closed channel (the supervisor shut down or dropped the receiver) ends the loop.
            if tx.is_closed() {
                return;
            }
            if let Some(answer) = ask().await {
                let _ = tx.send(answer);
                return;
            }
            tokio::select! {
                () = tx.closed() => return,
                () = tokio::time::sleep(pause) => {}
            }
            pause = (pause * 2).min(max);
        }
    });
    rx
}

/// [`run_with_listener`] that, when the gate had no answer before the bind (`environment.accounts`
/// is `None`), re-asks it in the background and, once it answers, restarts the session in the
/// mode the answer gives. The listener stays bound throughout.
pub async fn run_with_listener_asking(
    listener: TcpListener,
    options: SidecarOptions,
    environment: Environment,
    dirs: SupervisedDirs,
    shutdown: impl Future<Output = ()>,
    ask: Option<GateAsk>,
) -> i32 {
    run_with_listener_pacing(listener, options, environment, dirs, shutdown, ask, (REASK_FIRST, REASK_MAX)).await
}

async fn run_with_listener_pacing(
    listener: TcpListener,
    options: SidecarOptions,
    environment: Environment,
    dirs: SupervisedDirs,
    shutdown: impl Future<Output = ()>,
    ask: Option<GateAsk>,
    (reask_first, reask_max): (Duration, Duration),
) -> i32 {
    let mut gate = environment.accounts;
    let mut late = match (gate, ask) {
        (None, Some(ask)) => Some(reask_gate(ask, reask_first, reask_max)),
        _ => None,
    };
    let node_dir = dirs
        .node_dir
        .clone()
        .or_else(|| std::env::var_os("RAGON_NODE_DIR").filter(|v| !v.is_empty()).map(PathBuf::from));
    let data_dir = options
        .data_dir
        .clone()
        .or_else(|| dirs.chat_dir.clone())
        .or_else(|| node_dir.as_ref().map(|d| d.join(SIDECAR_ID)))
        .unwrap_or_else(|| environment.dir());
    let mut secret_roots = Vec::new();
    if let Some(nd) = &node_dir {
        secret_roots.push(nd.clone());
    }
    secret_roots.push(environment.home.clone());

    let web_state = resolve_web_state(
        options.web_state.as_deref(),
        node_dir.as_deref(),
        &environment.codex_home,
    );
    let airgap_watch = Arc::new(AirgapWatch::new(node_dir.as_deref(), &environment.home));
    let airgapped_fn: Arc<dyn Fn() -> bool + Send + Sync> = {
        let watch = airgap_watch.clone();
        Arc::new(move || watch.is_airgapped())
    };

    let secondary = matches!(
        ragon_node_locator::node_role(&environment.home),
        ragon_node_locator::NodeRole::Secondary { .. }
    );
    let initial_config = TelegramConfig::load_supervised(&data_dir, &secret_roots);
    let initial_accounts = crate::bindings::accounts_mode(&data_dir, gate);
    let initial_paired = initial_config
        .as_ref()
        .map_or(0, |c| paired_user_count(&data_dir, initial_accounts, c));
    let detail = Arc::new(RwLock::new(format_status_detail(
        secondary,
        initial_config.is_some(),
        (airgapped_fn)(),
        None,
        initial_paired,
    )));

    let http_detail = detail.clone();
    let http_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let d = http_detail.clone();
            tokio::spawn(serve_http_connection(stream, d));
        }
    });

    let mut active: Option<ActiveSession> = None;
    let mut settled_once = false;
    let mut tick = tokio::time::interval(options.poll_interval);
    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            () = &mut shutdown => {
                if let Some(session) = active.take() {
                    session.stop();
                }
                http_task.abort();
                return 0;
            }
            answer = async { match late.as_mut() { Some(rx) => rx.await, None => std::future::pending().await } } => {
                late = None;
                // A dropped sender (the ask task died) is no answer: keep the mode, stop waiting.
                let Ok(answer) = answer else { continue };
                let before = crate::bindings::accounts_mode(&data_dir, gate);
                gate = Some(answer);
                settled_once = false;
                eprintln!("ragon chat: the web gate answered after the bind");
                if crate::bindings::accounts_mode(&data_dir, gate) != before && let Some(session) = active.take() {
                    // The next tick starts the session again in the new mode.
                    session.stop();
                }
            }
            _ = tick.tick() => {
                let is_secondary = matches!(
                    ragon_node_locator::node_role(&environment.home),
                    ragon_node_locator::NodeRole::Secondary { .. }
                );
                let config = if is_secondary {
                    None
                } else {
                    TelegramConfig::load_supervised(&data_dir, &secret_roots)
                };

                let needs_restart = match (&active, &config) {
                    (Some(sess), Some(cfg)) => sess.token != cfg.token,
                    (Some(_), None) => true,
                    (None, Some(_)) => true,
                    (None, None) => false,
                };

                if needs_restart {
                    if let Some(old) = active.take() {
                        old.stop();
                    }
                    if let Some(cfg) = &config {
                        if !settled_once {
                            if let Some(line) = crate::bindings::settle_pairings(&data_dir, gate) {
                                eprintln!("{line}");
                            }
                            settled_once = true;
                        }
                        let accounts = crate::bindings::accounts_mode(&data_dir, gate);
                        eprintln!("{}", mode_line(gate, accounts));
                        active = Some(start_session(
                            cfg,
                            &options,
                            &environment,
                            &dirs,
                            &data_dir,
                            node_dir.as_deref(),
                            &secret_roots,
                            &web_state,
                            accounts,
                            airgapped_fn.clone(),
                        ).await);
                    }
                }

                let accounts = crate::bindings::accounts_mode(&data_dir, gate);
                let paired = config
                    .as_ref()
                    .map_or(0, |c| paired_user_count(&data_dir, accounts, c));
                let runtime_state = active.as_ref().map(|s| s.telegram.state());
                let next_detail = format_status_detail(
                    is_secondary,
                    config.is_some(),
                    (airgapped_fn)(),
                    runtime_state.as_ref(),
                    paired,
                );
                if let Ok(mut guard) = detail.write() {
                    *guard = next_detail;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_session(
    config: &TelegramConfig,
    options: &SidecarOptions,
    environment: &Environment,
    dirs: &SupervisedDirs,
    data_dir: &Path,
    node_dir: Option<&Path>,
    secret_roots: &[PathBuf],
    web_state: &Path,
    accounts: bool,
    airgapped_fn: Arc<dyn Fn() -> bool + Send + Sync>,
) -> ActiveSession {
    let (agent, commands) = AgentHandle::channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    let (inbound_tx, inbound) = mpsc::unbounded_channel();
    let hub_airgap = airgapped_fn.clone();
    let user_config_path = dirs.user_config_for(environment);
    let mut hub = Hub::new(
        hub_config_in(&user_config_path, data_dir),
        agent,
        Box::new(move || (hub_airgap)()),
    );
    // Supervised sidecars never spawn an unmanaged `ragon web start` child; the supervisor owns `web` (I2/I3).
    let supervised = options.state_dir.is_some()
        || dirs.state_dir.is_some()
        || std::env::var_os("RAGON_SIDECAR_ID").is_some();
    let web_ragon = (!supervised).then(|| environment.ragon.clone());

    if accounts {
        let codex_home = environment.codex_home.clone();
        hub = hub.with_owner_account(Box::new(move || {
            ragon_web_server::telegram_app::home_account(&codex_home)
        }));
        let state_for_users = web_state.to_path_buf();
        let ragon_for_users = web_ragon.clone();
        let events_for_users = events_tx.clone();
        hub = hub.with_user_links(Box::new(move |key| {
            let (handle, commands) = AgentHandle::channel();
            let target = WebTarget {
                state: state_for_users.clone(),
                ragon: ragon_for_users.clone(),
                key: Some(key.to_string()),
            };
            tokio::spawn(crate::agent::run_link(
                target,
                commands,
                events_for_users.clone(),
            ));
            handle
        }));
    }

    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let api = telegram::TelegramApi::new(&options.api_root, &config.token);
    let text = std::fs::read_to_string(&user_config_path).unwrap_or_default();
    let defaults = telegram::Options::default();
    let tg_options = telegram::Options {
        topics: chat_flag(&text, "telegram_topics").unwrap_or(defaults.topics),
        rich: chat_flag(&text, "telegram_rich").unwrap_or(defaults.rich),
        mini_app_url: ragon_web_server::telegram_app::mini_app_url(&text),
        accounts,
    };
    let node_roots: Vec<PathBuf> = node_dir.into_iter().map(Path::to_path_buf).collect();
    let supervised_tg = telegram::start_supervised(
        api,
        data_dir.to_path_buf(),
        node_roots,
        environment.home.clone(),
        secret_roots.to_vec(),
        inbound_tx,
        out_rx,
        tg_options,
        airgapped_fn,
    )
    .await;
    hub.add_adapter("telegram", out_tx);

    let (stop_hub, stop_hub_rx) = oneshot::channel::<()>();
    let target = WebTarget {
        state: web_state.to_path_buf(),
        ragon: web_ragon,
        key: None,
    };
    let link_task = tokio::spawn(crate::agent::run_link(target, commands, events_tx));
    tokio::spawn(async move {
        tokio::select! {
            () = hub.run(inbound, events) => {}
            _ = stop_hub_rx => {}
        }
        link_task.abort();
    });

    ActiveSession {
        token: config.token.clone(),
        telegram: supervised_tg,
        stop_hub,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn options_parse_valid_flags_and_refuse_cli_secrets() {
        let opts = SidecarOptions::parse(&words(&[
            "--port",
            "3199",
            "--data-dir",
            "C:\\ProgramData\\Ragon\\bridge-telegram",
            "--state-dir",
            "C:\\ProgramData\\Ragon\\state",
        ]))
        .unwrap();
        assert_eq!(opts.port, 3199);
        assert_eq!(
            opts.data_dir.unwrap(),
            PathBuf::from("C:\\ProgramData\\Ragon\\bridge-telegram")
        );
        assert_eq!(
            opts.state_dir.unwrap(),
            PathBuf::from("C:\\ProgramData\\Ragon\\state")
        );

        for forbidden in [
            &["--token", "123:abc"][..],
            &["--bot-token", "123:abc"],
            &["--token=123:abc"],
            &["--bot-token=123:abc"],
        ] {
            let err = SidecarOptions::parse(&words(forbidden)).unwrap_err();
            assert!(err.contains("secret store"), "{err}");
        }
        assert!(SidecarOptions::parse(&words(&["--bogus"])).is_err());
    }

    #[test]
    fn sidecar_running_in_state_reads_array_and_map_shapes() {
        let dir = std::env::temp_dir().join(format!("ragon-tg-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(sidecar_running_in_state(&dir, SIDECAR_ID), None);

        std::fs::write(
            dir.join("sidecars.json"),
            r#"[{"id":"web","state":"running"},{"id":"bridge-telegram","state":"running","port":3192,"pid":42}]"#,
        )
        .unwrap();
        assert_eq!(sidecar_running_in_state(&dir, SIDECAR_ID), Some(true));

        std::fs::remove_file(dir.join("sidecars.json")).unwrap();
        std::fs::write(
            dir.join("sidecars-state.json"),
            r#"[{"id":"bridge-telegram","running":false,"state":"stopped"}]"#,
        )
        .unwrap();
        assert_eq!(sidecar_running_in_state(&dir, SIDECAR_ID), Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn descriptor_program_resolves_adjacent_to_running_supervisor_executable() {
        let raw = include_str!("../../supervisor/sidecars/bridge-telegram.json");
        let doc: Value = serde_json::from_str(raw).unwrap();
        let program = doc["program"].as_str().expect("program string");
        assert_eq!(program, "ragon.exe");
        assert!(!program.contains('/') && !program.contains('\\'));

        let scratch = std::env::temp_dir().join(format!("ragon-tg-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let supervisor_exe = scratch.join("Program Files/Ragon/bin/ragon.exe");
        let install_dir = supervisor_exe.parent().unwrap();
        std::fs::create_dir_all(install_dir).unwrap();
        std::fs::write(&supervisor_exe, b"MZ").unwrap();
        assert!(!install_dir.join("bin/ragon.exe").exists());

        let planned = install_dir.join(program);
        assert_eq!(planned, supervisor_exe);
        assert!(planned.is_file());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[tokio::test]
    async fn sidecar_answers_healthz_and_hot_loads_secret_store_token_and_respects_airgap() {
        let scratch =
            std::env::temp_dir().join(format!("ragon-tg-sidecar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let data_dir = scratch.join("ProgramData/Ragon/bridge-telegram");
        let node_dir = scratch.join("ProgramData/Ragon");
        let state_dir = node_dir.join("state");
        let home = scratch.join("home");
        let codex_home = home.join(".ragon");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&home.join(".config/dreamference")).unwrap();

        // Stand-in Bot API counting calls (`getMe`, `setMyCommands`, `getUpdates`).
        let api_calls = Arc::new(AtomicUsize::new(0));
        let calls_for_srv = api_calls.clone();
        let bot_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bot_root = format!("http://127.0.0.1:{}", bot_listener.local_addr().unwrap().port());
        let bot_srv = tokio::spawn(async move {
            let app = axum::Router::new()
                .route(
                    "/{bot}/{method}",
                    axum::routing::post(
                        move |axum::extract::Path((_bot, method)): axum::extract::Path<(
                            String,
                            String,
                        )>| {
                            let calls = calls_for_srv.clone();
                            async move {
                                calls.fetch_add(1, Ordering::SeqCst);
                                match method.as_str() {
                                    "getMe" => axum::Json(json!({
                                        "ok": true,
                                        "result": { "id": 1, "is_bot": true, "username": "win_node_bot" }
                                    })),
                                    "getUpdates" => {
                                        tokio::time::sleep(Duration::from_millis(40)).await;
                                        axum::Json(json!({ "ok": true, "result": [] }))
                                    }
                                    _ => axum::Json(json!({ "ok": true, "result": true })),
                                }
                            }
                        },
                    ),
                );
            let _ = axum::serve(bot_listener, app).await;
        });

        let sidecar_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = sidecar_listener.local_addr().unwrap().port();
        let env = Environment {
            codex_home,
            home: home.clone(),
            ragon: scratch.join("bin/ragon.exe"),
            accounts: Some(false),
        };
        let dirs = SupervisedDirs {
            chat_dir: Some(data_dir.clone()),
            node_dir: Some(node_dir.clone()),
            state_dir: Some(state_dir.clone()),
        };
        let opts = SidecarOptions {
            port,
            data_dir: Some(data_dir.clone()),
            state_dir: Some(state_dir),
            web_state: Some(scratch.join("web-state")),
            api_root: bot_root,
            poll_interval: Duration::from_millis(30),
        };
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let handle = tokio::spawn(run_with_listener(
            sidecar_listener,
            opts,
            env,
            dirs,
            async move {
                let _ = stop_rx.await;
            },
        ));

        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{port}");

        // 1. Unconfigured at boot: /healthz is 200, /status is "off", zero Bot API traffic.
        let health: Value = client
            .get(format!("{base}/healthz"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(health, json!({ "ok": true }));
        let status: Value = client
            .get(format!("{base}/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(status, json!({ "detail": "off" }));
        assert_eq!(api_calls.load(Ordering::SeqCst), 0);

        // 2. Turn air-gap ON before placing the token in the node secret store: zero Bot API calls!
        let user_cfg = home.join(".config/dreamference/config.toml");
        std::fs::write(&user_cfg, "ragon_airgapped = \"on\"\n").unwrap();
        crate::store::write_private(
            &node_dir.join("secrets/telegram-bot-token"),
            "999888:secret-bot-token\n",
        )
        .unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        let status: Value = client
            .get(format!("{base}/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(status, json!({ "detail": "paused (air-gapped)" }));
        assert_eq!(
            api_calls.load(Ordering::SeqCst),
            0,
            "must not touch Bot API while air-gapped"
        );

        // 3. Lift air-gap: sidecar connects, runs getMe, and reports @win_node_bot.
        std::fs::write(&user_cfg, "ragon_airgapped = \"off\"\n").unwrap();
        let mut connected = false;
        for _ in 0..30 {
            let s: Value = client
                .get(format!("{base}/status"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            if s["detail"] == "on (less private), @win_node_bot, 0 paired user(s)" {
                connected = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert!(connected, "sidecar did not transition to answering state");
        assert!(api_calls.load(Ordering::SeqCst) >= 2);

        // 4. Remove token from secret store: sidecar stops polling and reports "off".
        TelegramConfig::remove_all(&data_dir, std::slice::from_ref(&node_dir));
        let mut back_off = false;
        for _ in 0..30 {
            let s: Value = client
                .get(format!("{base}/status"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            if s["detail"] == "off" {
                back_off = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert!(back_off, "sidecar did not return to off after token removal");

        let _ = stop_tx.send(());
        assert_eq!(handle.await.unwrap(), 0);
        bot_srv.abort();
        let _ = std::fs::remove_dir_all(&scratch);
    }
    /// Dropping the receiver (shutdown) ends the re-ask loop instead of asking for ever.
    #[tokio::test]
    async fn a_closed_channel_ends_the_reask_loop() {
        let asks = Arc::new(AtomicUsize::new(0));
        let asks_in = asks.clone();
        let ask: GateAsk = Arc::new(move || {
            let asks = asks_in.clone();
            Box::pin(async move {
                asks.fetch_add(1, Ordering::SeqCst);
                None
            })
        });
        let rx = reask_gate(ask, Duration::from_millis(5), Duration::from_millis(10));
        tokio::time::sleep(Duration::from_millis(60)).await;
        drop(rx);
        tokio::time::sleep(Duration::from_millis(40)).await;
        let after_close = asks.load(Ordering::SeqCst);
        assert!(after_close >= 2, "the loop asked while open");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(asks.load(Ordering::SeqCst), after_close, "no ask after the channel closed");
    }

    /// An ask that panics drops the sender: the receiver reports an error (no answer), not a hang.
    #[tokio::test]
    async fn a_dropped_ask_sender_is_no_answer() {
        let ask: GateAsk = Arc::new(|| Box::pin(async { panic!("ask died") }));
        let rx = reask_gate(ask, Duration::from_millis(5), Duration::from_millis(10));
        let got = tokio::time::timeout(Duration::from_secs(5), rx).await.expect("receiver must resolve");
        assert!(got.is_err());
    }

    /// A gate that answers only after the bind: the bridge binds first, asks again with a backoff,
    /// and starts its session again in the mode the answer gives, without the listener closing.
    #[tokio::test]
    async fn a_late_gate_answer_restarts_the_session_in_the_new_mode_without_unbinding() {
        let scratch = std::env::temp_dir().join(format!("ragon-tg-reask-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let data_dir = scratch.join("ProgramData/Ragon/bridge-telegram");
        let node_dir = scratch.join("ProgramData/Ragon");
        let home = scratch.join("home");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
        crate::store::write_private(&node_dir.join("secrets/telegram-bot-token"), "999888:secret-bot-token\n").unwrap();

        let get_me = Arc::new(AtomicUsize::new(0));
        let get_me_srv = get_me.clone();
        let bot_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bot_root = format!("http://127.0.0.1:{}", bot_listener.local_addr().unwrap().port());
        let bot_srv = tokio::spawn(async move {
            let app = axum::Router::new().route(
                "/{bot}/{method}",
                axum::routing::post(move |axum::extract::Path((_bot, method)): axum::extract::Path<(String, String)>| {
                    let get_me = get_me_srv.clone();
                    async move {
                        match method.as_str() {
                            "getMe" => {
                                get_me.fetch_add(1, Ordering::SeqCst);
                                axum::Json(json!({ "ok": true, "result": { "id": 1, "is_bot": true, "username": "win_node_bot" } }))
                            }
                            "getUpdates" => {
                                tokio::time::sleep(Duration::from_millis(40)).await;
                                axum::Json(json!({ "ok": true, "result": [] }))
                            }
                            _ => axum::Json(json!({ "ok": true, "result": true })),
                        }
                    }
                }),
            );
            let _ = axum::serve(bot_listener, app).await;
        });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let env = Environment { codex_home: home.join(".ragon"), home: home.clone(), ragon: scratch.join("bin/ragon"), accounts: None };
        let dirs = SupervisedDirs { chat_dir: Some(data_dir.clone()), node_dir: Some(node_dir.clone()), state_dir: Some(node_dir.join("state")) };
        let opts = SidecarOptions {
            port,
            data_dir: Some(data_dir.clone()),
            state_dir: Some(node_dir.join("state")),
            web_state: Some(scratch.join("web-state")),
            api_root: bot_root,
            poll_interval: Duration::from_millis(30),
        };
        let asks = Arc::new(AtomicUsize::new(0));
        let asks_in = asks.clone();
        let ask: GateAsk = Arc::new(move || {
            let asks = asks_in.clone();
            Box::pin(async move { (asks.fetch_add(1, Ordering::SeqCst) >= 2).then_some(true) })
        });
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let handle = tokio::spawn(run_with_listener_pacing(
            listener,
            opts,
            env,
            dirs,
            async move {
                let _ = stop_rx.await;
            },
            Some(ask),
            (Duration::from_millis(30), Duration::from_millis(120)),
        ));

        let client = reqwest::Client::new();
        let mut restarted = false;
        for _ in 0..100 {
            if get_me.load(Ordering::SeqCst) >= 2 {
                restarted = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert!(restarted, "the session did not start again after the late answer");
        assert!(asks.load(Ordering::SeqCst) >= 3, "the gate was asked again until it answered");
        let health = client.get(format!("http://127.0.0.1:{port}/healthz")).send().await.unwrap();
        assert!(health.status().is_success(), "the listener stayed bound");
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(asks.load(Ordering::SeqCst), 3, "it stops asking once answered");
        assert_eq!(get_me.load(Ordering::SeqCst), 2, "one start before the answer, one after");

        let _ = stop_tx.send(());
        assert_eq!(handle.await.unwrap(), 0);
        bot_srv.abort();
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn options_have_defaults_and_every_flag_needs_its_value() {
        let defaults = SidecarOptions::parse(&[]).unwrap();
        assert!(defaults.data_dir.is_none() && defaults.state_dir.is_none() && defaults.web_state.is_none());
        let opts = SidecarOptions::parse(&words(&["--web-state", "/w", "--api-root", "https://x.test"])).unwrap();
        assert_eq!(opts.web_state, Some(PathBuf::from("/w")));
        assert_eq!(opts.api_root, "https://x.test");
        for bad in [
            &["--port"][..],
            &["--port", "70000"],
            &["--port", "-1"],
            &["--port", ""],
            &["--data-dir"],
            &["--data-dir", ""],
            &["--data-dir", "--port"],
            &["--state-dir", "--x"],
            &["--web-state"],
            &["--api-root", ""],
            &["--api-root", "--port"],
            &["stray"],
        ] {
            assert!(SidecarOptions::parse(&words(bad)).is_err(), "{bad:?}");
        }
        for help in ["-h", "--help"] {
            assert_eq!(SidecarOptions::parse(&words(&[help])).unwrap_err(), USAGE);
        }
        assert!(SidecarOptions::parse(&words(&["--port", "1", "--token", "x"])).unwrap_err().contains("secret store"), "a secret later on the line is still refused");
    }

    #[test]
    fn the_supervisors_air_gap_word_is_read_loosely_and_only_for_on() {
        for on in ["1", "true", "TRUE", " on ", "Yes"] {
            assert!(supervisor_env_airgapped(Some(on)), "{on:?}");
        }
        for off in ["0", "false", "off", "no", "", "2", "enabled"] {
            assert!(!supervisor_env_airgapped(Some(off)), "{off:?}");
        }
        assert!(!supervisor_env_airgapped(None));
    }

    #[test]
    fn the_web_state_folder_is_explicit_then_the_nodes_then_the_default() {
        let dir = std::env::temp_dir().join(format!("ragon-tg-webstate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let node = dir.join("node");
        let home = dir.join("home");
        std::fs::create_dir_all(&node).unwrap();
        let default = ragon_web_server::auth::state_dir(&home);
        assert_eq!(resolve_web_state(Some(Path::new("/x")), Some(&node), &home), PathBuf::from("/x"));
        assert_eq!(resolve_web_state(None, Some(&node), &home), default, "a node without a web folder falls back");
        assert_eq!(resolve_web_state(None, None, &home), default);
        std::fs::create_dir_all(node.join("web")).unwrap();
        assert_eq!(resolve_web_state(None, Some(&node), &home), node.join("web").join(".ragon").join("web"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_sidecar_is_found_in_a_list_a_wrapped_list_or_a_map() {
        let running = |text: &str, id: &str| extract_sidecar_running(&serde_json::from_str::<Value>(text).unwrap(), id);
        assert_eq!(running(r#"[{"id":"a","state":"healthy"},{"id":"b","state":"stopped"}]"#, "a"), Some(true));
        assert_eq!(running(r#"[{"id":"a","state":"healthy"},{"id":"b","state":"stopped"}]"#, "b"), Some(false));
        assert_eq!(running(r#"[{"id":"a"}]"#, "c"), None);
        assert_eq!(running(r#"{"sidecars":[{"id":"a","state":"starting"}]}"#, "a"), Some(true));
        assert_eq!(running(r#"{"sidecars":[{"id":"a","running":false,"state":"running"}]}"#, "a"), Some(false), "the flag beats the state word");
        assert_eq!(running(r#"{"a":{"state":"running"}}"#, "a"), Some(true));
        assert_eq!(running(r#"{"a":"running"}"#, "a"), None, "a map entry that is not an object says nothing");
        assert_eq!(running(r#"{"a":{}}"#, "a"), Some(false), "an entry with neither flag nor state is not running");
        assert_eq!(running("5", "a"), None);
    }

    #[test]
    fn a_state_file_that_is_unreadable_does_not_hide_the_next_one() {
        let dir = std::env::temp_dir().join(format!("ragon-tg-state2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sidecars.json"), "not json").unwrap();
        std::fs::write(dir.join("sidecars-state.json"), r#"[{"id":"x","running":true}]"#).unwrap();
        assert_eq!(sidecar_running_in_state(&dir, "x"), Some(true));
        std::fs::write(dir.join("sidecars.json"), r#"[{"id":"y","running":true}]"#).unwrap();
        assert_eq!(sidecar_running_in_state(&dir, "x"), Some(true), "a state file without the id defers to the other");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_status_detail_names_the_state_and_the_paired_count() {
        let detail = |s, c, a, r: Option<RuntimeState>, n| format_status_detail(s, c, a, r.as_ref(), n);
        assert_eq!(detail(true, true, false, None, 3), "off (secondary node)");
        assert_eq!(detail(true, false, true, Some(RuntimeState::Unauthorized), 3), "off (secondary node)", "secondary beats everything");
        assert_eq!(detail(false, false, false, Some(RuntimeState::Retrying), 3), "off");
        assert_eq!(detail(false, true, true, Some(RuntimeState::Unauthorized), 3), "paused (air-gapped)");
        assert_eq!(detail(false, true, false, Some(RuntimeState::PausedAirgapped), 3), "paused (air-gapped)");
        assert_eq!(detail(false, true, false, Some(RuntimeState::Unauthorized), 3), "refused: Telegram refused the bot token");
        assert_eq!(detail(false, true, false, Some(RuntimeState::Answering("bot".into())), 2), "on (less private), @bot, 2 paired user(s)");
        assert_eq!(detail(false, true, false, Some(RuntimeState::Answering(String::new())), 0), "on (less private), 0 paired user(s)");
        assert_eq!(detail(false, true, false, Some(RuntimeState::Retrying), 1), "on (less private), retrying, 1 paired user(s)");
        assert_eq!(detail(false, true, false, Some(RuntimeState::Connecting), 1), "on (less private), connecting, 1 paired user(s)");
        assert_eq!(detail(false, true, false, None, 1), "on (less private), connecting, 1 paired user(s)");
    }

    #[test]
    fn only_start_and_stop_are_sent_to_the_supervisor() {
        for action in ["restart", "", "Start", "start; rm"] {
            let err = control_sidecar(Path::new("/nonexistent/ragon"), None, action, "x").unwrap_err();
            assert!(err.starts_with("invalid sidecar action"), "{action:?}: {err}");
        }
        let err = control_sidecar(Path::new("/nonexistent/ragon"), None, "stop", "x").unwrap_err();
        assert!(err.starts_with("could not run"), "{err}");
    }
}

#[cfg(test)]
mod radix_plus_tests {
    use super::*;

    #[test]
    fn a_signed_port_is_refused() {
        let args = |port: &str| vec!["--port".to_string(), port.to_string()];
        assert!(SidecarOptions::parse(&args("8080")).is_ok());
        assert!(SidecarOptions::parse(&args("+8080")).is_err());
        assert!(SidecarOptions::parse(&args("\u{668}080")).is_err());
    }

    #[test]
    fn supervisor_env_airgap_accepts_only_the_on_words_in_any_case() {
        for on in ["1", "true", " TRUE ", "On", "yes"] {
            assert!(supervisor_env_airgapped(Some(on)), "{on:?}");
        }
        for off in ["", "0", "false", "off", "no", "2"] {
            assert!(!supervisor_env_airgapped(Some(off)), "{off:?}");
        }
        assert!(!supervisor_env_airgapped(None));
    }

    #[test]
    fn the_status_detail_ranks_secondary_then_unconfigured_then_airgap_then_runtime() {
        use crate::telegram::RuntimeState as R;
        let up = Some(&R::Answering("bot".into()));
        assert_eq!(format_status_detail(true, true, true, up, 3), "off (secondary node)");
        assert_eq!(format_status_detail(false, false, true, up, 3), "off");
        assert_eq!(format_status_detail(false, true, true, up, 3), "paused (air-gapped)");
        assert_eq!(
            format_status_detail(false, true, false, Some(&R::PausedAirgapped), 3),
            "paused (air-gapped)"
        );
        assert_eq!(
            format_status_detail(false, true, false, up, 2),
            "on (less private), @bot, 2 paired user(s)"
        );
        assert_eq!(
            format_status_detail(false, true, false, Some(&R::Answering(String::new())), 0),
            "on (less private), 0 paired user(s)"
        );
        assert_eq!(
            format_status_detail(false, true, false, Some(&R::Retrying), 1),
            "on (less private), retrying, 1 paired user(s)"
        );
        assert_eq!(
            format_status_detail(false, true, false, Some(&R::Unauthorized), 1),
            "refused: Telegram refused the bot token"
        );
        assert_eq!(
            format_status_detail(false, true, false, None, 1),
            "on (less private), connecting, 1 paired user(s)"
        );
    }

    #[test]
    fn the_web_state_dir_prefers_explicit_then_the_node_web_folder() {
        let dir = tempfile::tempdir().unwrap();
        let node = dir.path().join("node");
        let home = dir.path().join("home");
        let explicit = dir.path().join("explicit");
        std::fs::create_dir_all(&node).unwrap();
        assert_eq!(resolve_web_state(Some(&explicit), Some(&node), &home), explicit);
        // No node web folder yet: falls through to the codex-home state dir.
        assert_eq!(
            resolve_web_state(None, Some(&node), &home),
            resolve_web_state(None, None, &home)
        );
        std::fs::create_dir_all(node.join("web")).unwrap();
        assert_eq!(
            resolve_web_state(None, Some(&node), &home),
            node.join("web").join(".ragon").join("web")
        );
    }

    #[test]
    fn running_state_reads_the_sidecars_wrapper_and_the_id_keyed_map() {
        let dir = tempfile::tempdir().unwrap();
        let write = |text: &str| std::fs::write(dir.path().join("sidecars.json"), text).unwrap();
        write(r#"{"sidecars":[{"id":"x","state":"healthy"},{"id":"y","state":"stopped"}]}"#);
        assert_eq!(sidecar_running_in_state(dir.path(), "x"), Some(true));
        assert_eq!(sidecar_running_in_state(dir.path(), "y"), Some(false));
        assert_eq!(sidecar_running_in_state(dir.path(), "z"), None);
        write(r#"{"x":{"state":"starting"},"y":{"running":false,"state":"running"},"z":"up"}"#);
        assert_eq!(sidecar_running_in_state(dir.path(), "x"), Some(true));
        // An explicit `running` flag wins over the state word.
        assert_eq!(sidecar_running_in_state(dir.path(), "y"), Some(false));
        // A non-object entry is not a sidecar record.
        assert_eq!(sidecar_running_in_state(dir.path(), "z"), None);
        // A corrupt first file falls through to the second one.
        write("{not json");
        std::fs::write(
            dir.path().join("sidecars-state.json"),
            r#"[{"id":"x","running":true}]"#,
        )
        .unwrap();
        assert_eq!(sidecar_running_in_state(dir.path(), "x"), Some(true));
    }

    #[test]
    fn control_sidecar_refuses_other_actions_and_reports_a_missing_program() {
        let err = control_sidecar(Path::new("/nonexistent/ragon"), None, "restart", "x").unwrap_err();
        assert!(err.contains("invalid sidecar action"), "{err}");
        let err = control_sidecar(Path::new("/nonexistent/ragon"), None, "stop", "x").unwrap_err();
        assert!(err.starts_with("could not run /nonexistent/ragon"), "{err}");
    }
}

#[cfg(test)]
mod status_gap_tests {
    use super::*;
    use crate::telegram::RuntimeState;
    use serde_json::json;

    #[test]
    fn the_supervisor_air_gap_variable_accepts_four_spellings_in_any_case() {
        for yes in ["1", "true", "TRUE", " On ", "yes", "Yes"] {
            assert!(supervisor_env_airgapped(Some(yes)), "{yes:?}");
        }
        for no in ["", "0", "false", "off", "no", "2", "enabled"] {
            assert!(!supervisor_env_airgapped(Some(no)), "{no:?}");
        }
        assert!(!supervisor_env_airgapped(None));
    }

    #[test]
    fn a_running_flag_beats_the_state_word_and_only_live_states_count() {
        assert!(entry_is_running(&json!({"running": true, "state": "stopped"})));
        assert!(!entry_is_running(&json!({"running": false, "state": "running"})));
        for live in ["running", "healthy", "starting"] {
            assert!(entry_is_running(&json!({ "state": live })), "{live}");
        }
        for dead in ["stopped", "failed", "Running", ""] {
            assert!(!entry_is_running(&json!({ "state": dead })), "{dead}");
        }
        assert!(!entry_is_running(&json!({})));
        assert!(!entry_is_running(&json!({"running": "yes"})), "a non-bool flag falls to the state word");
    }

    #[test]
    fn a_sidecar_is_found_in_a_list_a_sidecars_array_or_a_map_and_a_stranger_is_none() {
        let list = json!([{"id": "a", "running": false}, {"id": "b", "state": "healthy"}]);
        assert_eq!(extract_sidecar_running(&list, "b"), Some(true));
        assert_eq!(extract_sidecar_running(&list, "a"), Some(false));
        assert_eq!(extract_sidecar_running(&list, "c"), None);
        let wrapped = json!({"sidecars": [{"id": "b", "state": "starting"}]});
        assert_eq!(extract_sidecar_running(&wrapped, "b"), Some(true));
        assert_eq!(extract_sidecar_running(&wrapped, "a"), None);
        let map = json!({"b": {"state": "failed"}, "c": "running"});
        assert_eq!(extract_sidecar_running(&map, "b"), Some(false));
        assert_eq!(extract_sidecar_running(&map, "c"), None, "a map value that is not an object is not an entry");
        assert_eq!(extract_sidecar_running(&json!(7), "b"), None);
    }

    #[test]
    fn the_status_line_puts_secondary_and_unconfigured_first_and_air_gap_over_runtime() {
        let on = Some(RuntimeState::Answering("bot".into()));
        assert_eq!(format_status_detail(true, true, false, on.as_ref(), 2), "off (secondary node)");
        assert_eq!(format_status_detail(false, false, false, on.as_ref(), 2), "off");
        assert_eq!(format_status_detail(false, true, true, on.as_ref(), 2), "paused (air-gapped)");
        assert_eq!(
            format_status_detail(false, true, false, Some(&RuntimeState::PausedAirgapped), 2),
            "paused (air-gapped)"
        );
    }

    #[test]
    fn the_status_line_names_each_runtime_state_and_the_paired_count() {
        let line = |state: Option<RuntimeState>, n| format_status_detail(false, true, false, state.as_ref(), n);
        assert_eq!(line(Some(RuntimeState::Answering("bot".into())), 3), "on (less private), @bot, 3 paired user(s)");
        assert_eq!(line(Some(RuntimeState::Answering(String::new())), 0), "on (less private), 0 paired user(s)");
        assert_eq!(line(Some(RuntimeState::Retrying), 1), "on (less private), retrying, 1 paired user(s)");
        assert_eq!(line(Some(RuntimeState::Connecting), 1), "on (less private), connecting, 1 paired user(s)");
        assert_eq!(line(None, 4), "on (less private), connecting, 4 paired user(s)");
        assert_eq!(line(Some(RuntimeState::Unauthorized), 1), "refused: Telegram refused the bot token");
    }

    #[test]
    fn the_web_state_is_the_explicit_one_else_the_node_web_folder_only_when_it_exists() {
        let node = tempfile::tempdir().unwrap();
        let explicit = node.path().join("elsewhere");
        let home = node.path().join("home");
        assert_eq!(resolve_web_state(Some(&explicit), Some(node.path()), &home), explicit);
        let expected = node.path().join("web").join(".ragon").join("web");
        std::fs::create_dir_all(node.path().join("web")).unwrap();
        assert_eq!(resolve_web_state(None, Some(node.path()), &home), expected);
        let bare = tempfile::tempdir().unwrap();
        assert_ne!(
            resolve_web_state(None, Some(bare.path()), &home),
            bare.path().join("web").join(".ragon").join("web"),
            "a node without a web folder falls back to the codex home"
        );
    }
}
