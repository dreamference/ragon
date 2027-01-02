//! What the Ragon UI may say to `ragon app-server`, and what it hears back
//! (specs/DREAMFERENCE_RAGON_ASK.md §2.3, §3.2).
//!
//! The rules are data, `policy.json`, so the desktop app's main process enforces the same ones; the
//! cases in `vectors/` are the contract both implementations test against. Everything the UI sends
//! passes [`Policy::vet_outgoing`]: a request outside the allow-list, a notification it may not
//! send, or an answer to a server request that is not waiting is refused; a thread opener loses the
//! fields that would replace Ragon's prompt, provider or policy, and a named prompt becomes
//! `baseInstructions` here, never from the UI's own text. An Ask thread (§3.1) also gets a fresh
//! scratch folder as its `cwd` and a sandbox rooted there, whatever folder the UI asked for.
//!
//! Plugins are allowed while `/airgapped` is off. At a configured `on` the policy
//! refuses what fetches one (`airgappedRefusedRequests`: installing, adding or upgrading a
//! marketplace, all `git` in the app server's own process, outside the sandbox), an import loses
//! its plugin items (`airgappedRefusedImportItems`), and every thread opener gets
//! `airgappedThreadConfig`, which starts the thread without plugins: their MCP servers would run
//! outside the sandbox (specs/DREAMFERENCE_RAGON_AIRGAPPED.md §14.12). The composer's `!`
//! command (`thread/shellCommand`, run in the user's own shell with no sandbox) is refused the same
//! way, judged by the level of the thread it names (§14.13).

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashSet;

use serde_json::Map;
use serde_json::Value;

/// The policy file, compiled in so a running server cannot be pointed at a weaker one.
pub const POLICY_JSON: &str = include_str!("../policy.json");

/// Where the policy layer gets what the UI may only name: a prompt's composed text, and a new
/// scratch folder for an Ask thread.
/// The thread-opening field that carries the window's "Show as code / Show as files" choice for the
/// folder; the policy reads it and removes it.
pub const DESK_VIEW_FIELD: &str = "deskView";

/// The configuration key that sets the `PATH` of a thread's shell commands (Codex's
/// `shell_environment_policy`), as `airgappedThreadConfig` names its keys.
pub const DESK_PATH_KEY: &str = "shell_environment_policy.set.PATH";

pub trait PromptSource: Send + Sync {
    /// The system prompt a session under `name` receives, exactly as `ragon prompt show <name>
    /// --composed` prints it.
    fn composed(&self, name: &str) -> Result<String, String>;
    /// Creates a new, empty scratch folder for one Ask thread and returns its path.
    /// A new Ask folder for a thread started with the prompt `prompt` (ask.rs names it after it).
    fn new_scratch_folder(&self, prompt: &str) -> Result<String, String>;
    /// The scratch folder of an existing Ask thread, or None for any other thread: a resumed or
    /// forked Ask thread stays in its folder, whatever the UI asks for.
    fn scratch_folder_of(&self, thread_id: &str) -> Option<String>;
    /// Whether the air-gap level is `on`, as the launcher resolves it: for the thread `thread_id`
    /// names, or the configured level (`ragon airgapped`, no thread) for None. Installing is not one
    /// thread's act, and a thread being opened has no level of its own yet, so both ask with None;
    /// a `!` command asks for its thread. An implementation that cannot tell answers true.
    fn airgapped_on(&self, thread_id: Option<&str>) -> bool;
    /// The `PATH` a thread working in `cwd` gets for its shell commands when `cwd` is a desk folder
    /// (specs/DREAMFERENCE_RAGON_DESK_WORK.md §4.2, §6.1): the desk environment's directories ahead
    /// of the inherited `PATH`. `view` is the window's per-folder choice (`files` or `code`). `None`
    /// for a code project, and for a source that knows no desk folders.
    fn desk_shell_path(&self, _cwd: &str, _view: Option<&str>) -> Option<String> {
        None
    }
    /// Whether `cwd` is an existing checkout recorded in `$CODEX_HOME/chat-repos/index.json` under
    /// `$CODEX_HOME/chat-repos/`: `Some(read_only)` when recorded, `None` otherwise.
    /// A source that knows no checkouts answers None.
    fn repo_checkout(&self, _cwd: &str) -> Option<bool> {
        None
    }
    /// The recorded checkout `cwd` when `thread_id` is in `app_threads` of a checkout in
    /// `$CODEX_HOME/chat-repos/index.json`, or `None` otherwise.
    fn repo_thread_cwd(&self, _thread_id: &str) -> Option<String> {
        None
    }
    fn checked_thread_cwd(&self, thread: &str) -> Result<Option<String>, String> {
        Ok(self.repo_thread_cwd(thread))
    }
    /// Whether `thread_id` is a repository thread whose checkout is currently granted Full Access.
    fn repo_thread_full_access(&self, _thread_id: &str) -> bool {
        false
    }
    /// Whether the caller is a paired phone bridge device or bridge session rather than the owner's browser session or desktop app.
    fn is_bridge(&self) -> bool {
        false
    }
    /// Whether the caller is a messenger group's answers-only link (`policy.json` `answersOnly`):
    /// held to that profile whatever it sends. Fail closed: a source that cannot tell says no only
    /// because it has no such caller.
    fn is_answers_only(&self) -> bool {
        false
    }
    /// True only when this connection opened the named answers thread.
    fn owns_answers_thread(&self, _thread_id: &str) -> bool {
        false
    }
    /// Whether the desktop app may switch browser use on for one thread: the user's own settings
    /// have it off, the launcher declared its server switched off (so no managed requirement
    /// forbids it), and the host says so. `ragon web` and the phone bridges never do.
    fn browser_switchable(&self) -> bool {
        false
    }
    /// Whether `cwd` is a folder a Work thread may work in: an existing directory, named by an
    /// absolute path, outside the Ask folders' root. A fork of an Ask thread may move there (a
    /// project's primary folder, DESKTOP §16 B33). An implementation that cannot tell answers false.
    fn work_folder(&self, _cwd: &str) -> bool {
        false
    }
    /// Whether `path` may be a root of a project the page creates or changes: in `ragon web`, only
    /// a folder Ragon made for the served account (project_folders.rs, the New project dialog).
    /// None: no rule here (the app's own main process, an editor's panel).
    fn project_root(&self, _path: &str) -> Option<bool> {
        None
    }
    /// The folder a desk task from a phone works in (desk_phone.rs): the one the user chose on this
    /// machine, checked now, or the sentence that says why there is none. Never a folder the
    /// message named. A source that does not know desk work refuses.
    fn desk_folder(&self) -> Result<String, String> {
        Err(crate::desk_phone::NO_FOLDER.to_string())
    }
    /// The workspace sandbox the policy writes on a repository thread's `turn/start` without Full
    /// Access, as the thread `thread_id` would get it from `sandbox: "workspace-write"`: the user's
    /// `[sandbox_workspace_write]` in `$CODEX_HOME/config.toml`, with no network while the thread's
    /// air gap is on. A source that cannot tell answers no network and no extra roots.
    fn workspace_sandbox(&self, _thread_id: &str) -> WorkspaceSandbox {
        WorkspaceSandbox::default()
    }
    /// Whether `in_app_local_automation` is enabled by requirements (`[features]
    /// in_app_local_automation = false` in `requirements.toml` turns it off, AUTOMATIONS §1.1 row 2).
    fn automations_enabled(&self) -> bool {
        true
    }
}

/// What a `workspaceWrite` sandbox policy holds beside its type (the app-server's `SandboxPolicy`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceSandbox {
    pub network_access: bool,
    pub writable_roots: Vec<String>,
    pub exclude_tmpdir_env_var: bool,
    pub exclude_slash_tmp: bool,
}

impl WorkspaceSandbox {
    /// The `sandboxPolicy` for a turn: `readOnly` in a read-only checkout, else `workspaceWrite`.
    /// The read-only sandbox takes the same network setting, as the launcher gives it (patch 0031).
    pub fn policy(&self, read_only: bool) -> Value {
        if read_only {
            serde_json::json!({"type": "readOnly", "networkAccess": self.network_access})
        } else {
            serde_json::json!({
                "type": "workspaceWrite",
                "writableRoots": self.writable_roots,
                "networkAccess": self.network_access,
                "excludeTmpdirEnvVar": self.exclude_tmpdir_env_var,
                "excludeSlashTmp": self.exclude_slash_tmp
            })
        }
    }
}

/// The rules of `policy.json`.
#[derive(Clone, Debug)]
pub struct Policy {
    pub allowed_requests: BTreeSet<String>,
    /// The requests a phone bridge (`ragon chat`, a Signal bridge device) may send: opening, reading
    /// and naming threads and their turns. Everything else on `allowed_requests` (a command, a
    /// config write, a file, a plugin) is the owner's own window's.
    pub bridge_allowed_requests: BTreeSet<String>,
    pub allowed_notifications: BTreeSet<String>,
    pub thread_openers: BTreeSet<String>,
    /// Requests whose `roots` the source judges (`ragon web`: only a folder Ragon made for the
    /// served account, project_folders.rs).
    pub project_root_requests: BTreeSet<String>,
    pub dropped_thread_fields: Vec<String>,
    pub prompt_field: String,
    pub prompt_openers: BTreeSet<String>,
    pub named_prompts: BTreeSet<String>,
    pub scratch_prompts: BTreeSet<String>,
    pub repo_prompts: BTreeSet<String>,
    /// The prompts of a desk task started from a phone (desk_phone.rs): the thread works in the
    /// folder the user chose on this machine, which the phone cannot name, with a repository
    /// thread's pinned sandbox and approvals.
    pub desk_prompts: BTreeSet<String>,
    pub repo_thread_params: Map<String, Value>,
    pub repo_read_only_thread_params: Map<String, Value>,
    pub pinned_turn_fields: Vec<String>,
    pub scratch_fields: Vec<String>,
    pub scratch_sandbox: String,
    /// The request that forks a thread: an Ask thread's fork may leave its folder for a Work folder.
    pub fork_request: String,
    pub import_request: String,
    pub refused_import_items: BTreeSet<String>,
    /// Requests refused at `on`: they fetch a plugin or a marketplace outside the sandbox, or run a
    /// `!` command with no sandbox. Judged by the level of the thread they name, else the configured one.
    pub airgapped_refused_requests: BTreeSet<String>,
    /// Why a request is refused at `on`, for those with a reason of their own.
    pub airgapped_refusal_reasons: BTreeMap<String, String>,
    /// Import items dropped at `on`, beside `refused_import_items`.
    pub airgapped_refused_import_items: BTreeSet<String>,
    /// The `config` overrides a thread opener gets at `on`: no plugins.
    pub airgapped_thread_config: Map<String, Value>,
    /// The `config` overrides a thread of a named prompt gets, started or resumed (an existing one
    /// is known by its folder, `<prompt>-<hex>`): a phone's thread (`chat`) runs without
    /// `image_search`, whose pictures no phone bridge shows and which took 14 s of a 40 s answer
    /// (Signal spec §19.8). Its `command` only keeps the entry a valid server where image search is not set
    /// up (Codex refuses a server with neither a command nor a url); a disabled server never starts.
    pub prompt_thread_config: BTreeMap<String, Map<String, Value>>,
    /// The field of `thread/start` in which the UI names the window's own tools it answers
    /// (`windowTools`: the terminal's output, the preview's console, `automation_update`). The
    /// policy, not the UI, writes their definitions as `dynamicTools`.
    pub window_tools_field: String,
    pub bridge_window_tools: BTreeSet<String>,
    /// The thread-opening field with which the desktop app asks for browser use for the thread.
    pub browser_field: String,
    /// The `config` a thread gets when the host allows the switch and the field is `true`.
    pub browser_thread_config: Map<String, Value>,
    pub window_tools: BTreeMap<String, Value>,
    /// The desktop window's account messages to its main process (`desktopAccount`), each with
    /// the fields it carries; `ragon web` has none, the desktop app vets them with the same cases.
    pub desktop_account: BTreeMap<String, BTreeMap<String, AccountField>>,
    /// The HTTP feed for a bound admin's fleet-monitor notices.
    pub monitor_notices: MonitorNotices,
    /// The browser's one way in, the account sign-in, and the pairing routes it replaced
    /// (`browserSignIn`).
    pub browser_sign_in: BrowserSignIn,
    /// Admin mode's action catalogue (`adminActions`), checked at parse time.
    pub admin_actions: AdminCatalogue,
    /// The profile of a messenger group's answers-only link (GR-9).
    pub answers_only: AnswersOnly,
}

/// The answers-only profile (`answersOnly`): what a stranger's tag in a messenger group may start.
#[derive(Clone, Debug)]
pub struct AnswersOnly {
    pub allowed_requests: BTreeSet<String>,
    /// The prompt its threads run (composed like any named prompt).
    pub prompt: String,
    /// The prefix of its threads' own Ask folders.
    pub folder: String,
    pub input_types: BTreeSet<String>,
    pub thread_params: Map<String, Value>,
    pub search_tool: Map<String, Value>,
    pub thread_config: Map<String, Value>,
}

#[derive(Clone, Debug)]
pub struct MonitorNotices {
    path: String,
    role: String,
}

impl MonitorNotices {
    pub fn permits(&self, path: &str, binding: &crate::web_login::LiveBridgeBinding) -> bool {
        path == self.path && binding.role == self.role
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserSignIn {
    /// Where the page posts the username and password.
    pub sign_in_path: String,
    /// The cookie that alone opens the UI's pages to a browser.
    pub device_cookie: String,
    /// The pairing routes that no longer exist: each answers 404 to every caller.
    pub removed_paths: Vec<String>,
}

/// What one field of an account message may hold (policy.json `desktopAccount`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountField {
    /// One of the listed values.
    OneOf(BTreeSet<String>),
    /// A non-empty string of at most [`ACCOUNT_TEXT_MAX`] characters, no control character.
    Text,
    /// A string of at most [`ACCOUNT_SECRET_MAX`] characters, empty allowed.
    Secret,
}

/// The longest user name and password an account message carries, in UTF-16 units as the
/// desktop's main process counts them.
pub const ACCOUNT_TEXT_MAX: usize = 256;
pub const ACCOUNT_SECRET_MAX: usize = 1024;

fn account_messages(value: Option<&Value>) -> Result<BTreeMap<String, BTreeMap<String, AccountField>>, String> {
    let messages = value
        .and_then(|value| value.get("messages"))
        .and_then(Value::as_object)
        .ok_or_else(|| "policy.json: `desktopAccount` must name its messages".to_string())?;
    messages
        .iter()
        .map(|(kind, fields)| {
            let fields = fields
                .as_object()
                .ok_or_else(|| format!("policy.json: the account message `{kind}` must be an object of fields"))?;
            let fields = fields
                .iter()
                .map(|(field, spec)| {
                    if field == "type" {
                        return Err(format!("policy.json: the account message `{kind}` cannot name `type` as a field"));
                    }
                    let parsed = match spec {
                        Value::String(text) if text == "text" => Some(AccountField::Text),
                        Value::String(text) if text == "secret" => Some(AccountField::Secret),
                        Value::Array(values) if !values.is_empty() => values
                            .iter()
                            .map(|value| value.as_str().map(str::to_string))
                            .collect::<Option<BTreeSet<_>>>()
                            .map(AccountField::OneOf),
                        _ => None,
                    };
                    parsed
                        .map(|parsed| (field.clone(), parsed))
                        .ok_or_else(|| format!("policy.json: the field `{field}` of `{kind}` must be text, secret or a list of values"))
                })
                .collect::<Result<_, _>>()?;
            Ok((kind.clone(), fields))
        })
        .collect()
}

fn strings(value: &Value, key: &str) -> Result<Vec<String>, String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("policy.json: `{key}` must be a list"))?
        .iter()
        .map(|item| item.as_str().map(str::to_string).ok_or_else(|| format!("policy.json: `{key}` holds a non-string")))
        .collect()
}

fn string(value: &Value, key: &str) -> Result<String, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("policy.json: `{key}` must be a string"))
}

/// Checks one entry of `windowTools`: either a plain `{"type": "function", "name": name, ...}` or a
/// namespaced tool `{"type": "namespace", "name": "<ns>", "tools": [{"type": "function", "name": name, ...}]}`.
fn valid_window_tool_spec(name: &str, spec: &Value) -> bool {
    let Some(object) = spec.as_object() else { return false };
    match object.get("type").and_then(Value::as_str) {
        Some("namespace") => {
            let ns_ok = object.get("name").and_then(Value::as_str).is_some_and(|ns| !ns.is_empty());
            let Some(tools) = object.get("tools").and_then(Value::as_array) else { return false };
            ns_ok
                && tools.len() == 1
                && tools[0].get("type").and_then(Value::as_str) == Some("function")
                && tools[0].get("name").and_then(Value::as_str) == Some(name)
        }
        Some("function") | None => object.get("name").and_then(Value::as_str) == Some(name),
        _ => false,
    }
}

/// Appends `spec` to `tools`, merging tools that share a `namespace` entry into one namespace spec.
fn append_dynamic_tool(tools: &mut Vec<Value>, spec: Value) {
    if spec.get("type").and_then(Value::as_str) == Some("namespace")
        && let Some(ns) = spec.get("name").and_then(Value::as_str)
        && let Some(new_tools) = spec.get("tools").and_then(Value::as_array)
        && let Some(existing) = tools.iter_mut().find(|entry| {
            entry.get("type").and_then(Value::as_str) == Some("namespace")
                && entry.get("name").and_then(Value::as_str) == Some(ns)
        })
        && let Some(list) = existing.get_mut("tools").and_then(Value::as_array_mut)
    {
        list.extend(new_tools.iter().cloned());
        return;
    }
    tools.push(spec);
}

/// Whether a top-level key of `policy.json` is a rule of one listener's own: any `internet` key,
/// or a public, overlay or listener key that lists, allows, refuses or explains requests.
pub fn listener_rule_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.contains("internet")
        || (["public", "overlay", "listener"].iter().any(|word| key.contains(word))
            && ["request", "refus", "allow", "reason", "deny", "notification"].iter().any(|word| key.contains(word)))
}

impl Policy {
    /// Parses a policy file.
    pub fn parse(text: &str) -> Result<Policy, String> {
        let value: Value = serde_json::from_str(text).map_err(|err| format!("policy.json: {err}"))?;
        // One policy for every listener (PUBLIC_WEB PW-36): a rule keyed to where a request came
        // from would be read by nothing here, so it is refused rather than ignored.
        if let Some(key) = value.as_object().and_then(|object| object.keys().find(|key| listener_rule_key(key))) {
            return Err(format!("policy.json: `{key}`: the policy has no rules of its own for a listener"));
        }
        let monitor_notices = value
            .get("monitorNotices")
            .filter(|value| value.is_object())
            .ok_or_else(|| "policy.json: `monitorNotices` must be an object".to_string())?;
        let notice_path = string(monitor_notices, "path")?;
        if !notice_path.starts_with('/') {
            return Err("policy.json: `monitorNotices.path` must start with /".to_string());
        }
        let browser_sign_in = value
            .get("browserSignIn")
            .filter(|value| value.is_object())
            .ok_or_else(|| "policy.json: `browserSignIn` must be an object".to_string())?;
        let sign_in_path = string(browser_sign_in, "signInPath")?;
        let device_cookie = string(browser_sign_in, "deviceCookie")?;
        let removed_paths = strings(browser_sign_in, "removedPaths")?;
        if !sign_in_path.starts_with('/')
            || device_cookie.is_empty()
            || removed_paths.is_empty()
            || removed_paths.iter().any(|path| !path.starts_with('/') || *path == sign_in_path)
        {
            return Err("policy.json: `browserSignIn` needs an absolute signInPath, a deviceCookie and absolute removedPaths".to_string());
        }
        let policy = Policy {
            allowed_requests: strings(&value, "allowedRequests")?.into_iter().collect(),
            bridge_allowed_requests: strings(&value, "bridgeAllowedRequests")?.into_iter().collect(),
            allowed_notifications: strings(&value, "allowedNotifications")?.into_iter().collect(),
            thread_openers: strings(&value, "threadOpeners")?.into_iter().collect(),
            project_root_requests: strings(&value, "projectRootRequests")?.into_iter().collect(),
            dropped_thread_fields: strings(&value, "droppedThreadFields")?,
            prompt_field: string(&value, "promptField")?,
            prompt_openers: strings(&value, "promptOpeners")?.into_iter().collect(),
            named_prompts: strings(&value, "namedPrompts")?.into_iter().collect(),
            scratch_prompts: strings(&value, "scratchPrompts")?.into_iter().collect(),
            repo_prompts: strings(&value, "repoPrompts")?.into_iter().collect(),
            // Not in policy.json: the owner's own windows' copies of that file (desktop, the IDE
            // extension) carry its prompt names, and only a phone bridge may start a desk thread.
            desk_prompts: BTreeSet::from([crate::desk_phone::PROMPT.to_string()]),
            repo_thread_params: value
                .get("repoThreadParams")
                .and_then(Value::as_object)
                .cloned()
                .ok_or_else(|| "policy.json: `repoThreadParams` must be an object".to_string())?,
            repo_read_only_thread_params: value
                .get("repoReadOnlyThreadParams")
                .and_then(Value::as_object)
                .cloned()
                .ok_or_else(|| "policy.json: `repoReadOnlyThreadParams` must be an object".to_string())?,
            pinned_turn_fields: strings(&value, "pinnedTurnFields")?,
            scratch_fields: strings(&value, "scratchFields")?,
            scratch_sandbox: string(&value, "scratchSandbox")?,
            fork_request: string(&value, "forkRequest")?,
            import_request: string(&value, "importRequest")?,
            refused_import_items: strings(&value, "refusedImportItems")?.into_iter().collect(),
            airgapped_refused_requests: strings(&value, "airgappedRefusedRequests")?.into_iter().collect(),
            airgapped_refused_import_items: strings(&value, "airgappedRefusedImportItems")?.into_iter().collect(),
            airgapped_refusal_reasons: value
                .get("airgappedRefusalReasons")
                .and_then(Value::as_object)
                .ok_or_else(|| "policy.json: `airgappedRefusalReasons` must be an object".to_string())?
                .iter()
                .map(|(method, reason)| {
                    reason
                        .as_str()
                        .map(|reason| (method.clone(), reason.to_string()))
                        .ok_or_else(|| format!("policy.json: the reason `{method}` is refused at on must be a string"))
                })
                .collect::<Result<_, _>>()?,
            airgapped_thread_config: value
                .get("airgappedThreadConfig")
                .and_then(Value::as_object)
                .cloned()
                .ok_or_else(|| "policy.json: `airgappedThreadConfig` must be an object".to_string())?,
            prompt_thread_config: match value.get("promptThreadConfig") {
                None => BTreeMap::new(),
                Some(Value::Object(prompts)) => prompts
                    .iter()
                    .map(|(name, config)| {
                        config
                            .as_object()
                            .map(|config| (name.clone(), config.clone()))
                            .ok_or_else(|| format!("policy.json: the config of the prompt `{name}` must be an object"))
                    })
                    .collect::<Result<_, _>>()?,
                Some(_) => return Err("policy.json: `promptThreadConfig` must be an object".to_string()),
            },
            window_tools_field: string(&value, "windowToolsField")?,
            bridge_window_tools: strings(&value, "bridgeWindowTools")?.into_iter().collect(),
            browser_field: string(&value, "browserField")?,
            browser_thread_config: value
                .get("browserThreadConfig")
                .and_then(Value::as_object)
                .cloned()
                .ok_or_else(|| "policy.json: `browserThreadConfig` must be an object".to_string())?,
            window_tools: value
                .get("windowTools")
                .and_then(Value::as_object)
                .ok_or_else(|| "policy.json: `windowTools` must be an object".to_string())?
                .iter()
                .map(|(name, spec)| (name.clone(), spec.clone()))
                .collect(),
            desktop_account: account_messages(value.get("desktopAccount"))?,
            monitor_notices: MonitorNotices {
                path: notice_path,
                role: string(monitor_notices, "role")?,
            },
            browser_sign_in: BrowserSignIn { sign_in_path, device_cookie, removed_paths },
            admin_actions: AdminCatalogue::parse(value.get("adminActions"))?,
            answers_only: {
                let profile = value
                    .get("answersOnly")
                    .filter(|value| value.is_object())
                    .ok_or_else(|| "policy.json: `answersOnly` must be an object".to_string())?;
                let object = |key: &str| -> Result<Map<String, Value>, String> {
                    profile.get(key).and_then(Value::as_object).cloned().ok_or_else(|| format!("policy.json: `answersOnly.{key}` must be an object"))
                };
                AnswersOnly {
                    allowed_requests: strings(profile, "allowedRequests")?.into_iter().collect(),
                    prompt: string(profile, "prompt")?,
                    folder: string(profile, "folder")?,
                    input_types: strings(profile, "inputTypes")?.into_iter().collect(),
                    thread_params: object("threadParams")?,
                    thread_config: object("threadConfig")?,
                    search_tool: object("searchTool")?,
                }
            },
        };
        if !policy.answers_only.allowed_requests.is_subset(&policy.bridge_allowed_requests) {
            return Err("policy.json: every request an answers-only link may send must be one a phone bridge may send".to_string());
        }
        if !policy.named_prompts.contains(&policy.answers_only.prompt) || !policy.scratch_prompts.contains(&policy.answers_only.prompt) {
            return Err("policy.json: the answers-only prompt must be a scratch prompt".to_string());
        }
        if policy.answers_only.folder.is_empty() || !policy.answers_only.folder.bytes().all(|b| b.is_ascii_lowercase()) {
            return Err("policy.json: `answersOnly.folder` must be lowercase letters".to_string());
        }
        for (name, spec) in &policy.window_tools {
            if !valid_window_tool_spec(name, spec) {
                return Err(format!("policy.json: the window tool `{name}` must carry its own name"));
            }
        }
        if !policy.bridge_window_tools.iter().all(|name| policy.window_tools.contains_key(name)) {
            return Err("policy.json: every bridge window tool must also be a window tool".to_string());
        }
        if !policy.scratch_prompts.is_subset(&policy.named_prompts) {
            return Err("policy.json: every scratch prompt must also be a named prompt".to_string());
        }
        if !policy.repo_prompts.is_subset(&policy.named_prompts) {
            return Err("policy.json: every repo prompt must also be a named prompt".to_string());
        }
        if !policy.desk_prompts.is_disjoint(&policy.named_prompts) {
            return Err("policy.json: a desk prompt is not a named prompt".to_string());
        }
        if !policy.repo_prompts.is_disjoint(&policy.scratch_prompts) {
            return Err("policy.json: a repo prompt cannot also be a scratch prompt".to_string());
        }
        if !policy.bridge_allowed_requests.is_subset(&policy.allowed_requests) {
            return Err("policy.json: every request a phone bridge may send must be allowed".to_string());
        }
        if !policy.airgapped_refused_requests.is_subset(&policy.allowed_requests) {
            return Err("policy.json: every request refused at airgapped on must be allowed at off".to_string());
        }
        if let Some(method) = policy.airgapped_refusal_reasons.keys().find(|method| !policy.airgapped_refused_requests.contains(*method)) {
            return Err(format!("policy.json: `{method}` has a reason to be refused at on but is not refused there"));
        }
        if !policy.prompt_openers.is_subset(&policy.thread_openers) {
            return Err("policy.json: every prompt opener must also be a thread opener".to_string());
        }
        Ok(policy)
    }

    /// The compiled-in policy.
    pub fn embedded() -> Policy {
        Policy::parse(POLICY_JSON).expect("the compiled-in policy.json is valid; a test checks it")
    }

    /// Checks an account message from the desktop window (`desktopAccount`): a type the policy
    /// names, exactly its fields, each of its kind. A refusal names the message and the field,
    /// never what the field held, so a password cannot reach a log through an error.
    pub fn vet_desktop_account(&self, message: &Value) -> Result<(), String> {
        let Some(object) = message.as_object() else {
            return Err("an account message must name its type".to_string());
        };
        let Some(kind) = object.get("type").and_then(Value::as_str) else {
            return Err("an account message must name its type".to_string());
        };
        let Some(fields) = self.desktop_account.get(kind) else {
            return Err("not an account message the policy names".to_string());
        };
        if object.keys().any(|key| key != "type" && !fields.contains_key(key)) {
            return Err(format!("`{kind}` carries a field the policy does not name"));
        }
        for (key, field) in fields {
            let item = object.get(key).and_then(Value::as_str);
            let units = item.map(|item| item.encode_utf16().count());
            let ok = match field {
                AccountField::OneOf(values) => item.is_some_and(|item| values.contains(item)),
                AccountField::Text => {
                    item.is_some_and(|item| !item.chars().any(char::is_control)) && units.is_some_and(|n| (1..=ACCOUNT_TEXT_MAX).contains(&n))
                }
                AccountField::Secret => units.is_some_and(|n| n <= ACCOUNT_SECRET_MAX),
            };
            if !ok {
                let wanted = match field {
                    AccountField::OneOf(_) => "one of its values".to_string(),
                    AccountField::Text => format!("text of 1 to {ACCOUNT_TEXT_MAX} characters"),
                    AccountField::Secret => format!("a secret of at most {ACCOUNT_SECRET_MAX} characters"),
                };
                return Err(format!("`{kind}`: `{key}` is missing or not {wanted}"));
            }
        }
        Ok(())
    }

    /// Checks a message the UI wants to send, removes or sets what only the policy decides, and
    /// returns the message to forward. `pending` holds the ids (as JSON text) of server requests
    /// not yet answered; answering one removes it, and an answer to anything else is refused, so
    /// the UI cannot invent approvals.
    pub fn vet_outgoing(
        &self,
        message: &Value,
        pending: &mut HashSet<String>,
        prompts: &dyn PromptSource,
    ) -> Result<Value, String> {
        let Value::Object(object) = message else {
            return Err("a message must be a JSON object".to_string());
        };
        // The answers-only link is held to its own profile before any other rule is read.
        if prompts.is_answers_only() {
            return self.vet_answers_only(object, prompts);
        }
        let mut object = object.clone();
        object.remove("jsonrpc");
        // A trace is made on this side of the policy (relay.rs), never taken from the caller, who may
        // name one of another account.
        object.remove("trace");
        // The app-server also reads a list of params, field by field in declaration order, so a
        // list would carry `sandbox` or `baseInstructions` past every rule below, which read only an
        // object's fields. Absent or null is left to the app-server, which refuses what needs params.
        if object.get("params").is_some_and(|params| !params.is_object() && !params.is_null()) {
            return Err("a message's params must be a JSON object".to_string());
        }
        let method = object.get("method").and_then(Value::as_str).map(str::to_string);
        let key = object.get("id").map(|id| id.to_string());
        match (method, key) {
            (Some(method), Some(_)) => {
                if !self.allowed_requests.contains(&method) {
                    return Err(format!("the Ragon UI does not send {method}"));
                }
                if prompts.is_bridge() && !self.bridge_allowed_requests.contains(&method) {
                    return Err(format!("a phone bridge does not send {method}"));
                }
                if self.airgapped_refused_requests.contains(&method) && prompts.airgapped_on(airgap_thread(&object)) {
                    return Err(self.airgapped_refusal_reasons.get(&method).cloned().unwrap_or_else(|| {
                        format!("airgapped is on: {method} fetches a plugin or a marketplace with git outside the sandbox. Run ragon airgapped default off to install one.")
                    }));
                }
                if object.get("params").and_then(|params| params.get("clientUserMessageId"))
                    .and_then(Value::as_str).is_some_and(|id| id.starts_with(
                        ragon_automations_sched::ragon_automations::HEARTBEAT_CLIENT_ID_PREFIX,
                    ))
                {
                    return Err("this message ID is reserved for scheduled heartbeats".to_string());
                }
                if self.project_root_requests.contains(&method)
                    && let Some(roots) = object.get("params").and_then(|params| params.get("roots")).filter(|roots| !roots.is_null())
                {
                    // Roots that are not a list of `{path}` are judged as an empty path: refused
                    // wherever the source has a rule, never passed on unread.
                    let paths: Vec<&str> = match roots.as_array() {
                        Some(list) => list.iter().map(|root| root.get("path").and_then(Value::as_str).unwrap_or_default()).collect(),
                        None => vec![""],
                    };
                    if paths.into_iter().any(|path| prompts.project_root(path) == Some(false)) {
                        return Err("a project's folder is the one Ragon made for it on this node".to_string());
                    }
                }
                let opener = self.thread_openers.contains(&method);
                let names_prompt =
                    object.get("params").and_then(Value::as_object).is_some_and(|params| params.contains_key(&self.prompt_field));
                if names_prompt && !self.prompt_openers.contains(&method) {
                    return Err(format!("a prompt can only be chosen when a thread is started, not by {method}"));
                }
                let names_tools = object
                    .get("params")
                    .and_then(Value::as_object)
                    .is_some_and(|params| params.contains_key(&self.window_tools_field));
                if names_tools && !self.prompt_openers.contains(&method) {
                    return Err(format!("window tools can only be named when a thread is started, not by {method}"));
                }
                let names_browser = object
                    .get("params")
                    .and_then(Value::as_object)
                    .is_some_and(|params| params.contains_key(&self.browser_field));
                if names_browser && method != "thread/start" {
                    return Err(format!("browser use can only be asked for when a thread is started, not by {method}"));
                }
                if opener {
                    if let Some(Value::Object(params)) = object.get("params") {
                        let params = self.vet_thread_params(&method, params, prompts)?;
                        object.insert("params".to_string(), Value::Object(params));
                    }
                }
                if method == "turn/start"
                    && let Some(Value::Object(params)) = object.get_mut("params")
                {
                    let repo_thread = params
                        .get("threadId")
                        .and_then(Value::as_str)
                        .map(|id| prompts.checked_thread_cwd(id).map(|place| place.map(|cwd| (id.to_string(), cwd))))
                        .transpose()?.flatten();
                    let is_repo = repo_thread.is_some();
                    // An Ask thread keeps the folder and sandbox it was started with: a turn's
                    // `sandboxPolicy` would hold for the turns after it.
                    let is_ask = params.get("threadId").and_then(Value::as_str).and_then(|id| prompts.scratch_folder_of(id)).is_some();
                    if prompts.is_bridge() || is_repo || is_ask {
                        for field in &self.pinned_turn_fields {
                            params.remove(field);
                        }
                    }
                    // A repository turn's sandbox is written on every turn, never left to the
                    // thread: a turn's `sandboxPolicy` holds for the turns after it. Full Access only
                    // for a turn from the page (never a messenger bridge's) on a writable checkout
                    // whose grant still stands; otherwise the sandbox `workspace-write` gives the thread, from the
                    // user's own configuration (network on unless the air gap is), read-only in a
                    // read-only checkout.
                    if let Some((thread_id, repo_cwd)) = repo_thread {
                        let read_only = prompts.repo_checkout(&repo_cwd) == Some(true);
                        let sandbox_policy = if !read_only && !prompts.is_bridge() && prompts.repo_thread_full_access(&thread_id) {
                            serde_json::json!({"type": "dangerFullAccess"})
                        } else {
                            prompts.workspace_sandbox(&thread_id).policy(read_only)
                        };
                        params.insert("sandboxPolicy".to_string(), sandbox_policy);
                    }
                }
                // The picked permissions for the turns a thread's waiting messages start, and nothing else:
                // every other setting is chosen with a turn. A thread with a pinned sandbox keeps it, as
                // its `turn/start` does.
                if method == "thread/settings/update"
                    && let Some(Value::Object(params)) = object.get_mut("params")
                {
                    let thread = params.get("threadId").and_then(Value::as_str);
                    let is_repo = thread.map(|id| prompts.checked_thread_cwd(id)).transpose()?.flatten().is_some();
                    let is_ask = thread.and_then(|id| prompts.scratch_folder_of(id)).is_some();
                    let pinned = prompts.is_bridge() || is_repo || is_ask;
                    params.retain(|field, _| field == "threadId" || (field == "permissions" && !pinned));
                }
                if method == self.import_request {
                    let params = object.get("params").and_then(Value::as_object).cloned().unwrap_or_default();
                    object.insert("params".to_string(), Value::Object(self.vet_import_params(params, prompts.airgapped_on(None))?));
                }
                Ok(Value::Object(object))
            }
            (Some(method), None) => {
                if self.allowed_notifications.contains(&method) {
                    Ok(Value::Object(object))
                } else {
                    Err(format!("the Ragon UI does not send the notification {method}"))
                }
            }
            (None, Some(key)) if object.contains_key("result") || object.contains_key("error") => {
                if pending.remove(&key) {
                    Ok(Value::Object(object))
                } else {
                    Err(format!("no server request {key} is waiting for an answer"))
                }
            }
            _ => Err("not a request, a notification or an answer".to_string()),
        }
    }

    /// Whether `thread_id` is a thread of an answers-only folder (`<folder>-<hex>`).
    fn answers_thread(&self, thread_id: &str, prompts: &dyn PromptSource) -> bool {
        prompts.owns_answers_thread(thread_id) && prompts
            .scratch_folder_of(thread_id)
            .is_some_and(|folder| folder_name(&folder).starts_with(&format!("{}-", self.answers_only.folder)))
    }

    /// The answers-only profile (GR-9, GR-13). Nothing the caller wrote is forwarded as written: each
    /// allowed request is rebuilt from the few fields it may carry, so a field this code does not
    /// name (a `cwd`, a `sandbox`, a `config`, a `dynamicTools`, an `approvalPolicy`, a permissions
    /// profile, a `baseInstructions`) cannot pass. Anything not a request in the profile is refused,
    /// including every answer to a request of the server: an answers-only link approves nothing.
    fn vet_answers_only(&self, object: &Map<String, Value>, prompts: &dyn PromptSource) -> Result<Value, String> {
        let profile = &self.answers_only;
        let empty = Map::new();
        let params = match object.get("params") {
            None | Some(Value::Null) => &empty,
            Some(Value::Object(params)) => params,
            Some(_) => return Err("a message's params must be a JSON object".to_string()),
        };
        let method = object.get("method").and_then(Value::as_str);
        match (method, object.get("id")) {
            (Some(method), Some(id)) => {
                if !profile.allowed_requests.contains(method) || !self.allowed_requests.contains(method) {
                    return Err(format!("an answers-only turn does not send {method}"));
                }
                let thread = params.get("threadId").and_then(Value::as_str);
                let on_own_thread = || -> Result<&str, String> {
                    thread.filter(|id| self.answers_thread(id, prompts)).ok_or_else(|| format!("{method} names no thread of an answers-only turn"))
                };
                let mut out = Map::new();
                match method {
                    // Only who the client says it is; its `capabilities` are not its to set. The experimental
                    // API is on because the app-server refuses a thread with `dynamicTools` without it.
                    "initialize" => {
                        let mut info = Map::new();
                        for field in ["name", "title", "version"] {
                            if let Some(value) = params.get("clientInfo").and_then(|info| info.get(field)).filter(|value| value.is_string() || value.is_null()) {
                                info.insert(field.to_string(), value.clone());
                            }
                        }
                        out.insert("clientInfo".to_string(), Value::Object(info));
                        out.insert("capabilities".to_string(), serde_json::json!({"experimentalApi": true}));
                    }
                    "thread/start" => {
                        if params.get(&self.prompt_field).and_then(Value::as_str) != Some(profile.prompt.as_str()) {
                            return Err(format!("an answers-only thread runs the {} prompt", profile.prompt));
                        }
                        let mut config = profile.thread_config.clone();
                        if prompts.airgapped_on(None) {
                            config.extend(self.airgapped_thread_config.clone());
                        }
                        if !prompts.airgapped_on(None) {
                            out.insert("dynamicTools".into(), serde_json::json!([profile.search_tool]));
                        }
                        let folder = prompts.new_scratch_folder(&profile.folder)?;
                        out.insert("config".to_string(), Value::Object(config));
                        out.insert("baseInstructions".to_string(), Value::String(prompts.composed(&profile.prompt)?));
                        out.insert("cwd".to_string(), Value::String(folder));
                        out.extend(profile.thread_params.clone());
                    }
                    "thread/name/set" => {
                        out.insert("threadId".to_string(), Value::String(on_own_thread()?.to_string()));
                        out.insert("name".to_string(), params.get("name").filter(|name| name.is_string()).cloned().ok_or("thread/name/set needs a name")?);
                    }
                    "turn/interrupt" => {
                        out.insert("threadId".to_string(), Value::String(on_own_thread()?.to_string()));
                        if let Some(turn) = params.get("turnId").filter(|turn| turn.is_string()) {
                            out.insert("turnId".to_string(), turn.clone());
                        }
                    }
                    "turn/start" => {
                        let thread = on_own_thread()?.to_string();
                        let input = params.get("input").and_then(Value::as_array).ok_or("turn/start needs its input")?;
                        for item in input {
                            let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
                            let plain = item.as_object().is_some_and(|item| item.keys().all(|key| matches!(key.as_str(), "type" | "text" | "text_elements")));
                            if !profile.input_types.contains(kind) || !plain {
                                return Err(format!("an answers-only turn takes {} only, no file, image, skill or mention", profile.input_types.iter().cloned().collect::<Vec<_>>().join(", ")));
                            }
                        }
                        // Search runs through the server’s fixed command, outside the model sandbox.
                        out.insert("sandboxPolicy".to_string(), serde_json::json!({"type": "readOnly", "networkAccess": false}));
                        if let Some(policy) = profile.thread_params.get("approvalPolicy") {
                            out.insert("approvalPolicy".to_string(), policy.clone());
                        }
                        out.insert("threadId".to_string(), Value::String(thread));
                        out.insert("input".to_string(), Value::Array(input.clone()));
                    }
                    _ => return Err(format!("an answers-only turn does not send {method}")),
                }
                let mut message = Map::new();
                message.insert("id".to_string(), id.clone());
                message.insert("method".to_string(), Value::String(method.to_string()));
                message.insert("params".to_string(), Value::Object(out));
                Ok(Value::Object(message))
            }
            (Some(method), None) if self.allowed_notifications.contains(method) => {
                let mut message = Map::new();
                message.insert("method".to_string(), Value::String(method.to_string()));
                Ok(Value::Object(message))
            }
            (Some(method), None) => Err(format!("an answers-only turn does not send the notification {method}")),
            (None, _) => Err("an answers-only link answers no request of the server: it approves nothing".to_string()),
        }
    }

    fn vet_thread_params(&self, method: &str, params: &Map<String, Value>, prompts: &dyn PromptSource) -> Result<Map<String, Value>, String> {
        // The window's per-folder choice rides in `deskView`; it is read here and never sent on. A
        // `PATH` is never taken from the page: the override is built from the folder the vetted
        // thread will work in (a scratch folder replaces the page's), and only for a desk folder.
        let mut params = params.clone();
        let view = match params.remove(DESK_VIEW_FIELD) {
            None => None,
            Some(Value::String(view)) if view == "files" || view == "code" => Some(view),
            Some(_) => return Err(format!("`{DESK_VIEW_FIELD}` must be \"files\" or \"code\"")),
        };
        let asked_cwd = params.get("cwd").cloned();
        let mut vetted = self.vet_thread_fields(method, &params, prompts)?;
        // Only a folder the page named and the policy left alone: an Ask thread's scratch folder
        // replaces the page's, and an Ask thread does no desk work.
        let kept = vetted.get("cwd").is_some() && vetted.get("cwd") == asked_cwd.as_ref();
        if let Some(path) = vetted.get("cwd").and_then(Value::as_str).filter(|_| kept).and_then(|cwd| prompts.desk_shell_path(cwd, view.as_deref())) {
            let mut config = match vetted.remove("config") {
                Some(Value::Object(config)) => config,
                _ => Map::new(),
            };
            config.insert(DESK_PATH_KEY.to_string(), Value::String(path));
            vetted.insert("config".to_string(), Value::Object(config));
        }
        Ok(vetted)
    }

    fn vet_thread_fields(&self, method: &str, params: &Map<String, Value>, prompts: &dyn PromptSource) -> Result<Map<String, Value>, String> {
        let mut params = params.clone();
        for field in &self.dropped_thread_fields {
            params.remove(field);
        }
        // A resumed or forked Ask thread stays where it was started, unless a fork continues it in a
        // Work folder (a project's, DESKTOP §16 B33): a Work thread there, with the sandbox an Ask
        // folder gets and nothing broader, and without its prompt's config.
        let mut existing = params.get("threadId").and_then(Value::as_str).and_then(|id| prompts.scratch_folder_of(id));
        let moved = params
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|cwd| existing.is_some() && method == self.fork_request && prompts.work_folder(cwd))
            .map(str::to_string);
        if moved.is_some() {
            existing = None;
        }
        if let Some(folder) = moved.or_else(|| existing.clone()) {
            self.confine(&mut params, folder);
        }
        // A resumed or forked chat-work thread stays in its recorded checkout with its sandbox and on-request approvals.
        let existing_repo_cwd = params.get("threadId").and_then(Value::as_str).map(|id| prompts.checked_thread_cwd(id)).transpose()?.flatten();
        if let Some(ref repo_cwd) = existing_repo_cwd {
            for field in &self.scratch_fields {
                params.remove(field);
            }
            params.insert("cwd".to_string(), Value::String(repo_cwd.clone()));
            let read_only = prompts.repo_checkout(repo_cwd).unwrap_or(false);
            let pinned = if read_only { &self.repo_read_only_thread_params } else { &self.repo_thread_params };
            for (k, v) in pinned {
                params.insert(k.clone(), v.clone());
            }
        }
        if let Some(names) = params.remove(&self.window_tools_field) {
            let Value::Array(names) = names else {
                return Err(format!("`{}` must list tool names", self.window_tools_field));
            };
            let mut seen = BTreeSet::new();
            let mut tools = Vec::new();
            for name in names {
                let Some(name) = name.as_str() else {
                    return Err(format!("`{}` must list tool names", self.window_tools_field));
                };
                let Some(spec) = self.window_tools.get(name) else {
                    return Err(format!("no window tool named \"{name}\""));
                };
                if prompts.is_bridge() && !self.bridge_window_tools.contains(name) {
                    return Err(format!("a phone bridge does not offer the window tool \"{name}\""));
                }
                if !seen.insert(name.to_string()) {
                    continue;
                }
                if name == "automation_update" && !prompts.automations_enabled() {
                    continue;
                }
                append_dynamic_tool(&mut tools, spec.clone());
            }
            if !tools.is_empty() {
                params.insert("dynamicTools".to_string(), Value::Array(tools));
            }
        }
        // `@Browser` in Work's composer (BROWSER_USE §10.3): the host's own word, not the page's,
        // decides whether the switch exists; at `on` and for managed requirements it never does.
        let browser = match params.remove(&self.browser_field) {
            None => false,
            Some(Value::Bool(asked)) => asked,
            Some(_) => return Err(format!("`{}` must be true or false", self.browser_field)),
        };
        // At `on` the thread starts without plugins, whatever the UI asked (`config` is dropped).
        let mut config = Map::new();
        if prompts.airgapped_on(None) {
            config.extend(self.airgapped_thread_config.clone());
        } else if browser && !prompts.is_bridge() && !params.contains_key(&self.prompt_field) && prompts.browser_switchable() {
            config.extend(self.browser_thread_config.clone());
        }
        // A resumed thread of a prompt with a config of its own is known by its folder's name.
        if let Some(prompt) = existing.as_deref().and_then(|folder| self.prompt_of_folder(folder)) {
            config.extend(self.prompt_thread_config[prompt].clone());
        }
        if existing_repo_cwd.is_some() {
            for prompt in &self.repo_prompts {
                if let Some(prompt_config) = self.prompt_thread_config.get(prompt) {
                    config.extend(prompt_config.clone());
                }
            }
        }
        let name = match params.remove(&self.prompt_field) {
            None => None,
            Some(Value::String(name)) => Some(name),
            Some(_) => return Err(format!("`{}` must name a prompt", self.prompt_field)),
        };
        if let Some(ref name) = name
            && !self.named_prompts.contains(name)
            && !self.desk_prompts.contains(name)
        {
            return Err(format!(
                "no prompt named \"{name}\" may be chosen here; named prompts: {}",
                self.named_prompts.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        if self.prompt_openers.contains(method)
            && prompts.is_bridge()
            && !name
                .as_deref()
                .is_some_and(|n| self.scratch_prompts.contains(n) || self.repo_prompts.contains(n) || self.desk_prompts.contains(n))
        {
            return Err("a phone bridge starts only Ask threads, chat-work threads in a forge checkout, or desk threads".to_string());
        }
        if !self.prompt_openers.contains(method)
            && prompts.is_bridge()
            && existing.is_none()
            && existing_repo_cwd.is_none()
        {
            return Err("a phone bridge resumes only Ask threads or chat-work threads".to_string());
        }
        // A desk thread has the config of the prompt whose text it uses.
        let config_prompt = name.as_deref().map(|name| if self.desk_prompts.contains(name) { crate::desk_phone::PROMPT_TEXT } else { name });
        if let Some(prompt_config) = config_prompt.and_then(|name| self.prompt_thread_config.get(name)) {
            config.extend(prompt_config.clone());
        }
        if !config.is_empty() {
            params.insert("config".to_string(), Value::Object(config));
        }
        let Some(name) = name else { return Ok(params) };
        if self.desk_prompts.contains(&name) {
            // Only a phone bridge asks for one, and where it works is never what the message says:
            // the chosen folder replaces any `cwd`, and the pinned sandbox and approvals every
            // permission field, as for a repository thread.
            if !prompts.is_bridge() {
                return Err("desk work from a phone starts from a phone bridge".to_string());
            }
            let folder = prompts.desk_folder()?;
            for field in self.scratch_fields.iter() {
                params.remove(field);
            }
            params.insert("cwd".to_string(), Value::String(folder));
            for (k, v) in &self.repo_thread_params {
                params.insert(k.clone(), v.clone());
            }
        }
        if self.repo_prompts.contains(&name) {
            let Some(read_only) = params.get("cwd").and_then(Value::as_str).and_then(|cwd| prompts.repo_checkout(cwd)) else {
                return Err("a chat-work thread starts only in a checkout ragon web made for it".to_string());
            };
            // Its checkout is its only place and the pinned sandbox its only one: no permissions
            // profile or extra workspace roots asked beside them.
            for field in self.scratch_fields.iter().filter(|field| field.as_str() != "cwd") {
                params.remove(field);
            }
            let pinned = if read_only { &self.repo_read_only_thread_params } else { &self.repo_thread_params };
            for (k, v) in pinned {
                params.insert(k.clone(), v.clone());
            }
        }
        // `default` is what the launcher's catalog already carries: setting it again would only
        // freeze today's text into the thread.
        if name != "default" {
            params.insert("baseInstructions".to_string(), Value::String(prompts.composed(&name)?));
        }
        if self.scratch_prompts.contains(&name) {
            self.confine(&mut params, prompts.new_scratch_folder(&name)?);
        }
        Ok(params)
    }

    /// Removes the items an import may not carry (`refusedImportItems`, and at `on`
    /// `airgappedRefusedImportItems`: plugins, whose sources are fetched from the network); the
    /// others are imported as asked. An item that does not name its type, or an import left with
    /// nothing to do, is refused rather than guessed at.
    fn vet_import_params(&self, mut params: Map<String, Value>, airgapped_on: bool) -> Result<Map<String, Value>, String> {
        let Some(Value::Array(items)) = params.get("migrationItems") else {
            return Err("an import must list its migrationItems".to_string());
        };
        let mut kept = Vec::new();
        for item in items {
            let Some(kind) = item.get("itemType").and_then(Value::as_str) else {
                return Err("every migration item must name its itemType".to_string());
            };
            let refused = self.refused_import_items.contains(kind)
                || (airgapped_on && self.airgapped_refused_import_items.contains(kind));
            if !refused {
                kept.push(item.clone());
            }
        }
        if kept.is_empty() {
            return Err(if airgapped_on {
                "nothing left to import: plugins are not imported while airgapped is on, since their sources are fetched from the network".to_string()
            } else {
                "nothing left to import".to_string()
            });
        }
        params.insert("migrationItems".to_string(), Value::Array(kept));
        Ok(params)
    }

    /// The prompt with a config of its own whose threads live in `folder` (`<prompt>-<hex>`, ask.rs).
    fn prompt_of_folder(&self, folder: &str) -> Option<&str> {
        let base = folder_name(folder);
        self.prompt_thread_config.keys().map(String::as_str).find(|prompt| base.starts_with(&format!("{prompt}-")))
    }

    /// Puts a thread in its scratch folder: whatever the UI said about where it works and what it
    /// may write is replaced.
    fn confine(&self, params: &mut Map<String, Value>, folder: String) {
        for field in &self.scratch_fields {
            params.remove(field);
        }
        params.insert("cwd".to_string(), Value::String(folder));
        params.insert("sandbox".to_string(), Value::String(self.scratch_sandbox.clone()));
    }
}

/// The last part of a folder's path, by this system's separators (Windows: `\\?\C:\...\ask\answers-<hex>`).
fn folder_name(folder: &str) -> &str {
    std::path::Path::new(folder).file_name().and_then(|name| name.to_str()).unwrap_or_default()
}

/// The thread whose air-gap level decides a request in `airgappedRefusedRequests`: its `threadId`.
fn airgap_thread(object: &Map<String, Value>) -> Option<&str> {
    object.get("params").and_then(|params| params.get("threadId")).and_then(Value::as_str)
}

/// The thread a message from the app-server describes and the folder it works in, if it carries
/// one (`thread/started`, and the answers to `thread/start|resume|fork|read`): the enforcer keeps
/// it, so a thread's level is read with its own repository's configuration file.
pub fn thread_place(value: &Value) -> Option<(String, String)> {
    let thread = value.pointer("/params/thread").or_else(|| value.pointer("/result/thread"))?;
    let id = thread.get("id").and_then(Value::as_str)?;
    let cwd = thread.get("cwd").and_then(Value::as_str)?;
    Some((id.to_string(), cwd.to_string()))
}

/// One thing the app-server sent.
#[derive(Debug, PartialEq, Eq)]
pub enum Incoming {
    /// The answer to one of the UI's requests.
    Response,
    /// A request the UI must answer (an approval); `key` is its id as JSON text.
    ServerRequest { key: String, method: String },
    Notification { method: String },
    /// Not a protocol message.
    NotProtocol,
}

/// Reads one message the app-server sent.
pub fn classify(text: &str) -> (Incoming, Option<Value>) {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return (Incoming::NotProtocol, None) };
    let Some(object) = value.as_object() else { return (Incoming::NotProtocol, Some(value)) };
    let method = object.get("method").and_then(Value::as_str).map(str::to_string);
    let key = object.get("id").map(|id| id.to_string());
    let kind = match (method, key) {
        (Some(method), Some(key)) => Incoming::ServerRequest { key, method },
        (Some(method), None) => Incoming::Notification { method },
        (None, Some(_)) if object.contains_key("result") || object.contains_key("error") => Incoming::Response,
        _ => Incoming::NotProtocol,
    };
    (kind, Some(value))
}

/// The threads with a turn running, from the server's own notifications: the marker Night Shift
/// reads to give way to a person (RAGON_DESKTOP §8.3), kept the same way the desktop app keeps it.
#[derive(Debug, Default)]
pub struct BusyTracker {
    threads: BTreeSet<String>,
}

impl BusyTracker {
    /// Notes a notification. Returns true when the set of busy threads changed.
    pub fn observe(&mut self, method: &str, params: Option<&Value>) -> bool {
        let Some(thread) = params.and_then(|params| params.get("threadId")).and_then(Value::as_str) else {
            return false;
        };
        match method {
            "turn/started" => self.threads.insert(thread.to_string()),
            "turn/completed" | "thread/closed" => self.threads.remove(thread),
            _ => false,
        }
    }

    pub fn threads(&self) -> impl Iterator<Item = &String> {
        self.threads.iter()
    }

    pub fn is_busy(&self) -> bool {
        !self.threads.is_empty()
    }

    pub fn marker_text(&self) -> String {
        serde_json::json!({ "threads": self.threads.iter().collect::<Vec<_>>() }).to_string()
    }
}

// Admin mode (specs/DREAMFERENCE_RAGON_ADMIN_UI.md §6, §7): the action catalogue `adminActions`,
// checked here as in `desktop/electron/src/policy.ts` and `dreamference/admin/catalogue.py`,
// against the cases of `vectors/admin.json`. A refusal names the message, the action and the
// field, never what a field held. Lengths are counted in characters, as the other two count them.

/// The risks an admin action may carry, lowest first.
pub const ADMIN_RISKS: [&str; 4] = ["read", "change", "risky", "danger"];
const ADMIN_ROOTS: [&str; 3] = ["none", "helper", "manual"];
pub const ADMIN_LIST_MAX: usize = 64;
pub const ADMIN_TEXT_MAX: usize = 256;
pub const ADMIN_SECRET_MAX: usize = 1024;
const ADMIN_PICK_MAX: usize = 256;
const ADMIN_SETTINGS_MAX: usize = 64;
const ADMIN_DURATION_MAX_S: u64 = 30 * 86400;

fn admin_regex(pattern: &str) -> regex::Regex {
    regex::Regex::new(pattern).expect("a fixed pattern compiles")
}

macro_rules! admin_pattern {
    ($name:ident, $pattern:literal) => {
        static $name: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| admin_regex($pattern));
    };
}

admin_pattern!(UUID, r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$");
admin_pattern!(JOB_ID, r"^[0-9a-f]{16}$");
admin_pattern!(NAME, r"^[a-z0-9][a-z0-9-]{0,62}$");
admin_pattern!(USERNAME, r"^[A-Za-z0-9._-]{1,32}$");
admin_pattern!(HASH, r"^[0-9a-f]{64}$");
admin_pattern!(PHONE, r"^\+[0-9]{6,15}$");
admin_pattern!(MEMORY, r"^[1-9][0-9]{0,3}G$");
admin_pattern!(SWE_INSTANCE, r"^[A-Za-z0-9_.-]{1,100}__[A-Za-z0-9_.-]{1,100}-[0-9]{1,7}$");
admin_pattern!(ID, r"^[A-Za-z0-9._-]{1,128}$");
admin_pattern!(DURATION, r"^([1-9][0-9]{0,5})([smhd])$");
admin_pattern!(TIME, r"^([01][0-9]|2[0-3]):[0-5][0-9]$");
admin_pattern!(DATE, r"^([0-9]{4})-([0-9]{2})-([0-9]{2})$");
admin_pattern!(LABEL, r"^[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?$");
admin_pattern!(PART, r"^[A-Za-z0-9._-]{1,100}$");
admin_pattern!(SHARD, r"^([1-9][0-9]?)/([1-9][0-9]?)$");
admin_pattern!(INT_KIND, r"^int:(-?[0-9]+)\.\.(-?[0-9]+)$");
admin_pattern!(BASE64, r"^[A-Za-z0-9+/]*={0,2}$");
admin_pattern!(FIELD_NAME, r"^[A-Za-z][A-Za-z0-9]{0,63}$");
admin_pattern!(DIGITS, r"^[0-9]{1,9}$");

/// A fleet node id accepted by the Admin request catalogue.
pub(crate) fn admin_node_id(id: &str) -> bool {
    UUID.is_match(id)
}

/// Whether a node's record is there only to end or repeat a pairing: nobody has confirmed which machine it
/// is of, or its account gave the key back. Then it is no paired node (`KeyAccounts.own_state` in
/// dreamference/node/key_accounts.py is not `CONFIRMED`).
pub(crate) fn unpaired_record(record: &serde_json::Value) -> bool {
    ["unconfirmed", "unpair_confirmed", "wipe_confirmed"].iter().any(|key| record[*key] == true)
}

/// The patterned string kinds.
fn admin_pattern_of(kind: &str) -> Option<&'static std::sync::LazyLock<regex::Regex>> {
    Some(match kind {
        "name" => &NAME,
        "username" => &USERNAME,
        "nodeId" | "uuid" => &UUID,
        "jobId" => &JOB_ID,
        "hash" => &HASH,
        "phone" => &PHONE,
        "memory" => &MEMORY,
        "sweInstance" => &SWE_INSTANCE,
        "id" => &ID,
        _ => return None,
    })
}

const ADMIN_PLAIN_KINDS: [&str; 18] = [
    "bool", "port", "duration", "model", "text", "secret", "time", "timeRange", "date", "hostname", "hostPort", "repo", "shard", "action",
    "action:fleet", "action:safe", "inputs", "settings",
];

/// What an action is for given inputs, after its `when` rules (and, for `fleet.run`, the action it runs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdminEffective {
    pub risk: String,
    pub root: String,
    pub long: bool,
    pub network: bool,
    pub cuts: bool,
}

/// The `adminActions` section, checked at parse time: every field kind known, every `pick:` list
/// defined, every rule naming a field its action takes.
#[derive(Clone, Debug)]
pub struct AdminCatalogue {
    section: Value,
}

/// The picker lists known so far, by list name.
pub type AdminLists = BTreeMap<String, Vec<String>>;

fn admin_field(spec: &Value) -> Result<(Result<&str, &Vec<Value>>, bool), String> {
    match spec {
        Value::Array(values) if !values.is_empty() && values.iter().all(Value::is_string) => Ok((Err(values), false)),
        Value::String(kind) if !kind.is_empty() => Ok(match kind.strip_suffix('?') {
            Some(kind) => (Ok(kind), true),
            None => (Ok(kind.as_str()), false),
        }),
        _ => Err("policy.json: a field must be a kind or a list of values".to_string()),
    }
}

pub(crate) fn duration_seconds(value: &str) -> Option<u64> {
    let captures = DURATION.captures(value)?;
    let unit = match &captures[2] {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => 86400,
    };
    Some(captures[1].parse::<u64>().ok()? * unit)
}

fn risk_rank(risk: &str) -> usize {
    ADMIN_RISKS.iter().position(|known| *known == risk).unwrap_or(0)
}

fn root_rank(root: &str) -> usize {
    ADMIN_ROOTS.iter().position(|known| *known == root).unwrap_or(0)
}

/// Whether an admin API key may carry the action: no `noKey`, no `when` rule, no `inherit` (a rule
/// or `inherit` can raise the class to danger, which a key never holds). A rule with `keyRefused`
/// stands in no key's way: [`AdminCatalogue::refuses_keys`] refuses the call that it raises.
fn key_may_hold(action: &Value) -> bool {
    let rules = action.get("when").and_then(Value::as_array).is_some_and(|rules| rules.iter().any(|rule| !refuses_keys(rule)));
    action["risk"] != "danger" && action.get("noKey") != Some(&Value::Bool(true)) && !rules && action.get("inherit").is_none()
}

fn refuses_keys(rule: &Value) -> bool {
    rule.get("keyRefused") == Some(&Value::Bool(true))
}

/// Whether a `when` rule applies to the inputs.
fn rule_hits(rule: &Value, inputs: &Map<String, Value>) -> bool {
    let field = rule["field"].as_str().unwrap_or_default();
    if rule.get("present") == Some(&Value::Bool(true)) {
        admin_present(inputs, field)
    } else {
        inputs.get(field).is_some_and(|value| Some(value) == rule.get("equals"))
    }
}

fn char_count(value: &str) -> usize {
    value.chars().count()
}

fn is_admin_str(text: &str, longest: usize, shortest: usize) -> bool {
    (shortest..=longest).contains(&char_count(text)) && !text.chars().any(char::is_control)
}

fn is_admin_text(value: &Value, longest: usize, shortest: usize) -> bool {
    value.as_str().is_some_and(|text| is_admin_str(text, longest, shortest))
}

fn is_date(value: &str) -> bool {
    let Some(captures) = DATE.captures(value) else {
        return false;
    };
    let number = |index: usize| captures[index].parse::<u32>().unwrap_or(0);
    let (year, month, day) = (number(1), number(2), number(3));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    (1..=12).contains(&month) && day >= 1 && day <= days[month as usize - 1]
}

fn is_hostname(value: &str) -> bool {
    !value.is_empty() && value.len() <= 253 && value.split('.').all(|label| LABEL.is_match(label))
}

fn is_path_part(value: &str) -> bool {
    PART.is_match(value) && value != "." && value != ".."
}

fn is_host_port(value: &str) -> bool {
    match value.split_once(':') {
        None => is_hostname(value),
        Some((host, port)) => is_hostname(host) && DIGITS.is_match(port) && port.parse::<u32>().is_ok_and(|port| (1..=65535).contains(&port)),
    }
}

fn is_shard(value: &str) -> bool {
    SHARD.captures(value).is_some_and(|captures| {
        let (index, count) = (captures[1].parse::<usize>().unwrap_or(0), captures[2].parse::<usize>().unwrap_or(0));
        index <= count && count <= ADMIN_LIST_MAX
    })
}

/// Whether `item` clears this field of a saved group or person (also in policy.ts and catalogue.py): an
/// empty member list, or null for a limit. Every other optional field is left out, never empty.
pub(crate) fn clears_field(owner: &str, key: &str, item: &Value) -> bool {
    match (owner, key) {
        ("node.group.set", "members") => item.as_array().is_some_and(Vec::is_empty),
        ("node.group.set" | "node.user.limits", "sessions" | "tokensPerDay") => item.is_null(),
        _ => false,
    }
}

/// A field counts as given when present, and a bool only when true.
fn admin_present(inputs: &Map<String, Value>, field: &str) -> bool {
    inputs.get(field).is_some_and(|value| *value != Value::Bool(false))
}

fn upload_value(kind: &str, value: &Value) -> Option<String> {
    let mut parts = kind.splitn(3, ':').skip(1);
    let (wanted, most) = (parts.next().unwrap_or(""), parts.next().and_then(|most| most.parse::<i64>().ok()).unwrap_or(0));
    let Some(object) = value.as_object().filter(|object| {
        object.len() == 4 && ["name", "type", "size", "data"].iter().all(|key| object.contains_key(*key))
    }) else {
        return Some("not an upload of name, type, size and data".to_string());
    };
    let name = &object["name"];
    let plain = is_admin_text(name, ADMIN_TEXT_MAX, 1)
        && name.as_str().is_some_and(|name| !name.contains(['/', '\\']) && name != "." && name != "..");
    if !plain || object["type"].as_str() != Some(wanted) {
        return Some(format!("not a {wanted} upload with a plain file name"));
    }
    let Some(size) = object["size"].as_i64().filter(|size| (0..=most).contains(size)) else {
        return Some(format!("an upload over {most} bytes"));
    };
    let Some(data) = object["data"].as_str().filter(|data| data.len() % 4 == 0 && BASE64.is_match(data)) else {
        return Some("an upload whose data is not base64".to_string());
    };
    let padding = data.len() - data.trim_end_matches('=').len();
    if (data.len() / 4 * 3) as i64 - padding as i64 == size {
        None
    } else {
        Some("an upload whose data does not match its size".to_string())
    }
}

impl AdminCatalogue {
    /// Parses and checks `adminActions`, as policy.ts and the runner do.
    pub fn parse(value: Option<&Value>) -> Result<AdminCatalogue, String> {
        let section = value.cloned().unwrap_or(Value::Null);
        if !["actions", "pickLists", "messages", "noPage"].iter().all(|key| section.get(key).is_some_and(Value::is_object)) {
            return Err("policy.json: `adminActions` must carry messages, pickLists, noPage and actions".to_string());
        }
        let catalogue = AdminCatalogue { section };
        for (owner, fields) in catalogue.messages() {
            catalogue.check_fields(owner, fields)?;
        }
        for (name, action) in catalogue.actions() {
            let known = |key: &str, values: &[&str]| action.get(key).and_then(Value::as_str).is_some_and(|value| values.contains(&value));
            if !known("risk", &ADMIN_RISKS) || !known("root", &ADMIN_ROOTS) {
                return Err(format!("policy.json: `{name}`: a risk or root the catalogue does not define"));
            }
            catalogue.check_fields(name, action.get("inputs").unwrap_or(&Value::Null))?;
            let inputs = &action["inputs"];
            let mut named: Vec<&Value> = Vec::new();
            for key in ["oneOf", "atMostOne"] {
                for group in action.get(key).and_then(Value::as_array).into_iter().flatten() {
                    named.extend(group.as_array().into_iter().flatten());
                }
            }
            let rules: Vec<&Value> = action.get("when").and_then(Value::as_array).into_iter().flatten().collect();
            named.extend(rules.iter().map(|rule| &rule["field"]));
            if let Some(inherit) = action.get("inherit") {
                named.push(inherit);
            }
            if named.iter().any(|field| field.as_str().is_none_or(|field| inputs.get(field).is_none())) {
                return Err(format!("policy.json: `{name}`: a rule names a field the action does not take"));
            }
            if rules.iter().any(|rule| !ADMIN_RISKS.contains(&rule.get("risk").and_then(Value::as_str).unwrap_or("read"))) {
                return Err(format!("policy.json: `{name}`: a rule raises to an unknown risk"));
            }
        }
        Ok(catalogue)
    }

    /// Whether an admin API key may carry the named action (row A17): it exists, is no `noKey`
    /// action and can never resolve to danger.
    pub fn key_may_hold(&self, action: &str) -> bool {
        self.actions().get(action).is_some_and(key_may_hold)
    }

    /// Whether this call of an action that a key may hold needs a person: every key is refused, also
    /// one of the `admin` scope.
    pub fn refuses_keys(&self, action: &str, inputs: &Value) -> bool {
        let rules = self.actions().get(action).and_then(|entry| entry.get("when")).and_then(Value::as_array);
        inputs.as_object().is_some_and(|given| rules.into_iter().flatten().any(|rule| refuses_keys(rule) && rule_hits(rule, given)))
    }

    /// The actions, by name.
    pub fn actions(&self) -> &Map<String, Value> {
        self.section["actions"].as_object().expect("checked at parse")
    }

    /// The admin messages, by type, each with its fields.
    pub fn messages(&self) -> &Map<String, Value> {
        self.section["messages"].as_object().expect("checked at parse")
    }

    pub(crate) fn is_picker(&self, source: &str) -> bool {
        self.section["pickLists"].get(source).is_some()
            || self.actions().get(source).is_some_and(|action| action["risk"] == "read")
    }

    fn check_fields(&self, owner: &str, fields: &Value) -> Result<(), String> {
        let fields = fields.as_object().ok_or_else(|| format!("policy.json: the fields of `{owner}` must be an object"))?;
        for spec in fields.values() {
            if let (Ok(kind), _) = admin_field(spec)? {
                self.check_kind(kind)?;
            }
        }
        Ok(())
    }

    fn check_kind(&self, kind: &str) -> Result<(), String> {
        if ADMIN_PLAIN_KINDS.contains(&kind) || admin_pattern_of(kind).is_some() {
            return Ok(());
        }
        if let Some(inner) = kind.strip_prefix("list:") {
            if inner.starts_with("list:") || ["inputs", "settings", "bool"].contains(&inner) {
                return Err(format!("policy.json: `{kind}`: a list cannot hold that kind"));
            }
            return self.check_kind(inner);
        }
        if let Some(captures) = INT_KIND.captures(kind) {
            let low = captures[1].parse::<i64>().map_err(|_| format!("policy.json: `{kind}`: a bound out of range"))?;
            let high = captures[2].parse::<i64>().map_err(|_| format!("policy.json: `{kind}`: a bound out of range"))?;
            return if low > high { Err(format!("policy.json: `{kind}`: an empty range")) } else { Ok(()) };
        }
        if let Some(cap) = kind.strip_prefix("duration:") {
            return duration_seconds(cap).map(|_| ()).ok_or_else(|| format!("policy.json: `{kind}`: a duration cap out of form"));
        }
        if kind.strip_prefix("text:").is_some_and(|longest| DIGITS.is_match(longest) && longest.parse::<usize>().is_ok_and(|n| n > 0)) {
            return Ok(());
        }
        if kind.strip_prefix("one:").is_some_and(|values| values.split('|').all(|value| !value.is_empty())) {
            return Ok(());
        }
        if kind.starts_with("upload:") {
            let parts: Vec<&str> = kind.split(':').collect();
            if parts.len() == 3 && !parts[1].is_empty() && DIGITS.is_match(parts[2]) {
                return Ok(());
            }
        }
        if let Some(source) = kind.strip_prefix("pick:") {
            return if self.is_picker(source) {
                Ok(())
            } else {
                Err(format!("policy.json: `{kind}` names neither a picker list nor a read action"))
            };
        }
        Err(format!("policy.json: `{kind}` is not a field kind"))
    }

    /// Checks one Admin mode message. `lists` are the picker lists known so far: a `pick:` value
    /// is checked against its list when the list is there, and only for its form otherwise.
    pub fn vet_message(&self, message: &Value, lists: &AdminLists) -> Result<(), String> {
        let Some((object, kind)) = message.as_object().and_then(|object| Some((object, object.get("type")?.as_str()?))) else {
            return Err("an admin message must name its type".to_string());
        };
        let Some(specs) = self.messages().get(kind).and_then(Value::as_object) else {
            return Err("not an admin message the catalogue names".to_string());
        };
        let mut body = object.clone();
        body.remove("type");
        AdminVetter { catalogue: self, lists }.fields(kind, specs, &body)
    }

    /// Checks one action's inputs, as the server does again before it forwards the action.
    pub fn vet_inputs(&self, action: &str, inputs: &Value, lists: &AdminLists) -> Result<(), String> {
        if !self.actions().contains_key(action) {
            return Err("not an action of the catalogue".to_string());
        }
        AdminVetter { catalogue: self, lists }.inputs(action, inputs)
    }

    /// What an action is for these (checked) inputs: its `when` rules applied, and `fleet.run`
    /// raised to the action it runs.
    pub fn effective(&self, action: &str, inputs: &Value) -> AdminEffective {
        let entry = &self.actions()[action];
        let flag = |value: &Value, key: &str| value.get(key).and_then(Value::as_bool).unwrap_or(false);
        let mut result = AdminEffective {
            risk: entry["risk"].as_str().unwrap_or("read").to_string(),
            root: entry["root"].as_str().unwrap_or("none").to_string(),
            long: flag(entry, "long"),
            network: flag(entry, "network"),
            cuts: flag(entry, "cuts"),
        };
        let empty = Map::new();
        let given = inputs.as_object().unwrap_or(&empty);
        let raise = |result: &mut AdminEffective, risk: &str, long: bool, network: bool, cuts: bool| {
            if risk_rank(risk) > risk_rank(&result.risk) {
                result.risk = risk.to_string();
            }
            result.long |= long;
            result.network |= network;
            result.cuts |= cuts;
        };
        if let Some(inherit) = entry.get("inherit").and_then(Value::as_str) {
            let inner_name = given.get(inherit).and_then(Value::as_str).unwrap_or_default();
            if self.actions().contains_key(inner_name) {
                let inner = self.effective(inner_name, given.get("inputs").unwrap_or(&Value::Object(Map::new())));
                raise(&mut result, &inner.risk, inner.long, inner.network, inner.cuts);
                if root_rank(&inner.root) > root_rank(&result.root) {
                    result.root = inner.root;
                }
            }
        }
        for rule in entry.get("when").and_then(Value::as_array).into_iter().flatten() {
            if rule_hits(rule, given) {
                raise(&mut result, rule.get("risk").and_then(Value::as_str).unwrap_or("read"), flag(rule, "long"), flag(rule, "network"), flag(rule, "cuts"));
            }
        }
        result
    }
}

struct AdminVetter<'a> {
    catalogue: &'a AdminCatalogue,
    lists: &'a AdminLists,
}

impl AdminVetter<'_> {
    fn value(&self, kind: Result<&str, &Vec<Value>>, value: &Value, siblings: &Map<String, Value>) -> Option<String> {
        let kind = match kind {
            Err(values) => return if value.is_string() && values.contains(value) { None } else { Some("not one of its values".to_string()) },
            Ok(kind) => kind,
        };
        if let Some(inner) = kind.strip_prefix("list:") {
            return self.list_value(inner, value, siblings);
        }
        if kind == "bool" {
            return if value.is_boolean() { None } else { Some("not true or false".to_string()) };
        }
        if kind == "port" || kind.starts_with("int:") {
            let (low, high) = match INT_KIND.captures(kind) {
                Some(captures) => (captures[1].parse::<i64>().unwrap_or(0), captures[2].parse::<i64>().unwrap_or(0)),
                None => (1024, 65535),
            };
            return if value.as_i64().is_some_and(|number| (low..=high).contains(&number)) { None } else { Some(format!("not a whole number in {low}..{high}")) };
        }
        if kind == "inputs" {
            return self.inputs_value(value, siblings);
        }
        if kind == "settings" {
            return self.settings_value(value, siblings);
        }
        if kind.starts_with("upload:") {
            return upload_value(kind, value);
        }
        match value.as_str() {
            Some(text) => self.string_value(kind, text),
            None => Some("not a string".to_string()),
        }
    }

    fn list_value(&self, inner: &str, value: &Value, siblings: &Map<String, Value>) -> Option<String> {
        let Some(items) = value.as_array().filter(|items| (1..=ADMIN_LIST_MAX).contains(&items.len())) else {
            return Some(format!("not a list of 1 to {ADMIN_LIST_MAX} values"));
        };
        if items.iter().map(Value::to_string).collect::<HashSet<_>>().len() != items.len() {
            return Some("a list with a value twice".to_string());
        }
        items.iter().find_map(|item| self.value(Ok(inner), item, siblings).map(|why| format!("a list item is {why}")))
    }

    fn string_value(&self, kind: &str, value: &str) -> Option<String> {
        let refuse = |ok: bool, why: String| if ok { None } else { Some(why) };
        if let Some(pattern) = admin_pattern_of(kind) {
            return refuse(pattern.is_match(value), format!("not a {kind}"));
        }
        if kind == "secret" {
            return refuse((1..=ADMIN_SECRET_MAX).contains(&char_count(value)), format!("not a secret of 1 to {ADMIN_SECRET_MAX} characters"));
        }
        if kind == "text" || kind.starts_with("text:") {
            let longest = kind.strip_prefix("text:").and_then(|longest| longest.parse().ok()).unwrap_or(ADMIN_TEXT_MAX);
            if value.starts_with('-') {
                return Some("text that starts with -".to_string());
            }
            return refuse(is_admin_str(value, longest, 1), format!("not text of 1 to {longest} characters"));
        }
        if kind == "duration" || kind.starts_with("duration:") {
            let limit = kind.strip_prefix("duration:").map_or(Some(ADMIN_DURATION_MAX_S), duration_seconds).unwrap_or(0);
            return match duration_seconds(value) {
                None => Some("not a duration: out of form".to_string()),
                Some(seconds) => refuse(seconds <= limit, "not a duration: longer than allowed".to_string()),
            };
        }
        if let Some(values) = kind.strip_prefix("one:") {
            return refuse(values.split('|').any(|item| item == value), "not one of its values".to_string());
        }
        if let Some(source) = kind.strip_prefix("pick:") {
            return self.pick_value(source, value);
        }
        if kind.starts_with("action") {
            return self.action_value(kind, value);
        }
        let ok = match kind {
            "model" => value.len() <= 200 && value.matches('/').count() <= 1 && value.split('/').all(is_path_part),
            "time" => TIME.is_match(value),
            "timeRange" => value.matches('-').count() == 1 && value.split('-').all(|part| TIME.is_match(part)),
            "date" => is_date(value),
            "hostname" => is_hostname(value),
            "hostPort" => is_host_port(value),
            "repo" => value.matches('/').count() == 1 && value.split('/').all(is_path_part),
            "shard" => is_shard(value),
            _ => false,
        };
        refuse(ok, format!("not a {kind}"))
    }

    fn pick_value(&self, source: &str, value: &str) -> Option<String> {
        let known = self.lists.get(source);
        let listed = known.is_some_and(|known| known.iter().any(|item| item == value));
        // A `/` that only joins names (`owner/model`) passes for a value that is exactly in its list.
        let inside = !value.contains('\\') && value.split('/').all(|part| part != "." && part != "..");
        if !is_admin_str(value, ADMIN_PICK_MAX, 1) || !inside || (value.contains('/') && !listed) {
            return Some("not a value a list returns".to_string());
        }
        (known.is_some() && !listed).then(|| "not in its list".to_string())
    }

    /// The settings of a section: each key listed in `settingsFields`, each of its listed kind.
    fn settings_value(&self, value: &Value, siblings: &Map<String, Value>) -> Option<String> {
        let Some(object) = value.as_object().filter(|object| object.len() <= ADMIN_SETTINGS_MAX) else {
            return Some(format!("not an object of at most {ADMIN_SETTINGS_MAX} settings"));
        };
        let fields = siblings.get("section").and_then(Value::as_str).and_then(|section| self.catalogue.section["settingsFields"].get(section));
        for (key, item) in object {
            if !FIELD_NAME.is_match(key) {
                return Some("a setting with a name out of form".to_string());
            }
            let Some(kind) = fields.and_then(|fields| fields.get(key)).and_then(Value::as_str) else {
                return Some("a setting the section does not list".to_string());
            };
            if let Some(why) = self.value(Ok(kind), item, siblings) {
                return Some(format!("a setting that is {why}"));
            }
        }
        None
    }

    fn action_value(&self, kind: &str, value: &str) -> Option<String> {
        let Some(action) = self.catalogue.actions().get(value) else {
            return Some("not an action of the catalogue".to_string());
        };
        if kind == "action:fleet" && action.get("fleet") != Some(&Value::Bool(true)) {
            return Some("not an action that runs on a fleet".to_string());
        }
        if kind == "action:safe" && !key_may_hold(action) {
            return Some("an action no admin API key may hold".to_string());
        }
        None
    }

    fn inputs_value(&self, value: &Value, siblings: &Map<String, Value>) -> Option<String> {
        let Some(name) = siblings.get("action").and_then(Value::as_str).filter(|name| self.catalogue.actions().contains_key(*name)) else {
            return Some("inputs of an unknown action".to_string());
        };
        self.inputs(name, value).err().map(|refusal| format!("[{refusal}]"))
    }

    /// Checks `given` against `specs`: no unknown field, every required one present, each of its kind.
    fn fields(&self, owner: &str, specs: &Map<String, Value>, given: &Map<String, Value>) -> Result<(), String> {
        if let Some(key) = given.keys().find(|key| !specs.contains_key(*key)) {
            let label = if FIELD_NAME.is_match(key) { format!("`{key}`") } else { "a field".to_string() };
            return Err(format!("`{owner}` carries {label}, which the catalogue does not name"));
        }
        for (key, spec) in specs {
            let (kind, optional) = admin_field(spec)?;
            let Some(item) = given.get(key) else {
                if optional || kind == Ok("bool") {
                    continue;
                }
                return Err(format!("`{owner}`: `{key}` is missing"));
            };
            if clears_field(owner, key, item) {
                continue;
            }
            // Unscoped requests retain the legacy safe-action set.
            let kind = if owner == "admin.key.mint" && key == "actions" && !given.contains_key("scope") {
                Ok("list:action:safe")
            } else { kind };
            if let Some(why) = self.value(kind, item, given) {
                return Err(format!("`{owner}`: `{key}` is {why}"));
            }
        }
        Ok(())
    }

    /// Checks an action's inputs, the field kinds and then the one-of rules.
    fn inputs(&self, name: &str, inputs: &Value) -> Result<(), String> {
        let Some(given) = inputs.as_object() else {
            return Err(format!("`{name}`: the inputs are not an object"));
        };
        let action = &self.catalogue.actions()[name];
        let specs = action["inputs"].as_object().expect("checked at parse");
        self.fields(name, specs, given)?;
        let groups = |key: &str| -> Vec<Vec<String>> {
            action.get(key).and_then(Value::as_array).into_iter().flatten()
                .map(|group| group.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect())
                .collect()
        };
        let one_of = groups("oneOf");
        if !one_of.is_empty() && one_of.iter().filter(|group| group.iter().any(|field| admin_present(given, field))).count() != 1 {
            let choices: Vec<String> = one_of.iter().map(|group| format!("`{}`", group.join("`+`"))).collect();
            return Err(format!("`{name}`: needs exactly one of {}", choices.join(" or ")));
        }
        for group in groups("atMostOne") {
            if group.iter().filter(|field| admin_present(given, field)).count() > 1 {
                let fields: Vec<String> = group.iter().map(|field| format!("`{field}`")).collect();
                return Err(format!("`{name}`: takes at most one of {}", fields.join(", ")));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The stubs every implementation's conformance runner uses (vectors/outgoing.json).
    struct Stub {
        made: Mutex<u32>,
        airgapped: std::sync::atomic::AtomicBool,
        repo_checkouts: Mutex<BTreeMap<String, bool>>,
        repo_threads: Mutex<BTreeMap<String, String>>,
        repo_full_access: Mutex<BTreeSet<String>>,
        bridge: std::sync::atomic::AtomicBool,
        answers: std::sync::atomic::AtomicBool,
        browser: std::sync::atomic::AtomicBool,
        workspace: Mutex<WorkspaceSandbox>,
        automations: std::sync::atomic::AtomicBool,
    }

    impl PromptSource for Stub {
        fn composed(&self, name: &str) -> Result<String, String> {
            Ok(format!("PROMPT:{name}"))
        }
        fn new_scratch_folder(&self, _prompt: &str) -> Result<String, String> {
            let mut made = self.made.lock().unwrap();
            *made += 1;
            Ok(format!("SCRATCH/{made}"))
        }
        fn scratch_folder_of(&self, thread_id: &str) -> Option<String> {
            (thread_id.starts_with("ask-") || thread_id.starts_with("chat-") || thread_id.starts_with("answers-")).then(|| format!("ASK/{thread_id}"))
        }
        fn airgapped_on(&self, _thread_id: Option<&str>) -> bool {
            self.airgapped.load(std::sync::atomic::Ordering::Relaxed)
        }
        fn repo_checkout(&self, cwd: &str) -> Option<bool> {
            self.repo_checkouts.lock().unwrap().get(cwd).copied()
        }
        fn repo_thread_cwd(&self, thread_id: &str) -> Option<String> {
            self.repo_threads.lock().unwrap().get(thread_id).cloned()
        }
        fn repo_thread_full_access(&self, thread_id: &str) -> bool {
            self.repo_full_access.lock().unwrap().contains(thread_id)
        }
        fn is_bridge(&self) -> bool {
            self.bridge.load(std::sync::atomic::Ordering::Relaxed)
        }
        fn owns_answers_thread(&self, id: &str) -> bool {
            id == "answers-1"
        }
        fn is_answers_only(&self) -> bool {
            self.answers.load(std::sync::atomic::Ordering::Relaxed)
        }
        fn browser_switchable(&self) -> bool {
            self.browser.load(std::sync::atomic::Ordering::Relaxed)
        }
        fn work_folder(&self, cwd: &str) -> bool {
            cwd.starts_with("WORK/")
        }
        fn workspace_sandbox(&self, _thread_id: &str) -> WorkspaceSandbox {
            self.workspace.lock().unwrap().clone()
        }
        fn automations_enabled(&self) -> bool {
            self.automations.load(std::sync::atomic::Ordering::Relaxed)
        }
    }

    #[test]
    fn the_embedded_policy_parses() {
        let policy = Policy::embedded();
        assert!(policy.allowed_requests.contains("thread/start"));
        assert!(policy.named_prompts.contains("ask"));
        assert!(policy.named_prompts.contains("chat-work"));
        assert!(policy.repo_prompts.contains("chat-work"));
        assert!(!policy.scratch_prompts.contains("chat-work"));
        assert!(!policy.refused_import_items.contains("PLUGINS"), "plugins import while airgapped is off");
        assert!(policy.airgapped_refused_import_items.contains("PLUGINS"), "an import fetches no plugin at on");
        for fetches in ["plugin/install", "marketplace/add", "marketplace/upgrade"] {
            assert!(policy.allowed_requests.contains(fetches) && policy.airgapped_refused_requests.contains(fetches), "{fetches}");
        }
        assert_eq!(policy.airgapped_thread_config.get("features.plugins"), Some(&Value::Bool(false)));
        // Deleting a thread for good is local: allowed at both levels (DESKTOP §16 B36).
        assert!(policy.allowed_requests.contains("thread/delete") && !policy.airgapped_refused_requests.contains("thread/delete"));
        // An Ask thread's fork may leave its folder for a Work folder (DESKTOP §16 B33).
        assert_eq!(policy.fork_request, "thread/fork");
        let chat = &policy.prompt_thread_config["chat"];
        assert_eq!(chat.get("mcp_servers.ragon_images.enabled"), Some(&Value::Bool(false)), "a phone shows no pictures");
        // An approval on a phone holds the answer until the user replies; the sandbox has the network.
        assert_eq!(chat.get("approval_policy"), Some(&Value::String("never".to_string())), "a phone thread asks no approvals");
        let chat_work = &policy.prompt_thread_config["chat-work"];
        assert_eq!(chat_work.get("approval_policy"), Some(&Value::String("on-request".to_string())));
        assert_eq!(policy.repo_thread_params.get("sandbox"), Some(&Value::String("workspace-write".to_string())));
        assert_eq!(policy.repo_thread_params.get("approvalPolicy"), Some(&Value::String("on-request".to_string())));
        assert_eq!(policy.repo_read_only_thread_params.get("sandbox"), Some(&Value::String("read-only".to_string())));
        assert_eq!(policy.repo_read_only_thread_params.get("approvalPolicy"), Some(&Value::String("on-request".to_string())));
        assert_eq!(
            policy.pinned_turn_fields,
            vec!["cwd", "approvalPolicy", "sandboxPolicy", "permissions", "runtimeWorkspaceRoots", "approvalsReviewer"]
        );
        assert_eq!(policy.repo_thread_params.get("approvalsReviewer"), Some(&Value::String("user".to_string())));
        assert!(policy.prompt_thread_config.keys().all(|name| policy.named_prompts.contains(name)));
        for refused in ["feedback/upload", "account/login/start", "remoteControl/enable", "thread/realtime/start"] {
            assert!(!policy.allowed_requests.contains(refused), "{refused}");
        }
    }

    #[test]
    fn every_account_vector_holds_and_no_refusal_repeats_a_value() {
        let vectors: Value = serde_json::from_str(include_str!("../vectors/account.json")).unwrap();
        let policy = Policy::embedded();
        let cases = vectors["cases"].as_array().unwrap();
        assert!(cases.len() >= 20);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let result = policy.vet_desktop_account(&case["message"]);
            if case["accept"].as_bool().unwrap() {
                result.unwrap_or_else(|err| panic!("{name}: refused: {err}"));
                continue;
            }
            let err = result.err().unwrap_or_else(|| panic!("{name}: accepted"));
            for key in ["username", "password", "confirm", "newPassword"] {
                if let Some(value) = case["message"].get(key).and_then(Value::as_str).filter(|value| !value.is_empty()) {
                    assert!(!err.contains(value), "{name}: the refusal names {key}'s value");
                }
            }
        }
        let names: Vec<&str> = policy.desktop_account.keys().map(String::as_str).collect();
        assert_eq!(names, ["account/adminSignIn", "account/adminState", "account/companyCancel", "account/companyStart", "account/lookPrimary", "account/replacePassword", "account/replacePasswordAt", "account/signIn", "account/signInAt", "account/signOut", "account/state", "account/usePrimary"]);
    }

    #[test]
    fn an_account_field_of_an_unknown_kind_is_refused() {
        let mut file: Value = serde_json::from_str(POLICY_JSON).unwrap();
        for (fields, wanted) in [
            (serde_json::json!(null), "object of fields"),
            (serde_json::json!({"password": "plain"}), "text, secret or a list"),
            (serde_json::json!({"mode": []}), "text, secret or a list"),
            (serde_json::json!({"mode": [1]}), "text, secret or a list"),
            (serde_json::json!({"type": "text"}), "cannot name `type`"),
        ] {
            file["desktopAccount"] = serde_json::json!({"messages": {"account/x": fields}});
            let err = Policy::parse(&file.to_string()).unwrap_err();
            assert!(err.contains(wanted), "{err}");
        }
        file.as_object_mut().unwrap().remove("desktopAccount");
        assert!(Policy::parse(&file.to_string()).unwrap_err().contains("desktopAccount"));
    }

    /// GR-9 beyond the shared cases: the profile is part of the file, and an answers-only caller that
    /// is not a phone bridge is still held to it.
    #[test]
    fn the_answers_only_profile_is_required_and_narrower_than_a_phone_bridge() {
        let policy = Policy::embedded();
        assert!(policy.answers_only.allowed_requests.is_subset(&policy.bridge_allowed_requests));
        // The model's own ways to run or read: off in the thread's config, whatever the caller sends.
        for tool in ["shell_tool", "unified_exec", "js_repl", "code_mode", "view_image", "apply_patch_freeform", "plugins", "memories", "apps"] {
            assert_eq!(policy.answers_only.thread_config.get(&format!("features.{tool}")), Some(&Value::Bool(false)), "{tool}");
        }
        for never in ["thread/resume", "thread/turns/list", "turn/steer", "thread/shellCommand", "command/exec", "fs/readFile"] {
            assert!(!policy.answers_only.allowed_requests.contains(never), "{never}");
        }
        let mut file: Value = serde_json::from_str(POLICY_JSON).unwrap();
        file.as_object_mut().unwrap().remove("answersOnly");
        assert!(Policy::parse(&file.to_string()).unwrap_err().contains("answersOnly"));
        let mut file: Value = serde_json::from_str(POLICY_JSON).unwrap();
        file["answersOnly"]["allowedRequests"].as_array_mut().unwrap().push(Value::String("command/exec".to_string()));
        assert!(Policy::parse(&file.to_string()).unwrap_err().contains("answers-only"));
    }

    #[test]
    fn every_conformance_vector_holds() {
        run_vectors(&Policy::embedded());
    }

    /// The public listener runs the LAN listener's policy (PUBLIC_WEB PW-36, PW8): the server
    /// both listeners share holds one `Policy`, and the conformance vectors (Full Access and "never
    /// ask" among them) hold for a policy built the way the public application's server builds it.
    #[test]
    fn the_public_listeners_policy_passes_the_same_vectors_and_has_no_rules_of_its_own() {
        let value: Value = serde_json::from_str(POLICY_JSON).unwrap();
        for key in value.as_object().unwrap().keys() {
            assert!(!listener_rule_key(key), "{key}");
        }
        run_vectors(&Policy::parse(POLICY_JSON).unwrap());
        for key in ["internetRefusedRequests", "publicAllowedRequests", "overlayRefusalReasons"] {
            let mut value: Value = serde_json::from_str(POLICY_JSON).unwrap();
            value[key] = serde_json::json!(["thread/start"]);
            let err = Policy::parse(&value.to_string()).unwrap_err();
            assert!(err.contains(key), "{err}");
        }
        // Full Access and "never ask": a Work thread the user made Full Access runs without a sandbox.
        let vectors: Value = serde_json::from_str(include_str!("../vectors/outgoing.json")).unwrap();
        assert!(vectors["cases"].as_array().unwrap().iter().any(|case| case.get("repoFullAccess").is_some()));
    }

    fn run_vectors(policy: &Policy) {
        let vectors: Value = serde_json::from_str(include_str!("../vectors/outgoing.json")).unwrap();
        let stub = Stub {
            made: Mutex::new(0),
            airgapped: Default::default(),
            repo_checkouts: Mutex::new(BTreeMap::new()),
            repo_threads: Mutex::new(BTreeMap::new()),
            repo_full_access: Mutex::new(BTreeSet::new()),
            bridge: Default::default(),
            answers: Default::default(),
            browser: Default::default(),
            workspace: Mutex::new(WorkspaceSandbox::default()),
            automations: std::sync::atomic::AtomicBool::new(true),
        };
        let cases = vectors["cases"].as_array().unwrap();
        assert!(cases.len() >= 25);
        // The answers-only profile has its own cases, each of them refusing or pinning a capability.
        assert!(cases.iter().filter(|case| case["profile"] == "answers").count() >= 100);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let mut pending: HashSet<String> = case
                .get("pending")
                .and_then(Value::as_array)
                .map(|ids| ids.iter().map(|id| id.as_str().unwrap().to_string()).collect())
                .unwrap_or_default();
            let level = case.get("airgapped").and_then(Value::as_str).unwrap_or("off");
            assert!(matches!(level, "off" | "on"), "{name}: airgapped is off or on");
            stub.airgapped.store(level == "on", std::sync::atomic::Ordering::Relaxed);
            *stub.repo_checkouts.lock().unwrap() = case
                .get("repoCheckouts")
                .and_then(Value::as_object)
                .map(|items| items.iter().map(|(k, v)| (k.clone(), v.as_bool().unwrap())).collect())
                .unwrap_or_default();
            *stub.repo_threads.lock().unwrap() = case
                .get("repoThreads")
                .and_then(Value::as_object)
                .map(|items| items.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect())
                .unwrap_or_default();
            *stub.repo_full_access.lock().unwrap() = case
                .get("repoFullAccess")
                .and_then(Value::as_array)
                .map(|ids| ids.iter().map(|id| id.as_str().unwrap().to_string()).collect())
                .unwrap_or_default();
            stub.answers.store(case.get("profile").and_then(Value::as_str) == Some("answers"), std::sync::atomic::Ordering::Relaxed);
            stub.bridge.store(case.get("bridge").and_then(Value::as_bool).unwrap_or(false), std::sync::atomic::Ordering::Relaxed);
            let automations = case.get("automations").and_then(Value::as_str).unwrap_or("on");
            assert!(matches!(automations, "on" | "off"), "{name}: automations is on or off");
            stub.automations.store(automations == "on", std::sync::atomic::Ordering::Relaxed);
            stub.browser.store(case.get("browserSwitchable").and_then(Value::as_bool).unwrap_or(false), std::sync::atomic::Ordering::Relaxed);
            // The user's workspace sandbox (`workspaceSandbox`), no network and no extra roots when absent.
            let workspace = case.get("workspaceSandbox");
            let flag = |key: &str| workspace.and_then(|w| w.get(key)).and_then(Value::as_bool).unwrap_or(false);
            *stub.workspace.lock().unwrap() = WorkspaceSandbox {
                network_access: flag("networkAccess"),
                writable_roots: workspace
                    .and_then(|w| w.get("writableRoots"))
                    .and_then(Value::as_array)
                    .map(|roots| roots.iter().map(|root| root.as_str().unwrap().to_string()).collect())
                    .unwrap_or_default(),
                exclude_tmpdir_env_var: flag("excludeTmpdirEnvVar"),
                exclude_slash_tmp: flag("excludeSlashTmp"),
            };
            let result = policy.vet_outgoing(&case["message"], &mut pending, &stub);
            if case["accept"].as_bool().unwrap() {
                let out = result.unwrap_or_else(|err| panic!("{name}: refused: {err}"));
                assert_eq!(out, case["out"], "{name}");
            } else {
                assert!(result.is_err(), "{name}: accepted {result:?}");
            }
            if let Some(after) = case.get("pendingAfter").and_then(Value::as_array) {
                let after: HashSet<String> = after.iter().map(|id| id.as_str().unwrap().to_string()).collect();
                assert_eq!(pending, after, "{name}");
            }
        }
    }

    #[test]
    fn the_bang_command_is_refused_at_on_with_its_own_reason() {
        let policy = Policy::embedded();
        assert!(policy.allowed_requests.contains("thread/shellCommand"));
        assert!(policy.airgapped_refused_requests.contains("thread/shellCommand"));
        assert!(policy.airgapped_refusal_reasons["thread/shellCommand"].starts_with("airgapped is on"));
        let mut value: Value = serde_json::from_str(POLICY_JSON).unwrap();
        value["airgappedRefusalReasons"] = serde_json::json!({"thread/list": "no"});
        assert!(Policy::parse(&value.to_string()).is_err(), "a reason for a request not refused at on");
    }

    /// A project's roots are vetted by the source (`ragon web`: only a folder Ragon made for the
    /// account); a source with no rule leaves them, and an update that sends no roots is not judged.
    #[test]
    fn a_projects_roots_are_judged_by_the_source() {
        struct Own(Option<bool>);
        impl PromptSource for Own {
            fn composed(&self, name: &str) -> Result<String, String> {
                Ok(name.to_string())
            }
            fn new_scratch_folder(&self, _prompt: &str) -> Result<String, String> {
                Err("none".to_string())
            }
            fn scratch_folder_of(&self, _thread_id: &str) -> Option<String> {
                None
            }
            fn airgapped_on(&self, _thread_id: Option<&str>) -> bool {
                false
            }
            fn repo_checkout(&self, _cwd: &str) -> Option<bool> {
                None
            }
            fn repo_thread_cwd(&self, _thread_id: &str) -> Option<String> {
                None
            }
            fn project_root(&self, path: &str) -> Option<bool> {
                self.0.map(|rule| rule && path.starts_with("/own/"))
            }
        }
        let policy = Policy::embedded();
        let create = |path: &str| serde_json::json!({"id": 1, "method": "project/create", "params": {"name": "p", "roots": [{"path": path}], "idempotencyKey": "k"}});
        let update = |roots: serde_json::Value| serde_json::json!({"id": 2, "method": "project/update", "params": {"projectId": "p1", "name": "q", "roots": roots}});
        let ruled = Own(Some(true));
        assert!(policy.vet_outgoing(&create("/own/p"), &mut HashSet::new(), &ruled).is_ok());
        assert!(policy.vet_outgoing(&create("/etc"), &mut HashSet::new(), &ruled).is_err());
        assert!(policy.vet_outgoing(&update(serde_json::json!([{"path": "/own/p"}, {"path": "/home/x"}])), &mut HashSet::new(), &ruled).is_err());
        assert!(policy.vet_outgoing(&serde_json::json!({"id": 3, "method": "project/update", "params": {"projectId": "p1", "name": "q"}}), &mut HashSet::new(), &ruled).is_ok());
        assert!(policy.vet_outgoing(&create("/etc"), &mut HashSet::new(), &Own(None)).is_ok());
        // Roots in another shape are not passed on unread.
        assert!(policy.vet_outgoing(&update(serde_json::json!("/etc")), &mut HashSet::new(), &ruled).is_err());
        assert!(policy.vet_outgoing(&update(serde_json::json!([{"dir": "/etc"}])), &mut HashSet::new(), &ruled).is_err());
        assert!(policy.vet_outgoing(&update(serde_json::json!({"path": "/etc"})), &mut HashSet::new(), &ruled).is_err());
        assert_eq!(policy.project_root_requests.iter().map(String::as_str).collect::<Vec<_>>(), ["project/create", "project/update"]);
    }

    /// The level asked for is the named thread's: a `!` command names one, an install does not.
    #[test]
    fn a_refused_request_is_judged_by_the_thread_it_names() {
        struct Sealed;
        impl PromptSource for Sealed {
            fn composed(&self, name: &str) -> Result<String, String> {
                Ok(name.to_string())
            }
            fn new_scratch_folder(&self, _prompt: &str) -> Result<String, String> {
                Err("none".to_string())
            }
            fn scratch_folder_of(&self, _thread_id: &str) -> Option<String> {
                None
            }
            fn airgapped_on(&self, thread_id: Option<&str>) -> bool {
                thread_id == Some("sealed")
            }
            fn repo_checkout(&self, _cwd: &str) -> Option<bool> {
                None
            }
            fn repo_thread_cwd(&self, _thread_id: &str) -> Option<String> {
                None
            }
            fn is_bridge(&self) -> bool {
                false
            }
        }
        let policy = Policy::embedded();
        let shell = |thread: &str| serde_json::json!({"id": 1, "method": "thread/shellCommand", "params": {"threadId": thread, "command": "ls"}});
        assert!(policy.vet_outgoing(&shell("open"), &mut HashSet::new(), &Sealed).is_ok());
        assert!(policy.vet_outgoing(&shell("sealed"), &mut HashSet::new(), &Sealed).is_err());
    }

    /// Only a fork of an Ask thread leaves its folder, only for a Work folder, and only with the Ask
    /// folder's sandbox (DESKTOP §16 B33); a resume, or a fork elsewhere, stays where it was.
    #[test]
    fn an_ask_thread_forks_into_a_work_folder_and_nowhere_else() {
        let policy = Policy::embedded();
        let stub = Stub {
            made: Mutex::new(0),
            airgapped: Default::default(),
            repo_checkouts: Mutex::new(BTreeMap::new()),
            repo_threads: Mutex::new(BTreeMap::new()),
            repo_full_access: Mutex::new(BTreeSet::new()),
            bridge: Default::default(),
            answers: Default::default(),
            browser: Default::default(),
            workspace: Mutex::new(WorkspaceSandbox::default()),
            automations: std::sync::atomic::AtomicBool::new(true),
        };
        let vet = |method: &str, thread: &str, cwd: &str| {
            let message = serde_json::json!({"id": 1, "method": method, "params": {"threadId": thread, "cwd": cwd, "sandbox": "danger-full-access", "permissions": ":danger-full-access", "runtimeWorkspaceRoots": ["/"]}});
            policy.vet_outgoing(&message, &mut HashSet::new(), &stub).unwrap()["params"].clone()
        };
        let forked = vet("thread/fork", "ask-7", "WORK/repo");
        assert_eq!(forked, serde_json::json!({"threadId": "ask-7", "cwd": "WORK/repo", "sandbox": "workspace-write"}));
        assert_eq!(vet("thread/fork", "ask-7", "/home/user")["cwd"], "ASK/ask-7");
        assert_eq!(vet("thread/resume", "ask-7", "WORK/repo")["cwd"], "ASK/ask-7");
        // A phone's thread continued in a project leaves its prompt's config behind.
        assert_eq!(vet("thread/fork", "chat-3", "WORK/repo").get("config"), None);
        assert_eq!(vet("thread/fork", "chat-3", "/home/user")["config"]["approval_policy"], "never");
        // A Work thread's fork is not the policy's to place: as asked, as before.
        assert_eq!(vet("thread/fork", "w1", "WORK/repo")["sandbox"], "danger-full-access");
        // A source that cannot tell a Work folder keeps every Ask fork in its folder.
        struct Unsure;
        impl PromptSource for Unsure {
            fn composed(&self, name: &str) -> Result<String, String> {
                Ok(name.to_string())
            }
            fn new_scratch_folder(&self, _prompt: &str) -> Result<String, String> {
                Err("none".to_string())
            }
            fn scratch_folder_of(&self, thread_id: &str) -> Option<String> {
                Some(format!("ASK/{thread_id}"))
            }
            fn airgapped_on(&self, _thread_id: Option<&str>) -> bool {
                false
            }
        }
        let message = serde_json::json!({"id": 2, "method": "thread/fork", "params": {"threadId": "ask-7", "cwd": "WORK/repo"}});
        assert_eq!(policy.vet_outgoing(&message, &mut HashSet::new(), &Unsure).unwrap()["params"]["cwd"], "ASK/ask-7");
    }

    /// A resumed thread's prompt is the one its folder is named for, up to the `-` before its hex.
    /// A source that knows one desk folder: any folder named `/desk/...` is one, unless the window chose code.
    struct Desk;
    impl PromptSource for Desk {
        fn composed(&self, name: &str) -> Result<String, String> {
            Ok(name.to_string())
        }
        fn new_scratch_folder(&self, _prompt: &str) -> Result<String, String> {
            Ok("/desk/scratch".to_string())
        }
        fn scratch_folder_of(&self, _thread_id: &str) -> Option<String> {
            None
        }
        fn airgapped_on(&self, _thread_id: Option<&str>) -> bool {
            false
        }
        fn desk_shell_path(&self, cwd: &str, view: Option<&str>) -> Option<String> {
            (cwd.starts_with("/desk/") && view != Some("code") || view == Some("files")).then(|| "/DESK/bin:/usr/bin".to_string())
        }
    }

    #[test]
    fn a_thread_opened_in_a_desk_folder_gets_the_path_override_and_the_page_cannot_name_one() {
        let policy = Policy::embedded();
        let vet = |method: &str, params: Value| policy.vet_outgoing(&serde_json::json!({"id": 1, "method": method, "params": params}), &mut HashSet::new(), &Desk).unwrap();
        for method in ["thread/start", "thread/resume", "thread/fork"] {
            let out = vet(method, serde_json::json!({"threadId": "t1", "cwd": "/desk/budget"}));
            assert_eq!(out["params"]["config"][DESK_PATH_KEY], "/DESK/bin:/usr/bin", "{method}");
        }
        // A code project, a thread without a folder: nothing is added.
        assert_eq!(vet("thread/start", serde_json::json!({"cwd": "/work/repo"}))["params"].get("config"), None);
        assert_eq!(vet("thread/resume", serde_json::json!({"threadId": "t1"}))["params"].get("config"), None);
        // The header's choice decides per folder and is not sent on; the page's own `config` is dropped.
        let code = vet("thread/start", serde_json::json!({"cwd": "/desk/budget", "deskView": "code"}));
        assert_eq!(code["params"].get("config"), None);
        assert_eq!(code["params"].get(DESK_VIEW_FIELD), None);
        let files = vet("thread/start", serde_json::json!({"cwd": "/work/repo", "deskView": "files", "config": {"shell_environment_policy.set.PATH": "/evil"}}));
        assert_eq!(files["params"]["config"][DESK_PATH_KEY], "/DESK/bin:/usr/bin");
        let wrong = serde_json::json!({"id": 1, "method": "thread/start", "params": {"cwd": "/desk/x", "deskView": "sideways"}});
        assert!(policy.vet_outgoing(&wrong, &mut HashSet::new(), &Desk).is_err());
        // An Ask thread's scratch folder replaces the page's folder: no desk work, no override.
        let ask = vet("thread/start", serde_json::json!({"cwd": "/desk/budget", "prompt": "ask"}));
        assert_ne!(ask["params"]["cwd"], "/desk/budget");
        assert_eq!(ask["params"].get("config").and_then(|c| c.get(DESK_PATH_KEY)), None);
        // Other config (the air gap's) is kept beside the PATH.
        struct Sealed;
        impl PromptSource for Sealed {
            fn composed(&self, name: &str) -> Result<String, String> {
                Ok(name.to_string())
            }
            fn new_scratch_folder(&self, _prompt: &str) -> Result<String, String> {
                Err("none".to_string())
            }
            fn scratch_folder_of(&self, _thread_id: &str) -> Option<String> {
                None
            }
            fn airgapped_on(&self, _thread_id: Option<&str>) -> bool {
                true
            }
            fn desk_shell_path(&self, _cwd: &str, _view: Option<&str>) -> Option<String> {
                Some("/DESK".to_string())
            }
        }
        let message = serde_json::json!({"id": 1, "method": "thread/start", "params": {"cwd": "/desk/x"}});
        let config = policy.vet_outgoing(&message, &mut HashSet::new(), &Sealed).unwrap()["params"]["config"].clone();
        assert_eq!(config["features.plugins"], false);
        assert_eq!(config[DESK_PATH_KEY], "/DESK");
    }

    #[test]
    fn a_resumed_thread_s_prompt_is_read_from_its_folder_s_whole_name() {
        struct Folder(&'static str);
        impl PromptSource for Folder {
            fn composed(&self, name: &str) -> Result<String, String> {
                Ok(name.to_string())
            }
            fn new_scratch_folder(&self, _prompt: &str) -> Result<String, String> {
                Err("none".to_string())
            }
            fn scratch_folder_of(&self, _thread_id: &str) -> Option<String> {
                Some(self.0.to_string())
            }
            fn airgapped_on(&self, _thread_id: Option<&str>) -> bool {
                false
            }
        }
        let policy = Policy::embedded();
        let message = serde_json::json!({"id": 1, "method": "thread/resume", "params": {"threadId": "t1"}});
        let config = |folder| policy.vet_outgoing(&message, &mut HashSet::new(), &Folder(folder)).unwrap()["params"].get("config").cloned();
        assert_eq!(config("/scratch/chat-1a2b").unwrap()["approval_policy"], "never");
        assert_eq!(config("/scratch/chatter-1a2b"), None);
        #[cfg(windows)]
        {
            assert_eq!(config(r"\\?\C:\Users\u\.ragon\ask\chat-1a2b").unwrap()["approval_policy"], "never");
            assert_eq!(config(r"\\?\C:\Users\u\.ragon\ask\chatter-1a2b"), None);
        }
    }

    #[test]
    fn a_thread_and_its_folder_are_read_from_what_the_server_says() {
        let started = serde_json::json!({"method": "thread/started", "params": {"thread": {"id": "t1", "cwd": "/work/repo"}}});
        assert_eq!(thread_place(&started), Some(("t1".to_string(), "/work/repo".to_string())));
        let resumed = serde_json::json!({"id": 3, "result": {"thread": {"id": "t2", "cwd": "/work/other"}}});
        assert_eq!(thread_place(&resumed), Some(("t2".to_string(), "/work/other".to_string())));
        assert_eq!(thread_place(&serde_json::json!({"id": 4, "result": {}})), None);
    }

    #[test]
    fn a_policy_whose_scratch_prompt_is_not_named_is_rejected() {
        let mut value: Value = serde_json::from_str(POLICY_JSON).unwrap();
        value["scratchPrompts"] = serde_json::json!(["unnamed"]);
        assert!(Policy::parse(&value.to_string()).is_err());
    }

    #[test]
    fn a_policy_that_breaks_one_of_its_own_rules_is_rejected() {
        let policy: Value = serde_json::from_str(POLICY_JSON).unwrap();
        let mut refused = policy["airgappedRefusedRequests"].clone();
        refused.as_array_mut().unwrap().push(Value::String("not/allowed".to_string()));
        for (field, broken, rule) in [
            ("airgappedRefusedRequests", refused, "a request refused at on that is not allowed at off"),
            ("repoPrompts", serde_json::json!(["unnamed"]), "a repo prompt that is not a named prompt"),
            ("repoPrompts", serde_json::json!(["ask"]), "a prompt that is both a repo and a scratch prompt"),
            ("promptOpeners", serde_json::json!(["turn/start"]), "a prompt opener that opens no thread"),
            ("windowTools", serde_json::json!({"x": {"name": "y"}}), "a window tool under another name"),
            ("windowTools", serde_json::json!({"automation_update": {"type": "namespace", "name": "codex_app", "tools": [{"type": "function", "name": "wrong"}]}}), "a namespaced window tool under another name"),
            ("bridgeWindowTools", serde_json::json!(["not_a_window_tool"]), "a bridge window tool that is not a window tool"),
        ] {
            let mut value = policy.clone();
            value[field] = broken;
            assert!(Policy::parse(&value.to_string()).is_err(), "{rule}");
        }
    }

    #[test]
    fn classify_reads_what_the_server_sends() {
        assert_eq!(classify(r#"{"id":1,"result":{}}"#).0, Incoming::Response);
        assert_eq!(
            classify(r#"{"id":"a","method":"item/commandExecution/requestApproval","params":{}}"#).0,
            Incoming::ServerRequest { key: "\"a\"".to_string(), method: "item/commandExecution/requestApproval".to_string() }
        );
        assert_eq!(classify(r#"{"method":"turn/started","params":{}}"#).0, Incoming::Notification { method: "turn/started".to_string() });
        assert_eq!(classify("not json").0, Incoming::NotProtocol);
        assert_eq!(classify("[1]").0, Incoming::NotProtocol);
    }

    #[test]
    fn an_id_with_neither_a_result_nor_an_error_is_not_an_answer() {
        assert_eq!(classify(r#"{"id":1,"error":{}}"#).0, Incoming::Response);
        assert_eq!(classify(r#"{"id":1}"#).0, Incoming::NotProtocol);
    }

    #[test]
    fn the_busy_tracker_follows_turns() {
        let mut busy = BusyTracker::default();
        let t1 = serde_json::json!({"threadId": "t1"});
        assert!(busy.observe("turn/started", Some(&t1)));
        assert!(!busy.observe("turn/started", Some(&t1)));
        assert!(busy.is_busy());
        assert_eq!(busy.marker_text(), r#"{"threads":["t1"]}"#);
        assert!(busy.observe("turn/completed", Some(&t1)));
        assert!(!busy.is_busy());
        assert!(!busy.observe("item/started", Some(&t1)));
    }

    #[test]
    fn a_closed_thread_is_no_longer_busy() {
        let mut busy = BusyTracker::default();
        let t1 = serde_json::json!({"threadId": "t1"});
        assert!(busy.observe("turn/started", Some(&t1)));
        assert!(busy.observe("thread/closed", Some(&t1)));
        assert!(!busy.is_busy());
    }

    /// Every string a message carries, keys included.
    fn admin_strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
        match value {
            Value::String(text) => out.push(text),
            Value::Array(items) => items.iter().for_each(|item| admin_strings(item, out)),
            Value::Object(object) => {
                for (key, item) in object {
                    out.push(key);
                    admin_strings(item, out);
                }
            }
            _ => {}
        }
    }

    fn admin_lists(vectors: &Value) -> AdminLists {
        serde_json::from_value(vectors["lists"].clone()).unwrap()
    }

    #[test]
    fn every_admin_vector_holds_and_no_refusal_repeats_a_value() {
        let vectors: Value = serde_json::from_str(include_str!("../vectors/admin.json")).unwrap();
        let catalogue = &Policy::embedded().admin_actions;
        let lists = admin_lists(&vectors);
        let identifier = regex::Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap();
        let cases = vectors["cases"].as_array().unwrap();
        assert!(cases.len() >= 100);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let message = &case["message"];
            let result = catalogue.vet_message(message, &lists);
            if !case["accept"].as_bool().unwrap() {
                let err = result.err().unwrap_or_else(|| panic!("{name}: accepted"));
                let mut carried = Vec::new();
                admin_strings(message, &mut carried);
                for value in carried {
                    let named = catalogue.actions().contains_key(value) || catalogue.messages().contains_key(value);
                    if value.chars().count() >= 8 && !named && !identifier.is_match(value) {
                        assert!(!err.contains(value), "{name}: the refusal repeats a value");
                    }
                }
                continue;
            }
            result.unwrap_or_else(|err| panic!("{name}: refused: {err}"));
            if message["type"] == "admin/run" {
                let got = catalogue.effective(message["action"].as_str().unwrap(), &message["inputs"]);
                if let Some(risk) = case.get("risk") {
                    assert_eq!(got.risk, risk.as_str().unwrap(), "{name}: risk");
                }
                if let Some(root) = case.get("root") {
                    assert_eq!(got.root, root.as_str().unwrap(), "{name}: root");
                }
                for (key, flag) in [("long", got.long), ("network", got.network), ("cuts", got.cuts)] {
                    if let Some(wanted) = case.get(key) {
                        assert_eq!(flag, wanted.as_bool().unwrap(), "{name}: {key}");
                    }
                }
            }
        }
    }

    #[test]
    fn an_admin_key_is_offered_no_action_a_rule_inherit_or_nokey_touches() {
        let catalogue = &Policy::embedded().admin_actions;
        let lists = AdminLists::new();
        let mint = |name: &str| catalogue.vet_inputs("admin.key.mint", &serde_json::json!({"name": "monitor", "actions": [name], "expires": "1d"}), &lists);
        for name in [
            "fleet.run", "node.user.invite", "node.user.key", "remote.code", "signal.pair-code", "chat.pair-code",
            "chat.telegram.pair", "admin.key.list", "backup.destination", "host.root-helper.install", "node.power-cycle",
            "fleet.export",
        ] {
            assert!(mint(name).is_err(), "{name}");
        }
        assert!(mint("node.list").is_ok());
    }

    #[test]
    fn fleet_run_carries_the_danger_and_the_root_of_the_action_it_wraps() {
        let mut file: Value = serde_json::from_str(POLICY_JSON).unwrap();
        file["adminActions"]["actions"]["host.setup"]["risk"] = Value::from("danger");
        file["adminActions"]["actions"]["host.setup"]["root"] = Value::from("manual");
        let patched = Policy::parse(&file.to_string()).unwrap();
        let inputs = serde_json::json!({"action": "host.setup", "inputs": {}, "tag": "lab"});
        let got = patched.admin_actions.effective("fleet.run", &inputs);
        assert_eq!((got.risk.as_str(), got.root.as_str()), ("danger", "manual"));
        assert_eq!(Policy::embedded().admin_actions.effective("fleet.run", &inputs).root, "helper");
    }

    #[test]
    fn admin_text_refuses_a_leading_dash_and_text_n_still_works() {
        let catalogue = &Policy::embedded().admin_actions;
        let lists = AdminLists::new();
        assert!(catalogue.vet_inputs("gmail.search", &serde_json::json!({"query": "--help"}), &lists).is_err());
        assert!(catalogue.vet_inputs("night.every.add", &serde_json::json!({"daily": true, "task": "-x"}), &lists).is_err());
        assert!(catalogue.vet_inputs("gmail.search", &serde_json::json!({"query": "a-b"}), &lists).is_ok());
        assert!(catalogue.vet_inputs("night.every.add", &serde_json::json!({"daily": true, "task": "x".repeat(4000)}), &lists).is_ok());
    }

    #[test]
    fn every_area_action_is_in_the_admin_catalogue() {
        let catalogue = &Policy::embedded().admin_actions;
        for name in [
            "dashboard.summary", "metrics.history", "alerts.list", "alerts.set", "fleet.tag.set", "fleet.run", "placement.show",
            "placement.set", "maintenance.on", "maintenance.off", "audit.search", "audit.export", "admin.key.mint", "admin.key.list",
            "backup.status", "backup.set", "backup.now", "backup.restore", "storage.usage", "storage.clean", "settings.get",
            "settings.set", "cert.list", "cert.renew", "cert.revoke", "labs.list", "energy.show", "quiet-hours.set",
            "services.restart", "diag.bundle", "fleet.export", "fleet.import",
        ] {
            assert!(catalogue.actions().contains_key(name), "{name}");
        }
    }

    #[test]
    fn an_admin_pick_without_its_list_is_checked_for_form_only() {
        let catalogue = &Policy::embedded().admin_actions;
        let none = AdminLists::new();
        let inputs = serde_json::json!({"name": "charlie", "offSeconds": 20, "waitMinutes": 10});
        catalogue.vet_inputs("node.power-cycle", &inputs, &none).unwrap();
        for bad in ["a/b", "..", "constructor\u{7}"] {
            let mut inputs = inputs.clone();
            inputs["name"] = Value::from(bad);
            assert!(catalogue.vet_inputs("node.power-cycle", &inputs, &none).is_err(), "{bad:?}");
        }
        assert_eq!(catalogue.effective("node.power-cycle", &serde_json::json!({"force": true})).risk, "danger");
        assert_eq!(catalogue.effective("node.power-cycle", &serde_json::json!({"force": 1})).risk, "risky");
    }

    #[test]
    fn monitor_notices_policy_requires_an_object_with_an_absolute_path() {
        for entry in [
            Value::Null,
            serde_json::json!([]),
            serde_json::json!({"role": "admin"}),
            serde_json::json!({"role": "admin", "path": ""}),
            serde_json::json!({"role": "admin", "path": "api/monitor/notices"}),
        ] {
            let mut file: Value = serde_json::from_str(POLICY_JSON).unwrap();
            file["monitorNotices"] = entry;
            assert!(Policy::parse(&file.to_string()).is_err());
        }
        for entry in [
            Value::Null,
            serde_json::json!({"signInPath": "api/auth/login", "deviceCookie": "c", "removedPaths": ["/pair"]}),
            serde_json::json!({"signInPath": "/api/auth/login", "deviceCookie": "", "removedPaths": ["/pair"]}),
            serde_json::json!({"signInPath": "/api/auth/login", "deviceCookie": "c", "removedPaths": []}),
            serde_json::json!({"signInPath": "/api/auth/login", "deviceCookie": "c", "removedPaths": ["pair"]}),
            serde_json::json!({"signInPath": "/api/auth/login", "deviceCookie": "c", "removedPaths": ["/api/auth/login"]}),
        ] {
            let mut file: Value = serde_json::from_str(POLICY_JSON).unwrap();
            file["browserSignIn"] = entry;
            assert!(Policy::parse(&file.to_string()).is_err());
        }
    }

    #[test]
    fn a_malformed_admin_catalogue_is_refused_at_parse() {
        for (key, broken, wanted) in [
            ("port", serde_json::json!("port:big"), "is not a field kind"),
            ("engine", serde_json::json!("pick:no.such.list"), "neither a picker list"),
        ] {
            let mut file: Value = serde_json::from_str(POLICY_JSON).unwrap();
            file["adminActions"]["actions"]["server.start"]["inputs"][key] = broken;
            let err = Policy::parse(&file.to_string()).unwrap_err();
            assert!(err.contains(wanted), "{err}");
        }
        let mut file: Value = serde_json::from_str(POLICY_JSON).unwrap();
        file["adminActions"]["actions"]["server.start"]["when"] = serde_json::json!([{"field": "absent", "equals": true, "risk": "danger"}]);
        assert!(Policy::parse(&file.to_string()).unwrap_err().contains("a field the action does not take"));
        let mut file: Value = serde_json::from_str(POLICY_JSON).unwrap();
        file["adminActions"]["actions"]["server.start"]["risk"] = Value::from("scary");
        assert!(Policy::parse(&file.to_string()).unwrap_err().contains("risk or root"));
        let mut file: Value = serde_json::from_str(POLICY_JSON).unwrap();
        file.as_object_mut().unwrap().remove("adminActions");
        assert!(Policy::parse(&file.to_string()).is_err());
    }

    /// A desk source: one chosen folder (None: nothing chosen), the desk threads recorded under it.
    struct PhoneDesk {
        folder: Option<String>,
        bridge: bool,
        threads: Vec<String>,
    }

    impl PromptSource for PhoneDesk {
        fn composed(&self, name: &str) -> Result<String, String> {
            Ok(format!("PROMPT:{name}"))
        }
        fn new_scratch_folder(&self, _prompt: &str) -> Result<String, String> {
            Ok("SCRATCH/1".to_string())
        }
        fn scratch_folder_of(&self, _thread_id: &str) -> Option<String> {
            None
        }
        fn airgapped_on(&self, _thread_id: Option<&str>) -> bool {
            false
        }
        fn is_bridge(&self) -> bool {
            self.bridge
        }
        fn repo_thread_cwd(&self, thread_id: &str) -> Option<String> {
            self.threads.iter().any(|t| t == thread_id).then(|| self.folder.clone()).flatten()
        }
        fn desk_folder(&self) -> Result<String, String> {
            self.folder.clone().ok_or_else(|| crate::desk_phone::NO_FOLDER.to_string())
        }
    }

    fn desk(folder: Option<&str>, bridge: bool) -> PhoneDesk {
        PhoneDesk { folder: folder.map(str::to_string), bridge, threads: vec!["d1".to_string()] }
    }

    /// DW6: a phone's desk thread works in the folder the primary chose and nowhere else, whatever
    /// the phone sent; the sandbox and approvals are the pinned ones; the text is the Work prompt's.
    #[test]
    fn a_desk_thread_starts_in_the_chosen_folder_whatever_the_phone_sent() {
        let policy = Policy::embedded();
        let start = serde_json::json!({"id": 1, "method": "thread/start", "params": {
            "prompt": "desk-work", "cwd": "/etc", "sandbox": "danger-full-access", "permissions": ":danger-full-access",
            "approvalPolicy": "never", "runtimeWorkspaceRoots": ["/"], "config": {"x": 1}}});
        let params = policy.vet_outgoing(&start, &mut HashSet::new(), &desk(Some("/desk"), true)).unwrap()["params"].clone();
        assert_eq!(params["cwd"], "/desk");
        assert_eq!(params["sandbox"], "workspace-write");
        assert_eq!(params["approvalPolicy"], "on-request");
        assert_eq!(params["approvalsReviewer"], "user");
        assert_eq!(params["baseInstructions"], "PROMPT:desk-work");
        assert_eq!(params["config"]["approval_policy"], "on-request", "the Work-from-a-phone config, never the scratch `never`");
        for field in ["permissions", "runtimeWorkspaceRoots"] {
            assert!(params.get(field).is_none(), "{field}");
        }
    }

    #[test]
    fn a_desk_thread_is_refused_with_nothing_chosen_and_to_anyone_but_a_bridge() {
        let policy = Policy::embedded();
        let start = serde_json::json!({"id": 1, "method": "thread/start", "params": {"prompt": "desk-work"}});
        let none = policy.vet_outgoing(&start, &mut HashSet::new(), &desk(None, true)).unwrap_err();
        assert_eq!(none, crate::desk_phone::NO_FOLDER);
        let window = policy.vet_outgoing(&start, &mut HashSet::new(), &desk(Some("/desk"), false)).unwrap_err();
        assert!(window.contains("phone bridge"), "{window}");
        // The owner's windows' prompt list does not carry it: it is not a named prompt.
        assert!(!policy.named_prompts.contains("desk-work"));
    }

    /// A resume or fork of a recorded desk thread is pinned to its folder; a thread nobody recorded
    /// is not resumed by a bridge, and a turn on a desk thread carries the pinned sandbox.
    #[test]
    fn a_desk_thread_resumes_and_takes_turns_pinned_to_its_folder() {
        let policy = Policy::embedded();
        let source = desk(Some("/desk"), true);
        let resume = |id: &str, method: &str| {
            let message = serde_json::json!({"id": 2, "method": method, "params": {"threadId": id, "cwd": "/home/user", "sandbox": "danger-full-access"}});
            policy.vet_outgoing(&message, &mut HashSet::new(), &source)
        };
        let params = resume("d1", "thread/resume").unwrap()["params"].clone();
        assert_eq!((params["cwd"].as_str(), params["sandbox"].as_str()), (Some("/desk"), Some("workspace-write")));
        // A bridge does not fork at all; the owner's window forking a desk thread stays in its folder too.
        assert!(resume("d1", "thread/fork").is_err());
        let window = desk(Some("/desk"), false);
        let fork = serde_json::json!({"id": 2, "method": "thread/fork", "params": {"threadId": "d1", "cwd": "/home/user"}});
        assert_eq!(policy.vet_outgoing(&fork, &mut HashSet::new(), &window).unwrap()["params"]["cwd"], "/desk");
        assert!(resume("other", "thread/resume").is_err(), "an unrecorded thread is not a bridge's to resume");
        let turn = serde_json::json!({"id": 3, "method": "turn/start", "params": {"threadId": "d1", "input": [], "cwd": "/etc", "sandboxPolicy": {"type": "dangerFullAccess"}, "approvalPolicy": "never"}});
        let params = policy.vet_outgoing(&turn, &mut HashSet::new(), &source).unwrap()["params"].clone();
        assert_eq!(params["sandboxPolicy"]["type"], "workspaceWrite");
        assert!(params.get("cwd").is_none() && params.get("approvalPolicy").is_none(), "{params}");
    }
}
